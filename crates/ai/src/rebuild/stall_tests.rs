use super::*;
use crate::agent::tests::{Scripted, turn};
use crate::agent::{ApiConversation, EngineHost, LoopConfig, ModelSlot};
use crate::model::{Block, ChatModel, Delta, Msg, Stop, StopReason, TurnRequest, TurnResult};

/// A kind whose one check always says the build isn't there yet (as a website with an empty
/// app/ does, #736). The builder is scripted to answer every turn without writing a file.
struct NeverBuilt;

struct NeverBuiltCheck;

impl Check for NeverBuiltCheck {
    fn id(&self) -> &'static str {
        "never-built"
    }
    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        Ok(CheckResult::new(self.id(), cx.round, false, "No built site found in app/ yet."))
    }
}

impl TargetKind for NeverBuilt {
    fn id(&self) -> &'static str {
        "never-built"
    }
    fn words(&self) -> KindWords {
        KindWords { button: "Build it", icon: "code", ready: "It's ready", change_hint: "Ask for a change" }
    }
    fn detect(&self, _cx: &DetectCx) -> Option<u32> {
        Some(1000)
    }
    fn default_stack(&self, _cx: &DetectCx) -> &'static str {
        "Scripted stack"
    }
    fn goal(&self) -> &'static str {
        "a scripted app"
    }
    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        vec![Box::new(NeverBuiltCheck)]
    }
}

/// Runs one build whose builder never writes a file, and returns the run's error and how many
/// builder turns the model was asked for.
fn run_idle_builder(create_app_dir: bool) -> (ToolError, Vec<Vec<Msg>>) {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Idle build", "Build an app", TargetRef::None).unwrap();
    if create_app_dir {
        std::fs::create_dir_all(ws.app_dir()).unwrap();
    }
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    let mut worker = check_worker(&ws, false);
    let seen = Arc::default();
    let turns = (0..20).map(|_| turn(vec![Block::Text { text: "Built it and ran npm run build.".into() }], StopReason::EndTurn)).collect();
    let model = Scripted { turns, seen: Arc::clone(&seen) };
    let slot =
        ModelSlot { name: "Scripted".into(), model: Box::new(model), local: true, effort: None, max_turns: 10, context_tokens: 0, tools: Default::default() };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], LoopConfig::default()).unwrap();
    let entry = crate::BackendEntry {
        config: crate::BackendConfig {
            name: "Scripted".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "scripted".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(NeverBuilt));
    let opts = RunOptions { message: Some("Build the app".into()), kinds, max_rounds: 6, ..RunOptions::default() };
    let error = worker.run(&mut ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts).unwrap_err();
    let requests = seen.lock().unwrap().clone();
    (error, requests)
}

#[test]
fn an_idle_builder_with_an_empty_app_stops_after_two_turns() {
    for create_app_dir in [true, false] {
        let (error, requests) = run_idle_builder(create_app_dir);
        assert!(error.message.contains("has no files yet"), "app dir {create_app_dir}: {error:?}");
        assert!(
            requests.len() <= 3,
            "app dir {create_app_dir}: the builder was asked {} times; it should stop after two turns that changed nothing",
            requests.len()
        );
    }
}

/// #736: with app/ empty, the stop says app/ has no files yet, and the builder is told to write
/// the project's files (not to fix a build) and to show the build's output.
#[test]
fn an_empty_app_is_said_to_have_no_project() {
    let (error, requests) = run_idle_builder(true);
    assert!(error.message.contains("has no files yet"), "{error:?}");
    assert!(error.remediation.as_deref().unwrap_or_default().contains("asks for the project's files"), "{error:?}");
    let second = requests.get(1).map(|m| m.iter().map(Msg::text).collect::<String>()).unwrap_or_default();
    assert!(second.contains("app/ has no files"), "the next prompt says so: {second}");
    assert!(second.contains("exact command you ran"), "and asks for the build's output: {second}");
    assert!(!second.contains("Fix this in app/"), "not a fix for a build that doesn't exist: {second}");
}

/// A builder that changes one file in app/ every turn, so the unchanged-turn limit never fires.
struct Busy {
    app: PathBuf,
    turn: usize,
    seen: Arc<Mutex<usize>>,
}

impl ChatModel for Busy {
    fn turn(&mut self, _request: &TurnRequest<'_>, _delta: &mut dyn FnMut(Delta), _stop: &Stop) -> Result<TurnResult, ToolError> {
        self.turn += 1;
        // Numbered across runs too (a shared count), so each turn writes a file the last didn't.
        let mut count = self.seen.lock().unwrap();
        *count += 1;
        std::fs::create_dir_all(&self.app).unwrap();
        std::fs::write(self.app.join(format!("attempt-{}.txt", *count)), "try").unwrap();
        turn(vec![Block::Text { text: "Changed the app.".into() }], StopReason::EndTurn)
    }
    fn model(&self) -> String {
        "busy".into()
    }
}

/// One run of the build (a request, or "Try again" when `message` is `None`), with a builder
/// that keeps changing files and a check that never passes.
fn run_busy_builder(ws: &mut Workspace, seen: &Arc<Mutex<usize>>, message: Option<&str>) -> ToolError {
    let mut worker = check_worker(ws, false);
    let model = Busy { app: ws.app_dir(), turn: 0, seen: Arc::clone(seen) };
    let slot =
        ModelSlot { name: "Busy".into(), model: Box::new(model), local: true, effort: None, max_turns: 10, context_tokens: 0, tools: Default::default() };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], LoopConfig::default()).unwrap();
    let entry = crate::BackendEntry {
        config: crate::BackendConfig {
            name: "Busy".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "busy".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(NeverBuilt));
    let opts = RunOptions { message: message.map(str::to_string), continuing: message.is_none(), kinds, max_rounds: 6, ..RunOptions::default() };
    worker.run(ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts).unwrap_err()
}

#[test]
fn try_again_does_not_restart_a_build_that_never_works() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Busy build", "Build an app", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    let seen = Arc::new(Mutex::new(0));
    let first = run_busy_builder(&mut ws, &seen, Some("Build the app"));
    assert!(first.message.contains("isn't working yet"), "{first:?}");
    // Try again, many times: each press must not buy another full set of rounds.
    for _ in 0..5 {
        run_busy_builder(&mut ws, &seen, None);
    }
    let total = ws.manifest.checks.len();
    assert!(total <= NOT_WORKING_CHECK_LIMIT as usize, "{total} checks over six runs; the build must stop at its limit");
    assert_eq!(ws.manifest.not_working_checks, NOT_WORKING_CHECK_LIMIT, "the count is kept in the project");

    // Once at the limit, Try again stops before paying for another builder turn.
    let turns = *seen.lock().unwrap();
    let stopped = run_busy_builder(&mut ws, &seen, None);
    assert!(stopped.message.contains("in a row"), "{stopped:?}");
    assert_eq!(*seen.lock().unwrap(), turns, "no builder turn is started at the limit");
    assert_eq!(ws.manifest.checks.len(), total, "and no check runs either");

    // A new request starts the count again: the build gets its checks back.
    let restarted = run_busy_builder(&mut ws, &seen, Some("Use a plain page instead"));
    assert!(restarted.message.contains("isn't working yet"), "{restarted:?}");
    assert!(ws.manifest.checks.len() > total, "a new request runs checks again");
    assert!(ws.manifest.not_working_checks <= NOT_WORKING_CHECK_LIMIT, "{}", ws.manifest.not_working_checks);
}

/// A minimal kind that runs the real [`super::super::check::build_check`] against a test-controlled
/// editor path without touching the host's installed engines.
struct BuildOnlyKind {
    editor: PathBuf,
    check_runs: Arc<std::sync::atomic::AtomicUsize>,
    pause: Option<craft_anything_engine::CancelToken>,
}

struct StandinBuildCheck {
    editor: PathBuf,
    check_runs: Arc<std::sync::atomic::AtomicUsize>,
    /// Cancelled once the build has been checked, as Pause pressed then does.
    pause: Option<craft_anything_engine::CancelToken>,
}

