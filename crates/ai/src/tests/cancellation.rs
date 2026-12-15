//! Cancellation at the provider boundary, measured by requests reaching a local HTTP server.
//! Responses are original synthetic messages using the providers' documented streaming formats.

use crate::anthropic::Anthropic;
use crate::model::{ChatModel, Delta, Effort, Msg, Stop, ToolDef, TurnRequest, TurnResult};
use crate::openai::OpenAi;
use crate::rebuild::ledger;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::Mutex;
use craft_anything_testkit::http::read_request;
use serde_json::json;
use std::io::Write;
use std::net::TcpListener;
use std::sync::Arc;
use std::time::{Duration, Instant};

#[derive(Clone, Copy)]
enum CancelAt {
    BeforeTurn,
    DuringPacing,
    BeforeRetry,
    BeforeUnknownRetry,
    AfterUnknownThenRefused,
    DuringReply,
}

/// Run the actual provider while this thread counts its HTTP requests. Unlike a fixed-response
/// mock, the listener is also closed when cancellation correctly sends no request.
fn cancellation(anthropic: bool, when: CancelAt, accounted: bool) -> (usize, ToolError, Option<(f64, f64)>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let stop = Stop::default();
    if matches!(when, CancelAt::BeforeTurn) {
        stop.stop();
    }
    let worker_stop = stop.clone();
    let worker = std::thread::spawn(move || {
        let mut model: Box<dyn ChatModel> = if anthropic {
            Box::new(Anthropic::new(Some(&url), "fixture-key".into(), "fixture-model"))
        } else {
            Box::new(OpenAi::compatible("Fixture", &format!("{url}/v1"), None, "fixture-model"))
        };
        let messages = [Msg::user_text("Read the project")];
        let tools = [ToolDef { name: "read_project".into(), description: "Read the project".into(), schema: json!({"type":"object"}) }];
        let request =
            TurnRequest { system: "Test conversation", messages: &messages, tools: &tools, effort: Effort::High, max_tokens: 100, tag: Default::default() };
        if matches!(when, CancelAt::DuringPacing) {
            model = Box::new(crate::pace::Paced { inner: model, backend: format!("cancel-before-send-{url}"), gap: Duration::from_secs(60) });
            model.turn(&request, &mut |_| {}, &worker_stop).unwrap();
        }
        if accounted {
            return cancelled_conversation(model, worker_stop, when);
        }
        let error = model
            .turn(
                &request,
                &mut |delta| {
                    if matches!(when, CancelAt::DuringPacing) && matches!(delta, Delta::Status(_)) {
                        worker_stop.stop();
                    }
                },
                &worker_stop,
            )
            .unwrap_err();
        (error, None)
    });
    let mut requests = 0;
    let deadline = Instant::now() + Duration::from_secs(10);
    while !worker.is_finished() {
        assert!(Instant::now() < deadline, "provider did not finish the cancelled turn");
        let mut stream = match listener.accept() {
            Ok((stream, _)) => stream,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                std::thread::sleep(Duration::from_millis(1));
                continue;
            }
            Err(e) => panic!("accept: {e}"),
        };
        let (line, _) = read_request(&mut stream).unwrap();
        assert!(line.starts_with("POST "), "{line}");
        requests += 1;
        let refusal = match (when, requests) {
            (CancelAt::BeforeRetry, 1) | (CancelAt::AfterUnknownThenRefused, 2) => Some((400, "tools are unsupported")),
            (CancelAt::BeforeUnknownRetry | CancelAt::AfterUnknownThenRefused, 1) => {
                Some((504, "maximum context length is 8192 tokens. However, you requested 9000 tokens."))
            }
            _ => None,
        };
        let (status, body) = if let Some((status, message)) = refusal {
            if !matches!((when, requests), (CancelAt::AfterUnknownThenRefused, 1)) {
                stop.stop();
            }
            (status, json!({"error":{"message":message}}).to_string())
        } else if anthropic {
            (
                200,
                super::sse(&[
                    json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":"Finished"}}),
                    json!({"type":"message_delta","delta":{"stop_reason":"end_turn"}}),
                    json!({"type":"message_stop"}),
                ]),
            )
        } else {
            (200, super::chat_sse(&[json!({"choices":[{"delta":{"content":"Finished"},"finish_reason":"stop"}]})]))
        };
        if matches!(when, CancelAt::DuringReply) {
            stop.stop();
        }
        let _ =
            write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
    }
    let (error, budget) = worker.join().unwrap();
    assert_eq!(error.code, ErrorCode::Cancelled);
    (requests, error, budget)
}

struct CancelledModel {
    inner: Box<dyn ChatModel>,
    stop: Stop,
    when: CancelAt,
    error: Arc<Mutex<Option<ToolError>>>,
}

