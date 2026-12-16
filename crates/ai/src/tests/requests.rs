//! AI work against a stand-in server, then what the live table and `project_ai_requests_show` say.

use super::*;
use crate::requests::{Call, Count, Live, Progress, Tag, live};
use craft_anything_engine::ai_requests::{AiRequest, RequestType};
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::{CallOptions, Caller, journal};
use craft_anything_testkit::http::read_request;
use std::net::TcpStream;

const PROMPT: &str = "zebra-prompt-9137";
const REPLY: &str = "walrus-reply-4482";
const KEY: &str = "sk-narwhal-key-7761";

/// Tests that read the process's request table run one at a time (docs/pitfalls.md).
pub(crate) fn one_at_a_time() -> craft_anything_platform::sync::MutexGuard<'static, ()> {
    static TABLE_TESTS: craft_anything_platform::sync::Mutex<()> = craft_anything_platform::sync::Mutex::new(());
    TABLE_TESTS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn hub_with_project() -> (AiHub, tempfile::TempDir, tempfile::TempDir) {
    let (h, config) = hub();
    let dir = tempfile::tempdir().unwrap();
    let project = Project::create(&dir.path().join("p.cany"), "Requests", Purpose::Education).unwrap();
    h.engine.session().open_project(project).unwrap();
    (h, config, dir)
}

fn reply(usage: bool) -> String {
    let mut chunks = vec![json!({"choices":[{"delta":{"content":REPLY}}]}), json!({"choices":[{"delta":{},"finish_reason":"stop"}]})];
    if usage {
        chunks.push(json!({"choices":[],"usage":{"prompt_tokens":120,"completion_tokens":8}}));
    }
    chat_sse(&chunks)
}

fn ask(h: &AiHub, backend: &str) {
    let mut chat = h.start(Some(backend), false).unwrap();
    run(&mut chat, PROMPT);
}

fn show(h: &AiHub, params: Value) -> Value {
    h.engine.call("project_ai_requests_show", params, CallOptions::new(Caller::Cli)).unwrap().to_json()["result"].clone()
}

fn replies(shown: &Value) -> Vec<Value> {
    shown["requests"].as_array().unwrap().iter().filter(|r| r["type"] == "model_reply").cloned().collect()
}

// The live table is shared by every test in the process, so each test names its own backend.
fn live_of(backend: &str) -> Vec<AiRequest> {
    live(Instant::now()).finished.into_iter().filter(|r| r.backend == backend).collect()
}

fn model_list() -> String {
    json!({"data":[{"id":"only-model"}]}).to_string()
}

fn journal_files(project: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(project.join("journal")).unwrap().map(|f| f.unwrap().path()).collect()
}

#[test]
fn a_model_reply_in_a_project_is_recorded_and_read_by_the_tool() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true))]);
    let (h, _config, dir) = hub_with_project();
    add(&h, "Requests-ok", BackendKind::OpenaiCompatible, &url, Some(KEY));
    ask(&h, "Requests-ok");

    let shown = show(&h, json!({}));
    assert_eq!(shown["by_type"]["model_reply"], 1, "{shown}");
    let record = &replies(&shown)[0];
    assert_eq!(record["backend"], "Requests-ok", "{record}");
    assert_eq!(record["type"], "model_reply");
    assert_eq!(record["result"], "success");
    assert_eq!(record["status"], 200);
    assert_eq!((&record["input_tokens"], &record["output_tokens"]), (&json!(120), &json!(8)));
    assert!(record["started"].as_str().is_some_and(|s| s.ends_with('Z')) && record["total_ms"].is_u64(), "{record}");
    assert!(shown["covers"].as_str().unwrap().contains("finished requests"), "{shown}");
    assert_eq!(shown["partial"], false);

    // The records alone: other journal entries keep the prompt, but a request record never does.
    let root = dir.path().join("p.cany");
    let records: String = journal_files(&root)
        .iter()
        .flat_map(|f| std::fs::read_to_string(f).unwrap().lines().map(str::to_string).collect::<Vec<_>>())
        .filter(|line| serde_json::from_str::<Value>(line).unwrap()["kind"] == "ai_request")
        .collect();
    assert!(!records.is_empty());
    for secret in [PROMPT, REPLY, KEY, url.as_str(), "127.0.0.1"] {
        assert!(!records.contains(secret), "{secret} in {records}");
    }
}