impl Check for StandinBuildCheck {
    fn id(&self) -> &'static str {
        CheckResult::BUILD
    }
    fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        self.check_runs.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        let (passed, note) = super::super::check::build_check(&cx.ws.app_dir(), cx.ws.app_place(), "Godot", None, Some(&self.editor), &cx.stop(), &[])?;
        if let Some(stop) = &self.pause {
            stop.cancel();
        }
        Ok(CheckResult::new(self.id(), cx.round, passed, note))
    }
}

impl TargetKind for BuildOnlyKind {
    fn id(&self) -> &'static str {
        "build-only"
    }
    fn words(&self) -> KindWords {
        KindWords { button: "Build it", icon: "code", ready: "It's ready", change_hint: "Ask for a change" }
    }
    fn detect(&self, _cx: &DetectCx) -> Option<u32> {
        Some(1000)
    }
    fn default_stack(&self, _cx: &DetectCx) -> &'static str {
        "Scripted stack"
    }
    fn goal(&self) -> &'static str {
        "a Godot project"
    }
    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        vec![Box::new(StandinBuildCheck { editor: self.editor.clone(), check_runs: Arc::clone(&self.check_runs), pause: self.pause.clone() })]
    }
}

/// Writes `project.godot` on its first turn, then makes no further edits to `app/`, recording each
/// prompt it receives.
struct WriteOnceBuilder {
    app: PathBuf,
    prompts: Arc<Mutex<Vec<String>>>,
}

impl ChatModel for WriteOnceBuilder {
    fn turn(&mut self, request: &TurnRequest<'_>, _delta: &mut dyn FnMut(Delta), _stop: &Stop) -> Result<TurnResult, ToolError> {
        let mut prompts = self.prompts.lock().unwrap();
        let text = request.messages.last().map(Msg::text).unwrap_or_default();
        prompts.push(text);
        if prompts.len() == 1 {
            std::fs::create_dir_all(&self.app).unwrap();
            std::fs::write(self.app.join("project.godot"), "[application]\nconfig/name=\"Demo\"\n").unwrap();
        }
        turn(vec![Block::Text { text: "Built the project.".into() }], StopReason::EndTurn)
    }
    fn model(&self) -> String {
        "write-once".into()
    }
}

/// Create a tiny cross-platform stand-in executable that optionally prints one line and exits with
/// `code`.
fn write_standin_tool(dir: &Path, stem: &str, line: &str, code: i32) -> PathBuf {
    #[cfg(windows)]
    {
        let path = dir.join(format!("{stem}.cmd"));
        let body = if line.is_empty() { format!("@echo off\r\nexit /b {code}\r\n") } else { format!("@echo off\r\necho {line}\r\nexit /b {code}\r\n") };
        std::fs::write(&path, body).unwrap();
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(stem);
        let body = if line.is_empty() { format!("#!/bin/sh\nexit {code}\n") } else { format!("#!/bin/sh\nprintf '%s\\n' '{line}'\nexit {code}\n") };
        std::fs::write(&path, body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o700)).unwrap();
        path
    }
}

/// Run [`BuildOnlyKind`] with a scripted [`WriteOnceBuilder`] and the given editor path.
fn run_build_only(
    ws: &mut Workspace,
    editor: PathBuf,
    prompts: &Arc<Mutex<Vec<String>>>,
    check_runs: &Arc<std::sync::atomic::AtomicUsize>,
    message: Option<&str>,
    kept: super::super::KeptHistory,
    max_rounds: u32,
) -> Result<String, ToolError> {
    run_build_only_pausing(ws, (editor, false), prompts, check_runs, message, kept, max_rounds)
}

/// As [`run_build_only`]; with `pause`, Pause is pressed as the check finishes.
fn run_build_only_pausing(
    ws: &mut Workspace,
    (editor, pause): (PathBuf, bool),
    prompts: &Arc<Mutex<Vec<String>>>,
    check_runs: &Arc<std::sync::atomic::AtomicUsize>,
    message: Option<&str>,
    kept: super::super::KeptHistory,
    max_rounds: u32,
) -> Result<String, ToolError> {
    let mut worker = check_worker(ws, false);
    let pause = pause.then(|| worker.stop.clone());
    let model = WriteOnceBuilder { app: ws.app_dir(), prompts: Arc::clone(prompts) };
    let slot =
        ModelSlot { name: "WriteOnce".into(), model: Box::new(model), local: true, effort: None, max_turns: 10, context_tokens: 0, tools: Default::default() };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], LoopConfig::default()).unwrap();
    let entry = crate::BackendEntry {
        config: crate::BackendConfig {
            name: "WriteOnce".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "write-once".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(BuildOnlyKind { editor, check_runs: Arc::clone(check_runs), pause }));
    let opts = RunOptions { message: message.map(str::to_string), continuing: message.is_none(), kinds, max_rounds, ..RunOptions::default() };
    worker.run(ws, entry, Some(api), None, kept, &opts)
}

/// #2178: a missing build tool stops verification without asking the builder to refine app/ or
/// tripping the unchanged-turns stop on Try again; once the tool is available, Try again finishes
/// checking without re-running the builder.
#[test]
fn missing_build_tool_stops_without_refining_or_blaming_unchanged_app_files() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Missing tool", "Build a Godot game", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let check_runs = Arc::new(AtomicUsize::new(0));
    let missing = dir.path().join("missing-godot-editor");

    let first = run_build_only(&mut ws, missing.clone(), &prompts, &check_runs, Some("Build the game"), super::super::KeptHistory::default(), 4).unwrap_err();
    assert_eq!(first.code, ErrorCode::EngineMissing, "{first:?}");
    assert!(first.message.contains("couldn't be checked") && first.message.contains("Couldn't run the build"), "{first:?}");
    assert!(!first.message.contains("changed no files"), "{first:?}");
    assert!(
        first.remediation.as_deref().is_some_and(|r| r.contains("Settings") && r.contains("Try again")),
        "keeps tool setup guidance alongside Try again: {first:?}"
    );
    assert_eq!(first.details.as_ref().and_then(|d| d.get("reason")).and_then(serde_json::Value::as_str), Some("path_missing"), "{first:?}");
    assert_eq!(prompts.lock().unwrap().len(), 1, "missing tool must not trigger a builder refinement turn");
    assert_eq!(check_runs.load(Ordering::SeqCst), 1, "missing tool is not retried immediately");
    assert!(ws.manifest.awaiting_check, "finished build stays awaiting check");
    assert_eq!(ws.manifest.not_working_checks, 0, "an unavailable tool does not count against the build");

    // Repeated Try again while the tool is still missing re-checks only and never trips the
    // unchanged-turns stall error.
    let kept = super::super::KeptHistory { in_mode: true, elsewhere: false };
    for attempt in 1..=2 {
        let retry = run_build_only(&mut ws, missing.clone(), &prompts, &check_runs, None, kept, 4).unwrap_err();
        assert_eq!(retry.code, ErrorCode::EngineMissing, "attempt {attempt}: {retry:?}");
        assert!(!retry.message.contains("changed no files"), "attempt {attempt}: {retry:?}");
        assert_eq!(prompts.lock().unwrap().len(), 1, "attempt {attempt}: Try again must not re-run the builder");
        assert_eq!(check_runs.load(Ordering::SeqCst), 1 + attempt, "attempt {attempt}: one check attempt per Try again");
        assert!(ws.manifest.awaiting_check, "attempt {attempt}: build still awaits check");
    }

    // Once the tool exists and succeeds, Try again checks the existing build and finishes Ready
    // with zero extra builder turns.
    let working = write_standin_tool(dir.path(), "working-godot", "", 0);
    let done = run_build_only(&mut ws, working, &prompts, &check_runs, None, kept, 4).unwrap();
    assert!(done.starts_with("Ready:"), "{done}");
    assert_eq!(prompts.lock().unwrap().len(), 1, "no extra builder turn when check succeeds on Try again");
    assert!(!ws.manifest.awaiting_check);
}

