//! HTTP plumbing: one ureq agent (rustls), JSON POST with streamed responses, and an SSE parser.

use crate::model::{Delta, Stop, TurnResult};
use crate::requests::{Call, Count, Reported};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::retry;
use serde_json::Value;
use std::io::{BufRead, BufReader, Read};
use std::time::{Duration, Instant};

/// Generic, non-identifying User-Agent.
pub const USER_AGENT: &str = "CraftAnything-dev";

/// An agent for model calls: generous body time (streams can run for many minutes), bounded
/// connect and first-byte waits.
pub fn agent(connect: Duration, first_byte: Duration, body: Duration) -> ureq::Agent {
    ureq::Agent::config_builder()
        .http_status_as_error(false)
        .user_agent(USER_AGENT)
        .tls_config(craft_anything_engines::tls_config())
        .timeout_connect(Some(connect))
        .timeout_recv_response(Some(first_byte))
        .timeout_recv_body(Some(body))
        .build()
        .new_agent()
}

/// How long a streamed answer may take unless its AI sets `timeout_secs`.
pub const STREAM_BODY: Duration = Duration::from_secs(60 * 60);
/// How long to wait for a streamed answer to start unless its AI sets `timeout_secs`.
pub const STREAM_FIRST_BYTE: Duration = Duration::from_secs(300);

/// The agent for streamed model turns. `limit` is the AI's own `timeout_secs`: it bounds the wait
/// for the answer to start as well as the whole answer, as a request queued behind another tool's
/// on a shared server gets no bytes until its turn (#1239). Without one, the defaults apply.
pub fn stream_agent(limit: Option<Duration>) -> ureq::Agent {
    agent(Duration::from_secs(15), limit.unwrap_or(STREAM_FIRST_BYTE), limit.unwrap_or(STREAM_BODY))
}

/// Whether a request's error says the server took it and didn't answer in time: its address is
/// right, and it may still be starting or loading a model.
pub fn was_reached(e: &ToolError) -> bool {
    e.details.as_ref().and_then(|d| d.get("reached")).and_then(Value::as_bool).unwrap_or(false)
}

/// Whether a failure was a call cut short by a signal on this computer, not the server or the
/// connection. Its own remediation says so, so a caller must not replace it with address advice.
pub fn interrupted(e: &ToolError) -> bool {
    e.details.as_ref().and_then(|d| d.get("interrupted")).and_then(Value::as_bool).unwrap_or(false)
}

/// The agent for quick calls (model lists, probes).
pub fn quick_agent(total: Duration) -> ureq::Agent {
    agent(total, total, total)
}

/// A request that failed before any answer came. A server on this computer (Ollama, LM Studio) is
/// told apart: the internet has nothing to do with it, and one that took the request but didn't
/// start answering was reached, so "Couldn't reach" misled (a large model still loading, #1239).
fn net_error(what: &str, url: &str, e: ureq::Error) -> ToolError {
    // A signal that reaches this thread (a child process ending elsewhere, for one) cuts the call
    // short: that says nothing about the AI or the connection, and a sent request may be billed.
    if matches!(&e, ureq::Error::Io(io) if retry::interrupted(io)) {
        return ToolError::new(ErrorCode::ProgramFailed, format!("{what} was interrupted before it answered: {e}"))
            .with_remediation("A signal on this computer cut the call short, not the AI: the request may have reached it, so check before sending it again.")
            .with_details(serde_json::json!({"interrupted": true}));
    }
    let local = is_this_computer(url);
    const LONGER: &str = "To wait longer, set timeout_secs (in seconds) for this AI under [[ai.backends]] in config.toml; the wait is five minutes unless set.";
    if matches!(e, ureq::Error::Timeout(ureq::Timeout::RecvResponse | ureq::Timeout::Global | ureq::Timeout::PerCall)) {
        let why = if local {
            "A large model may still be loading, or reading a long prompt: a smaller context length in the server's settings makes both faster."
        } else {
            "A server busy with another tool's work may need longer."
        };
        // `reached`: the server took the request, so its address is right (#1429). The phase
        // timeouts fire before the global cap when opening the connection is the problem.
        let answer =
            if matches!(e, ureq::Error::Timeout(ureq::Timeout::RecvResponse)) { "didn't start answering in time" } else { "didn't finish answering in time" };
        return ToolError::new(ErrorCode::TimedOut, format!("{what} took the request but {answer}."))
            .with_remediation(format!("{why} {LONGER}"))
            .with_details(serde_json::json!({ "reached": true }));
    }
    let code = if matches!(e, ureq::Error::Timeout(_)) { ErrorCode::TimedOut } else { ErrorCode::EngineMissing };
    let remediation = if local {
        "Check that the server is running on this computer at this AI's address, then try again."
    } else {
        "Check your internet connection or that the server is running, then try again."
    };
    // No connection was made, so the request never reached the service (R5.3: nothing was billed).
    let unsent = matches!(
        e,
        ureq::Error::HostNotFound
            | ureq::Error::ConnectionFailed
            | ureq::Error::BadUri(_)
            | ureq::Error::ConnectProxyFailed(_)
            | ureq::Error::Timeout(ureq::Timeout::Resolve | ureq::Timeout::Connect)
    );
    let error = ToolError::new(code, format!("Couldn't reach {what}: {e}")).with_remediation(remediation);
    if unsent { error.with_details(serde_json::json!({ UNSENT_KEY: true })) } else { error }
}

/// The detail on an error from a request that never reached the service: no connection was made.
pub(crate) const UNSENT_KEY: &str = "unsent";

/// Whether the service turned `e`'s request away before answering it, or it never reached the
/// service: an HTTP error status in place of an answer, or no connection made. Such a request ran
/// nothing and is billed nothing. Any other failure (an answer cut off, a wait that ran out after
/// the request was sent, a stop) leaves what it cost unknown, and so do a 408 or 504: a gateway
/// that gave up waiting may have left the model working behind it.
pub(crate) fn never_answered(e: &ToolError) -> bool {
    let detail = |k: &str| e.details.as_ref().and_then(|d| d.get(k));
    let refused = detail(HTTP_STATUS_KEY).and_then(Value::as_u64).is_some_and(|s| !(200..300).contains(&s) && s != 408 && s != 504);
    refused || detail(UNSENT_KEY).and_then(Value::as_bool) == Some(true)
}

/// Whether `url` points at this computer: `localhost`, a `127.x.x.x` address or `::1`.
pub(crate) fn is_this_computer(url: &str) -> bool {
    let host = host_of(url);
    host == "localhost" || host.ends_with(".localhost") || host == "::1" || host.parse::<std::net::Ipv4Addr>().is_ok_and(|ip| ip.is_loopback())
}