#[test]
fn a_late_builder_request_does_not_recreate_or_write_into_another_project() {
    use craft_anything_engine::ai_requests::RequestResult;
    use craft_anything_engine::workspace::{MANIFEST, TargetRef, Workspace};

    let _alone = one_at_a_time();
    for (backend, deleted, replaced, busy) in [
        ("Requests-current-build", false, false, false),
        ("Requests-deleted-build", true, false, false),
        ("Requests-replaced-build", true, true, false),
        ("Requests-busy-build", false, false, true),
    ] {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("build");
        let original = Workspace::create_at(&root, "Original", "Build a website", TargetRef::None, None).unwrap();
        let tag = Tag { project: Some(root.clone()), project_identity: Some(original.identity().unwrap().clone()), ..Tag::default() };
        let retry = tag.again();
        let request = Call::start(Some(Count { backend, model: "m", tag: &retry, stop: None }));
        if deleted {
            // A pending backend request must not hold a reservation that blocks deletion.
            original.clone().delete().unwrap();
            if replaced {
                Workspace::create_at(&root, "Replacement", "Keep this new project", TargetRef::None, None).unwrap();
            }
        }
        let manifest = (!deleted || replaced).then(|| std::fs::read(root.join(MANIFEST)).unwrap());
        let copying = busy.then(|| original.reserve_exclusive().unwrap());
        request.finish(&Ok::<(), ToolError>(()));
        if busy {
            assert!(!journal::journal_dir(&root).exists(), "the pending journal must respect the copy reservation");
        }
        drop(copying);
        assert!(live_of(backend).iter().any(|record| record.retry && record.result == RequestResult::Success), "the request is still visible in memory");
        if let Some(saved) = manifest {
            assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), saved);
        } else {
            assert!(!root.join(MANIFEST).exists(), "the deleted project must not regain its manifest");
        }
        if deleted {
            // delete deliberately retains its terminal inbox shell; it must gain no journal.
            assert!(!journal::journal_dir(&root).exists(), "a late request must not recreate a journal or write into the replacement");
        } else {
            let until = std::time::Instant::now() + std::time::Duration::from_secs(10);
            let recorded = loop {
                let recorded = craft_anything_engine::ai_requests::read(&root, &journal::days(&root), || Ok(())).unwrap();
                if !busy || !recorded.requests.is_empty() {
                    break recorded;
                }
                assert!(std::time::Instant::now() < until, "a completed request is retained until its original project is writable");
                std::thread::sleep(std::time::Duration::from_millis(5));
            };
            assert_eq!(recorded.requests.len(), 1, "a current build keeps its request record");
            assert_eq!(recorded.requests[0].backend, backend);
        }
    }
}

#[test]
fn a_failed_request_and_unreported_tokens_are_recorded_as_such() {
    let _alone = one_at_a_time();
    let refused = json!({"error":{"message":"walrus-error-text"}}).to_string();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(false)), (500, "application/json", refused)]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-bad", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-bad");
    ask(&h, "Requests-bad");

    let shown = show(&h, json!({"limit": 1}));
    assert_eq!(shown["by_type"]["model_reply"], 2, "the counts are of all records: {shown}");
    assert!(shown["request_count"].as_u64().unwrap() >= 2, "{shown}");
    assert_eq!(shown["requests"].as_array().unwrap().len(), 1, "the output is bounded");
    assert_eq!(shown["next_offset"], 1);
    let failed = &shown["requests"][0];
    assert_eq!((&failed["result"], &failed["status"]), (&json!("failed"), &json!(500)), "newest first: {failed}");
    assert!(!shown.to_string().contains("walrus-error-text"), "{shown}");
    let older = &replies(&show(&h, json!({})))[1];
    assert_eq!(older["result"], "success");
    assert!(older["input_tokens"].is_null() && older["output_tokens"].is_null(), "unknown, not zero: {older}");
}