/// #2430: Pause pressed while the last check runs ends the run paused, not Ready, and carrying on
/// checks the build again.
#[test]
fn a_pause_during_the_last_check_doesnt_end_in_ready() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Paused check", "Build a Godot game", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let check_runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    // One that fails as well: a check the pause cut short isn't counted against the build.
    for code in [0, 1] {
        let editor = write_standin_tool(dir.path(), &format!("paused-godot-{code}"), "", code);
        let (message, kept) = match code {
            0 => (Some("Build the game"), super::super::KeptHistory::default()),
            _ => (None, super::super::KeptHistory { in_mode: true, elsewhere: false }),
        };
        let paused = run_build_only_pausing(&mut ws, (editor, true), &prompts, &check_runs, message, kept, 4).unwrap_err();
        assert_eq!(paused.code, ErrorCode::Cancelled, "{paused:?}");
        assert_ne!(ws.manifest.status, Status::Ready);
        assert!(ws.manifest.awaiting_check && ws.manifest.checks.is_empty(), "the paused round isn't kept");
        assert_eq!(ws.manifest.not_working_checks, 0);
    }
    let working = write_standin_tool(dir.path(), "resumed-godot", "", 0);
    let kept = super::super::KeptHistory { in_mode: true, elsewhere: false };
    let done = run_build_only(&mut ws, working, &prompts, &check_runs, None, kept, 4).unwrap();
    assert!(done.starts_with("Ready:"), "{done}");
    assert_eq!(prompts.lock().unwrap().len(), 1, "only the check runs again");
}

/// Companion to #2178: a genuine compile/build failure (the tool ran and failed) still enters a
/// refinement turn so the builder can fix `app/`.
#[test]
fn real_build_failure_still_refines_in_a_second_builder_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Broken build", "Build a Godot game", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let check_runs = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let failing = write_standin_tool(dir.path(), "failing-godot", "ERROR: syntax broken", 1);

    let err = run_build_only(&mut ws, failing, &prompts, &check_runs, Some("Build the game"), super::super::KeptHistory::default(), 1).unwrap_err();
    assert_eq!(err.code, ErrorCode::ProgramFailed, "{err:?}");
    let seen = prompts.lock().unwrap();
    assert_eq!(seen.len(), 2, "a real build failure must still trigger refinement: {seen:?}");
    assert!(seen[1].contains("ERROR: syntax broken"), "the refinement prompt carries the build error: {}", seen[1]);
}

/// Companion to #2178: an own-project build check also surfaces a missing tool as `EngineMissing`
/// while leaving a real non-zero build failure as a failed check result.
#[test]
fn own_project_build_check_separates_missing_tool_from_real_failure() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("project.godot"), "[application]\nconfig/name=\"Own\"\n").unwrap();
    let mut ws =
        Workspace::create_at(dir.path(), "Own game", "Fix a level", TargetRef::None, Some(craft_anything_engine::workspace::ExistingFiles::Edit)).unwrap();
    ws.manifest.stack = "Godot".into();
    ws.save().unwrap();

    let mut worker = check_worker(&ws, false);
    let missing = dir.path().join("missing-own-godot");
    worker.editor = Some(missing);
    let err = worker.run_checks(&ws, &GameKind, 1).unwrap_err();
    assert_eq!(err.code, ErrorCode::EngineMissing, "{err:?}");

    let failing = write_standin_tool(dir.path(), "failing-own-godot", "ERROR: own build failed", 1);
    worker.editor = Some(failing);
    let checks = worker.run_checks(&ws, &GameKind, 1).unwrap();
    assert_eq!(checks.len(), 1);
    assert!(!checks[0].passed && checks[0].note.contains("ERROR: own build failed"), "{checks:?}");
}

/// #2178: `checks_with_a_retry_now` still retries transient check errors (such as a dropped
/// browser WebSocket with no missing-tool reason), never retries cancellation, and
/// `unchecked_build_error` keeps tool remediation cleanly punctuated, uses generic retry advice
/// for blank tool remediation, and preserves other checks' recovery guidance.
#[test]
fn retry_policy_and_unchecked_build_remediation_cover_transient_and_cancelled_errors() {
    struct ScriptedCheck {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        outcomes: Mutex<std::collections::VecDeque<Result<CheckResult, ToolError>>>,
    }
    impl Check for ScriptedCheck {
        fn id(&self) -> &'static str {
            "scripted"
        }
        fn run(&self, _cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
            self.calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            self.outcomes.lock().unwrap().pop_front().unwrap()
        }
    }
    struct ScriptedKind {
        calls: Arc<std::sync::atomic::AtomicUsize>,
        outcomes: Mutex<std::collections::VecDeque<Result<CheckResult, ToolError>>>,
    }
    impl TargetKind for ScriptedKind {
        fn id(&self) -> &'static str {
            "scripted"
        }
        fn words(&self) -> KindWords {
            KindWords { button: "Open", icon: "box", ready: "Ready", change_hint: "Ask" }
        }
        fn detect(&self, _cx: &DetectCx) -> Option<u32> {
            None
        }
        fn default_stack(&self, _cx: &DetectCx) -> &'static str {
            "Scripted"
        }
        fn goal(&self) -> &'static str {
            "a scripted build"
        }
        fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
            let next = self.outcomes.lock().unwrap().pop_front().unwrap();
            vec![Box::new(ScriptedCheck { calls: Arc::clone(&self.calls), outcomes: Mutex::new(std::collections::VecDeque::from([next])) })]
        }
    }

    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "RetryCheck", "Build it", TargetRef::None).unwrap();
    let worker = check_worker(&ws, false);

    // Transient `EngineMissing` (e.g. dropped browser WebSocket, no missing-tool `reason`) gets
    // an immediate retry and succeeds on the second attempt.
    let calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let kind = ScriptedKind {
        calls: Arc::clone(&calls),
        outcomes: Mutex::new(std::collections::VecDeque::from([
            Err(ToolError::new(ErrorCode::EngineMissing, "the WebSocket is closed")),
            Ok(CheckResult::new("scripted", 1, true, "Fine.")),
        ])),
    };
    let checks = worker.checks_with_a_retry_now(&ws, &kind, 1).unwrap();
    assert_eq!(checks.len(), 1);
    assert!(checks[0].passed);
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2, "transient check error must retry once");

    // Cancellation stops immediately with no retry.
    let cancel_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let cancel_kind = ScriptedKind { calls: Arc::clone(&cancel_calls), outcomes: Mutex::new(std::collections::VecDeque::from([Err(ToolError::cancelled())])) };
    let err = worker.checks_with_a_retry_now(&ws, &cancel_kind, 1).unwrap_err();
    assert_eq!(err.code, ErrorCode::Cancelled);
    assert_eq!(cancel_calls.load(std::sync::atomic::Ordering::SeqCst), 1, "cancelled check must not retry");

    // `unchecked_build_error` punctuates unpunctuated tool remediation, supplies generic advice
    // for blank tool remediation, and preserves other remediation and `details`.
    let no_dot = ToolError::new(ErrorCode::NoPermission, "denied").with_remediation("Make it executable");
    let wrapped = unchecked_build_error(no_dot);
    assert_eq!(wrapped.remediation.as_deref(), Some("Make it executable. Press Try again to check it again. Nothing needs building again."));

    let blank = ToolError::new(ErrorCode::NoPermission, "denied").with_remediation("   ");
    assert_eq!(unchecked_build_error(blank).remediation.as_deref(), Some("Press Try again to check it again. Nothing needs building again."));

    let transient =
        ToolError::new(ErrorCode::EngineMissing, "WebSocket closed").with_remediation("Transient hint.").with_details(serde_json::json!({"reason": "dropped"}));
    let wrapped_transient = unchecked_build_error(transient);
    assert_eq!(wrapped_transient.remediation.as_deref(), Some("Transient hint."));
    assert_eq!(wrapped_transient.details.as_ref().and_then(|d| d["reason"].as_str()), Some("dropped"));
}

/// Drive the real retry wrapper through the existing check trait, without a browser or tool.
#[derive(Clone)]
struct RetryErrors {
    errors: Arc<Mutex<std::collections::VecDeque<ToolError>>>,
}

