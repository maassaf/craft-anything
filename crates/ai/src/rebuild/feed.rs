//! A run's side of the project conversation: folding workflow events into the feed and keeping
//! it saved as the run goes. The feed itself (its items and file) is `engine::feed`.

pub use craft_anything_engine::feed::*;

use super::activity::{Activity, ActivityFile};
use super::*;

/// Fold one workflow event into the feed.
pub fn apply(feed: &mut Vec<FeedItem>, e: &RunEvent) {
    match e {
        RunEvent::Step { step, text } => {
            end_stream(feed);
            feed.push(FeedItem::Step { step: *step, text: text.clone() });
        }
        RunEvent::Agent(AgentEvent::TextDelta { text }) => match feed.last_mut() {
            Some(FeedItem::Agent { text: t, streaming: true }) => t.push_str(text),
            _ => feed.push(FeedItem::Agent { text: text.clone(), streaming: true }),
        },
        // The builder's checklist: one list, updated in place.
        // Claude Code's TodoWrite reports its plan directly. Our MCP tool must first succeed.
        RunEvent::Agent(AgentEvent::ToolStarted { tool, input, .. }) if tool == "TodoWrite" => {
            if let Some(steps) = plan_from(input) {
                update_plan(feed, steps);
            }
        }
        RunEvent::Agent(AgentEvent::ToolStarted { tool, .. }) if tool == "build_checklist" => {}
        RunEvent::Agent(AgentEvent::PlanUpdated { steps }) => update_plan(feed, steps.clone()),
        RunEvent::Agent(AgentEvent::ToolStarted { tool, .. }) => {
            end_stream(feed);
            match feed.last_mut() {
                Some(FeedItem::Work { tools, .. }) => tools.push((tool.clone(), None)),
                _ => feed.push(FeedItem::Work { tools: vec![(tool.clone(), None)], notes: Vec::new() }),
            }
        }
        RunEvent::Agent(AgentEvent::ToolFinished { tool, ok, .. }) => {
            for item in feed.iter_mut().rev() {
                if let FeedItem::Work { tools, .. } = item
                    && let Some(slot) = tools.iter_mut().rev().find(|(t, done)| t == tool && done.is_none())
                {
                    slot.1 = Some(*ok);
                    break;
                }
            }
        }
        RunEvent::Agent(AgentEvent::Status { text }) => match feed.last_mut() {
            Some(FeedItem::Work { notes, .. }) => notes.push(text.clone()),
            _ => feed.push(FeedItem::Work { tools: Vec::new(), notes: vec![text.clone()] }),
        },
        // For the activity log; it doesn't interrupt what the builder is saying.
        RunEvent::Agent(AgentEvent::Output { .. }) => {}
        // For the raw stream only (#547).
        RunEvent::Agent(AgentEvent::Raw { .. }) => {}
        // Usage ordering beside the conversation; not a feed row.
        RunEvent::UsageSaved { .. } | RunEvent::TurnUsage { .. } => {}
        RunEvent::Agent(AgentEvent::Error { message, remediation, log }) => {
            end_stream(feed);
            feed.push(FeedItem::Error { message: message.clone(), remediation: remediation.clone(), log: log.clone() });
        }
        RunEvent::Agent(_) => end_stream(feed),
        RunEvent::Note { shown, pictures } => {
            end_stream(feed);
            feed.push(FeedItem::User(UserItem::new(shown.clone(), pictures.clone())));
        }
        RunEvent::Ask(r) => {
            // An answer worker may have persisted this request before the relay emits it.
            // Keep that row's answer and delivery identity instead of reviving the question.
            if !feed.iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == r.id)) {
                feed.push(FeedItem::Ask { request: r.clone(), answer: None, submission: None });
            }
        }
        RunEvent::Checked(c) => feed.push(FeedItem::Check(c.clone())),
        RunEvent::Preview(_) => {}
        RunEvent::Finished { ok, message, paused } => {
            end_stream(feed);
            // #504: a run that ends with steps still open marks them stopped on the plan card,
            // instead of leaving them "Doing"; a later run's checklist updates the list again.
            if let Some(FeedItem::Plan(steps)) = feed.iter_mut().rev().find(|i| matches!(i, FeedItem::Plan(_))) {
                for step in steps {
                    if step.status == PlanStatus::Doing {
                        step.status = PlanStatus::Stopped;
                    }
                }
            }
            // An agent error already explains itself; don't say it twice.
            let explained = matches!(feed.last(), Some(FeedItem::Error { .. }));
            if *paused {
                // Returning a stopped turn's notes can fail. Keep that restart warning
                // visible alongside Pause, even when an earlier agent error was displayed.
                if message != "Paused."
                    && !message.trim().is_empty()
                    && !matches!(feed.last(), Some(FeedItem::Error { message: previous, .. }) if previous == message)
                {
                    feed.push(FeedItem::Error { message: message.clone(), remediation: None, log: None });
                }
                feed.push(FeedItem::Paused);
            } else if !ok && !explained {
                feed.push(FeedItem::Error { message: message.clone(), remediation: None, log: None });
            }
        }
    }
}

fn end_stream(feed: &mut [FeedItem]) {
    if let Some(FeedItem::Agent { streaming, .. }) = feed.last_mut() {
        *streaming = false;
    }
}