#[test]
fn the_tool_says_when_there_are_no_records_or_some_cannot_be_read() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true))]);
    let (h, _config, dir) = hub_with_project();
    h.engine.session().settings.deep_mode = false;
    let empty = show(&h, json!({}));
    assert_eq!((&empty["request_count"], &empty["partial"]), (&json!(0), &json!(false)));
    assert!(empty["message"].as_str().unwrap().contains("No AI requests"), "{empty}");
    // A file where the journal folder belongs: its days can't be listed.
    let journal = dir.path().join("p.cany").join("journal");
    let _ = std::fs::remove_dir_all(&journal);
    std::fs::write(&journal, "not a folder").unwrap();
    let unlisted = show(&h, json!({}));
    assert_eq!(unlisted["partial"], true, "{unlisted}");
    assert!(unlisted["message"].as_str().unwrap().contains("can't be read"), "{unlisted}");
    std::fs::remove_file(&journal).unwrap();
    h.engine.session().settings.deep_mode = true;

    add(&h, "Requests-torn", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-torn");
    let file = journal_files(&dir.path().join("p.cany")).remove(0);
    let day = file.file_stem().unwrap().to_str().unwrap().to_string();
    let mut text = std::fs::read_to_string(&file).unwrap();
    text.push_str("{\"kind\":\"ai_request\",\"backend\":\n");
    std::fs::write(&file, text).unwrap();
    let shown = show(&h, json!({"day": day}));
    assert_eq!((&shown["by_type"]["model_reply"], &shown["partial"], &shown["unreadable_entries"]), (&json!(1), &json!(true), &json!(1)), "{shown}");
    let other = show(&h, json!({"day": "2001-01-01"}));
    assert_eq!(other["request_count"], 0);
    assert!(other["message"].as_str().unwrap().contains("for 2001-01-01"), "{other}");
    for bad in ["2001-1-1", "01-01-2001"] {
        let refused = h.engine.call("project_ai_requests_show", json!({"day": bad}), CallOptions::new(Caller::Cli));
        assert!(refused.is_err(), "{bad} isn't written as a day, so it is refused, not read as an empty one");
    }
}

#[test]
fn every_call_to_a_backend_is_counted_with_its_type() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "text/event-stream", reply(true)),
        (200, "application/json", model_list()),
        (200, "text/event-stream", reply(true)),
    ]);
    let (h, _config, _dir) = hub_with_project();
    // A budget of one token: with three messages, there is enough history to summarise.
    let config = BackendConfig {
        name: "Requests-types".into(),
        kind: BackendKind::OpenaiCompatible,
        model: "m".into(),
        base_url: Some(url),
        ssh_host: None,
        enabled: true,
    };
    h.add_backend_with(BackendEntry { config, options: BackendOptions { context_tokens: Some(1), ..Default::default() } }, None).unwrap();
    let mut chat = h.start(Some("Requests-types"), false).unwrap();
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);

    let shown = show(&h, json!({}));
    assert_eq!((&shown["by_type"]["model_reply"], &shown["by_type"]["summary"]), (&json!(3), &json!(1)), "{shown}");
    assert!(shown["by_type"]["context_size"].as_u64().unwrap() >= 1, "{shown}");

    h.list_models("Requests-types").unwrap();
    assert_eq!(live_of("Requests-types")[0].request_type, RequestType::ModelList);
    h.test_backend("Requests-types").unwrap();
    assert_eq!(live_of("Requests-types")[0].request_type, RequestType::ConnectionTest);
    assert_eq!(show(&h, json!({}))["request_count"], shown["request_count"]);
    let (reached, _config) = hub();
    add(&reached, "Requests-reach", BackendKind::OpenaiCompatible, &serve("200 OK", r#"{"data":[{"id":"only-model"}]}"#), None);
    assert!(reached.check_reachability()[0].1.is_ok());
    assert_eq!(live_of("Requests-reach")[0].request_type, RequestType::ConnectionTest);
}

#[test]
fn a_resend_within_a_turn_and_a_retried_turn_are_marked_as_retries() {
    let _alone = one_at_a_time();
    let no_tools = json!({"error":{"message":"this model does not support tools"}}).to_string();
    let busy = json!({"error":{"message":"busy"}}).to_string();
    let (url, _) = mock(vec![
        (400, "application/json", no_tools),
        (200, "text/event-stream", reply(true)),
        (500, "application/json", busy),
        (200, "text/event-stream", reply(true)),
    ]);
    let (h, _config) = hub();
    add(&h, "Requests-resend", BackendKind::OpenaiCompatible, &url, None);
    let mut chat = h.start(Some("Requests-resend"), false).unwrap();
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);
    chat.retry(PROMPT);
    let deadline = Instant::now() + Duration::from_secs(20);
    while chat.is_busy() && Instant::now() < deadline {
        chat.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    let made: Vec<(Option<u16>, bool)> =
        live_of("Requests-resend").iter().filter(|r| r.request_type == RequestType::ModelReply).map(|r| (r.status, r.retry)).collect();
    // Newest first: the retried turn, the one that failed, the resend without tools and the refusal.
    assert_eq!(made, [(Some(200), true), (Some(500), false), (Some(200), true), (Some(400), false)]);
}

#[test]
fn requests_outside_a_project_stay_in_memory_and_share_their_backends_count() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true)), (200, "text/event-stream", reply(true))]);
    let (h, _config) = hub();
    add(&h, "Requests-outside", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-outside");
    ask(&h, "Requests-outside");
    let made = live_of("Requests-outside");
    assert_eq!(made.iter().filter(|r| r.request_type == RequestType::ModelReply).count(), 2, "two chats, one table: {made:?}");
    let now = live(Instant::now());
    assert_eq!(now.rates.get("Requests-outside"), Some(&made.len()));

    let dir = tempfile::tempdir().unwrap();
    h.engine.session().open_project(Project::create(&dir.path().join("late.cany"), "Late", Purpose::Education).unwrap()).unwrap();
    assert_eq!(show(&h, json!({}))["request_count"], 0, "nothing was saved for them");
}