impl Check for RetryErrors {
    fn id(&self) -> &'static str {
        "retry-error"
    }

    fn run(&self, _cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
        Err(self.errors.lock().unwrap().pop_front().expect("a check must not run more often than the retry allows"))
    }
}

impl TargetKind for RetryErrors {
    fn id(&self) -> &'static str {
        "retry-error"
    }

    fn words(&self) -> KindWords {
        NeverBuilt.words()
    }

    fn detect(&self, cx: &DetectCx) -> Option<u32> {
        NeverBuilt.detect(cx)
    }

    fn default_stack(&self, cx: &DetectCx) -> &'static str {
        NeverBuilt.default_stack(cx)
    }

    fn goal(&self) -> &'static str {
        NeverBuilt.goal()
    }

    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        vec![Box::new(self.clone())]
    }
}

#[test]
fn the_check_retry_uses_generic_guidance_only_when_none_was_supplied() {
    for remediation in [None, Some("Restore the recorded inputs."), Some("")] {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Retry check", "Build an app", TargetRef::None).unwrap();
        let first = ToolError::invalid("The first check failed.").with_remediation("The first attempt's guidance.");
        let mut second = ToolError::invalid("The second check failed.").with_details(serde_json::json!({"attempt": "second"}));
        second.remediation = remediation.map(str::to_owned);
        let kind = RetryErrors { errors: Arc::new(Mutex::new([first, second.clone()].into())) };

        let error = check_worker(&ws, false).checks_with_a_retry_now(&ws, &kind, 1).unwrap_err();

        assert!(error.message.contains(&second.message), "the returned error must describe the failed retry: {error:?}");
        assert_eq!(error.code, second.code);
        if remediation.is_some() {
            assert_eq!(error.remediation, second.remediation, "keep the supplied guidance, including an explicit empty value");
        } else {
            assert!(error.remediation.as_deref().is_some_and(|fix| fix.contains("Try again")), "a check without guidance needs a next step: {error:?}");
        }
        assert_eq!(error.details, second.details);
        assert!(kind.errors.lock().unwrap().is_empty(), "exactly two checks must have run");
    }
}

#[test]
fn the_check_retry_returns_cancellation_unchanged_on_either_attempt() {
    for fail_first in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "Cancelled check", "Build an app", TargetRef::None).unwrap();
        let cancelled = ToolError::cancelled().with_remediation("Resume when the inputs are ready.").with_details(serde_json::json!({"check": "cancelled"}));
        let mut errors = std::collections::VecDeque::new();
        if fail_first {
            errors.push_back(ToolError::invalid("The first check failed."));
        }
        errors.push_back(cancelled.clone());
        errors.push_back(ToolError::invalid("This check must not run after cancellation."));
        let kind = RetryErrors { errors: Arc::new(Mutex::new(errors)) };

        let error = check_worker(&ws, false).checks_with_a_retry_now(&ws, &kind, 1).unwrap_err();

        assert_eq!(error, cancelled);
        assert_eq!(kind.errors.lock().unwrap().len(), 1, "cancellation must stop any remaining retry");
    }
}

/// What the person answers to a spending card: allow (true) or not, after doing whatever else
/// they do with the project folder while it waits.
type CardAnswer = Box<dyn FnOnce(&Path) -> bool + Send>;

/// A project whose builds billed to an API key have gone past its spending limit: $1.50 billed
/// against a $1 limit.
fn over_its_limit(dir: &Path) -> Workspace {
    let mut ws = Workspace::create(dir, "Paid build", "Build an app", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(1.0)).unwrap();
    ProjectUsage::update(&ws.root, |u| u.add_turn(1000, 1000, Some(1.5), false)).unwrap();
    ws
}

fn saved_limit(ws: &Workspace) -> Option<f64> {
    Workspace::open(&ws.root).unwrap().manifest.build_budget()
}

/// Runs one build on a stand-in builder billed to an API key (its turns `priced` or with a model
/// no price is known for) and returns the run's error and how many turns the builder was sent.
/// With Auto mode off, the cards are answered in turn by `cards`, and any after them are refused.
fn run_paid_build(ws: &mut Workspace, auto_mode: bool, priced: bool, cards: Vec<CardAnswer>) -> (ToolError, usize) {
    let mut worker = check_worker(ws, false);
    worker.engine.session().settings.auto_mode = auto_mode;
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let person = {
        let (inbox, root, done) = (Inbox::new(ws.inbox_dir()), ws.root.clone(), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut cards = cards.into_iter();
            // Bounded: a run that never asks ends the thread within seconds.
            for _ in 0..400 {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(r) = inbox.pending().first() {
                    let allow = cards.next().is_some_and(|answer| answer(&root));
                    inbox.answer(&r.id, &Answer { allow: Some(allow), ..Default::default() }).unwrap();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        })
    };
    let seen = Arc::default();
    let turns = (0..4)
        .map(|_| {
            turn(vec![Block::Text { text: "Built it.".into() }], StopReason::EndTurn).map(|mut t| {
                if !priced {
                    t.model = "a-model-with-no-known-price".into();
                }
                t
            })
        })
        .collect();
    let slot = ModelSlot {
        name: "Paid".into(),
        model: Box::new(Scripted { turns, seen: Arc::clone(&seen) }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], LoopConfig::default()).unwrap();
    let entry = crate::BackendEntry {
        config: crate::BackendConfig {
            name: "Paid".into(),
            kind: BackendKind::Openai,
            model: "scripted".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(NeverBuilt));
    let opts = RunOptions { message: Some("Build the app".into()), kinds, max_rounds: 6, ..RunOptions::default() };
    let error = worker.run(ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts).unwrap_err();
    done.store(true, Ordering::SeqCst);
    person.join().unwrap();
    let sent = seen.lock().unwrap().len();
    (error, sent)
}

/// #399: a build billed to an API key whose project has reached its spending limit stops before
/// the next builder turn is paid for, and says why; Auto mode asks nobody.
#[test]
fn a_build_at_its_spending_limit_stops_before_the_next_turn_and_says_why() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    let (error, sent) = run_paid_build(&mut ws, true, true, Vec::new());
    assert!(error.message.contains("spending limit"), "{error:?}");
    assert!(
        error.remediation.as_deref().unwrap_or_default().contains(craft_anything_engine::tools::project_tools::BUILD_BUDGET_TOOL.replace('_', "-").as_str()),
        "{error:?}"
    );
    assert_eq!(sent, 0, "no builder turn was sent");
}

/// #399: with Auto mode off, the person allows going past the limit: it is raised, and the
/// builder gets its turn.
#[test]
fn allowing_the_spending_card_raises_the_limit_and_the_build_goes_on() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    let before = saved_limit(&ws);
    let (error, sent) = run_paid_build(&mut ws, false, true, vec![Box::new(|_| true)]);
    assert!(saved_limit(&ws) > before, "the limit was raised");
    assert!(sent > 0, "the builder was sent a turn: {error:?}");
}

/// Refusing the card stops the build before the turn; the limit stays as it was.
#[test]
fn refusing_the_spending_card_stops_the_build() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    let before = saved_limit(&ws);
    let (error, sent) = run_paid_build(&mut ws, false, true, vec![Box::new(|_| false)]);
    assert!(error.message.contains("spending limit"), "{error:?}");
    assert_eq!((sent, saved_limit(&ws)), (0, before), "nothing sent, the limit unchanged");
}

/// A limit the person lowered while the card waited isn't overwritten by the raise they allowed:
/// the build is checked again against theirs and asked about again (refused here).
#[test]
fn a_limit_lowered_while_the_card_waits_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    let before = saved_limit(&ws);
    let lower: CardAnswer = Box::new(|root| {
        Workspace::open(root).unwrap().set_person(|m| m.build_budget_usd = Some(0.5)).unwrap();
        true
    });
    let (error, sent) = run_paid_build(&mut ws, false, true, vec![lower]);
    assert!(saved_limit(&ws) < before, "the lowered limit is kept: {:?}", saved_limit(&ws));
    assert_eq!(sent, 0, "{error:?}");
    assert!(error.message.contains("spending limit"), "{error:?}");
}