/// Share the existing card and dismissal behavior between checklist tools and native plans.
fn update_plan(feed: &mut Vec<FeedItem>, steps: Vec<PlanStep>) {
    end_stream(feed);
    if feed.iter().any(|i| matches!(i, FeedItem::Plan(_))) && craft_anything_engine::feed::visible_plan(feed).is_none() {
        // The person folded the last list (#504): a new list is a new card at the end,
        // and the folded one goes.
        feed.retain(|i| !matches!(i, FeedItem::Plan(_) | FeedItem::PlanDismissed));
        feed.push(FeedItem::Plan(steps));
    } else {
        match feed.iter_mut().find_map(|i| if let FeedItem::Plan(p) = i { Some(p) } else { None }) {
            Some(p) => *p = steps,
            None => feed.push(FeedItem::Plan(steps)),
        }
    }
}

/// The steps of a TodoWrite call (`{todos: [{content, activeForm, status}]}`).
pub fn plan_from(input: &Value) -> Option<Vec<PlanStep>> {
    input
        .get("todos")?
        .as_array()?
        .iter()
        .map(|t| {
            let text = t.get("content")?.as_str()?.to_string();
            let doing = t.get("activeForm").and_then(Value::as_str).unwrap_or(&text).to_string();
            let status = match t.get("status")?.as_str()? {
                "completed" => PlanStatus::Done,
                "in_progress" => PlanStatus::Doing,
                _ => PlanStatus::Todo,
            };
            Some(PlanStep { text, doing, status })
        })
        .collect()
}

/// A run's feed: every event goes in, and it's saved at most every couple of seconds while it
/// changes and at once when the run ends.
pub(super) struct FeedLog {
    root: PathBuf,
    workspace: Workspace,
    feed: LoadedFeed,
    saved_at: Option<std::time::Instant>,
    activity: Arc<Activity>,
    log: ActivityFile,
    pending_plans: HashMap<String, Vec<PlanStep>>,
}

impl FeedLog {
    pub(super) fn open(ws: &Workspace) -> FeedLog {
        let activity = Arc::new(Activity::new(vec![ws.app_dir(), ws.root.clone()]));
        FeedLog {
            root: ws.root.clone(),
            workspace: ws.clone(),
            feed: load_for_write(ws),
            saved_at: None,
            activity,
            log: ActivityFile::for_project(ws),
            pending_plans: HashMap::new(),
        }
    }

    pub(super) fn activity(&self) -> Arc<Activity> {
        self.activity.clone()
    }

    pub(super) fn record(&mut self, e: &RunEvent) {
        let lines = self.activity.record(e);
        self.log.append(&lines, &self.activity);
        apply(&mut self.feed, e);
        self.save(matches!(e, RunEvent::Finished { .. }));
    }

    /// Publish an accepted MCP checklist to both the saved feed and live subscribers.
    /// Pending inputs are run-local: a failed call or an unfinished turn cannot replace a plan.
    pub(super) fn record_and_send(&mut self, e: RunEvent, tx: &Sender<RunEvent>) {
        let accepted = match &e {
            RunEvent::Agent(AgentEvent::ToolStarted { call_id, tool, input }) if tool == "build_checklist" => {
                self.pending_plans.remove(call_id);
                if let Some(steps) = plan_from(input) {
                    self.pending_plans.insert(call_id.clone(), steps);
                }
                None
            }
            RunEvent::Agent(AgentEvent::ToolFinished { call_id, tool, ok, .. }) if tool == "build_checklist" => {
                self.pending_plans.remove(call_id).filter(|_| *ok)
            }
            RunEvent::Agent(AgentEvent::TurnDone { .. }) | RunEvent::Finished { .. } => {
                self.pending_plans.clear();
                None
            }
            _ => None,
        };
        self.record(&e);
        let _ = tx.send(e);
        if let Some(steps) = accepted {
            let update = RunEvent::Agent(AgentEvent::PlanUpdated { steps });
            self.record(&update);
            let _ = tx.send(update);
        }
    }

    pub(super) fn items(&self) -> &[FeedItem] {
        &self.feed
    }

    pub(super) fn push(&mut self, item: FeedItem) {
        self.feed.push(item);
        self.save(true);
    }

    pub(super) fn persist_submission(
        &mut self,
        request: &craft_anything_engine::inbox::Request,
        shown: &str,
        submission: &str,
        guard: &craft_anything_engine::workspace::ProjectGuard,
    ) -> Result<(), ToolError> {
        self.persist_submission_using(request, shown, submission, guard, save_reserved)
    }

