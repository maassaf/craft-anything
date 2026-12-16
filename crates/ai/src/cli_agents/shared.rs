//! Agent chats with a project shared by the desktop and MCP process. All preparation, polling
//! and project refresh work stays on this worker, so drawing never waits for filesystem I/O.

use super::*;
use crate::BackendEntry;
use craft_anything_engine::Engine;
use std::sync::mpsc::RecvTimeoutError;

enum Command {
    Send(String),
    Answer(String, bool),
    Stop,
    Quit,
}

pub(crate) struct SharedConversation {
    commands: Sender<Command>,
    events: Receiver<AgentEvent>,
    report: Sender<AgentEvent>,
    busy: Arc<AtomicBool>,
    session: Arc<Mutex<Option<String>>>,
}

impl SharedConversation {
    pub(crate) fn new(engine: Arc<Engine>, keys: crate::KeyStore, entry: BackendEntry, beginner: bool, detach_workspace: bool) -> Result<Self, ToolError> {
        let (commands, requests) = std::sync::mpsc::channel();
        let (output, events) = std::sync::mpsc::channel();
        let report = output.clone();
        let busy = Arc::new(AtomicBool::new(false));
        let session = Arc::new(Mutex::new(None));
        let (working, saved_session) = (busy.clone(), session.clone());
        std::thread::Builder::new()
            .name("ai-shared-project".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    let mut conversation: Option<Box<dyn Conversation>> = None;
                    let mut context: Option<Value> = None;
                    loop {
                        match requests.recv_timeout(Duration::from_millis(25)) {
                            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                            Ok(Command::Send(text)) => {
                                let _ = output.send(AgentEvent::Status { text: "Preparing the shared investigation...".into() });
                                match prepare(&engine, &keys, &entry, beginner, detach_workspace) {
                                    Ok(mut spec) => {
                                        let next = json!({"project": spec.project, "targets": spec.targets, "deep": spec.deep, "options": spec.options});
                                        if context.as_ref() != Some(&next) {
                                            if continues(context.as_ref(), &next) {
                                                spec.resume = conversation.as_ref().and_then(|conversation| conversation.session_id());
                                            }
                                            conversation = Some(super::conversation(spec));
                                            context = Some(next);
                                        }
                                    }
                                    Err(error) => {
                                        let _ = output.send(AgentEvent::Error { message: error.message, remediation: error.remediation, log: None });
                                        let _ = output.send(AgentEvent::TurnDone {
                                            backend: entry.config.name.clone(),
                                            input_tokens: 0,
                                            output_tokens: 0,
                                            tokens_unknown: false,
                                            cost_usd: None,
                                            cost_is_estimate: false,
                                        });
                                        working.store(false, Ordering::SeqCst);
                                        continue;
                                    }
                                }
                                if let Some(conversation) = conversation.as_mut() {
                                    conversation.send(&text);
                                }
                            }
                            Ok(Command::Answer(id, allow)) => {
                                if let Some(conversation) = conversation.as_mut() {
                                    conversation.answer_consent(&id, allow);
                                }
                            }
                            Ok(Command::Stop) => {
                                if let Some(conversation) = conversation.as_mut() {
                                    conversation.stop();
                                }
                            }
                            Err(RecvTimeoutError::Timeout) => {}
                        }
                        let Some(conversation) = conversation.as_mut() else { continue };
                        let events = conversation.poll();
                        if events.iter().any(|event| matches!(event, AgentEvent::ToolFinished { .. } | AgentEvent::TurnDone { .. })) {
                            let refresh = engine.session().refresh_project();
                            if let Err(error) = refresh {
                                let _ = output.send(AgentEvent::Error {
                                    message: format!("Couldn't refresh the shared investigation: {}", error.message),
                                    remediation: error.remediation,
                                    log: None,
                                });
                            }
                        }
                        *saved_session.lock().unwrap_or_else(PoisonError::into_inner) = conversation.session_id();
                        for event in events {
                            let _ = output.send(event);
                        }
                        working.store(conversation.is_busy(), Ordering::SeqCst);
                    }
                }));
                if result.is_err() {
                    let _ = output.send(AgentEvent::Error {
                        message: "The shared investigation worker stopped safely after an internal error.".into(),
                        remediation: None,
                        log: None,
                    });
                    let _ = output.send(AgentEvent::TurnDone {
                        backend: entry.config.name.clone(),
                        input_tokens: 0,
                        output_tokens: 0,
                        tokens_unknown: false,
                        cost_usd: None,
                        cost_is_estimate: false,
                    });
                }
                working.store(false, Ordering::SeqCst);
            })
            .map_err(|error| ToolError::internal(format!("Couldn't start the investigation worker: {error}")))?;
        Ok(Self { commands, events, report, busy, session })
    }
}