/// With a limit set, a key-billed turn that reports no price stops the build before the next
/// one: its cost never counts as money left.
#[test]
fn an_unpriced_turn_on_a_key_stops_the_next_one() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    ws.set_person(|m| m.build_budget_usd = Some(100.0)).unwrap();
    let (error, sent) = run_paid_build(&mut ws, true, false, Vec::new());
    assert_eq!(sent, 1, "one turn went: {error:?}");
    assert!(error.message.contains("no price or no usage"), "{error:?}");
}

/// Spending that went on while the card waited (a question asked meanwhile) is counted against
/// the raised limit before the turn: still over it, the build asks again (refused here).
#[test]
fn spending_while_the_card_waits_is_checked_against_the_raise() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = over_its_limit(dir.path());
    let spend_more: CardAnswer = Box::new(|root| {
        ProjectUsage::update(root, |u| u.add_turn(0, 0, Some(1_000.0), false)).unwrap();
        true
    });
    let (error, sent) = run_paid_build(&mut ws, false, true, vec![spend_more]);
    assert_eq!(sent, 0, "{error:?}");
    assert!(error.message.contains("spending limit"), "{error:?}");
}

/// A project that still owes `owed` about its build limits, with no spending limit.
fn owing(dir: &Path, owed: craft_anything_engine::workspace::LimitsToTell) -> Workspace {
    let mut ws = Workspace::create(dir, "Limits", "Build an app", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    ws.set_person(|m| m.limits_to_tell = Some(owed)).unwrap();
    ws
}

/// What a build on a stand-in builder showed: each card, with how many builder turns had been
/// sent when it came, the turns sent in all, the feed's status lines and the run's end.
struct LimitsRun {
    cards: Vec<(Request, usize)>,
    sent: usize,
    lines: Vec<String>,
    end: Result<String, ToolError>,
}

/// What the person answers to a limits card, after doing whatever else they do with the project
/// folder while it waits.
type LimitsAnswer = Box<dyn FnOnce(&Path) -> Answer + Send>;

/// Runs one build on `worker` with a builder billed to an API key (`key_billed`) or on a server of
/// the person's own. A person answers the cards in turn with `answers`, and any after them with an
/// empty answer (an approval is refused).
fn run_limits_build(mut worker: Worker, ws: &mut Workspace, key_billed: bool, answers: Vec<LimitsAnswer>) -> LimitsRun {
    let (tx, rx) = std::sync::mpsc::channel();
    worker.tx = tx;
    let seen: Arc<Mutex<Vec<Vec<Msg>>>> = Arc::default();
    let done = Arc::new(AtomicBool::new(false));
    let person = {
        let (inbox, root, done, seen) = (Inbox::new(ws.inbox_dir()), ws.root.clone(), Arc::clone(&done), Arc::clone(&seen));
        std::thread::spawn(move || {
            let mut answers = answers.into_iter();
            let mut cards = Vec::new();
            for _ in 0..400 {
                if done.load(Ordering::SeqCst) {
                    break;
                }
                if let Some(r) = inbox.pending().into_iter().next() {
                    let sent = seen.lock().unwrap_or_else(PoisonError::into_inner).len();
                    let answer = match r.kind {
                        craft_anything_engine::inbox::RequestKind::Approval => Answer { allow: Some(false), ..Default::default() },
                        craft_anything_engine::inbox::RequestKind::Question => answers.next().map(|a| a(&root)).unwrap_or_default(),
                    };
                    inbox.answer(&r.id, &answer).unwrap();
                    cards.push((r, sent));
                }
                std::thread::sleep(Duration::from_millis(25));
            }
            cards
        })
    };
    let turns = (0..4).map(|_| turn(vec![Block::Text { text: "Built it.".into() }], StopReason::EndTurn)).collect();
    let slot = ModelSlot {
        name: "Builder".into(),
        model: Box::new(Scripted { turns, seen: Arc::clone(&seen) }),
        local: !key_billed,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], LoopConfig::default()).unwrap();
    let kind = if key_billed { BackendKind::Openai } else { BackendKind::OpenaiCompatible };
    let entry = crate::BackendEntry {
        config: crate::BackendConfig { name: "Builder".into(), kind, model: "scripted".into(), base_url: None, ssh_host: None, enabled: true },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(NeverBuilt));
    let opts = RunOptions { message: Some("Build the app".into()), kinds, max_rounds: 6, ..RunOptions::default() };
    let end = worker.run(ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts);
    done.store(true, Ordering::SeqCst);
    let cards = person.join().unwrap();
    let lines = rx.try_iter().filter_map(|e| if let RunEvent::Agent(AgentEvent::Status { text }) = e { Some(text) } else { None }).collect();
    let sent = seen.lock().unwrap_or_else(PoisonError::into_inner).len();
    LimitsRun { cards, sent, lines, end }
}

fn choice(c: &str) -> LimitsAnswer {
    let c = c.to_string();
    Box::new(move |_| Answer { choice: Some(c), ..Default::default() })
}

fn typed(t: &str) -> LimitsAnswer {
    let t = t.to_string();
    Box::new(move |_| Answer { text: Some(t), ..Default::default() })
}

fn owes(ws: &Workspace) -> Option<craft_anything_engine::workspace::LimitsToTell> {
    Workspace::open(&ws.root).unwrap().manifest.limits_to_tell
}

fn saved_budget(ws: &Workspace) -> Option<f64> {
    Workspace::open(&ws.root).unwrap().manifest.build_budget()
}

/// A worker whose session has Auto mode off, so cards are shown.
fn asking(ws: &Workspace) -> Worker {
    let worker = check_worker(ws, false);
    worker.engine.session().settings.auto_mode = false;
    worker
}

/// R5.3: a new project's first build shows the limits it will use before any builder turn and
/// waits. After Change the next card lists no values (they would be out of date) and only Start
/// lets it build; the feed then names the limits as saved at that moment.
#[test]
fn a_new_projects_first_build_names_its_limits_and_starts_only_on_start() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::New);
    ws.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
    let change: LimitsAnswer = Box::new(|root| {
        // The person changes the limit on the project's page after pressing Change.
        Workspace::open(root).unwrap().set_person(|m| m.build_budget_usd = Some(5.0)).unwrap();
        Answer { choice: Some(limits::CHANGE.into()), ..Default::default() }
    });
    let run = run_limits_build(asking(&ws), &mut ws, true, vec![change, choice(limits::START)]);
    assert_eq!(run.cards.len(), 2, "Change asks again: {:?}", run.cards);
    assert!(run.cards.iter().all(|(r, sent)| *sent == 0 && r.choices.iter().any(|c| c == limits::START)), "{:?}", run.cards);
    let (after, _) = &run.cards[1];
    assert!(after.choices == [limits::START] && !after.detail.contains('$'), "no values that may be out of date: {after:?}");
    assert!(run.lines.iter().any(|l| l == limits::CHANGE_LINE), "{:?}", run.lines);
    assert!(run.lines.iter().any(|l| l.starts_with("Starting with") && l.contains("$5.00")), "what starts is shown: {:?}", run.lines);
    assert!(run.sent > 0, "Start lets it build: {:?}", run.end);
    assert_eq!(owes(&ws), None);
}

/// A card nobody starts the build from stops it before any builder turn is paid for, and the
/// project still owes it, so the next build asks again.
#[test]
fn a_build_never_started_from_its_limits_card_stops_before_any_turn() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::New);
    let run = run_limits_build(asking(&ws), &mut ws, true, Vec::new());
    let error = run.end.unwrap_err();
    assert!(error.message.contains("didn't start"), "{error:?}");
    assert_eq!(run.sent, 0);
    assert_eq!(owes(&ws), Some(craft_anything_engine::workspace::LimitsToTell::New));
}