#[test]
fn looking_up_a_server_that_isnt_set_up_yet_is_not_counted() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "application/json", model_list())]);
    let (h, _config) = hub();
    h.add_server("Requests-added", &url, None, None).unwrap();
    assert_eq!(live_of("Requests-added"), []);
}

/// The model requests that arrive. A context size lookup is answered with 404.
fn model_requests(listener: TcpListener) -> impl Iterator<Item = TcpStream> {
    std::iter::from_fn(move || {
        loop {
            let (mut stream, _) = listener.accept().ok()?;
            let Some((first, _)) = read_request(&mut stream) else { continue };
            if !first.starts_with("GET ") {
                return Some(stream);
            }
            let _ = write!(stream, "HTTP/1.1 404 Not Found\r\ncontent-length: 0\r\nconnection: close\r\n\r\n");
        }
    })
}

/// A server whose reply waits to be told to start, and then to be told to go on.
fn stalls() -> (String, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (go, wait) = std::sync::mpsc::channel();
    let (arrived, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for mut stream in model_requests(listener) {
            let _ = arrived.send(());
            let _ = wait.recv_timeout(Duration::from_secs(20));
            let chunk = chat_sse(&[json!({"choices":[{"delta":{"content":REPLY}}]})]).replace("data: [DONE]\n\n", "");
            write!(stream, "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nconnection: close\r\n\r\n{chunk}").unwrap();
            stream.flush().unwrap();
            let _ = wait.recv_timeout(Duration::from_secs(20));
            let _ = write!(stream, "{chunk}");
        }
    });
    (url, go, asked)
}

fn finish(chat: &mut Box<dyn Conversation>) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while chat.is_busy() && Instant::now() < deadline {
        chat.poll();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!chat.is_busy(), "timed out");
}

fn ms(record: &Value, field: &str) -> u64 {
    record[field].as_u64().unwrap_or_else(|| panic!("no {field} in {record}"))
}