/// Whether a chat prepared as `next` continues the one prepared as `previous`: the same project,
/// and not a Clean room chat after a Deep one, which would carry what Deep mode read.
fn continues(previous: Option<&Value>, next: &Value) -> bool {
    let Some(previous) = previous else { return false };
    let deep = |context: &Value| context.get("deep").and_then(Value::as_bool) != Some(false);
    previous.get("project") == next.get("project") && (deep(next) || !deep(previous))
}

fn prepare(engine: &Engine, keys: &crate::KeyStore, entry: &BackendEntry, beginner: bool, detach_workspace: bool) -> Result<CliSpec, ToolError> {
    let mut session = engine.session();
    let config = crate::AiConfig::from_settings(&session.settings);
    let entry = config.get(&entry.config.name).unwrap_or(entry);
    if detach_workspace {
        session.detach_workspace_investigation();
    }
    let project = session.ensure_shared_project()?;
    let targets = session.shared_targets();
    serde_json::to_value(&targets).map_err(|error| ToolError::invalid(format!("Couldn't share the target metadata: {error}")))?;
    let mut spec = CliSpec::new(entry.config.clone(), entry.options.clone(), beginner, Some(project));
    spec.targets = targets;
    spec.deep = !session.clean_room();
    spec.logs = Some(crate::failure_log::dir_in(&session.config_dir()));
    spec.key = acp::key_for(keys, &spec.config.model, &spec.config.name, spec.config.kind);
    spec.cost_totals = Some(crate::cli_agents::claude_cost::path_in(&session.config_dir()));
    Ok(spec)
}

impl Conversation for SharedConversation {
    fn send(&mut self, text: &str) {
        if let Err(error) = self.try_send(text) {
            let _ = self.report.send(AgentEvent::Error { message: error.message, remediation: error.remediation, log: None });
        }
    }

    fn try_send(&mut self, text: &str) -> Result<(), ToolError> {
        if self.busy.swap(true, Ordering::SeqCst) {
            return Err(ToolError::invalid("Still working on the last message.").with_remediation("Wait for it to finish or press stop."));
        }
        if self.commands.send(Command::Send(text.into())).is_err() {
            self.busy.store(false, Ordering::SeqCst);
            return Err(ToolError::new(ErrorCode::EngineMissing, "The investigation worker is no longer running.")
                .with_remediation("Start a new conversation and try again."));
        }
        Ok(())
    }

    fn session_id(&self) -> Option<String> {
        self.session.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }
    fn poll(&mut self) -> Vec<AgentEvent> {
        self.events.try_iter().collect()
    }
    fn answer_consent(&mut self, id: &str, allow: bool) {
        let _ = self.commands.send(Command::Answer(id.into(), allow));
    }
    fn stop(&mut self) {
        let _ = self.commands.send(Command::Stop);
    }
    fn is_busy(&self) -> bool {
        self.busy.load(Ordering::SeqCst)
    }
}