/// "Use these for every new project" stops the card for the next new project, which names its
/// limits in the feed instead; the Settings choice brings the card back.
#[test]
fn using_the_limits_for_every_new_project_skips_the_card_until_settings_brings_it_back() {
    use craft_anything_engine::workspace::LimitsToTell::New;
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(&dir.path().join("a"), New);
    let a = asking(&ws);
    let engine = a.engine.clone();
    let run = run_limits_build(a, &mut ws, true, vec![choice(limits::START_EVERY)]);
    assert_eq!(run.cards.len(), 1);
    let config = engine.session().config_dir().join("config.toml");
    assert!(!craft_anything_engine::Settings::load_from(&config).build.limits_before_first_build, "the choice is saved");

    let mut next = owing(&dir.path().join("b"), New);
    let mut b = asking(&next);
    b.engine = engine.clone();
    let run = run_limits_build(b, &mut next, true, Vec::new());
    assert!(run.cards.is_empty(), "{:?}", run.cards);
    assert!(run.lines.iter().any(|l| l.contains("spending limit") && l.contains("command time limit")), "{:?}", run.lines);
    assert!(run.sent > 0 && owes(&next).is_none());

    engine.session().settings.build.limits_before_first_build = true;
    let mut again = owing(&dir.path().join("c"), New);
    let mut c = asking(&again);
    c.engine = engine;
    let run = run_limits_build(c, &mut again, true, vec![choice(limits::START)]);
    assert_eq!(run.cards.len(), 1, "the setting brings the card back");
}

/// Under Auto mode nobody is asked: the feed names the limits and the build goes on.
#[test]
fn auto_mode_names_the_limits_in_the_feed_instead_of_asking() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::New);
    let worker = check_worker(&ws, false);
    worker.engine.session().settings.auto_mode = true;
    let run = run_limits_build(worker, &mut ws, true, Vec::new());
    assert!(run.cards.is_empty(), "{:?}", run.cards);
    assert!(run.lines.iter().any(|l| l.contains("spending limit") && l.contains("command time limit")), "{:?}", run.lines);
    assert!(run.sent > 0 && owes(&ws).is_none());
}

/// A project from before the limits changed is told once, before its next builder turn, and a
/// builder billed to an API key is offered a spending limit: the Settings amount, another one
/// (asked again while what is typed isn't one), or none, as it had.
#[test]
fn an_older_project_is_told_once_and_offered_a_spending_limit() {
    use craft_anything_engine::workspace::LimitsToTell::Changed;
    let offered = craft_anything_engine::Settings::default().build.spending_limit().unwrap();
    let cases: [(Vec<LimitsAnswer>, Option<f64>); 3] = [
        (vec![choice(&spending::usd(offered))], Some(offered)),
        (vec![choice(limits::ANOTHER_AMOUNT), typed("10001"), typed("25")], Some(25.0)),
        (vec![choice(limits::NO_LIMIT)], None),
    ];
    for (answers, want) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = owing(dir.path(), Changed);
        let run = run_limits_build(asking(&ws), &mut ws, true, answers);
        assert!(run.cards.first().is_some_and(|(r, sent)| *sent == 0 && r.choices.iter().any(|c| c == limits::NO_LIMIT)), "{:?}", run.cards);
        assert_eq!(saved_budget(&ws), want);
        assert!(run.sent > 0 && owes(&ws).is_none(), "{:?}", run.end);
        let again = run_limits_build(asking(&ws), &mut ws, true, Vec::new());
        assert!(again.cards.is_empty(), "told once: {:?}", again.cards);
    }
}

/// Only "No limit" leaves a project without one: another amount that is never a valid one asks
/// again, saying why, and then stops the build before any turn with the card still owed.
#[test]
fn another_amount_that_is_never_valid_stops_the_build_without_leaving_no_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::Changed);
    let run = run_limits_build(asking(&ws), &mut ws, true, vec![choice(limits::ANOTHER_AMOUNT), typed("10001"), typed("12,50")]);
    assert!(run.cards.last().is_some_and(|(r, _)| r.detail.contains("\"10001\" isn't an amount")), "{:?}", run.cards);
    assert!(run.end.as_ref().is_err_and(|e| e.message.contains("didn't start")), "{:?}", run.end);
    assert_eq!((run.sent, saved_budget(&ws), owes(&ws)), (0, None, Some(craft_anything_engine::workspace::LimitsToTell::Changed)));
}

/// A project file that can't be read when the answer is saved stops the build with nothing
/// written: the run's copy may be older than a limit the person set while the card waited.
#[test]
fn an_unreadable_project_file_when_the_offer_is_taken_stops_the_build_and_writes_nothing() {
    use craft_anything_engine::workspace::MANIFEST;
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::Changed);
    let saved = std::fs::read(ws.root.join(MANIFEST)).unwrap();
    let offer = spending::usd(craft_anything_engine::Settings::default().build.spending_limit().unwrap());
    let root = ws.root.clone();
    let consumed = Arc::new(AtomicBool::new(false));
    let saved_consumed = Arc::clone(&consumed);
    super::super::BEFORE_OFFERED_SPENDING.with(|callback| {
        assert!(callback.borrow().is_none());
        *callback.borrow_mut() = Some(Box::new(move || {
            // This hook runs in the real worker after try_wait consumed the answer and
            // before try_set_person reads the manifest. No other thread races its save.
            saved_consumed.store(true, Ordering::SeqCst);
            std::fs::write(root.join(MANIFEST), b"{ not json").unwrap();
        }));
    });
    let run = run_limits_build(asking(&ws), &mut ws, true, vec![choice(&offer)]);
    assert!(consumed.load(Ordering::SeqCst), "the real worker must consume the offered answer before attempting its save");
    assert_eq!(run.cards.len(), 1, "the offered limit was answered and consumed");
    assert!(run.end.is_err() && run.sent == 0, "{:?}", run.end);
    assert!(run.end.as_ref().is_err_and(|error| error.code == ErrorCode::BadInput && error.message.contains("isn't valid JSON")), "{:?}", run.end);
    assert_eq!(std::fs::read(ws.root.join(MANIFEST)).unwrap(), b"{ not json", "nothing written over it");
    std::fs::write(ws.root.join(MANIFEST), saved).unwrap();
    assert_eq!((saved_budget(&ws), owes(&ws)), (None, Some(craft_anything_engine::workspace::LimitsToTell::Changed)));
}

/// A builder that isn't billed to an API key is told only about the command time limit: no
/// spending limit is offered for builds it doesn't count.
#[test]
fn an_older_project_on_a_builder_not_billed_to_a_key_isnt_offered_a_spending_limit() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = owing(dir.path(), craft_anything_engine::workspace::LimitsToTell::Changed);
    let run = run_limits_build(asking(&ws), &mut ws, false, vec![choice(limits::GOT_IT)]);
    let (card, sent) = run.cards.first().unwrap();
    assert_eq!((card.choices.as_slice(), *sent), (&[limits::GOT_IT.to_string()][..], 0));
    assert!(!card.detail.contains("spending") && card.detail.contains("command"), "{}", card.detail);
    assert!(run.sent > 0 && owes(&ws).is_none());
    assert_eq!(saved_budget(&ws), None);
}