    fn persist_submission_using(
        &mut self,
        request: &craft_anything_engine::inbox::Request,
        shown: &str,
        submission: &str,
        guard: &craft_anything_engine::workspace::ProjectGuard,
        persist: impl FnOnce(&std::path::Path, &mut LoadedFeed, &craft_anything_engine::workspace::ProjectGuard) -> Result<(), ToolError>,
    ) -> Result<(), ToolError> {
        guard.check(self.workspace.identity()?)?;
        let mut candidate = self.feed.clone();
        if !candidate.iter().any(|item| matches!(item, FeedItem::Ask { request: current, .. } if current.id == request.id)) {
            candidate.push(FeedItem::Ask { request: request.clone(), answer: None, submission: None });
        }
        submitted(&mut candidate, &request.id, shown, submission);
        if let Err(error) = persist(&self.root, &mut candidate, guard) {
            // Replacement can succeed before its directory sync fails. Refresh only replies
            // actually present on disk, preserving this run's unsaved events and read guard.
            // A pre-write failure must not turn the attempted reply into saved history.
            if guard.check(self.workspace.identity()?).is_ok() {
                for saved in load_for_write_reserved(&self.workspace, guard).iter().cloned() {
                    let FeedItem::Ask { request, submission: Some(_), .. } = &saved else { continue };
                    if let Some(local) = self.feed.iter_mut().find(|item| matches!(item, FeedItem::Ask { request: local, .. } if local.id == request.id)) {
                        *local = saved;
                    } else {
                        self.feed.push(saved);
                    }
                }
            }
            return Err(error);
        }
        self.feed = candidate;
        self.saved_at = Some(std::time::Instant::now());
        Ok(())
    }