impl Drop for SharedConversation {
    fn drop(&mut self) {
        let _ = self.commands.send(Command::Quit);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{BackendConfig, BackendKind};
    use craft_anything_engine::target::Target;

    #[test]
    fn checked_submissions_keep_busy_and_closed_refusals_out_of_the_next_turn() {
        let (commands, requests) = std::sync::mpsc::channel();
        let (report, events) = std::sync::mpsc::channel();
        let mut conversation =
            SharedConversation { commands, events, report, busy: Arc::new(AtomicBool::new(true)), session: Arc::new(Mutex::new(Some("saved-session".into()))) };
        for retry in [false, true] {
            conversation.busy.store(true, Ordering::SeqCst);
            let result = if retry { conversation.try_retry("request") } else { conversation.try_send("request") };
            assert_eq!(result.unwrap_err().code, ErrorCode::BadInput);
            assert!(conversation.poll().is_empty(), "a checked busy refusal must not leak events into the next turn");
            assert!(requests.try_recv().is_err(), "a busy request was not enqueued");

            conversation.busy.store(false, Ordering::SeqCst);
            if retry {
                conversation.try_retry("request").unwrap();
            } else {
                conversation.try_send("request").unwrap();
            }
            let expected = if retry { crate::failure::CONTINUE_TURN } else { "request" };
            assert!(matches!(requests.try_recv().unwrap(), Command::Send(text) if text == expected));
            conversation.report.send(AgentEvent::TextDelta { text: "accepted".into() }).unwrap();
            assert!(matches!(conversation.poll().as_slice(), [AgentEvent::TextDelta { text }] if text == "accepted"));
        }
        for retry in [false, true] {
            conversation.busy.store(true, Ordering::SeqCst);
            if retry {
                conversation.retry("event-only retry");
            } else {
                conversation.send("event-only send");
            }
            assert!(matches!(conversation.poll().as_slice(), [AgentEvent::Error { .. }]), "event-only callers still receive one refusal");
        }
        drop(requests);
        for retry in [false, true] {
            conversation.busy.store(false, Ordering::SeqCst);
            let result = if retry { conversation.try_retry("request") } else { conversation.try_send("request") };
            assert_eq!(result.unwrap_err().code, ErrorCode::EngineMissing);
            assert!(!conversation.is_busy());
            assert!(conversation.poll().is_empty(), "a checked closed-worker refusal is returned directly");
        }
    }

    #[test]
    fn a_clean_room_chat_does_not_continue_a_deep_one() {
        let context = |project: &str, deep: bool| json!({"project": project, "targets": [], "deep": deep, "options": {}});
        assert!(!continues(None, &context("p", false)), "nothing to continue");
        assert!(!continues(Some(&context("p", true)), &context("p", false)), "Deep, then Clean room");
        assert!(!continues(Some(&json!({"project": "p"})), &context("p", false)), "a context without a mode counts as Deep");
        assert!(!continues(Some(&context("p", false)), &context("q", false)), "another project");
        for (before, after) in [(false, false), (false, true), (true, true)] {
            assert!(continues(Some(&context("p", before)), &context("p", after)), "{before} then {after}");
        }
    }

    #[test]
    fn preparation_shares_the_project_and_keeps_the_active_target_last() {
        let directory = tempfile::tempdir().unwrap();
        let engine = Engine::new(craft_anything_engine::Session::isolated(directory.path()));
        let first = directory.path().join("first.bin");
        let second = directory.path().join("second.bin");
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let active = engine.session().add_target(Target::load(&first).unwrap());
        engine.session().add_target(Target::load(&second).unwrap());
        engine.session().set_active(&active).unwrap();
        let entry = BackendEntry {
            config: BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "copilot".into(), base_url: None, ssh_host: None, enabled: true },
            options: BackendOptions::default(),
        };
        let keys = crate::KeyStore::file_only(directory.path().join("keys.toml"));
        let spec = prepare(&engine, &keys, &entry, false, false).unwrap();
        assert_eq!(spec.key, None, "copilot is not a key-auth agent: the keychain is never asked");
        assert_eq!(spec.targets.len(), 2);
        assert_eq!(spec.targets.last().unwrap().path, first);
        assert_eq!(spec.project, engine.session().project.as_ref().map(|project| project.root.clone()));
        let command = super::super::mcp_for(&spec, false);
        assert_eq!(command.args.iter().filter(|argument| argument.as_str() == "--target").count(), 2);
        let mut updated = entry.clone();
        updated.options.cli_context = Some(crate::config::CliContext::Long);
        updated.options.cli_reasoning_effort = Some(crate::config::CliReasoningEffort::Max);
        let mut config = crate::AiConfig::default();
        config.upsert(updated);
        engine.session().settings.ai = config.to_table().unwrap();
        let refreshed = prepare(&engine, &keys, &entry, false, false).unwrap();
        assert_eq!(refreshed.options.cli_context, Some(crate::config::CliContext::Long));
        assert_eq!(refreshed.options.cli_reasoning_effort, Some(crate::config::CliReasoningEffort::Max));
    }