/// Runs one build on a stand-in builder billed to an API key, held request by request by the
/// spending ledger (R5.3). Its first answer asks for a tool and reports `first_input` input tokens
/// (at $1 a million, a dollar a million), so the next request in the same turn sees that spent;
/// later answers end their turn. Returns the run's error and how many requests were sent.
fn run_held_build(ws: &mut Workspace, auto_mode: bool, first_input: u64, cards: Vec<CardAnswer>) -> (ToolError, usize) {
    let mut worker = check_worker(ws, false);
    worker.engine.session().settings.auto_mode = auto_mode;
    let gate = ledger::SpendGate::new(&ws.root);
    worker.gate = Some(Arc::clone(&gate));
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let person = {
        let (inbox, root, done) = (Inbox::new(ws.inbox_dir()), ws.root.clone(), Arc::clone(&done));
        std::thread::spawn(move || {
            let mut cards = cards.into_iter();
            for _ in 0..400 {
                if done.load(Ordering::SeqCst) {
                    return;
                }
                if let Some(r) = inbox.pending().first() {
                    let allow = cards.next().is_some_and(|answer| answer(&root));
                    inbox.answer(&r.id, &Answer { allow: Some(allow), ..Default::default() }).unwrap();
                }
                std::thread::sleep(Duration::from_millis(25));
            }
        })
    };
    let seen = Arc::default();
    let mut first = turn(vec![Block::ToolUse { id: "t1".into(), name: "list_toolsets".into(), input: serde_json::json!({}) }], StopReason::ToolUse).unwrap();
    first.usage.input_tokens = first_input;
    let turns = std::iter::once(Ok(first)).chain((0..6).map(|_| turn(vec![Block::Text { text: "Built it.".into() }], StopReason::EndTurn))).collect();
    let slot = ModelSlot {
        name: "Paid".into(),
        model: Box::new(Scripted { turns, seen: Arc::clone(&seen) }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let dollar = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let prices = std::collections::BTreeMap::from([("scripted".to_string(), dollar), ("claude-opus-5-5".to_string(), dollar)]);
    let cfg = LoopConfig { prices, spend_gate: Some(gate), ..LoopConfig::default() };
    let api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], cfg).unwrap();
    let entry = crate::BackendEntry {
        config: crate::BackendConfig {
            name: "Paid".into(),
            kind: BackendKind::Openai,
            model: "scripted".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        },
        options: Default::default(),
    };
    let mut kinds = KindRegistry::built_in();
    kinds.register(Arc::new(NeverBuilt));
    let opts = RunOptions { message: Some("Build the app".into()), kinds, max_rounds: 1, ..RunOptions::default() };
    let error = worker.run(ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts).unwrap_err();
    done.store(true, Ordering::SeqCst);
    person.join().unwrap();
    let sent = seen.lock().unwrap().len();
    (error, sent)
}

/// A project with a $1 limit and `billed` billed to keys already.
fn held_project(dir: &Path, billed: f64) -> Workspace {
    let mut ws = Workspace::create(dir, "Held build", "Build an app", TargetRef::None).unwrap();
    ws.manifest.stack = "Scripted stack".into();
    ws.save().unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(1.0)).unwrap();
    if billed > 0.0 {
        ProjectUsage::update(&ws.root, |u| u.add_turn(10, 10, Some(billed), false)).unwrap();
    }
    ws
}

/// R5.3: under the limit before the turn, but a request whose worst case (its input and every
/// answer token it may write) could pass it isn't sent; under Auto mode the build stops and says so.
#[test]
fn a_request_that_could_pass_the_limit_is_not_sent() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.99);
    let (error, sent) = run_held_build(&mut ws, true, 10, Vec::new());
    assert_eq!(sent, 0, "{error:?}");
    assert!(error.message.contains("spending limit") && error.message.contains("could"), "{error:?}");
    assert!(!ws.root.join(ledger::LEDGER_FILE).exists() || ledger::reserved(&ws.root) == Some(0.0), "nothing left reserved");
}

/// R5.3: one long turn is held mid-way. Its first request went out and cost most of the limit; the
/// next one in the same turn isn't sent until the person allows it, which raises the limit.
#[test]
fn a_turn_is_held_mid_way_and_carries_on_when_allowed() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.0);
    let (error, sent) = run_held_build(&mut ws, true, 950_000, Vec::new());
    assert_eq!(sent, 1, "the second request of the turn was held back: {error:?}");
    assert!(error.message.contains("spending limit"), "{error:?}");

    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.0);
    let before = saved_limit(&ws);
    let (error, sent) = run_held_build(&mut ws, false, 950_000, vec![Box::new(|_| true)]);
    assert!(sent > 1, "the turn carried on after the card: {error:?}");
    assert!(saved_limit(&ws) > before, "the limit was raised");
}

/// No limit, or a builder that isn't billed to a key (no gate), holds nothing back.
#[test]
fn without_a_limit_nothing_is_held_back() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.99);
    ws.set_person(|m| m.build_budget_usd = None).unwrap();
    let (error, sent) = run_held_build(&mut ws, true, 950_000, Vec::new());
    assert!(sent > 1, "{error:?}");
    assert!(!error.message.contains("spending limit"), "{error:?}");
}

/// R5.3: requests the service turned away (an HTTP error status in place of an answer) or never
/// got were billed nothing, so a turn tried again after several of them has as much left as before;
/// one whose answer was cut off may have been billed, and keeps its worst case.
#[test]
fn refused_requests_do_not_shrink_what_is_left() {
    let dir = tempfile::tempdir().unwrap();
    let ws = held_project(dir.path(), 0.0);
    let worker = check_worker(&ws, false);
    let gate = ledger::SpendGate::new(&ws.root);
    let unsent = ToolError::new(ErrorCode::EngineMissing, "Couldn't reach Paid").with_details(serde_json::json!({ crate::http::UNSENT_KEY: true }));
    let turns = [
        crate::http::status_error("Paid", 429, "{}"),
        crate::http::status_error("Paid", 503, "{}"),
        unsent,
        ToolError::new(ErrorCode::ProgramFailed, "The answer was cut off."),
    ]
    .into_iter()
    .map(Err)
    .collect();
    let slot = ModelSlot {
        name: "Paid".into(),
        model: Box::new(Scripted { turns, seen: Arc::default() }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let dollar = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let cfg = LoopConfig {
        prices: std::collections::BTreeMap::from([("scripted".to_string(), dollar)]),
        spend_gate: Some(Arc::clone(&gate)),
        ..LoopConfig::default()
    };
    let mut api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], cfg).unwrap();
    let turn_once = |api: &mut ApiConversation, first: bool| {
        if first {
            api.send("Build the app");
        } else {
            api.retry("");
        }
        for _ in 0..400 {
            if api.poll().iter().any(|e| matches!(e, AgentEvent::TurnDone { .. })) {
                return;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        panic!("the turn didn't end");
    };
    let before = ledger::left(&ws.root).unwrap();
    for first in [true, false, false] {
        turn_once(&mut api, first);
    }
    assert!((ledger::left(&ws.root).unwrap() - before).abs() < 1e-9, "three refused or unsent requests left as much as before");
    turn_once(&mut api, false);
    assert!(ledger::left(&ws.root).unwrap() < before, "an answer cut off keeps its worst case");
}

/// Answer the spending cards posted in `ws`'s inbox with `allow`, until `done`.
fn answer_cards(ws: &Workspace, allow: bool, done: Arc<std::sync::atomic::AtomicBool>) -> std::thread::JoinHandle<usize> {
    let inbox = Inbox::new(ws.inbox_dir());
    std::thread::spawn(move || {
        let mut answered = 0;
        for _ in 0..400 {
            if done.load(Ordering::SeqCst) {
                break;
            }
            if let Some(r) = inbox.pending().first() {
                inbox.answer(&r.id, &Answer { allow: Some(allow), ..Default::default() }).unwrap();
                answered += 1;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        answered
    })
}

/// R5.3: a coding agent on a key with less than a cent of the limit left isn't started, capped or
/// not. Under Auto mode the build stops and says why; asked and allowed, the limit is raised and
/// the agent's cap is the room the raise left.
#[test]
fn an_agent_with_less_than_a_cent_left_asks_before_it_starts() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.995);
    let mut worker = check_worker(&ws, false);
    let cap = Arc::new(AtomicU64::new(crate::cli_agents::NO_SPENDING_CAP));
    worker.spend = spending::SpendWatch { key_billed: true, agent_on_key: true, cap: Some(Arc::clone(&cap)), ..Default::default() };
    worker.engine.session().settings.auto_mode = true;
    let stopped = worker.refresh_agent_cap(&mut ws).unwrap_err();
    assert_eq!(stopped.code, ErrorCode::OverLimit);
    assert!(stopped.message.contains("less than a cent"), "{}", stopped.message);
    worker.engine.session().settings.auto_mode = false;
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let person = answer_cards(&ws, true, Arc::clone(&done));
    worker.refresh_agent_cap(&mut ws).unwrap();
    done.store(true, Ordering::SeqCst);
    assert_eq!(person.join().unwrap(), 1, "asked once");
    assert!(saved_budget(&ws).unwrap() > 1.0, "raised");
    let cents = cap.load(Ordering::SeqCst);
    assert!(cents > 100 && cents != crate::cli_agents::NO_SPENDING_CAP, "the cap is the raise's room: {cents}");
    // Not allowed: stopped before the turn, nothing raised.
    let other = tempfile::tempdir().unwrap();
    let mut ws = held_project(other.path(), 0.995);
    let mut worker = check_worker(&ws, false);
    worker.engine.session().settings.auto_mode = false;
    worker.spend = spending::SpendWatch { key_billed: true, agent_on_key: true, ..Default::default() };
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let person = answer_cards(&ws, false, Arc::clone(&done));
    assert!(worker.refresh_agent_cap(&mut ws).is_err(), "an agent with no cap of its own is held too");
    done.store(true, Ordering::SeqCst);
    person.join().unwrap();
    assert_eq!(saved_budget(&ws), Some(1.0));
}

/// R5.3: an extractor billed to a key whose request the limit holds back stops taking the files
/// out, and says so; the build goes on. Its gate is its own when the builder isn't on a key.
#[test]
fn an_extractor_held_at_the_limit_stops_and_says_so() {
    let dir = tempfile::tempdir().unwrap();
    let game = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Held game", "Rebuild it", TargetRef::Local { path: game.path().to_path_buf() }).unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(1.0)).unwrap();
    ProjectUsage::update(&ws.root, |u| u.add_turn(10, 10, Some(0.99), false)).unwrap();
    let mut worker = check_worker(&ws, true);
    let gate = ledger::SpendGate::new(&ws.root);
    let seen = Arc::default();
    let slot = ModelSlot {
        name: "Extractor".into(),
        model: Box::new(Scripted {
            turns: vec![turn(vec![Block::Text { text: "Took them out.".into() }], StopReason::EndTurn)].into(),
            seen: Arc::clone(&seen),
        }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let dollar = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let cfg = LoopConfig {
        prices: std::collections::BTreeMap::from([("scripted".to_string(), dollar)]),
        spend_gate: Some(Arc::clone(&gate)),
        ..LoopConfig::default()
    };
    let ex = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], cfg).unwrap();
    assert!(worker.gate.is_none(), "the builder isn't on a key");
    worker.extract(&mut ws, &kinds::GameKind, "Extractor", ex, Some(gate)).unwrap();
    assert!(ws.manifest.note.contains("stopped taking the files out"), "{}", ws.manifest.note);
    assert!(seen.lock().unwrap().is_empty(), "the held request wasn't sent");
}

/// R5.3: allowed to carry on at a limit that can't be raised further, a coding agent that ended its
/// turn at its cap goes on without one: one card, not a second for the same stop.
#[test]
fn carrying_on_at_the_highest_limit_takes_one_card() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.0);
    let most = spending::MAX_LIMIT;
    ws.set_person(|m| m.build_budget_usd = Some(most)).unwrap();
    ProjectUsage::update(&ws.root, |u| u.add_turn(1, 1, Some(most - 0.005), false)).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.engine.session().settings.auto_mode = false;
    let cap = Arc::new(AtomicU64::new(0));
    worker.spend = spending::SpendWatch { key_billed: true, agent_on_key: true, cap: Some(Arc::clone(&cap)), ..Default::default() };
    let spend = spending::Spend::AgentCap { limit: most, billed: most - 0.005, cap: 0.0 };
    assert!(matches!(spend.raise(), Some((_, None))), "no raise is left");
    let done = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let person = answer_cards(&ws, true, Arc::clone(&done));
    worker.carry_on_after_hold(&mut ws, &spend).unwrap();
    done.store(true, Ordering::SeqCst);
    assert_eq!(person.join().unwrap(), 1, "asked once");
    assert_eq!(cap.load(Ordering::SeqCst), crate::cli_agents::NO_SPENDING_CAP, "it goes on without a cap");
}