#[test]
fn first_data_comes_before_first_text_and_a_reply_with_only_tool_calls_has_none() {
    let _alone = one_at_a_time();
    let calls = chat_sse(&[
        json!({"choices":[{"delta":{"reasoning_content":"thinking"}}]}),
        json!({"choices":[{"delta":{"content":"\n\n"}}]}),
        json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"c1","function":{"name":"core_session_show","arguments":"{}"}}]}}]}),
        json!({"choices":[{"delta":{},"finish_reason":"tool_calls"}]}),
    ]);
    let (url, _) = mock(vec![(200, "text/event-stream", calls), (200, "text/event-stream", reply(true))]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-times", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-times");

    let made = replies(&show(&h, json!({})));
    let (answered, called) = (&made[0], &made[1]);
    assert!(called["first_text_ms"].is_null(), "no readable text, so no time for it: {called}");
    assert!(ms(called, "first_data_ms") <= ms(called, "total_ms"), "{called}");
    assert!(ms(answered, "first_data_ms") <= ms(answered, "first_text_ms") && ms(answered, "first_text_ms") <= ms(answered, "total_ms"), "{answered}");
    assert_eq!(ms(answered, "held_ms"), 0, "nothing held it");
}

#[test]
fn a_refusal_is_its_own_result_with_the_retry_time_the_service_sent() {
    let _alone = one_at_a_time();
    let refusal = || json!({"error":{"message":"slow down"}}).to_string();
    let (url, _) = mock(vec![(429, "application/json\r\nretry-after: 7", refusal()), (429, "application/json", refusal())]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-429", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-429");
    ask(&h, "Requests-429");

    let shown = show(&h, json!({}));
    let made = replies(&shown);
    assert_eq!((&made[0]["result"], &made[1]["result"]), (&json!("rate_limited"), &json!("rate_limited")), "{shown}");
    assert!(made[0]["retry_after_secs"].is_null(), "{shown}");
    assert_eq!(made[1]["retry_after_secs"], 7);
    assert!(made[1]["first_data_ms"].is_null(), "a refusal is no reply");
    assert_eq!(shown["rate_limited_count"], 2);
    let slowest: Vec<u64> = shown["slowest"].as_array().unwrap().iter().map(|r| ms(r, "total_ms")).collect();
    assert!(!slowest.is_empty() && slowest.windows(2).all(|w| w[0] >= w[1]), "{shown}");
}

#[test]
fn a_stopped_request_is_recorded_as_stopped() {
    let _alone = one_at_a_time();
    let (url, go, _) = stalls();
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-stop", BackendKind::OpenaiCompatible, &url, None);
    let mut chat = h.start(Some("Requests-stop"), false).unwrap();
    chat.send(PROMPT);
    go.send(()).unwrap();
    let deadline = Instant::now() + Duration::from_secs(20);
    while !chat.poll().iter().any(|e| matches!(e, AgentEvent::TextDelta { .. })) {
        assert!(Instant::now() < deadline, "no text arrived");
        std::thread::sleep(Duration::from_millis(5));
    }
    chat.stop();
    go.send(()).unwrap();
    finish(&mut chat);
    let made = replies(&show(&h, json!({})));
    assert_eq!(made[0]["result"], "stopped", "{made:?}");
    assert!(made[0]["first_text_ms"].is_u64(), "{made:?}");
}

/// A server that takes a model request and closes without a reply when told to.
fn silent() -> (String, std::sync::mpsc::Sender<()>, std::sync::mpsc::Receiver<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (close, wait) = std::sync::mpsc::channel();
    let (arrived, asked) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _unanswered in model_requests(listener) {
            let _ = arrived.send(());
            let _ = wait.recv_timeout(Duration::from_secs(20));
        }
    });
    (url, close, asked)
}

#[test]
fn a_stop_while_the_server_is_silent_ends_the_delay_and_records_a_stop() {
    let _alone = one_at_a_time();
    let (url, close, asked) = silent();
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-silent", BackendKind::OpenaiCompatible, &url, None);
    let mut chat = h.start(Some("Requests-silent"), false).unwrap();
    chat.send(PROMPT);
    asked.recv_timeout(Duration::from_secs(20)).unwrap();
    chat.stop();
    assert_eq!(progress("Requests-silent"), [], "a stopped request is no delay");
    close.send(()).unwrap();
    finish(&mut chat);
    let made = replies(&show(&h, json!({})));
    assert_eq!(made[0]["result"], "stopped", "{made:?}");
}