    /// Save the run's feed at most every couple of seconds, or now when asked. Answers given
    /// elsewhere are kept; error notices another writer appended are kept in the file by the
    /// engine save, but not merged into this run's snapshot (they appear on the next read).
    fn save(&mut self, now: bool) {
        if !now && self.saved_at.is_some_and(|t| t.elapsed() < Duration::from_secs(2)) {
            return;
        }
        let saved = (|| {
            let guard = self.workspace.reserve()?;
            // Merge only this run's original incarnation, never a new project at its path.
            for item in load_for_write_reserved(&self.workspace, &guard).iter() {
                if let FeedItem::Ask { request, answer: Some(a), submission: None } = item {
                    answered(&mut self.feed, &request.id, a);
                }
            }
            save_reserved(&self.root, &mut self.feed, &guard)
        })();
        if let Err(e) = saved {
            log::warn!("couldn't save the project's feed: {}", e.message);
            if !self.feed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message == &e.message)) {
                // Keep the latest run event last: a persistence notice does not explain a
                // later build failure, which `apply(Finished)` must still report.
                self.feed.insert(0, FeedItem::Error { message: e.message, remediation: e.remediation, log: None });
            }
        }
        self.saved_at = Some(std::time::Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A failed "always" notice is saved for the next read; the live run's snapshot is not
    /// refreshed, but its later event stays and the notice survives the next save.
    #[test]
    fn an_unsaved_approval_notice_is_saved_for_the_next_read() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "approval", "Build a clock", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        log.record(&RunEvent::Step { step: Step::Build, text: "building".into() });
        craft_anything_engine::feed::note_approval_not_saved(&ws, &ToolError::invalid("busy"));
        log.record(&RunEvent::Finished { ok: true, message: "done".into(), paused: false });
        let saved = load(&ws);
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Step { text, .. } if text == "building")), "{saved:?}");
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{saved:?}");
        assert!(
            !log.items().iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "the live snapshot isn't refreshed: {:?}",
            log.items()
        );
        let reopened = FeedLog::open(&ws);
        assert!(reopened.items().iter().any(|item| matches!(item, FeedItem::Step { text, .. } if text == "building")), "{:?}", reopened.items());
        assert!(
            reopened.items().iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "{:?}",
            reopened.items()
        );
    }

    /// An appended notice stays before the latest event in the file, so a later failed Finished
    /// still adds its failure message on the next read; the live snapshot isn't refreshed.
    #[test]
    fn an_appended_notice_does_not_hide_a_failed_finished() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "failure", "Build a clock", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        log.record(&RunEvent::Step { step: Step::Build, text: "building".into() });
        note_approval_not_saved(&ws, &ToolError::invalid("busy"));
        log.save(true);
        assert!(
            !log.items().iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "the live snapshot isn't refreshed: {:?}",
            log.items()
        );
        log.record(&RunEvent::Finished { ok: false, message: "The build failed".into(), paused: false });
        log.save(true);
        let saved = load(&ws);
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{saved:?}");
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message == "The build failed")), "{saved:?}");
        assert!(matches!(saved.last(), Some(FeedItem::Error { message, .. }) if message == "The build failed"), "{saved:?}");
        let live = log.items();
        assert!(live.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message == "The build failed")), "{live:?}");
        assert!(!live.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{live:?}");
    }

    /// An appended notice stays before the latest streaming Agent in the file, so text still
    /// folds into one row and that row stops streaming; the live snapshot isn't refreshed.
    #[test]
    fn an_appended_notice_does_not_break_streamed_text() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "stream", "Build a clock", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        log.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "first".into() }));
        note_approval_not_saved(&ws, &ToolError::invalid("busy"));
        log.save(true);
        assert!(matches!(log.items().last(), Some(FeedItem::Agent { streaming: true, .. })), "{:?}", log.items());
        log.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "second".into() }));
        let texts: Vec<&str> = log.items().iter().filter_map(|item| if let FeedItem::Agent { text, .. } = item { Some(text.as_str()) } else { None }).collect();
        assert_eq!(texts, ["firstsecond"], "{:?}", log.items());
        log.record(&RunEvent::Finished { ok: true, message: "done".into(), paused: false });
        assert!(!log.items().iter().any(|item| matches!(item, FeedItem::Agent { streaming: true, .. })), "{:?}", log.items());
        let reopened = FeedLog::open(&ws);
        let texts: Vec<&str> =
            reopened.items().iter().filter_map(|item| if let FeedItem::Agent { text, .. } = item { Some(text.as_str()) } else { None }).collect();
        assert_eq!(texts, ["firstsecond"], "{:?}", reopened.items());
        assert!(!reopened.items().iter().any(|item| matches!(item, FeedItem::Agent { streaming: true, .. })), "{:?}", reopened.items());
        assert!(
            reopened.items().iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "{:?}",
            reopened.items()
        );
    }

    /// Original protocol-shaped inputs: checklist snapshots are not tool calls, and the final
    /// snapshot need not mark every step complete. Exercise the parser through the saved feed.
    #[test]
    fn codex_checklists_update_one_card_and_survive_reopening() {
        use crate::cli_agents::{StreamParser, adapter_for};
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "checklist", "Build a clock", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        let mut parser = StreamParser::new(adapter_for("codex"));
        for event in parser.line(r#"{"type":"item.completed","item":{"id":"intro","type":"agent_message","text":"Here is my plan."}}"#) {
            log.record(&RunEvent::Agent(event));
        }
        let snapshot = |kind: &str, done: bool| {
            json!({
                "type": kind,
                "item": {"id": "plan-1", "type": "todo_list", "items": [
                    {"text": "Draw the clock", "completed": done},
                    {"text": "Check the hands", "completed": false}
                ]}
            })
            .to_string()
        };
        for (kind, done) in [("item.started", false), ("item.updated", true), ("item.updated", true), ("item.completed", true)] {
            let events = parser.line(&snapshot(kind, done));
            assert!(matches!(events.as_slice(), [AgentEvent::PlanUpdated { .. }]), "{events:?}");
            for event in events {
                log.record(&RunEvent::Agent(event));
            }
            let plan = visible_plan(log.items()).unwrap();
            assert_eq!(plan[0].status == PlanStatus::Done, done);
            assert_eq!(plan[1].status, PlanStatus::Todo, "no active step or completion may be invented");
            assert_eq!(log.items().iter().filter(|i| matches!(i, FeedItem::Plan(_))).count(), 1);
            assert!(!log.items().iter().any(|i| matches!(i, FeedItem::Work { .. })));
            assert!(!log.items().iter().any(|item| matches!(item, FeedItem::Agent { streaming: true, .. })), "a plan closes the preceding text stream");
            assert_eq!(log.activity().now(), activity::ActivityNow::default(), "a plan cannot leave a tool running");
        }
        assert!(parser.did_work, "a checklist is meaningful output, not an empty turn");
        assert!(parser.tool_names.is_empty(), "no synthetic tool call is registered");
        let reply = parser.line(r#"{"type":"item.completed","item":{"id":"reply","type":"agent_message","text":"The clock is drawn."}}"#);
        assert!(matches!(reply.as_slice(), [AgentEvent::TextDelta { text }] if text.contains("clock")));
        for event in reply {
            log.record(&RunEvent::Agent(event));
        }
        parser.line(r#"{"type":"turn.completed","usage":{"input_tokens":12,"output_tokens":8}}"#);
        assert!(parser.saw_result && parser.usage_reported);
        assert_eq!((parser.input_tokens, parser.output_tokens), (12, 8));
        log.record(&RunEvent::Finished { ok: true, message: "Stopped here.".into(), paused: false });
        assert!(
            !log.items().iter().any(|item| matches!(item, FeedItem::Agent { streaming: true, .. })),
            "the first plan must not strand the preceding text stream"
        );
        let reopened = FeedLog::open(&Workspace::open(&ws.root).unwrap());
        assert_eq!(visible_plan(reopened.items()), visible_plan(log.items()), "the last snapshot is saved, including unfinished steps");

        // A later turn has a new parser but updates the existing card; an empty list clears it.
        let mut log = reopened;
        let mut parser = StreamParser::new(adapter_for("codex"));
        for event in parser.line(r#"{"type":"item.updated","item":{"id":"plan-2","type":"todo_list","items":[]}}"#) {
            log.record(&RunEvent::Agent(event));
        }
        assert!(visible_plan(log.items()).unwrap().is_empty());
        assert_eq!(log.items().iter().filter(|i| matches!(i, FeedItem::Plan(_))).count(), 1);
    }

    /// Original MCP event fixtures cover Codex versions without a native plan tool.
    #[test]
    fn codex_mcp_checklists_update_the_same_saved_card() {
        use crate::cli_agents::{StreamParser, adapter_for};
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "checklist", "Build a clock", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        let (tx, rx) = std::sync::mpsc::channel();
        let mut displayed = log.items().to_vec();
        let mut parser = StreamParser::new(adapter_for("codex"));
        for (id, status) in [("first", "in_progress"), ("second", "completed")] {
            for kind in ["item.started", "item.completed"] {
                let previous = visible_plan(log.items()).map(<[PlanStep]>::to_vec);
                let line = json!({"type": kind, "item": {
                    "id": id, "type": "mcp_tool_call", "server": "craft-anything", "tool": "build_checklist",
                    "arguments": {"todos": [
                        {"content": "Draw the clock", "status": status},
                        {"content": "Check the hands", "status": "pending"}
                    ]}, "result": {"content": [{"type": "text", "text": "Updated"}]}, "error": null
                }})
                .to_string();
                for event in parser.line(&line) {
                    log.record_and_send(RunEvent::Agent(event), &tx);
                }
                if kind == "item.started" {
                    assert_eq!(visible_plan(log.items()), previous.as_deref(), "a pending tool call cannot change the plan");
                }
                for event in rx.try_iter() {
                    apply(&mut displayed, &event);
                }
                assert_eq!(displayed, log.items(), "live event consumers see the same accepted plan as the saved feed");
            }
            let plan = visible_plan(log.items()).unwrap();
            assert_eq!(plan[0].status, if status == "completed" { PlanStatus::Done } else { PlanStatus::Doing });
            assert_eq!(plan[1].status, PlanStatus::Todo);
            assert_eq!(log.items().iter().filter(|item| matches!(item, FeedItem::Plan(_))).count(), 1);
            assert!(!log.items().iter().any(|item| matches!(item, FeedItem::Work { .. })));
            assert_eq!(log.activity().now(), activity::ActivityNow::default());
        }
        log.record(&RunEvent::Finished { ok: true, message: "Stopped here.".into(), paused: false });
        assert_eq!(visible_plan(FeedLog::open(&ws).items()), visible_plan(log.items()));
    }

    #[test]
    fn rejected_and_unfinished_checklist_calls_keep_the_saved_plan() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "checklist", "Keep the plan", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        let (tx, rx) = std::sync::mpsc::channel();
        let original = vec![PlanStep { text: "Keep this step".into(), doing: "Keeping this step".into(), status: PlanStatus::Todo }];
        log.record_and_send(RunEvent::Agent(AgentEvent::PlanUpdated { steps: original.clone() }), &tx);
        let mut displayed = log.items().to_vec();
        rx.try_iter().for_each(drop);
        let start = |id: &str, input: Value| RunEvent::Agent(AgentEvent::ToolStarted { call_id: id.into(), tool: "build_checklist".into(), input });
        let finish = |id: &str, ok: bool| {
            RunEvent::Agent(AgentEvent::ToolFinished {
                call_id: id.into(),
                tool: "build_checklist".into(),
                ok,
                summary: "Checklist result".into(),
                evidence_id: None,
            })
        };
        let valid = json!({"todos": [{"content": "A replacement", "status": "pending"}]});
        for input in [json!({"todos": []}), json!({"todos": [{"content": "Bad status", "status": "unknown"}]}), valid.clone()] {
            log.record_and_send(start("rejected", input), &tx);
            log.record_and_send(finish("rejected", false), &tx);
            for event in rx.try_iter() {
                assert!(!matches!(event, RunEvent::Agent(AgentEvent::PlanUpdated { .. })));
                apply(&mut displayed, &event);
            }
            assert_eq!(visible_plan(log.items()), Some(original.as_slice()));
            assert_eq!(displayed, log.items());
        }
        // Distinct in-flight calls must not borrow each other's input or revive a failed call.
        log.record_and_send(start("pending", valid), &tx);
        log.record_and_send(finish("unknown", true), &tx);
        log.record_and_send(finish("rejected", true), &tx);
        log.record_and_send(RunEvent::Finished { ok: false, message: "Stopped before the tool returned.".into(), paused: true }, &tx);
        log.record_and_send(finish("pending", true), &tx);
        for event in rx.try_iter() {
            assert!(!matches!(event, RunEvent::Agent(AgentEvent::PlanUpdated { .. })));
            apply(&mut displayed, &event);
        }
        assert_eq!(displayed, log.items());
        assert_eq!(visible_plan(log.items()), Some(original.as_slice()));
        assert_eq!(visible_plan(FeedLog::open(&ws).items()), Some(original.as_slice()), "only the accepted plan survives reopening");
    }

    #[test]
    fn malformed_codex_checklists_preserve_the_previous_plan() {
        use crate::cli_agents::{StreamParser, adapter_for};
        let mut parser = StreamParser::new(adapter_for("codex"));
        let mut feed = Vec::new();
        for event in parser.line(r#"{"type":"item.started","item":{"id":"p","type":"todo_list","items":[{"text":"Keep this step","completed":false}]}}"#) {
            apply(&mut feed, &RunEvent::Agent(event));
        }
        let before = feed.clone();
        assert!(visible_plan(&before).is_some());
        for items in [
            Value::Null,
            json!("not a list"),
            json!([null]),
            json!([{"text": "No completion flag"}]),
            json!([{"text": 1, "completed": true}]),
            json!([{"text": "Wrong flag type", "completed": "false"}]),
            json!([{"text": "Valid first step", "completed": true}, {"completed": false}]),
        ] {
            let line = json!({"type": "item.updated", "item": {"id": "p", "type": "todo_list", "items": items}}).to_string();
            assert!(parser.line(&line).is_empty(), "an invalid snapshot is discarded whole: {line}");
            assert_eq!(feed, before);
        }
        assert!(parser.line(r#"{"type":"item.updated","item":{"type":"todo_list"}}"#).is_empty());
        assert!(parser.line(r#"{"type":"item.unknown","item":{"type":"todo_list","items":[]}}"#).is_empty());
    }

    #[test]
    fn a_finished_old_run_does_not_import_or_overwrite_a_replacements_replies() {
        let directory = tempfile::tempdir().unwrap();
        let old = Workspace::create_at(directory.path(), "Old", "Old request", TargetRef::None, None).unwrap();
        let mut log = FeedLog::open(&old);
        log.record(&RunEvent::Note { shown: "Old follow-up".into(), pictures: vec![] });
        old.delete().unwrap();
        let current = Workspace::create_at(directory.path(), "Current", "Current request", TargetRef::None, None).unwrap();
        let inbox = Inbox::for_project(&current, current.inbox_dir());
        let question = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "New project's question", "", vec![], true, None).unwrap();
        inbox.answer_recorded(&current, &question, &Answer { text: Some("New reply".into()), ..Default::default() }, "New reply").unwrap();
        let saved = std::fs::read(current.root.join(FEED_FILE)).unwrap();
        log.record(&RunEvent::Finished { ok: true, message: "Old run ended".into(), paused: false });
        assert!(
            !log.items().iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == question)),
            "a stale run must not import a replacement project's saved reply"
        );
        assert_eq!(std::fs::read(current.root.join(FEED_FILE)).unwrap(), saved, "a stale run must leave the replacement feed unchanged");
        assert!(log.items().iter().any(|item| matches!(item, FeedItem::Error { .. })), "the failed old save remains visible");
    }

    #[test]
    fn a_late_ask_keeps_the_saved_reply_without_an_unanswered_copy() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep my reply", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let mut log = FeedLog::open(&ws);
        let id = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
        let relayed = inbox.pending().into_iter().find(|request| request.id == id).unwrap();
        let submission = inbox
            .answer_with(&id, &Answer { text: Some("Blue".into()), ..Default::default() }, "Blue", |request, submission, guard| {
                log.persist_submission(request, "Blue", submission, guard.unwrap())
            })
            .unwrap();

        log.record(&RunEvent::Ask(relayed));
        let rows: Vec<_> = log.items().iter().filter(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)).collect();
        assert_eq!(rows.len(), 1, "a delayed relay must not revive an already answered request");
        assert!(matches!(rows[0], FeedItem::Ask { answer: Some(shown), submission: Some(saved), .. } if shown == "Blue" && saved == &submission));
        let mut displayed = log.items().to_vec();
        project_deliveries(&ws.root, &mut displayed);
        assert!(!displayed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));

        let next = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which shape?", "", vec![], true, None).unwrap();
        let relayed = inbox.pending().into_iter().find(|request| request.id == next).unwrap();
        log.record(&RunEvent::Ask(relayed.clone()));
        log.record(&RunEvent::Ask(relayed));
        assert_eq!(
            log.items().iter().filter(|item| matches!(item, FeedItem::Ask { request, answer: None, submission: None } if request.id == next)).count(),
            1
        );
    }

    #[test]
    fn a_failed_live_reply_save_does_not_become_an_in_memory_submission() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep my reply", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
        let mut log = FeedLog::open(&ws);
        let before = log.items().to_vec();
        std::fs::create_dir(ws.root.join(FEED_FILE)).unwrap();
        let result = inbox.answer_with(&id, &Answer { text: Some("Blue".into()), ..Default::default() }, "Blue", |request, submission, guard| {
            log.persist_submission(request, "Blue", submission, guard.unwrap())
        });
        assert!(result.is_err());
        assert_eq!(log.items(), before.as_slice());
        assert!(log.items().iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, submission: None } if request.id == id)));
        assert!(!ws.inbox_dir().join(format!("{id}.answer.json")).exists());
        let mut displayed = log.items().to_vec();
        project_deliveries(&ws.root, &mut displayed);
        assert!(!displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("is saved"))));
    }

    #[test]
    fn a_reply_replaced_before_a_sync_error_stays_visible_but_unconfirmed() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep my reply", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
        let mut log = FeedLog::open(&ws);
        let event = RunEvent::Agent(AgentEvent::TextDelta { text: "Still building.".into() });
        apply(&mut log.feed, &event);
        let answer = Answer { text: Some("Blue".into()), ..Default::default() };
        let result = inbox.answer_with(&id, &answer, "Blue", |request, submission, guard| {
            log.persist_submission_using(request, "Blue", submission, guard.unwrap(), |root, candidate, guard| {
                save_reserved(root, candidate, guard)?;
                Err(ToolError::new(ErrorCode::FileError, "Sync after replacement failed."))
            })
        });
        assert_eq!(result.unwrap_err().message, "Sync after replacement failed.");
        let saved_reply = load(&ws).into_iter().find(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)).unwrap();
        assert!(log.items().contains(&saved_reply), "a completed replacement stays visible after its sync error");
        assert!(matches!(&saved_reply, FeedItem::Ask { answer: Some(shown), submission: Some(_), .. } if shown == "Blue"));
        assert!(log.items().iter().any(|item| matches!(item, FeedItem::Agent { text, streaming: true } if text == "Still building.")));
        assert!(!ws.inbox_dir().join(format!("{id}.answer.json")).exists(), "the failed save still prevents publication");
        let mut displayed = log.items().to_vec();
        project_deliveries(&ws.root, &mut displayed);
        assert!(displayed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
        assert!(displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Blue") && message.contains("is saved"))));

        let submission =
            inbox.answer_with(&id, &answer, "Blue", |request, submission, guard| log.persist_submission(request, "Blue", submission, guard.unwrap())).unwrap();
        assert!(for_display(&ws).iter().any(|item| matches!(item, FeedItem::Ask { request, answer: Some(shown), submission: Some(saved) }
            if request.id == id && shown == "Blue" && saved == &submission)));
        assert_eq!(log.items().iter().filter(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)).count(), 1);
    }

    #[test]
    fn delivery_guidance_does_not_hide_a_later_build_failure() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep my reply", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
        std::fs::create_dir(ws.inbox_dir().join(format!("{id}.answer.json"))).unwrap();
        assert!(inbox.answer_recorded(&ws, &id, &Answer { text: Some("Blue".into()), ..Default::default() }, "Blue").is_err());
        let mut displayed = for_display(&ws);
        apply(&mut displayed, &RunEvent::Finished { ok: false, message: "The builder failed separately".into(), paused: false });
        assert!(matches!(displayed.last(), Some(FeedItem::Error { message, .. }) if message == "The builder failed separately"));
        assert!(displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Blue"))));
    }

    #[test]
    fn a_run_cannot_overwrite_a_feed_it_failed_to_load() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        std::fs::create_dir(&path).unwrap();
        let mut log = FeedLog::open(&ws);
        std::fs::remove_dir(&path).unwrap();
        let repaired = br#"[{"User":"Recovered elsewhere"}]"#;
        std::fs::write(&path, repaired).unwrap();
        log.push(FeedItem::Paused);
        log.record(&RunEvent::Finished { ok: false, message: "A separate build failure".into(), paused: false });
        assert_eq!(std::fs::read(&path).unwrap(), repaired);
        assert!(log.items().iter().any(|item| matches!(item, FeedItem::Paused)));
        assert!(log.items().iter().any(|item| matches!(item, FeedItem::Error { remediation: Some(_), .. })), "the read failure keeps its recovery guidance");
        assert!(
            matches!(log.items().last(), Some(FeedItem::Error { message, .. }) if message == "A separate build failure"),
            "a save notice does not explain the build's failure"
        );
    }

    #[test]
    fn every_event_counts_as_activity() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "y", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        let activity = log.activity();
        // Well apart: recording saves files, which takes a while on a busy machine.
        std::thread::sleep(Duration::from_millis(1500));
        assert!(activity.quiet_for() >= Duration::from_millis(1500));
        log.record(&RunEvent::Step { step: Step::Study, text: "Looking".into() });
        assert!(activity.quiet_for() < Duration::from_millis(1500));
    }

    #[test]
    fn the_builders_checklist_is_one_list_updated_in_place() {
        let todo = |status: &str| {
            json!({"todos": [
                {"content": "Lay out the arena", "activeForm": "Laying out the arena", "status": "completed"},
                {"content": "Add the snake", "activeForm": "Adding the snake", "status": status},
            ]})
        };
        let call = |status: &str| RunEvent::Agent(AgentEvent::ToolStarted { call_id: "t".into(), tool: "TodoWrite".into(), input: todo(status) });
        let mut feed = vec![FeedItem::User(UserItem::Text("A snake game".into()))];
        apply(&mut feed, &call("in_progress"));
        apply(&mut feed, &RunEvent::Agent(AgentEvent::TextDelta { text: "Working.".into() }));
        apply(&mut feed, &call("completed"));
        let plans: Vec<_> = feed.iter().filter_map(|f| if let FeedItem::Plan(p) = f { Some(p) } else { None }).collect();
        assert_eq!(plans.len(), 1, "one checklist, updated in place");
        assert_eq!(plans[0][0].doing, "Laying out the arena");
        assert!(plans[0].iter().all(|s| s.status == PlanStatus::Done));
        assert!(!feed.iter().any(|f| matches!(f, FeedItem::Work { .. })), "the checklist isn't tool work");
        assert!(plan_from(&json!({"todos": "nope"})).is_none());
        // An API builder's accepted build_checklist is the same list.
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "checklist", "Build a game", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        let (tx, _rx) = std::sync::mpsc::channel();
        log.record_and_send(RunEvent::Agent(AgentEvent::ToolStarted { call_id: "c".into(), tool: "build_checklist".into(), input: todo("in_progress") }), &tx);
        assert!(visible_plan(log.items()).is_none());
        log.record_and_send(
            RunEvent::Agent(AgentEvent::ToolFinished {
                call_id: "c".into(),
                tool: "build_checklist".into(),
                ok: true,
                summary: "Updated".into(),
                evidence_id: None,
            }),
            &tx,
        );
        assert!(matches!(visible_plan(log.items()), Some(p) if p.len() == 2 && p[1].status == PlanStatus::Doing));
    }

    /// #504: a folded checklist doesn't come back by being updated; the next one a run writes is
    /// a new card at the end, and there's only ever one checklist in the feed.
    #[test]
    fn a_folded_checklist_gives_way_to_the_next_one() {
        let todo = |status: &str| json!({"todos": [{"content": "Lay out the arena", "activeForm": "Laying out the arena", "status": status}]});
        let call = |status: &str| RunEvent::Agent(AgentEvent::ToolStarted { call_id: "t".into(), tool: "TodoWrite".into(), input: todo(status) });
        let plans = |f: &[FeedItem]| f.iter().filter(|i| matches!(i, FeedItem::Plan(_))).count();
        let mut feed = vec![FeedItem::User(UserItem::Text("A game".into()))];
        apply(&mut feed, &call("in_progress"));
        apply(&mut feed, &call("completed"));
        assert_eq!(plans(&feed), 1, "updates in place while the list isn't folded");
        assert!(craft_anything_engine::feed::dismiss_plan(&mut feed), "the list folds");
        assert!(craft_anything_engine::feed::visible_plan(&feed).is_none());
        apply(&mut feed, &call("in_progress"));
        assert_eq!(plans(&feed), 1, "one checklist, not one folded and one new");
        assert!(!feed.iter().any(|i| matches!(i, FeedItem::PlanDismissed)), "the fold went with the old list");
        assert!(craft_anything_engine::feed::visible_plan(&feed).is_some(), "the new list shows");
        assert!(matches!(feed.last(), Some(FeedItem::Plan(p)) if p[0].status == PlanStatus::Doing));
    }

    /// #504: a run that ends with steps still open marks them stopped on the plan card instead of
    /// leaving them "Doing"; a paused run stops them too, and the next run's checklist takes over.
    #[test]
    fn a_run_that_ends_marks_open_steps_stopped() {
        let todo = |status: &str| {
            json!({"todos": [
                {"content": "Lay out the arena", "activeForm": "Laying out the arena", "status": "completed"},
                {"content": "Add the snake", "activeForm": "Adding the snake", "status": status},
                {"content": "Keep score", "activeForm": "Keeping score", "status": "pending"},
            ]})
        };
        let call = |status: &str| RunEvent::Agent(AgentEvent::ToolStarted { call_id: "t".into(), tool: "TodoWrite".into(), input: todo(status) });
        let steps = |f: &[FeedItem]| craft_anything_engine::feed::visible_plan(f).unwrap().to_vec();
        let mut feed = vec![FeedItem::User(UserItem::Text("A snake game".into()))];
        apply(&mut feed, &call("in_progress"));
        apply(&mut feed, &RunEvent::Finished { ok: true, message: "Ready.".into(), paused: false });
        let after = steps(&feed);
        assert_eq!(after[0].status, PlanStatus::Done, "done steps stay done");
        assert_eq!(after[1].status, PlanStatus::Stopped, "the step left open stops");
        assert_eq!(after[2].status, PlanStatus::Todo, "never-started steps stay as they were");
        // A paused run stops the open step too, and the next run's checklist takes the list over.
        let mut paused = vec![FeedItem::User(UserItem::Text("A snake game".into()))];
        apply(&mut paused, &call("in_progress"));
        apply(&mut paused, &RunEvent::Finished { ok: true, message: "Paused.".into(), paused: true });
        assert!(steps(&paused).iter().any(|s| s.status == PlanStatus::Stopped), "pausing stops the open step too");
        apply(&mut paused, &call("in_progress"));
        assert!(steps(&paused).iter().any(|s| s.status == PlanStatus::Doing), "the next run's checklist takes over");
        // No checklist: nothing to mark, nothing to lose.
        let mut bare = vec![FeedItem::User(UserItem::Text("A game".into()))];
        apply(&mut bare, &RunEvent::Finished { ok: true, message: "Ready.".into(), paused: false });
        assert!(matches!(bare.last(), Some(FeedItem::User(_))));
    }

    #[test]
    fn a_run_keeps_the_feed_in_the_project() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Clone it", TargetRef::None).unwrap();
        let mut log = FeedLog::open(&ws);
        log.push(FeedItem::User(UserItem::Text("Make it blue".into())));
        log.record(&RunEvent::Agent(AgentEvent::TextDelta { text: "Done.".into() }));
        log.record(&RunEvent::Finished { ok: true, message: "Ready.".into(), paused: false });
        assert!(matches!(load(&ws).as_slice(), [FeedItem::User(a), FeedItem::User(b), FeedItem::Agent { text, streaming: false }]
            if a.text() == "Clone it" && b.text() == "Make it blue" && text == "Done."));
        // An answer written to the file by someone else while it runs survives the run's saves.
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Blue?", "", vec![], true, None).unwrap();
        let q = inbox.pending().into_iter().find(|r| r.id == id).unwrap();
        log.record(&RunEvent::Ask(q.clone()));
        record_answer(&ws, &q, "Yes").unwrap();
        log.record(&RunEvent::Finished { ok: true, message: "Ready.".into(), paused: false });
        assert!(load(&ws).iter().any(|i| matches!(i, FeedItem::Ask { answer: Some(a), .. } if a == "Yes")));
    }
}