/// R5.3: a coding agent on a key whose failed try reported no cost isn't tried again unasked (Auto
/// mode stops the build); one whose failed try reported its cost, nothing included, is.
#[test]
fn a_failed_try_of_unknown_cost_is_not_tried_again_unasked() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.0);
    let mut worker = check_worker(&ws, false);
    worker.engine.session().settings.auto_mode = true;
    worker.spend = spending::SpendWatch { key_billed: true, agent_on_key: true, ..Default::default() };
    worker.spend.turn_reported(&AgentEvent::TurnDone {
        backend: "Agent".into(),
        input_tokens: 0,
        output_tokens: 0,
        tokens_unknown: true,
        cost_usd: Some(0.0),
        cost_is_estimate: false,
    });
    worker.check_unknown_try(&mut ws).unwrap();
    worker.spend.turn_reported(&AgentEvent::TurnDone {
        backend: "Agent".into(),
        input_tokens: 0,
        output_tokens: 0,
        tokens_unknown: true,
        cost_usd: None,
        cost_is_estimate: false,
    });
    let stopped = worker.check_unknown_try(&mut ws).unwrap_err();
    assert!(stopped.message.contains("no price or no usage"), "{}", stopped.message);
}

/// R5.3: a request the limit held back was never sent, so the turn's empty report isn't spending
/// whose cost is unknown (which would ask again at the next turn).
#[test]
fn a_withheld_request_is_not_unknown_spending() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = held_project(dir.path(), 0.99);
    let mut worker = check_worker(&ws, false);
    let gate = ledger::SpendGate::new(&ws.root);
    worker.gate = Some(Arc::clone(&gate));
    worker.spend.key_billed = true;
    let slot = ModelSlot {
        name: "Paid".into(),
        model: Box::new(Scripted { turns: vec![turn(vec![Block::Text { text: "Built it.".into() }], StopReason::EndTurn)].into(), seen: Arc::default() }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let dollar = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let cfg = LoopConfig {
        prices: std::collections::BTreeMap::from([("scripted".to_string(), dollar)]),
        spend_gate: Some(Arc::clone(&gate)),
        ..LoopConfig::default()
    };
    let mut api = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], cfg).unwrap();
    worker.converse(&mut ws, &mut api, "Build the app").unwrap();
    assert!(gate.take_refused().is_some(), "the request was held back");
    assert!(!worker.spend.last_turn_unaccounted, "nothing was sent, so nothing is unknown");
}

/// R5.3: an extractor with a gate of its own (the builder holds the limit through another) has its
/// saved costs replace its own reservations, so they aren't counted twice for the rest of the run.
#[test]
fn an_extractors_saved_costs_replace_its_own_reservations() {
    let dir = tempfile::tempdir().unwrap();
    let game = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Paid game", "Rebuild it", TargetRef::Local { path: game.path().to_path_buf() }).unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
    let mut worker = check_worker(&ws, true);
    worker.usage = Some(UsageClock::new(ws.identity().unwrap().clone()));
    worker.gate = Some(ledger::SpendGate::new(&ws.root));
    let own = ledger::SpendGate::new(&ws.root);
    let mut answer = turn(vec![Block::Text { text: "Took them out.".into() }], StopReason::EndTurn).unwrap();
    answer.usage.input_tokens = 100_000;
    let slot = ModelSlot {
        name: "Extractor".into(),
        model: Box::new(Scripted { turns: vec![Ok(answer)].into(), seen: Arc::default() }),
        local: false,
        effort: None,
        max_turns: 10,
        context_tokens: 0,
        tools: Default::default(),
    };
    let dollar = crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) };
    let cfg = LoopConfig {
        prices: std::collections::BTreeMap::from([("scripted".to_string(), dollar)]),
        spend_gate: Some(Arc::clone(&own)),
        ..LoopConfig::default()
    };
    let ex = ApiConversation::start(Arc::new(EngineHost(worker.engine.clone())), vec![slot], cfg).unwrap();
    worker.extract(&mut ws, &kinds::GameKind, "Extractor", ex, Some(Arc::clone(&own))).unwrap();
    assert!(ProjectUsage::read(&ws.root).known().unwrap().api_billed_usd > 0.05, "its cost was saved");
    assert_eq!(ledger::reserved(&ws.root), Some(0.0), "and no longer held, though its gate lives on");
}