    /// #2341: a chat explicitly started against project A's `investigation.cany` (`detach = false`,
    /// e.g. `craft-anything-cli --project <A>/investigation.cany chat`) keeps writing to project A,
    /// whereas a "Just look inside" chat (`detach = true`) detaches project A and creates its own
    /// `investigations/session-*.cany` while leaving standalone `.cany` projects shared.
    #[test]
    fn just_look_inside_chat_does_not_reuse_a_build_projects_investigation() {
        use craft_anything_engine::project::{Project, Purpose};
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let dir = tempfile::tempdir().unwrap();
        let engine = Engine::new(craft_anything_engine::Session::isolated(dir.path()));

        // Simulate project A having been built and its investigation attached to the session.
        let projects_root = dir.path().join("projects");
        let ws_a = Workspace::create(&projects_root, "Project A", "Build app A", TargetRef::None).unwrap();
        let inv_a = ws_a.investigation_dir();
        let project_a = Project::create(&inv_a, "Project A", Purpose::default()).unwrap();
        let brief_a = inv_a.join("investigation").join("brief.md");
        std::fs::create_dir_all(brief_a.parent().unwrap()).unwrap();
        std::fs::write(&brief_a, "Project A brief").unwrap();
        engine.session().open_project(project_a).unwrap();

        let entry = BackendEntry {
            config: BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "copilot".into(), base_url: None, ssh_host: None, enabled: true },
            options: BackendOptions::default(),
        };
        let keys = crate::KeyStore::file_only(dir.path().join("keys.toml"));

        // 1. Staying inside project A's own investigation (`detach_workspace = false`) keeps A attached.
        let spec_in_a = prepare(&engine, &keys, &entry, false, false).unwrap();
        assert_eq!(spec_in_a.project.as_ref(), Some(&inv_a), "explicitly chatting against project A keeps saving into project A");

        // 2a. Starting a "Just look inside" chat (`detach_workspace = true`) while build project A
        //     and its build target are still attached detaches A, drops A's target, and creates a
        //     fresh `investigations/session-*.cany`.
        let target_a = dir.path().join("app-a.bin");
        std::fs::write(&target_a, b"binary A").unwrap();
        engine.session().add_target(Target::load(&target_a).unwrap());

        let spec = prepare(&engine, &keys, &entry, false, true).unwrap();

        let chat_project = spec.project.as_ref().expect("chat has its own shared investigation");
        assert_ne!(chat_project, &inv_a, "Just look inside must not reuse build project A's investigation.cany");
        assert!(
            chat_project.starts_with(dir.path().join("investigations")),
            "chat investigation should live under investigations/, got {}",
            chat_project.display()
        );
        assert!(spec.targets.is_empty(), "detaching build project A must not pass A's target into the new chat");
        assert_eq!(std::fs::read_to_string(&brief_a).unwrap(), "Project A brief", "project A's brief stays intact");

        // 2b. Opening an unrelated target B after detaching A (the desktop "Just look inside"
        //     flow) keeps B in `spec.targets` and stays in the fresh session investigation.
        let target_b = dir.path().join("app-b.bin");
        std::fs::write(&target_b, b"binary B").unwrap();
        engine.session().add_target(Target::load(&target_b).unwrap());
        let spec_b = prepare(&engine, &keys, &entry, false, true).unwrap();
        assert_eq!(spec_b.project.as_ref(), Some(chat_project), "subsequent Just look inside turn stays in its own session investigation");
        assert_eq!(spec_b.targets.len(), 1, "unrelated target B stays shared with the coding agent");
        assert_eq!(spec_b.targets[0].path, target_b);

        // 3. A standalone investigation opened directly (not inside a build workspace) stays shared.
        let standalone_root = dir.path().join("custom.cany");
        let standalone = Project::create(&standalone_root, "Standalone", Purpose::Education).unwrap();
        engine.session().open_project(standalone).unwrap();
        let spec_standalone = prepare(&engine, &keys, &entry, false, true).unwrap();
        assert_eq!(spec_standalone.project.as_ref(), Some(&standalone_root), "non-workspace investigation stays shared");
    }
}