#[test]
fn a_cut_off_anthropic_reply_has_no_output_count() {
    let _alone = one_at_a_time();
    let events = |all: &[Value]| all.iter().map(|e| format!("data: {e}\n\n")).collect::<String>();
    let start = json!({"type":"message_start","message":{"model":"m","usage":{"input_tokens":100,"output_tokens":1}}});
    let text = [
        json!({"type":"content_block_start","index":0,"content_block":{"type":"text","text":""}}),
        json!({"type":"content_block_delta","index":0,"delta":{"type":"text_delta","text":REPLY}}),
    ];
    let end = [json!({"type":"message_delta","delta":{"stop_reason":"end_turn"},"usage":{"output_tokens":42}}), json!({"type":"message_stop"})];
    let cut = events(&[start.clone(), text[0].clone(), text[1].clone()]);
    let whole = events(&[start, text[0].clone(), text[1].clone(), end[0].clone(), end[1].clone()]);
    let (url, _) = mock(vec![(200, "text/event-stream", cut), (200, "text/event-stream", whole)]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-cut", BackendKind::Anthropic, &url, Some(KEY));
    ask(&h, "Requests-cut");
    ask(&h, "Requests-cut");

    let made = replies(&show(&h, json!({})));
    let (whole, cut) = (&made[0], &made[1]);
    assert_eq!((&cut["result"], &cut["input_tokens"]), (&json!("failed"), &json!(100)), "{cut}");
    assert!(cut["output_tokens"].is_null(), "the opening count isn't the reply's: {cut}");
    assert_eq!(whole["output_tokens"], 42, "{whole}");
}

#[test]
fn testing_an_unsaved_server_with_no_model_counts_every_call_of_the_test() {
    let _alone = one_at_a_time();
    let (url, seen) = mock(vec![(200, "application/json", model_list()), (200, "text/event-stream", reply(true))]);
    let (h, _config) = hub();
    let config = BackendConfig {
        name: "Requests-draft".into(),
        kind: BackendKind::OpenaiCompatible,
        model: String::new(),
        base_url: Some(format!("{url}/v1")),
        ssh_host: None,
        enabled: true,
    };
    h.test_config(&config, None).unwrap();
    assert_eq!(seen.lock().unwrap().len(), 2, "the list and the test turn");
    let made = live_of("Requests-draft");
    assert!(made.iter().all(|r| r.request_type == RequestType::ConnectionTest), "{made:?}");
    assert!(made.iter().filter(|r| r.status == Some(200)).count() == 2 && made.len() > 2, "the list, the loaded model probes and the turn: {made:?}");
}

#[test]
fn request_spacing_is_held_time() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true)), (200, "text/event-stream", reply(true))]);
    let (h, _config, _dir) = hub_with_project();
    let config = BackendConfig {
        name: "Requests-spaced".into(),
        kind: BackendKind::OpenaiCompatible,
        model: "m".into(),
        base_url: Some(url),
        ssh_host: None,
        enabled: true,
    };
    h.add_backend_with(BackendEntry { config, options: BackendOptions { requests_per_minute: Some(20), ..Default::default() } }, None).unwrap();
    let mut chat = h.start(Some("Requests-spaced"), false).unwrap();
    run(&mut chat, PROMPT);
    run(&mut chat, PROMPT);
    let made = replies(&show(&h, json!({})));
    assert_eq!(ms(&made[1], "held_ms"), 0, "the first goes at once: {made:?}");
    assert!(ms(&made[0], "held_ms") > 0, "{made:?}");
}

#[test]
fn a_finished_request_is_listed_while_its_journal_record_waits() {
    let _alone = one_at_a_time();
    let dir = tempfile::tempdir().unwrap();
    let folder = journal::journal_dir(dir.path());
    std::fs::create_dir_all(&folder).unwrap();
    let (_, day, _) = journal::now_utc();
    let other_writer = std::fs::File::create(folder.join(format!("{day}.jsonl"))).unwrap();
    other_writer.lock().unwrap();

    let tag = Tag { project: Some(dir.path().to_path_buf()), ..Tag::default() };
    let ended = std::thread::spawn(move || drop(Call::start(Some(Count { backend: "Requests-waiting", model: "m", tag: &tag, stop: None }))));
    until("listed while the journal write waits", || !live_of("Requests-waiting").is_empty());

    other_writer.unlock().unwrap();
    ended.join().unwrap();
}