/// The host part of `url`, lower-cased, without port, user or brackets.
pub(crate) fn host_of(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host_port = authority.rsplit_once('@').map_or(authority, |(_, h)| h);
    let host = match host_port.strip_prefix('[') {
        // `[::1]:11434`
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => host_port.rsplit_once(':').map_or(host_port, |(h, _)| h),
    };
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// The detail that holds the HTTP status of a response, and only of one: a stream error keeps its code in
/// `status`, which is not an HTTP status.
pub(crate) const HTTP_STATUS_KEY: &str = "http_status";

/// `text` as a log line may hold it: every address in it is shown without its `user:password@`,
/// query and fragment, and what looks like a credential is hidden. An error often repeats the
/// address that was asked.
pub(crate) fn loggable(text: &str) -> String {
    let shown: Vec<String> = text
        .split_inclusive(char::is_whitespace)
        .map(|word| match word.find("://") {
            Some(at) => {
                let start = word[..at].rfind(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))).map_or(0, |i| i + 1);
                let body = &word[start..];
                let end = body.find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`')).unwrap_or(body.len());
                format!("{}{}{}", &word[..start], crate::detect::shown_address(&body[..end]), &body[end..])
            }
            None => word.to_string(),
        })
        .collect();
    crate::raw::scrub(&shown.concat())
}

/// Turn a non-2xx response into a plain error. Keys are never echoed.
pub fn status_error(what: &str, status: u16, body: &str) -> ToolError {
    // Gemini's OpenAI-compatible endpoint wraps its error in a one-item array.
    let parsed = serde_json::from_str::<Value>(body).ok().map(|v| if let Value::Array(a) = &v { a.first().cloned().unwrap_or(v) } else { v });
    let full = parsed.as_ref().map(|value| response_detail(value).unwrap_or_else(|| "The service didn't provide an error message.".into()));
    // The window is read from the whole message: the shortened one may cut it off.
    let overflow = context_overflow(full.as_deref().unwrap_or(body));
    // Ollama fits a long prompt to its context by dropping the oldest messages; once the person's
    // request is among them, a Qwen 3.8 model refuses what's left with this, and no retry fits (#1245).
    let lower = full.as_deref().unwrap_or(body).to_ascii_lowercase();
    let dropped_request = overflow.is_none() && lower.contains("no user query found in messages");
    let too_large = status == 413 || request_too_large(&lower);
    let detail: String = full.unwrap_or_else(|| body.chars().take(300).collect()).chars().take(1000).collect();
    let (code, remediation) = match status {
        _ if dropped_request => (ErrorCode::BadSettings, ""),
        401 | 403 => (ErrorCode::NoPermission, "The API key was rejected. Check it in Settings → AI."),
        404 => (ErrorCode::BadSettings, "The model or address wasn't found. Check the model name and base URL."),
        408 | 504 => (ErrorCode::TimedOut, "The service took too long. Try again."),
        413 | 429 if too_large => (
            ErrorCode::OverLimit,
            "The request is larger than this service accepts, so waiting doesn't help. Use a plan with a higher limit or another model, or set a lower context_tokens for this AI in Settings → AI.",
        ),
        429 => (ErrorCode::OverLimit, "You've hit a rate or spending limit. Wait a moment or check your plan."),
        500..=599 => (ErrorCode::EngineMissing, "The service is having trouble. Try again soon, or use another backend."),
        _ => (ErrorCode::BadInput, "The request was rejected; see the message."),
    };
    let provider = parsed
        .as_ref()
        .and_then(|v| v.pointer("/error/code").and_then(Value::as_str).or_else(|| v.pointer("/error/type").and_then(Value::as_str)).map(str::to_string));
    const RAISE: &str = "Give the model a larger context in its server (Ollama: the Context length setting or OLLAMA_CONTEXT_LENGTH; \
                         LM Studio: the model's Context Length), or set context_tokens for this AI in Settings → AI so less is sent.";
    let remediation = match overflow {
        Some((window, _)) => format!("The conversation is longer than the model's context window ({window} tokens). {RAISE}"),
        None if dropped_request => format!(
            "The conversation is longer than the context the server gives this model, so the server left out its earliest \
             messages, the request among them. {RAISE}"
        ),
        None => remediation.to_string(),
    };
    ToolError::new(code, format!("{what} answered {status}: {detail}")).with_remediation(remediation).with_details(serde_json::json!({
        "status": status,
        (HTTP_STATUS_KEY): status,
        "provider_error": provider,
        "context_window": overflow.map(|o| o.0),
        "prompt_tokens": overflow.and_then(|o| o.1),
        "context_overflow": overflow.is_some() || dropped_request,
        "request_too_large": too_large,
        "affordable_tokens": if status == 402 { affordable_tokens(&lower) } else { None },
    }))
}

/// Whether a service says one request is larger than its per-minute token limit. OpenAI answers that
/// with the status and code of a rate limit, and Groq with its code, but it never fits (#2379).
pub(crate) fn request_too_large(message: &str) -> bool {
    message.to_ascii_lowercase().contains("request too large")
}

/// The answer length OpenRouter says a key can still pay for: "You requested up to 131072 tokens,
/// but can only afford 35063" (#1213).
fn affordable_tokens(lower: &str) -> Option<u64> {
    let (_, rest) = lower.split_once("can only afford ")?;
    rest.chars().take_while(char::is_ascii_digit).collect::<String>().parse().ok()
}

/// The context window a server says a request didn't fit in, and the request's size when it says
/// that too (#962). Local servers word it as llama.cpp does ("request (69944 tokens) exceeds the
/// available context size (65536 tokens)"), OpenAI-style ones as "maximum context length is 8192
/// tokens ... you requested 9000 tokens (8000 in the messages, 1000 in the completion)". The size
/// is the prompt's: OpenAI's total counts the answer it asked room for, so only the part "in the
/// messages" is taken, and none when it isn't given.
pub fn context_overflow(message: &str) -> Option<(u64, Option<u64>)> {
    let m = message.to_ascii_lowercase();
    let number = |text: &str| -> Option<u64> {
        let digits: String = text.trim_start().chars().take_while(char::is_ascii_digit).collect();
        digits.parse().ok().filter(|n| *n > 0)
    };
    let after = |marker: &str| m.split_once(marker).and_then(|(_, rest)| number(rest));
    let window = after("available context size (").or_else(|| after("maximum context length is"))?;
    let in_messages = || {
        let (_, requested) = m.split_once("requested")?;
        let (_, inner) = requested.split_once('(')?;
        inner.split_once(" in the messages").and_then(|(n, _)| number(n))
    };
    Some((window, after("request (").or_else(in_messages)))
}

/// Read only the human-readable fields, never serialise an arbitrary provider payload.
fn error_message<'a>(value: &'a Value, outer: Option<&str>) -> Option<&'a str> {
    let mut messages = [
        value.as_str(),
        value.pointer("/error/message").and_then(Value::as_str),
        value.get("message").and_then(Value::as_str),
        value.get("error").and_then(Value::as_str),
        value.get("detail").and_then(Value::as_str),
    ]
    .into_iter()
    .flatten()
    .map(str::trim)
    .filter(|message| !message.is_empty());
    let first = messages.next()?;
    // A repeated outer message must not hide a distinct detail later in the payload.
    if Some(first) == outer { messages.find(|message| Some(*message) != outer).or(Some(first)) } else { Some(first) }
}

/// Unwrap a bounded number of JSON strings before selecting known message fields.
fn provider_reason(raw: &Value, outer: Option<&str>, remaining: u8) -> Option<String> {
    let Some(text) = raw.as_str() else { return error_message(raw, outer).map(str::to_string) };
    match serde_json::from_str::<Value>(text) {
        Ok(parsed) if remaining > 0 => provider_reason(&parsed, outer, remaining - 1),
        Ok(_) => None,
        // Broken or excessively wrapped structured metadata must not become a plain message.
        Err(_) if text.trim_start().starts_with(['{', '[', '"']) => None,
        Err(_) => error_message(raw, outer).map(str::to_string),
    }
}

fn response_detail(value: &Value) -> Option<String> {
    let outer = error_message(value, None);
    let reason = value.pointer("/error/metadata/raw").and_then(|raw| provider_reason(raw, outer, 4));
    let Some(reason) = reason else { return outer.map(str::to_string) };
    let provider = value.pointer("/error/metadata/provider_name").and_then(Value::as_str).map(str::trim).filter(|name| !name.is_empty());
    let detail = match provider {
        Some(name) => format!("{}: {reason}", name.chars().take(80).collect::<String>()),
        None => reason.clone(),
    };
    match outer {
        Some(message) if message != reason => Some(format!("{}: {detail}", message.chars().take(300).collect::<String>())),
        _ => Some(detail),
    }
}

/// POST JSON and return a reader over the (streamed) body; errors on non-2xx.
pub fn post_json(
    agent: &ureq::Agent,
    what: &str,
    url: &str,
    headers: &[(&str, String)],
    body: &Value,
    count: Option<Count<'_>>,
) -> Result<(Box<dyn Read + Send>, Call), ToolError> {
    let mut call = Call::start(count);
    let sent = send_json(agent, what, url, headers, body, &mut call);
    match sent {
        Ok(reader) => Ok((reader, call)),
        Err(e) => {
            let failed = Err(e);
            call.finish(&failed);
            failed
        }
    }
}

fn send_json(agent: &ureq::Agent, what: &str, url: &str, headers: &[(&str, String)], body: &Value, call: &mut Call) -> Result<Box<dyn Read + Send>, ToolError> {
    let mut req = agent.post(url).header("content-type", "application/json");
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let resp = req.send(body.to_string()).map_err(|e| net_error(what, url, e))?;
    let status = resp.status().as_u16();
    call.answered(status);
    if !(200..300).contains(&status) {
        let retry_after = retry_after_header(&resp);
        if let Some(seconds) = retry_after {
            call.retry_after(seconds);
        }
        let text = resp.into_body().read_to_string().unwrap_or_default();
        let mut error = status_error(what, status, &text);
        if let (Some(seconds), Some(Value::Object(details))) = (retry_after, error.details.as_mut()) {
            details.insert("retry_after_secs".into(), Value::from(seconds.min(crate::failure::MAX_RETRY_WAIT)));
        }
        return Err(error);
    }
    Ok(Box::new(resp.into_body().into_reader()))
}

fn retry_after_header<T>(resp: &ureq::http::Response<T>) -> Option<u64> {
    resp.headers().get("retry-after").and_then(|h| h.to_str().ok()).and_then(|s| s.trim().parse::<u64>().ok())
}

/// One streamed reply, as the parser of an API collects it.
pub(crate) trait Reply {
    fn apply(&mut self, ev: &SseEvent, on_delta: &mut dyn FnMut(Delta)) -> Result<(), ToolError>;
    fn done(&self) -> bool;
    fn reported(&self) -> Reported;
    fn finish(self, fallback_model: &str) -> Result<TurnResult, ToolError>;
}

/// Read a reply to its end, with its times and tokens in the record of the request.
pub(crate) fn read_reply<R: Reply>(
    body: Box<dyn Read + Send>,
    mut call: Call,
    mut reply: R,
    model: &str,
    on_delta: &mut dyn FnMut(Delta),
    stop: &Stop,
) -> Result<TurnResult, ToolError> {
    let streamed = parse_sse(body, |ev| {
        stop.check()?;
        call.first_data();
        reply.apply(&ev, &mut |delta| {
            if matches!(&delta, Delta::Text(text) if !text.trim().is_empty()) {
                call.first_text();
            }
            on_delta(delta);
        })?;
        Ok(!reply.done())
    })
    .and_then(|()| stop.check());
    call.tokens(reply.reported());
    let finished = streamed.and_then(|()| reply.finish(model));
    call.finish(&finished);
    finished
}

/// How many times a GET cut short by a signal is tried in all.
const GET_TRIES: u32 = 3;

/// GET JSON. A GET is safe to repeat, unlike a POST that may already be billed, so a call cut
/// short by a signal on this computer is simply made again within `deadline`.
pub fn get_json(
    agent: &ureq::Agent,
    what: &str,
    url: &str,
    headers: &[(&str, String)],
    deadline: Instant,
    count: Option<Count<'_>>,
) -> Result<Value, ToolError> {
    get_counted(deadline, count, |left, call| get_json_once(agent, what, url, headers, left, call)).map_err(get_error)
}

fn get_counted(deadline: Instant, count: Option<Count<'_>>, mut once: impl FnMut(Duration, &mut Call) -> Result<Value, ToolError>) -> Result<Value, ToolError> {
    let mut tries = 0u32;
    get_json_within(deadline, |left| {
        let mut call = Call::start(count);
        if tries > 0 {
            call.retried();
        }
        tries = tries.saturating_add(1);
        let got = once(left, &mut call);
        call.finish(&got);
        got
    })
}

/// The retry loop `get_json` uses, with the call separate so a test can cut it short.
fn get_json_within(deadline: Instant, call: impl FnMut(Duration) -> Result<Value, ToolError>) -> Result<Value, ToolError> {
    retry::when_interrupted(GET_TRIES, deadline, call, interrupted)
}

/// One GET attempt, with every phase bounded by the time left so a retry stays inside the caller's
/// deadline. The phase timeouts keep their own kind (a reached-but-slow server still says so); the
/// global timeout is a hair later so it only caps the whole attempt.
fn get_json_once(agent: &ureq::Agent, what: &str, url: &str, headers: &[(&str, String)], left: Duration, call: &mut Call) -> Result<Value, ToolError> {
    let mut req = agent
        .get(url)
        .config()
        .timeout_resolve(Some(left))
        .timeout_connect(Some(attempt_connect(agent, left)))
        .timeout_recv_response(Some(left))
        .timeout_recv_body(Some(left))
        // One connect's worth of slack lets the phase timeout be reported (a reached-but-slow
        // server still says so); the global cap only stops a phase from running past the budget.
        .timeout_global(Some(left.saturating_mul(2).saturating_add(Duration::from_millis(1))))
        .build();
    for (k, v) in headers {
        req = req.header(*k, v.as_str());
    }
    let resp = req.call().map_err(|e| net_error(what, url, e))?;
    let status = resp.status().as_u16();
    call.answered(status);
    if (200..300).contains(&status) {
        call.first_data();
    } else if let Some(seconds) = retry_after_header(&resp) {
        call.retry_after(seconds);
    }
    let text = resp.into_body().read_to_string().map_err(|e| net_error(what, url, e))?;
    if !(200..300).contains(&status) {
        return Err(status_error(what, status, &text));
    }
    serde_json::from_str(&text).map_err(|e| ToolError::new(ErrorCode::GarbledOutput, format!("{what} sent JSON we couldn't read: {e}")))
}

/// The connection budget for one GET: no more than the time left, and no more than the agent's
/// own connect limit when it has one. A shorter configured connect timeout must not be widened to
/// the whole answer wait.
fn attempt_connect(agent: &ureq::Agent, left: Duration) -> Duration {
    agent.config().timeouts().connect.map_or(left, |connect| connect.min(left))
}

/// A GET that stayed interrupted after its tries: repeating a read is safe, so it doesn't get the
/// POST warning about a request that may already be billed.
fn get_error(mut e: ToolError) -> ToolError {
    if interrupted(&e) {
        e.remediation = Some("A signal on this computer kept cutting the request short. Try again: reading is safe to repeat.".into());
    }
    e
}

/// One server-sent event.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SseEvent {
    pub event: Option<String>,
    pub data: String,
}

/// Longest single SSE line we accept (protects memory against a hostile server).
const MAX_SSE_LINE: usize = 8 * 1024 * 1024;
/// Most data retained for one event, including newlines between its `data:` fields.
const MAX_SSE_EVENT_DATA: usize = 8 * 1024 * 1024;

/// A stream that stopped mid-answer. One that ran out of time says how to give it more (#1096).
/// `BufRead::read_until` already retries an interrupted read, so a failure here is a broken
/// stream or a short answer, not a signal on this computer.
fn stream_broke_off(e: std::io::Error) -> ToolError {
    let e = ureq::Error::from(e);
    let err = ToolError::new(ErrorCode::EngineMissing, format!("The stream broke off: {e}"));
    match e {
        ureq::Error::Timeout(ureq::Timeout::RecvBody) => err.with_remediation(
            "The answer took longer than this AI's time limit (one hour unless set). A slow local model may need longer: set \
             timeout_secs (in seconds) for this AI under [[ai.backends]] in config.toml.",
        ),
        _ => err,
    }
}

/// Parse an SSE stream, calling `f` for each event. `f` returns false to stop early.
/// Handles CRLF, multi-line `data:`, comments (`:`), and a final event without a blank line.
pub fn parse_sse<R: Read>(r: R, mut f: impl FnMut(SseEvent) -> Result<bool, ToolError>) -> Result<(), ToolError> {
    let mut reader = BufReader::new(r);
    let mut cur = SseEvent::default();
    let mut has_data = false;
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut reader).take(MAX_SSE_LINE as u64).read_until(b'\n', &mut line).map_err(stream_broke_off)?;
        if n == 0 {
            break;
        }
        if line.last() != Some(&b'\n') && line.len() >= MAX_SSE_LINE {
            return Err(ToolError::new(ErrorCode::OverLimit, "The stream sent a line that was too long."));
        }
        let text = String::from_utf8_lossy(&line);
        let l = text.trim_end_matches(['\n', '\r']);
        if l.is_empty() {
            if has_data || cur.event.is_some() {
                let ev = std::mem::take(&mut cur);
                has_data = false;
                if !f(ev)? {
                    return Ok(());
                }
            }
            continue;
        }
        if l.starts_with(':') {
            continue;
        }
        let (field, value) = match l.split_once(':') {
            Some((k, v)) => (k, v.strip_prefix(' ').unwrap_or(v)),
            None => (l, ""),
        };
        match field {
            "event" => cur.event = Some(value.to_string()),
            "data" => {
                let size = cur.data.len().saturating_add(usize::from(has_data)).saturating_add(value.len());
                if size > MAX_SSE_EVENT_DATA {
                    return Err(ToolError::new(ErrorCode::OverLimit, "The stream sent an event whose data was too large."));
                }
                if has_data {
                    cur.data.push('\n');
                }
                cur.data.push_str(value);
                has_data = true;
            }
            _ => {}
        }
    }
    if has_data {
        f(cur)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #1096: a stream that ran out of time says which setting gives it more; another break doesn't.
    #[test]
    fn a_stream_that_ran_out_of_time_says_how_to_give_it_more() {
        struct Fails(fn() -> ureq::Error);
        impl Read for Fails {
            fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
                Err((self.0)().into_io())
            }
        }
        let timed_out = parse_sse(Fails(|| ureq::Error::Timeout(ureq::Timeout::RecvBody)), |_| Ok(true)).unwrap_err();
        assert!(timed_out.message.contains("timeout"), "{}", timed_out.message);
        assert!(timed_out.remediation.as_deref().is_some_and(|r| r.contains("timeout_secs")), "{timed_out:?}");
        let cut = parse_sse(Fails(|| ureq::Error::ConnectionFailed), |_| Ok(true)).unwrap_err();
        assert!(cut.remediation.is_none(), "{cut:?}");
    }

    /// An interrupted send isn't the AI being unreachable: a signal on this computer cut the call
    /// short, and a request that may already have been billed must not read as a transient server
    /// problem.
    #[test]
    fn an_interrupted_call_is_not_an_unreachable_ai() {
        let e = ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::Interrupted));
        let err = net_error("Ollama", "http://127.0.0.1:11434/v1/chat/completions", e);
        assert_eq!((err.code, err.retryable), (ErrorCode::ProgramFailed, false), "{err:?}");
        assert!(err.message.contains("interrupted"), "{err:?}");
        assert!(!err.message.contains("Couldn't reach"), "{err:?}");
        assert!(interrupted(&err), "{err:?}");
        assert!(err.remediation.as_deref().is_some_and(|r| r.contains("may have reached")), "{err:?}");
    }

    /// A GET is safe to repeat, so a signal that cuts one short is tried again rather than
    /// reported as an interrupted or unreachable call. After the tries, the interrupted error is
    /// kept; another failure is the server's answer and is returned at once.
    #[test]
    fn an_interrupted_get_is_asked_again() {
        let cut = || net_error("Ollama", "http://127.0.0.1:11434/v1/models", ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::Interrupted)));
        let mut calls = 0;
        let got = get_json_within(Instant::now() + Duration::from_secs(30), |_| {
            calls += 1;
            if calls < 3 { Err(cut()) } else { Ok(serde_json::json!({"data": []})) }
        });
        assert_eq!(calls, 3);
        assert_eq!(got.unwrap()["data"], serde_json::json!([]));

        let mut calls = 0;
        let failed = get_json_within(Instant::now() + Duration::from_secs(30), |_| {
            calls += 1;
            Err(cut())
        });
        assert_eq!(calls, GET_TRIES);
        let failed = get_error(failed.unwrap_err());
        assert!(interrupted(&failed), "{failed:?}");
        assert!(failed.remediation.as_deref().is_some_and(|r| r.contains("reading is safe")), "{failed:?}");
        assert!(!failed.remediation.as_deref().unwrap_or_default().contains("billed"), "{failed:?}");

        let mut calls = 0;
        let failed = get_json_within(Instant::now() + Duration::from_secs(30), |_| {
            calls += 1;
            Err(net_error("Ollama", "http://127.0.0.1:11434/v1/models", ureq::Error::ConnectionFailed))
        });
        assert_eq!(calls, 1);
        assert_eq!(failed.unwrap_err().code, ErrorCode::EngineMissing);
    }

    /// A shorter configured connect timeout is kept, not widened to the whole answer wait.
    #[test]
    fn a_short_configured_connect_timeout_is_kept() {
        let short = agent(Duration::from_secs(1), Duration::from_secs(5), Duration::from_secs(5));
        assert_eq!(attempt_connect(&short, Duration::from_secs(3)), Duration::from_secs(1));
        assert_eq!(attempt_connect(&short, Duration::from_millis(500)), Duration::from_millis(500));
        let unset = ureq::Agent::config_builder().build().new_agent();
        assert_eq!(attempt_connect(&unset, Duration::from_secs(2)), Duration::from_secs(2));
    }

    /// A global cap that fires after the connection was opened is still a reached server, not an
    /// unreachable one; the per-phase timeouts fire first when opening the connection is the
    /// problem.
    #[test]
    fn a_global_timeout_after_reaching_the_server_says_it_was_reached() {
        let err = net_error("Ollama", "https://ollama.example.com/v1", ureq::Error::Timeout(ureq::Timeout::Global));
        assert_eq!(err.code, ErrorCode::TimedOut, "{err:?}");
        assert!(was_reached(&err), "{err:?}");
        assert!(err.message.contains("took the request") && err.message.contains("finish answering"), "{err:?}");
        assert!(err.remediation.as_deref().is_some_and(|r| r.contains("timeout_secs")), "{err:?}");
    }

    /// #1239: an answer that never started (a server busy with another tool's work) says which
    /// setting gives it longer; a server that can't be reached still says to check it.
    #[test]
    fn an_answer_that_never_started_says_how_to_wait_longer() {
        for url in ["http://127.0.0.1:11434/v1/chat/completions", "https://ollama.example.com/v1/chat/completions"] {
            let queued = net_error("Ollama", url, ureq::Error::Timeout(ureq::Timeout::RecvResponse));
            assert_eq!(queued.code, ErrorCode::TimedOut);
            assert!(queued.remediation.as_deref().is_some_and(|r| r.contains("timeout_secs")), "{queued:?}");
            // It was reached: not "Couldn't reach", and nothing about the internet.
            assert_eq!(queued.message, "Ollama took the request but didn't start answering in time.");
            assert!(!queued.remediation.as_deref().unwrap_or_default().contains("internet"), "{queued:?}");
            let down = net_error("Ollama", url, ureq::Error::ConnectionFailed);
            assert!(down.message.starts_with("Couldn't reach Ollama"), "{down:?}");
            assert!(down.remediation.as_deref().is_some_and(|r| r.contains("server is running")), "{down:?}");
        }
    }

    /// An AI on this computer: a model may still be loading, and the internet isn't involved.
    #[test]
    fn a_server_on_this_computer_is_not_told_to_check_the_internet() {
        let local = "http://localhost:11434/v1/chat/completions";
        let queued = net_error("Ollama (local)", local, ureq::Error::Timeout(ureq::Timeout::RecvResponse));
        let advice = queued.remediation.unwrap_or_default();
        assert!(advice.contains("still be loading") && advice.contains("context length") && advice.contains("timeout_secs"), "{advice}");
        for e in [ureq::Error::ConnectionFailed, ureq::Error::Timeout(ureq::Timeout::Connect)] {
            let down = net_error("Ollama (local)", local, e);
            let advice = down.remediation.unwrap_or_default();
            assert!(advice.contains("on this computer") && !advice.contains("internet"), "{advice}");
        }
        let remote = net_error("OpenRouter", "https://openrouter.ai/api/v1/chat/completions", ureq::Error::ConnectionFailed);
        assert!(remote.remediation.unwrap_or_default().contains("internet connection"));
        let remote = net_error("Ollama", "https://ollama.example.com/v1", ureq::Error::Timeout(ureq::Timeout::RecvResponse));
        assert!(!remote.remediation.unwrap_or_default().contains("still be loading"), "a remote server gets the queue advice");
    }

    #[test]
    fn loopback_addresses_are_this_computer() {
        for url in [
            "http://localhost:11434/v1",
            "http://LOCALHOST/api",
            "http://127.0.0.1:1234",
            "http://127.1.2.3:8080/x",
            "http://[::1]:11434/v1",
            "http://user:pw@localhost:11434",
            "http://ollama.localhost:11434",
            "localhost:11434",
        ] {
            assert!(is_this_computer(url), "{url}");
        }
        for url in [
            "https://api.openai.com/v1",
            "http://192.168.1.20:11434/v1",
            "http://localhost.example.com/v1",
            "http://[::2]:11434",
            "http://example.com/?next=http://localhost",
            "http://127.0.0.1.example.com",
            "",
        ] {
            assert!(!is_this_computer(url), "{url}");
        }
    }

    fn collect(s: &str) -> Vec<SseEvent> {
        let mut v = Vec::new();
        parse_sse(s.as_bytes(), |e| {
            v.push(e);
            Ok(true)
        })
        .unwrap();
        v
    }

    #[test]
    fn a_full_context_window_is_read_from_the_servers_words() {
        let ollama = "request (69944 tokens) exceeds the available context size (65536 tokens), try increasing it";
        assert_eq!(context_overflow(ollama), Some((65536, Some(69944))));
        // OpenAI's "requested" counts the answer's room too: only the part in the messages is the prompt.
        let openai = "This model's maximum context length is 8192 tokens. However, you requested 9000 tokens (8000 in the messages, 1000 in the completion).";
        assert_eq!(context_overflow(openai), Some((8192, Some(8000))));
        assert_eq!(context_overflow("maximum context length is 8192 tokens. However, you requested 9000 tokens."), Some((8192, None)));
        assert_eq!(context_overflow("maximum context length is 4096 tokens"), Some((4096, None)));
        for other in ["Invalid request: the message at position 64 must not be empty", "context size (abc tokens)", "", "available context size ("] {
            assert_eq!(context_overflow(other), None, "{other:?}");
        }
        let body = serde_json::json!({"error": {"message": ollama}}).to_string();
        let e = status_error("Ollama (local)", 400, &body);
        let details = e.details.unwrap();
        assert_eq!((details["context_window"].as_u64(), details["prompt_tokens"].as_u64()), (Some(65536), Some(69944)));
        assert!(e.remediation.unwrap().contains("OLLAMA_CONTEXT_LENGTH"));
        // A long message is read whole, though only its first 1000 characters are shown.
        let long = format!("{} {ollama}", "x".repeat(2000));
        let e = status_error("Ollama (local)", 400, &serde_json::json!({"error": {"message": long}}).to_string());
        assert!(!e.message.contains("65536"), "the shown message is shortened");
        assert_eq!(e.details.unwrap()["context_window"].as_u64(), Some(65536));
        // The shown part ends in "(655": the last ten characters, "36 tokens)", are cut.
        let tail = "request (69944 tokens) exceeds the available context size (65536 tokens)";
        let cut = format!("{}{tail}", "x".repeat(1000 + 10 - tail.len()));
        let e = status_error("Ollama (local)", 400, &serde_json::json!({"error": {"message": cut}}).to_string());
        assert_eq!(e.details.unwrap()["context_window"].as_u64(), Some(65536), "not the number cut short");
        let plain = status_error("Ollama (local)", 400, r#"{"error":{"message":"bad"}}"#);
        assert!(plain.details.unwrap()["context_window"].is_null());
        assert_eq!(plain.remediation.as_deref(), Some("The request was rejected; see the message."));
    }

    #[test]
    fn a_request_the_server_dropped_to_fit_is_a_context_overflow_not_a_server_fault() {
        // #1245: Ollama's own words when its truncation left a Qwen 3.8 model no user message.
        let e = status_error("Ollama (local)", 500, r#"{"error":{"message":"no user query found in messages"}}"#);
        assert_eq!(e.code, ErrorCode::BadSettings);
        assert!(e.message.contains("no user query found in messages"), "the server's words are kept");
        let remediation = e.remediation.clone().unwrap();
        assert!(remediation.contains("OLLAMA_CONTEXT_LENGTH") && !remediation.contains("Try again soon"), "{remediation}");
        let details = e.details.clone().unwrap();
        assert_eq!(details["context_overflow"], true);
        assert!(details["context_window"].is_null(), "the server didn't say its size");
        assert!(!crate::TurnFailure::from_api(&e).retryable(), "the same request would be refused again");
        // A window the server names still counts as an overflow, and a plain 500 is still worth retrying.
        let sized = status_error("Ollama (local)", 500, r#"{"error":{"message":"request (9000 tokens) exceeds the available context size (8192 tokens)"}}"#);
        assert!(!crate::TurnFailure::from_api(&sized).retryable());
        let busy = status_error("Ollama (local)", 500, r#"{"error":{"message":"model runner has unexpectedly stopped"}}"#);
        assert_eq!(busy.details.clone().unwrap()["context_overflow"], false);
        assert!(crate::TurnFailure::from_api(&busy).retryable());
    }

    #[test]
    fn sse_edge_cases() {
        let evs = collect(": comment\r\nevent: a\r\ndata: 1\r\ndata: 2\r\n\r\ndata:x\n\n\n\ndata: tail");
        assert_eq!(evs.len(), 3);
        assert_eq!(evs[0], SseEvent { event: Some("a".into()), data: "1\n2".into() });
        assert_eq!(evs[1].data, "x");
        assert_eq!(evs[2].data, "tail");
    }

    #[test]
    fn early_stop() {
        let mut n = 0;
        parse_sse("data: 1\n\ndata: 2\n\n".as_bytes(), |_| {
            n += 1;
            Ok(false)
        })
        .unwrap();
        assert_eq!(n, 1);
    }

    #[test]
    fn sse_event_data_is_bounded_across_lines() {
        let first = "é".repeat(2 * 1024 * 1024);
        let full = format!("data:{first}\ndata:{}\n", "x".repeat(4 * 1024 * 1024 - 1));
        for stream in [format!("data:{first}\ndata:{first}\n\n"), format!("data:{first}\ndata:{first}"), format!("{full}data:\n\n")] {
            let mut emitted = 0;
            let error = parse_sse(stream.as_bytes(), |_| {
                emitted += 1;
                Ok(true)
            })
            .unwrap_err();
            assert_eq!(error.code, ErrorCode::OverLimit);
            assert_eq!(emitted, 0, "an oversized event must not reach the provider parser");
            assert!(!error.message.contains('é'), "the error must not echo response data");
        }
    }

    #[test]
    fn sse_event_data_limit_preserves_boundaries_and_eof() {
        let first = "é".repeat(2 * 1024 * 1024);
        let full = format!("data:{first}\r\ndata:{}\r\n", "x".repeat(4 * 1024 * 1024 - 1));
        let stream = format!("{full}\r\ndata:\r\n\r\n{full}");
        let mut lengths = Vec::new();
        parse_sse(stream.as_bytes(), |event| {
            lengths.push(event.data.len());
            Ok(true)
        })
        .unwrap();
        assert_eq!(lengths, [8 * 1024 * 1024, 0, 8 * 1024 * 1024]);
    }

    #[test]
    fn provider_errors_include_the_nested_reason() {
        let reason = "The selected model does not accept this request parameter.";
        for raw in [
            serde_json::json!({"error": {"message": reason}}),
            serde_json::json!({"message": reason}),
            serde_json::json!({"detail": reason}),
            serde_json::json!({"error": {"message": " \t "}, "message": "\n", "detail": reason}),
            serde_json::json!({"error": reason}),
            serde_json::json!(serde_json::json!({"error": {"message": reason}}).to_string()),
            serde_json::json!(reason),
        ] {
            let body = serde_json::json!({"error": {
                "message": "Provider returned error",
                "metadata": {"provider_name": "Example provider", "raw": raw}
            }});
            let error = status_error("OpenRouter", 400, &body.to_string());
            assert_eq!(error.code, ErrorCode::BadInput);
            assert_eq!(error.details.as_ref().unwrap()["status"], 400);
            assert!(error.message.contains("Provider returned error"), "{error:?}");
            assert!(error.message.contains(reason), "{error:?}");
            assert!(error.message.contains("Example provider"), "{error:?}");
            assert_eq!(error.remediation.as_deref(), Some("The request was rejected; see the message."));
        }
    }

    #[test]
    fn provider_review_prefers_a_distinct_nested_reason() {
        let outer = "Provider returned error";
        let reason = "The selected model does not accept this request parameter.";
        for raw in [
            serde_json::json!({"message": outer, "detail": reason}),
            serde_json::json!({"error": {"message": outer}, "message": outer, "detail": reason}),
            serde_json::json!(serde_json::json!({"message": outer, "detail": reason}).to_string()),
        ] {
            let body = serde_json::json!({"error": {"message": outer, "metadata": {"provider_name": "Example provider", "raw": raw}}});
            let error = status_error("OpenRouter", 400, &body.to_string());
            assert!(error.message.contains(reason), "{error:?}");
            assert_eq!(error.message.matches(outer).count(), 1, "{error:?}");
            assert!(error.message.contains("Example provider"), "{error:?}");
        }
        let body = serde_json::json!({"error": {"message": outer, "metadata": {"provider_name": "Example provider", "raw": {"message": outer}}}});
        assert_eq!(status_error("OpenRouter", 400, &body.to_string()).message, format!("OpenRouter answered 400: Example provider: {outer}"));
    }

    #[test]
    fn provider_review_decodes_raw_strings_without_dumping_metadata() {
        let outer = "Provider returned error";
        let mut raw = serde_json::json!({"headers": {"authorization": "Bearer sk-test"}});
        for _ in 0..8 {
            let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": raw}}});
            let error = status_error("OpenRouter", 400, &body.to_string());
            assert_eq!(error.message, format!("OpenRouter answered 400: {outer}"));
            raw = serde_json::json!(raw.to_string());
        }
        let reason = "The model is temporarily unavailable.";
        let mut raw = serde_json::json!({"message": reason, "headers": {"authorization": "Bearer sk-test"}});
        for _ in 0..4 {
            let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": raw}}});
            let error = status_error("OpenRouter", 400, &body.to_string());
            assert!(error.message.contains(reason), "{error:?}");
            assert!(!error.message.contains("headers") && !error.message.contains("sk-test"), "{error:?}");
            raw = serde_json::json!(raw.to_string());
        }
        let raw = serde_json::to_string(reason).unwrap();
        let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": raw}}});
        assert!(status_error("OpenRouter", 400, &body.to_string()).message.contains(reason));
        let raw = serde_json::to_string(r#"{"headers":{"authorization":"Bearer sk-test""#).unwrap();
        let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": raw}}});
        assert_eq!(status_error("OpenRouter", 400, &body.to_string()).message, format!("OpenRouter answered 400: {outer}"));
    }

    #[test]
    fn provider_details_are_bounded_and_do_not_dump_metadata() {
        let outer = "Provider returned error";
        for raw in [
            serde_json::json!({"headers": {"authorization": "Bearer sk-test"}}),
            serde_json::json!(r#"{"headers":{"authorization":"Bearer sk-test"}}"#),
            serde_json::json!(r#"{"headers":{"authorization":"Bearer sk-test""#),
            Value::Null,
            serde_json::json!(" "),
        ] {
            let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": raw}}});
            let error = status_error("OpenRouter", 400, &body.to_string());
            assert_eq!(error.message, format!("OpenRouter answered 400: {outer}"));
        }
        let reason = "é".repeat(2000);
        let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": {"message": reason}}}});
        let error = status_error("OpenRouter", 400, &body.to_string());
        assert!(error.message.contains('é'));
        assert!(error.message.strip_prefix("OpenRouter answered 400: ").unwrap().chars().count() <= 1000);
        let body = serde_json::json!({"error": {"message": outer, "metadata": {"raw": {"message": outer}}}});
        assert_eq!(status_error("OpenRouter", 400, &body.to_string()).message.matches(outer).count(), 1);
        let body = serde_json::json!({"error": {"metadata": {"raw": {"headers": {"authorization": "Bearer sk-test"}}}}});
        assert_eq!(status_error("OpenRouter", 400, &body.to_string()).message, "OpenRouter answered 400: The service didn't provide an error message.");
    }

    #[test]
    fn status_errors_are_plain() {
        let e = status_error("Gemini", 400, r#"[{"error":{"code":400,"message":"Function call is missing a thought_signature"}}]"#);
        assert_eq!(e.message, "Gemini answered 400: Function call is missing a thought_signature");
        let e = status_error("Anthropic", 401, r#"{"error":{"message":"invalid x-api-key"}}"#);
        assert_eq!(e.code, ErrorCode::NoPermission);
        assert!(e.message.contains("invalid x-api-key"));
        assert_eq!(status_error("x", 429, "slow down").code, ErrorCode::OverLimit);
    }

    #[test]
    fn each_try_of_an_interrupted_read_is_counted_as_its_own_request() {
        let _alone = crate::tests::requests::one_at_a_time();
        let tag = crate::requests::Tag::default();
        let count = Count { backend: "Requests-interrupted", model: "", tag: &tag, stop: None };
        let mut tries = 0;
        let read = get_counted(Instant::now() + Duration::from_secs(5), Some(count), |_, _| {
            tries += 1;
            if tries == 1 {
                let cut = ureq::Error::Io(std::io::Error::from(std::io::ErrorKind::Interrupted));
                Err(net_error("Stand-in", "http://127.0.0.1:1/v1/models", cut))
            } else {
                Ok(serde_json::json!({}))
            }
        });
        assert!(read.is_ok(), "{read:?}");
        let made: Vec<bool> = crate::requests::live(Instant::now()).finished.iter().filter(|r| r.backend == "Requests-interrupted").map(|r| r.retry).collect();
        assert_eq!(made, [true, false], "newest first");
    }

    #[test]
    fn a_post_keeps_a_structured_retry_after_header() {
        use std::io::Write;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let mut reader = BufReader::new(&mut stream);
            let mut len = 0;
            loop {
                let mut line = String::new();
                assert!(reader.read_line(&mut line).unwrap() > 0);
                if line == "\r\n" {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("content-length")
                {
                    len = value.trim().parse::<usize>().unwrap();
                }
            }
            reader.read_exact(&mut vec![0; len]).unwrap();
            let body = r#"{"error":{"type":"rate_limit_error","message":"服务限流"}}"#;
            write!(stream, "HTTP/1.1 429 Too Many Requests\r\nRetry-After: 7\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
        });
        let result = post_json(&quick_agent(Duration::from_secs(5)), "Stand-in", &url, &[], &serde_json::json!({}), None);
        let error = match result {
            Err(error) => error,
            Ok(_) => panic!("a rate limit is not a response stream"),
        };
        assert_eq!(crate::TurnFailure::from_api(&error), crate::TurnFailure { kind: crate::FailureKind::RateLimited, retry_after_secs: Some(7) });
        server.join().unwrap();
    }

    #[test]
    fn http_agents_use_the_platform_trust_store() {
        for client in [agent(Duration::from_secs(5), Duration::from_secs(5), Duration::from_secs(5)), quick_agent(Duration::from_secs(5)), stream_agent(None)] {
            assert!(
                matches!(client.config().tls_config().root_certs(), ureq::tls::RootCerts::PlatformVerifier),
                "expected PlatformVerifier, got {:?}",
                client.config().tls_config().root_certs()
            );
        }
    }

    #[test]
    fn untrusted_self_signed_tls_server_is_rejected_while_trusted_ca_succeeds() {
        use std::io::Write;
        use std::sync::Arc;

        let key = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert = key.cert.der().clone();
        let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der());
        let server_cfg = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert.clone()], private.into())
                .unwrap(),
        );

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("https://localhost:{port}/v1/models");
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let Ok((socket, _)) = listener.accept() else { break };
                socket.set_nonblocking(false).unwrap();
                let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
                let _ = socket.set_write_timeout(Some(Duration::from_secs(3)));
                let mut tls = rustls::StreamOwned::new(rustls::ServerConnection::new(server_cfg.clone()).unwrap(), socket);
                let mut reader = BufReader::new(&mut tls);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    if line == "\r\n" {
                        break;
                    }
                    line.clear();
                }
                let body = r#"{"data":[{"id":"local-model"}]}"#;
                let _ = write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                tls.conn.send_close_notify();
                let _ = tls.flush();
            }
        });

        // Production agent must still strictly reject an untrusted self-signed certificate.
        let untrusted = quick_agent(Duration::from_secs(5));
        let err = get_json(&untrusted, "Local Gateway", &url, &[], Instant::now() + Duration::from_secs(5), None).unwrap_err();
        assert_eq!(err.code, ErrorCode::EngineMissing, "{err:?}");

        // A client configured with the self-signed root CA succeeds against the same server.
        let trusted_tls = ureq::tls::TlsConfig::builder()
            .root_certs(ureq::tls::RootCerts::new_with_certs(&[ureq::tls::Certificate::from_der(cert.as_ref()).to_owned()]))
            .build();
        let trusted =
            ureq::Agent::config_builder().http_status_as_error(false).tls_config(trusted_tls).timeout_connect(Some(Duration::from_secs(5))).build().new_agent();
        let ok = get_json(&trusted, "Local Gateway", &url, &[], Instant::now() + Duration::from_secs(5), None).unwrap();
        assert_eq!(ok["data"][0]["id"], "local-model");
        server.join().unwrap();
    }

    #[cfg(all(unix, not(target_os = "macos"), not(target_os = "android")))]
    #[test]
    fn platform_trust_store_accepts_ca_from_ssl_cert_file_on_linux() {
        use std::io::Write;
        use std::sync::Arc;

        if let Ok(url) = std::env::var("CRAFT_ANYTHING_TEST_TLS_URL") {
            let agent = quick_agent(Duration::from_secs(5));
            let ok = get_json(&agent, "Local Gateway", &url, &[], Instant::now() + Duration::from_secs(5), None).unwrap();
            assert_eq!(ok["data"][0]["id"], "local-model");
            return;
        }

        let key = rcgen::generate_simple_self_signed(vec!["localhost".into()]).unwrap();
        let cert_der = key.cert.der().clone();
        let cert_pem = key.cert.pem();
        let private = rustls::pki_types::PrivatePkcs8KeyDer::from(key.signing_key.serialize_der());
        let server_cfg = Arc::new(
            rustls::ServerConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_no_client_auth()
                .with_single_cert(vec![cert_der], private.into())
                .unwrap(),
        );

        let pem_file = tempfile::NamedTempFile::new().unwrap();
        std::fs::write(pem_file.path(), cert_pem.as_bytes()).unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("https://localhost:{port}/v1/models");
        let child_finished = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let child_finished_srv = Arc::clone(&child_finished);
        let server = std::thread::spawn(move || -> Result<(), String> {
            let deadline = Instant::now() + Duration::from_secs(10);
            let socket = loop {
                match listener.accept() {
                    Ok((socket, _)) => break socket,
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        if child_finished_srv.load(std::sync::atomic::Ordering::Acquire) || Instant::now() >= deadline {
                            return Err("child exited or timed out before connecting to test TLS server".into());
                        }
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(err) => return Err(format!("test TLS server accept failed: {err}")),
                }
            };
            socket.set_nonblocking(false).map_err(|err| format!("set_nonblocking failed: {err}"))?;
            let _ = socket.set_read_timeout(Some(Duration::from_secs(3)));
            let _ = socket.set_write_timeout(Some(Duration::from_secs(3)));
            let server_conn = rustls::ServerConnection::new(server_cfg).map_err(|err| format!("server TLS init failed: {err}"))?;
            let mut tls = rustls::StreamOwned::new(server_conn, socket);
            let mut reader = BufReader::new(&mut tls);
            let mut line = String::new();
            while reader.read_line(&mut line).unwrap_or(0) > 0 {
                if line == "\r\n" {
                    break;
                }
                line.clear();
            }
            let body = r#"{"data":[{"id":"local-model"}]}"#;
            let _ = write!(tls, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            tls.conn.send_close_notify();
            let _ = tls.flush();
            Ok(())
        });

        let exe = std::env::current_exe().unwrap();
        let mut cmd = std::process::Command::new(exe);
        cmd.args(["--exact", "http::tests::platform_trust_store_accepts_ca_from_ssl_cert_file_on_linux", "--nocapture"])
            .env("CRAFT_ANYTHING_TEST_TLS_URL", &url)
            .env("SSL_CERT_FILE", pem_file.path());
        for var in ["ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"] {
            cmd.env_remove(var);
        }
        let out = cmd.output().unwrap();
        child_finished.store(true, std::sync::atomic::Ordering::Release);
        let server_res = server.join().unwrap();
        assert!(out.status.success(), "child failed:\nstdout: {}\nstderr: {}", String::from_utf8_lossy(&out.stdout), String::from_utf8_lossy(&out.stderr));
        server_res.unwrap();
    }
}