impl ChatModel for CancelledModel {
    fn turn(&mut self, req: &TurnRequest<'_>, on_delta: &mut dyn FnMut(Delta), _: &Stop) -> Result<TurnResult, ToolError> {
        let (when, stop) = (self.when, self.stop.clone());
        let result = self.inner.turn(
            req,
            &mut |delta| {
                if matches!(when, CancelAt::DuringPacing) && matches!(delta, Delta::Status(_)) {
                    stop.stop();
                }
                on_delta(delta);
            },
            &stop,
        );
        *self.error.lock().unwrap() = result.as_ref().err().cloned();
        result
    }

    fn model(&self) -> String {
        self.inner.model()
    }
}

fn cancelled_conversation(model: Box<dyn ChatModel>, stop: Stop, when: CancelAt) -> (ToolError, Option<(f64, f64)>) {
    use crate::agent::{ApiConversation, EngineHost, LoopConfig, ModelSlot};
    use crate::{AgentEvent, Conversation};
    use craft_anything_engine::workspace::{TargetRef, Workspace};

    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Cancelled request", "Build an app", TargetRef::None).unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(100.0)).unwrap();
    let gate = ledger::SpendGate::new(&ws.root);
    let before = ledger::left(&ws.root).unwrap();
    let error = Arc::new(Mutex::new(None));
    let price = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let prices = std::collections::BTreeMap::from([(model.model(), price)]);
    let cfg = LoopConfig { prices, spend_gate: Some(Arc::clone(&gate)), ..LoopConfig::default() };
    let slot = ModelSlot {
        name: "Paid fixture".into(),
        model: Box::new(CancelledModel { inner: model, stop, when, error: Arc::clone(&error) }),
        local: false,
        effort: None,
        max_turns: 1,
        context_tokens: 0,
        tools: Default::default(),
    };
    let engine = Arc::new(craft_anything_engine::Engine::new(craft_anything_engine::testing::session()));
    let mut api = ApiConversation::start(Arc::new(EngineHost(engine)), vec![slot], cfg).unwrap();
    api.send("Read the project");
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if api.poll().iter().any(|e| matches!(e, AgentEvent::TurnDone { .. })) {
            break;
        }
        assert!(Instant::now() < deadline, "cancelled conversation did not finish");
        std::thread::sleep(Duration::from_millis(1));
    }
    let error = error.lock().unwrap().take().expect("the real provider returned an error");
    let after = ledger::left(&ws.root).unwrap();
    assert!((ledger::reserved(&ws.root).unwrap() - (before - after)).abs() < 1e-9);
    (error, Some((before, after)))
}

#[test]
fn stopped_providers_send_no_request() {
    let requests = [false, true].map(|anthropic| {
        let (requests, error, _) = cancellation(anthropic, CancelAt::BeforeTurn, false);
        assert!(crate::http::never_answered(&error), "nothing was sent: {error:?}");
        requests
    });
    assert_eq!(requests, [0, 0], "OpenAI and Anthropic must both stop before sending");
}

#[test]
fn stopping_a_paced_provider_does_not_send_the_waiting_request() {
    let requests = [false, true].map(|anthropic| {
        let (requests, error, _) = cancellation(anthropic, CancelAt::DuringPacing, false);
        assert!(crate::http::never_answered(&error), "the waiting request was not sent: {error:?}");
        requests
    });
    assert_eq!(requests, [1, 1], "only the completed first turn reaches either provider");
}

#[test]
fn stopping_before_a_recoverable_refusal_prevents_the_retry() {
    let (requests, error, _) = cancellation(false, CancelAt::BeforeRetry, false);
    assert_eq!(requests, 1, "the refused request must not be retried after Stop");
    assert!(crate::http::never_answered(&error), "the first request was refused and its retry was not sent: {error:?}");
}

#[test]
fn known_unsent_cancellations_leave_the_spending_budget_available() {
    for (anthropic, when, sent) in [
        (false, CancelAt::BeforeTurn, 0),
        (true, CancelAt::BeforeTurn, 0),
        (false, CancelAt::DuringPacing, 1),
        (true, CancelAt::DuringPacing, 1),
        (false, CancelAt::BeforeRetry, 1),
    ] {
        let (requests, error, budget) = cancellation(anthropic, when, true);
        assert_eq!(requests, sent);
        let (before, after) = budget.unwrap();
        assert!((after - before).abs() < 1e-9, "cancelled without a bill, but the budget changed from {before} to {after}: {error:?}");
    }
}

#[test]
fn cancellations_after_a_possible_charge_keep_the_spending_hold() {
    for (anthropic, when, sent) in [
        (false, CancelAt::DuringReply, 1),
        (true, CancelAt::DuringReply, 1),
        (false, CancelAt::BeforeUnknownRetry, 1),
        (false, CancelAt::AfterUnknownThenRefused, 2),
    ] {
        let (requests, error, budget) = cancellation(anthropic, when, true);
        assert_eq!(requests, sent, "a retry after Stop must not be sent");
        assert!(!crate::http::never_answered(&error), "the earlier request could have been billed: {error:?}");
        let (before, after) = budget.unwrap();
        assert!(after < before, "an unknown cost must remain held while the gate is alive");
    }
}