#[test]
fn the_request_rate_covers_the_last_60_seconds() {
    let _alone = one_at_a_time();
    let (url, _) = mock(vec![(200, "text/event-stream", reply(true))]);
    let (h, _config, _dir) = hub_with_project();
    add(&h, "Requests-rate", BackendKind::OpenaiCompatible, &url, None);
    ask(&h, "Requests-rate");

    let rate = |later: u64| crate::requests::live(Instant::now() + Duration::from_secs(later)).rates["Requests-rate"];
    assert!(rate(0) > 0);
    assert!(rate(30) == rate(0), "still inside the window");
    assert_eq!(rate(61), 0);
}

/// The live data with only these backends' requests in progress: other tests have their own.
pub(crate) fn in_progress(backends: &[&str]) -> Live {
    let mut live = crate::requests::live(Instant::now());
    live.in_progress.retain(|r| backends.contains(&r.backend.as_str()));
    live
}

fn progress(backend: &str) -> Vec<Progress> {
    in_progress(&[backend]).in_progress.iter().map(|r| r.progress).collect()
}

fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(20);
    while !done() {
        assert!(Instant::now() < deadline, "timed out: {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn a_request_in_progress_goes_from_no_reply_to_receiving_to_gone() {
    let _alone = one_at_a_time();
    let (url, go, _) = stalls();
    let (h, _config) = hub();
    add(&h, "Requests-states", BackendKind::OpenaiCompatible, &url, None);
    let mut chat = h.start(Some("Requests-states"), false).unwrap();
    chat.send(PROMPT);
    until("no reply yet", || progress("Requests-states") == [Progress::NoReply]);
    go.send(()).unwrap();
    until("receiving", || progress("Requests-states") == [Progress::Receiving]);
    assert_eq!(in_progress(&["Requests-states"]).delay(Instant::now()), None, "a reply that started is no delay");
    go.send(()).unwrap();
    finish(&mut chat);
    assert_eq!(progress("Requests-states"), []);
}

#[test]
fn a_held_request_is_not_in_the_rate_and_the_oldest_delay_is_shown() {
    let _alone = one_at_a_time();
    let (url, go, asked) = stalls();
    let (answers, _) = mock(vec![(200, "text/event-stream", reply(true)), (200, "text/event-stream", reply(true))]);
    let (h, _config) = hub();
    add(&h, "Requests-oldest", BackendKind::OpenaiCompatible, &url, None);
    let config = BackendConfig {
        name: "Requests-held".into(),
        kind: BackendKind::OpenaiCompatible,
        model: "m".into(),
        base_url: Some(answers),
        ssh_host: None,
        enabled: true,
    };
    h.add_backend_with(BackendEntry { config, options: BackendOptions { requests_per_minute: Some(20), ..Default::default() } }, None).unwrap();
    let mut held = h.start(Some("Requests-held"), false).unwrap();
    run(&mut held, PROMPT);
    let mut oldest = h.start(Some("Requests-oldest"), false).unwrap();
    oldest.send(PROMPT);
    asked.recv_timeout(Duration::from_secs(20)).unwrap();
    until("no reply yet", || progress("Requests-oldest") == [Progress::NoReply]);
    held.send(PROMPT);
    until("held", || progress("Requests-held") == [Progress::Held]);
    let rate = || live(Instant::now()).rates["Requests-held"];
    let while_held = rate();
    let shown = in_progress(&["Requests-held", "Requests-oldest"]).delay(Instant::now()).unwrap();
    assert_eq!((shown.backend.as_str(), shown.progress), ("Requests-oldest", Progress::NoReply));
    finish(&mut held);
    assert!(rate() > while_held, "a held request counts only once it starts");
    oldest.stop();
    go.send(()).unwrap();
    go.send(()).unwrap();
    finish(&mut oldest);
    assert_eq!(progress("Requests-held"), []);
    assert_eq!(progress("Requests-oldest"), []);
}
