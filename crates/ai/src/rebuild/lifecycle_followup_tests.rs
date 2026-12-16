use super::*;

#[test]
fn startup_rejects_replacement_before_attach_and_before_app_creation() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let worker = check_worker(&ws, false);
    worker.attach(&ws).unwrap();
    ws.clone().delete().unwrap();
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    assert!(!replacement.investigation_dir().join("project.toml").exists());
    assert_eq!(worker.attach(&ws).expect_err("startup attach must reject a replacement").code, ErrorCode::FileChanged);
    assert!(!replacement.investigation_dir().join("project.toml").exists());
    assert!(!replacement.app_dir().exists());
    assert_eq!(create_app_dir(&ws).expect_err("app directory creation must reject a replacement").code, ErrorCode::FileChanged);
    assert!(!replacement.app_dir().exists());
    let fresh = check_worker(&replacement, false);
    fresh.attach(&replacement).unwrap();
    create_app_dir(&replacement).unwrap();
    assert!(replacement.investigation_dir().join("project.toml").is_file());
    assert!(replacement.app_dir().is_dir());
}

#[test]
fn attached_app_evidence_keeps_its_owner_when_the_question_inbox_belongs_elsewhere() {
    use craft_anything_evidence::{Environment, EvidenceBuilder, Subject};
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let questions = Workspace::create(dir.path(), "Questions", "Ask here", TargetRef::None).unwrap();
    let app = Engine::shared(craft_anything_engine::testing::session(), Vec::new());
    app.session().ext.insert(Arc::new(InboxDir::for_project(&questions)));
    let mut worker = check_worker(&ws, false);
    worker.engine = app.for_a_run(craft_anything_engine::testing::session);
    worker.attach(&ws).unwrap();
    let evidence = |number| EvidenceBuilder::new("fixture", Subject::default(), Environment::builtin(true)).result(json!({"number": number})).build().unwrap();
    app.session().record(evidence(1)).unwrap();
    refresh_investigation(&mut app.session(), &ws);
    assert_eq!(app.session().ext.get::<InboxDir>().unwrap().inbox.project_identity().unwrap(), Some(questions.identity().unwrap()));
    ws.clone().delete().unwrap();
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    assert_eq!(app.session().record(evidence(2)).expect_err("the app's captured investigation must reject a replacement").code, ErrorCode::FileChanged);
    assert_eq!(app.session().refresh_project().unwrap_err().code, ErrorCode::FileChanged);
    assert!(!replacement.investigation_dir().exists());
    let fresh = Project::create(&replacement.investigation_dir(), "Replacement", Purpose::default()).unwrap();
    app.session().open_project(fresh.clone()).unwrap();
    let item = evidence(3);
    app.session().record(item.clone()).unwrap();
    assert_eq!(fresh.load_evidence(&item.id).unwrap().id, item.id, "an explicit open does not retain the prior attachment");
}

#[test]
fn usage_retains_a_busy_turn_once_and_never_replays_it_into_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.usage = Some(UsageClock::new(ws.identity().unwrap().clone()));
    let turn = AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 17,
        output_tokens: 9,
        tokens_unknown: true,
        cost_usd: Some(0.5),
        cost_is_estimate: false,
    };
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.record_usage(Some(&turn));
    let pending = worker.usage.as_ref().unwrap().pending.clone();
    assert!(pending.used_anything(), "the reported sample waits for the source reservation");
    drop(copy);
    worker.finish_usage().unwrap();
    let saved = ProjectUsage::read(&ws.root).known().unwrap();
    assert_eq!((saved.input_tokens, saved.output_tokens), (17, 9));
    assert_eq!((saved.cost_usd, saved.api_billed_usd, saved.priced, saved.tokens_incomplete), (0.5, 0.5, true, true));
    let run = saved.last_run.as_ref().expect("the retained turn also reaches this run's tally");
    assert_eq!((run.turns, run.input_tokens, run.output_tokens, run.tokens_incomplete), (1, 17, 9, true));
    assert!(saved.work_ms >= pending.work_ms);
    worker.record_usage(None);
    let again = ProjectUsage::read(&ws.root).known().unwrap();
    assert_eq!((again.tokens(), again.cost_usd), (saved.tokens(), saved.cost_usd), "a flushed turn is not counted twice");
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.record_usage(Some(&turn));
    drop(copy);
    ws.clone().delete().unwrap();
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    assert_eq!(worker.finish_usage().unwrap_err().code, ErrorCode::FileChanged);
    assert!(!replacement.root.join(craft_anything_engine::workspace::USAGE_FILE).exists());
}

#[test]
fn final_usage_failure_is_visible_without_acknowledging_or_charging_a_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.usage = Some(UsageClock::new(ws.identity().unwrap().clone()));
    worker.usage.as_mut().unwrap().record(Some(&AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 17,
        output_tokens: 9,
        tokens_unknown: false,
        cost_usd: Some(0.5),
        cost_is_estimate: false,
    }));
    let (tx, events) = std::sync::mpsc::channel();
    worker.tx = tx;
    worker.emit(RunEvent::Agent(AgentEvent::Error { message: "An earlier provider error".into(), remediation: None, log: None }));
    ws.clone().delete().unwrap();
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    let (ok, message) = worker.finish_records(true, "The builder finished.".into());
    assert!(!ok && message.contains("final usage could not be saved") && message.contains("saved totals may be incomplete"), "{message}");
    worker.emit(RunEvent::Finished { ok, message, paused: false });
    assert!(
        matches!(worker.feed.lock().unwrap().items().last(), Some(feed::FeedItem::Error { message, .. }) if message.contains("final usage could not be saved")),
        "an earlier adapter error cannot hide the final storage warning in the visible feed"
    );
    assert!(worker.usage.as_ref().unwrap().pending.used_anything(), "a rejected save cannot be acknowledged as durable");
    assert!(!events.try_iter().any(|event| matches!(event, RunEvent::UsageSaved { .. })));
    assert!(!replacement.root.join(craft_anything_engine::workspace::USAGE_FILE).exists());
}

#[test]
fn a_completed_turn_waits_for_its_checkpoint_but_cancellation_ends_retries() {
    for cancel in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Completed turn", "Build it", TargetRef::None).unwrap();
        let mut worker = check_worker(&ws, false);
        let stop = worker.stop.clone();
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        ws.manifest.last_reply = "The completed builder reply".into();
        ws.manifest.awaiting_check = true;
        let copy = ws.reserve_exclusive().unwrap();
        let (ws, result) = std::thread::scope(|scope| {
            let thread = scope.spawn(move || {
                let result = worker.save_completed_turn(&mut ws);
                (ws, result)
            });
            let waiting = events.recv_timeout(Duration::from_secs(10));
            if cancel {
                stop.cancel();
            }
            drop(copy);
            assert!(matches!(waiting, Ok(RunEvent::Step { step: Step::Build, text }) if text.contains("builder finished its turn")));
            thread.join().unwrap()
        });
        if cancel {
            assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
        } else {
            result.unwrap();
            let saved = Workspace::open(&ws.root).unwrap();
            assert!(saved.manifest.awaiting_check);
            assert_eq!(saved.manifest.last_reply, "The completed builder reply");
        }
        assert!(ws.manifest.awaiting_check, "the finished turn remains in its original in-memory checkpoint");
    }
}

#[test]
fn a_blank_note_creates_neither_a_waiting_prompt_nor_a_durable_handoff() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Blank note", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note(" \t\n".into(), " \t\n".into(), Vec::new());
    assert!(run.waiting().is_empty());
    let folder = notes::notes_dir(&ws.inbox_dir());
    for suffix in ["json", "prompt.json", "sending.json", "read.json"] {
        assert!(!folder.join(format!("{id}.{suffix}")).exists());
    }
    let mut worker = notes_worker(&ws, &run);
    assert!(worker.added(&mut ws.clone(), false, true).unwrap().is_none());
}

#[test]
fn stopping_a_busy_usage_flush_ends_its_wait_without_acknowledging_the_sample() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.usage = Some(UsageClock::new(ws.identity().unwrap().clone()));
    worker.usage.as_mut().unwrap().record(Some(&AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 17,
        output_tokens: 9,
        tokens_unknown: false,
        cost_usd: Some(0.5),
        cost_is_estimate: false,
    }));
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.stop.cancel();
    let pending = std::thread::scope(|scope| {
        let (tx, rx) = std::sync::mpsc::channel();
        scope.spawn(move || {
            assert_eq!(worker.finish_usage().unwrap_err().code, ErrorCode::TimedOut);
            let _ = tx.send(worker.usage.unwrap().pending);
        });
        let pending = rx.recv_timeout(Duration::from_secs(10));
        // Release the fixture even if the old, uncancellable loop is restored: its worker
        // can then exit before this assertion fails, rather than hanging the test process.
        drop(copy);
        pending
    })
    .expect("a stopped run must finish its current reservation attempt without retrying");
    assert_eq!((pending.input_tokens, pending.output_tokens, pending.cost_usd), (17, 9, 0.5));
    assert!(!ws.root.join(craft_anything_engine::workspace::USAGE_FILE).exists());
}

#[test]
fn deferred_usage_keeps_unreported_costs_held_and_retires_only_reported_costs() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Paid", "Build it", TargetRef::None).unwrap();
    ws.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
    let gate = ledger::SpendGate::for_project(ws.identity().unwrap());
    let mut worker = check_worker(&ws, false);
    worker.gate = Some(Arc::clone(&gate));
    worker.usage = Some(UsageClock::new(ws.identity().unwrap().clone()));
    let prices = std::collections::BTreeMap::from([(
        "fixture".into(),
        crate::config::Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) },
    )]);
    let settle = |cost| gate.reserve("fixture", 1_000_000, 0, &prices).unwrap().unwrap().settle(Some(cost));
    let turn = |cost_usd| AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 17,
        output_tokens: 9,
        tokens_unknown: false,
        cost_usd,
        cost_is_estimate: false,
    };

    // One request had a known price, but another did not: this turn's aggregate report
    // carries no cost. A copy delays its usage save until after a later, priced turn.
    settle(0.5);
    let copy = ws.reserve_exclusive().unwrap();
    worker.record_usage(Some(&turn(None)));
    drop(copy);
    settle(0.25);
    worker.record_usage(Some(&turn(Some(0.25))));
    assert_eq!(ProjectUsage::read(&ws.root).known().unwrap().api_billed_usd, 0.25);
    assert_eq!(ledger::reserved(&ws.root), Some(0.5), "the earlier report never included this cost");

    // A periodic time save can run after a request settles but before TurnDone. It must
    // neither drop that reservation nor make it impossible to retire when the report arrives.
    settle(0.125);
    worker.record_usage(None);
    assert_eq!(ledger::reserved(&ws.root), Some(0.625));
    worker.record_usage(Some(&turn(Some(0.125))));
    worker.finish_usage().unwrap();
    assert_eq!(ledger::reserved(&ws.root), Some(0.5));
    let saved = ProjectUsage::read(&ws.root).known().unwrap();
    assert_eq!((saved.input_tokens, saved.output_tokens, saved.api_billed_usd), (51, 27, 0.375));

    // A separate extractor's cost can wait for the copy until after the builder resumes.
    // The original gate must still be retired when its retained sample finally saves.
    let extractor = ledger::SpendGate::for_project(ws.identity().unwrap());
    extractor.reserve("fixture", 1_000_000, 0, &prices).unwrap().unwrap().settle(Some(0.25));
    worker.gate = Some(Arc::clone(&extractor));
    let copy = ws.reserve_exclusive().unwrap();
    worker.record_usage(Some(&turn(Some(0.25))));
    drop(copy);
    worker.gate = None;
    worker.finish_usage().unwrap();
    assert_eq!(ledger::reserved(&ws.root), Some(0.5));
    let saved = ProjectUsage::read(&ws.root).known().unwrap();
    assert_eq!((saved.input_tokens, saved.output_tokens, saved.api_billed_usd), (68, 36, 0.625));

    // The request itself can finish while the copy holds the project, before usage is
    // recorded. Retrying its settlement must not leave both the worst case and saved cost.
    let ticket = gate.reserve("fixture", 1_000_000, 0, &prices).unwrap().unwrap();
    let copy = ws.reserve_exclusive().unwrap();
    ticket.settle(Some(0.125));
    worker.gate = Some(Arc::clone(&gate));
    worker.record_usage(Some(&turn(Some(0.125))));
    drop(copy);
    worker.finish_usage().unwrap();
    assert_eq!(ledger::reserved(&ws.root), Some(0.5));
    let saved = ProjectUsage::read(&ws.root).known().unwrap();
    assert_eq!((saved.input_tokens, saved.output_tokens, saved.api_billed_usd), (85, 45, 0.75));
}

#[test]
fn a_saved_usage_batch_is_not_replayed_when_a_secondary_gate_rejects_cleanup() {
    let dir = tempfile::tempdir().unwrap();
    let original = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let retired_gate = ledger::SpendGate::for_project(original.identity().unwrap());
    original.clone().delete().unwrap();
    let replacement = Workspace::create_at(&original.root, "Replacement", "Keep its own usage", TargetRef::None, None).unwrap();
    let gate = ledger::SpendGate::for_project(replacement.identity().unwrap());
    let (mut worker, events) = check_worker_with_events(&replacement, false);
    let mut clock = UsageClock::new(replacement.identity().unwrap().clone());
    // The second cleanup is refused by the real generation guard after the first gate's
    // usage write. It cannot invalidate that write's receipt or cause its sample to replay.
    clock.gates = vec![Arc::clone(&gate), retired_gate];
    worker.usage = Some(clock);
    worker.gate = Some(gate);
    worker.record_usage(Some(&AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 7,
        output_tokens: 2,
        tokens_unknown: false,
        cost_usd: Some(0.25),
        cost_is_estimate: false,
    }));
    let saved = ProjectUsage::read(&replacement.root).known().unwrap();
    let attempt = saved.last_run_attempt().expect("the new run's turn was saved");
    assert_eq!(events.try_recv().unwrap(), RunEvent::TurnUsage { attempt: Some(attempt) });
    let clock = worker.usage.as_ref().unwrap();
    assert!(clock.started && !clock.pending());
    assert_eq!((clock.pending.tokens(), clock.pending.api_billed_usd, worker.spend.unsaved_billed_usd), (0, 0.0, 0.0));
    assert_eq!((saved.last_run.as_ref().unwrap().turns, saved.tokens(), saved.api_billed_usd), (1, 9, 0.25));

    worker.record_usage(None);
    assert_eq!(events.try_recv().unwrap(), RunEvent::UsageSaved { attempt: Some(attempt) });
    let after = ProjectUsage::read(&replacement.root).known().unwrap();
    assert_eq!(after.last_run_attempt(), Some(attempt), "cleanup does not replace the saved attempt");
    assert_eq!((after.last_run.as_ref().unwrap().turns, after.tokens(), after.api_billed_usd), (1, 9, 0.25), "the saved batch is not replayed");
}

#[test]
fn a_busy_note_poll_keeps_waiting_notes_and_a_deleted_owner_still_fails() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    let mut worker = check_worker(&ws, false);
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.relay_read_notes(&mut ws).expect("busy initial note polling must defer without stopping the build");
    drop(copy);
    let run = bare_run(&ws);
    run.add_note("A new request".into(), "A new request".into(), Vec::new());
    notes::claim(&notes::notes_dir(&ws.inbox_dir()));
    let mut worker = notes_worker(&ws, &run);
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    let before = worker.notes.lock().unwrap().len();
    assert!(before > 0);
    worker.relay_read_notes(&mut ws).unwrap();
    assert!(worker.notes.lock().unwrap().is_empty(), "a claimed note is not an unsent request");
    assert_eq!(worker.pending_read.len(), before, "its acknowledgement waits for the copy");
    drop(copy);
    worker.relay_read_notes(&mut ws).unwrap();
    assert!(worker.notes.lock().unwrap().is_empty());
    ws.clone().delete().unwrap();
    assert_ne!(worker.relay_read_notes(&mut ws).unwrap_err().code, ErrorCode::TimedOut);
}

/// Hold a real project lock after delivery is published, before acknowledgement reserves it.
struct CopyDuringNoteRelay {
    first: AtomicBool,
    exclusive: bool,
    held: Mutex<Option<craft_anything_engine::workspace::ProjectGuard>>,
}

impl CopyDuringNoteRelay {
    fn arm(self: &Arc<Self>, worker: &mut Worker, ws: &Workspace, shown: &str) {
        let copy = Arc::clone(self);
        let identity = ws.identity().unwrap().clone();
        let feed = Arc::clone(&worker.feed);
        let shown = shown.to_string();
        worker.wake = Wake::new(move || {
            let delivered = matches!(feed.lock().unwrap().items().last(), Some(feed::FeedItem::User(user)) if user.text() == shown);
            if delivered && copy.first.swap(false, Ordering::SeqCst) {
                *copy.held.lock().unwrap() = Some(if copy.exclusive { identity.reserve_exclusive().unwrap() } else { identity.reserve().unwrap() });
            }
        });
    }
}

impl TargetKind for CopyDuringNoteRelay {
    fn id(&self) -> &'static str {
        "fixture"
    }
    fn words(&self) -> KindWords {
        kind("website").words()
    }
    fn detect(&self, _cx: &DetectCx) -> Option<u32> {
        None
    }
    fn default_stack(&self, _cx: &DetectCx) -> &'static str {
        "fixture"
    }
    fn goal(&self) -> &'static str {
        "fixture"
    }
    fn checks(&self, _ws: &Workspace) -> Vec<Box<dyn Check>> {
        Vec::new()
    }
}

#[test]
fn note_relay_defers_a_copy_started_after_polling_without_consuming_or_replaying_notes() {
    for exclusive in [true, false] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        run.add_note("First request".into(), "First request".into(), Vec::new());
        run.add_note("Second request".into(), "Second request".into(), Vec::new());
        let claimed = notes::claim(&notes::notes_dir(&ws.inbox_dir()));
        assert_eq!(claimed.len(), 2);
        let mut worker = notes_worker(&ws, &run);
        let kind = Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(true), exclusive, held: Mutex::new(None) });
        worker.self_check = Some((kind.clone(), 1.0));
        kind.arm(&mut worker, &ws, "Second request");
        worker.relay_read_notes(&mut ws).expect("a copy begun after note polling must defer without stopping the build");
        assert!(worker.notes.lock().unwrap().is_empty(), "already delivered notes cannot return to the unsent queue");
        assert_eq!(worker.pending_read.len(), 2, "a busy stage keeps both acknowledgements pending");
        assert_eq!(worker.taken_in_turn.len(), 2, "a lost conversation can still return what its hook already took");
        drop(kind.held.lock().unwrap().take());
        worker.relay_read_notes(&mut ws).unwrap();
        assert!(worker.notes.lock().unwrap().is_empty());
        assert_eq!(worker.taken_in_turn.len(), 2);
        worker.relay_read_notes(&mut ws).unwrap();
        assert_eq!(worker.taken_in_turn.len(), 2, "retrying does not replay acknowledged notes");
    }
}

#[test]
fn unsent_notes_survive_a_busy_cleanup_and_are_consumed_only_after_send() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Pending notes", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    let id = run.add_note("Keep this memory-only request".into(), "Keep this request".into(), Vec::new());
    let first = run.waiting().pop().unwrap();
    assert!(!notes::notes_dir(&ws.inbox_dir()).join(format!("{id}.json")).exists(), "the busy hand-over left only the in-memory note");
    let mut worker = notes_worker(&ws, &run);
    let (tx, rx) = std::sync::mpsc::channel();
    worker.tx = tx;
    let later = Note { id: id + 1, text: "And this later request".into(), shown: "Later request".into(), ..first.clone() };
    let pending = worker.take_pending_notes().unwrap();
    assert!(run.waiting().is_empty(), "the later note arrives after the batch is drained");
    worker.notes.lock().unwrap().push(later.clone());
    let error = match worker.prepare_notes(&mut ws, true, true, pending) {
        Err(error) => error,
        Ok(_) => panic!("cleanup must wait for the active copy"),
    };
    assert_eq!(error.code, ErrorCode::TimedOut);
    drop(copy);
    assert_eq!(run.waiting(), [first.clone(), later.clone()], "failed cleanup restores older notes ahead of new arrivals");
    assert!(!rx.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "unsent notes must not appear as delivered");
    let invalid = notes::notes_dir(&ws.inbox_dir()).join(format!("{id}.json"));
    std::fs::create_dir_all(&invalid).unwrap();
    assert!(worker.added(&mut ws, true, true).is_err(), "an undeletable hand-over cannot count as owning the note");
    assert_eq!(run.waiting(), [first.clone(), later.clone()]);
    std::fs::remove_dir(&invalid).unwrap();
    let added = worker.added(&mut ws, true, true).unwrap().unwrap();
    assert!(added.prompt.contains(&first.text) && added.prompt.contains(&later.text));
    assert!(!rx.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "preparing a prompt does not deliver it");
    deliver_added(&mut worker, &mut ws, &added);
    drop(added);
    assert!(run.waiting().is_empty(), "an accepted prompt consumes its batch instead of restoring it");
    assert_eq!(rx.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 2, "each accepted note is published once");
}

#[test]
fn the_last_claimed_notes_are_acknowledged_when_no_prompt_remains() {
    use craft_anything_engine::questions::{self, AskedQuestion};
    use craft_anything_engine::workspace::WebsiteLanguage;

    for stage in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
        let website = kind("website");
        website.record_requests(&mut ws, &[]).unwrap();
        let asked = AskedQuestion { deep: false, ..AskedQuestion::new("What should stay?".into(), "The layout.".into(), true, "Fixture".into(), None, 0) };
        questions::add(&ws, asked).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note("Translate the site into German".into(), "Translate the site into German".into(), Vec::new());
        let note_dir = notes::notes_dir(&ws.inbox_dir());
        assert_eq!(notes::claim(&note_dir).len(), 1);
        assert_eq!(questions::untold(&ws, false).len(), 1);
        let mut worker = notes_worker(&ws, &run);
        let during_ack = Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(true), exclusive: false, held: Mutex::new(None) });
        let selected: Arc<dyn TargetKind> = if stage == 2 { during_ack.clone() } else { website };
        worker.self_check = Some((selected, 90.0));
        if stage == 2 {
            during_ack.arm(&mut worker, &ws, "Translate the site into German");
        }
        if stage == 1 {
            let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
            worker.relay_read_notes(&mut ws).unwrap();
            assert!(run.waiting().is_empty());
            assert!(worker.added(&mut ws, false, true).unwrap().is_none());
            assert_eq!(worker.pending_read.len(), 1, "busy acknowledgements stay separate from unsent requests");
            assert!(notes::was_read(&note_dir, id));
            drop(copy);
        }
        if stage == 2 {
            assert!(worker.added(&mut ws, false, true).unwrap().is_none());
            assert!(run.waiting().is_empty());
            assert_eq!(worker.pending_read.len(), 1, "a busy Just-ask acknowledgement must retain its delivered notes");
            assert!(notes::was_read(&note_dir, id));
            assert_eq!(questions::untold(&ws, false).len(), 1, "the question is not acknowledged while its reservation is busy");
            drop(during_ack.held.lock().unwrap().take());
        }
        assert!(worker.added(&mut ws, false, true).unwrap().is_none());
        assert!(worker.pending_read.is_empty(), "a final no-prompt result must acknowledge delivered notes");
        assert!(!notes::was_read(&note_dir, id));
        assert!(questions::untold(&ws, false).is_empty(), "the hook also delivered the attached Just-ask answers");
        if stage != 2 {
            assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
        }
        assert!(run.take_notes().is_empty(), "acknowledgement never requeues an already delivered note");
    }
}

#[test]
fn a_ready_run_finishes_the_last_busy_hook_acknowledgement_and_can_still_stop() {
    use crate::agent::tests::Scripted;
    use crate::agent::{ApiConversation, EngineHost, LoopConfig, ModelSlot};
    use craft_anything_engine::questions::{self, AskedQuestion};
    use craft_anything_engine::workspace::WebsiteLanguage;

    struct LastNoteCheck {
        notes: Arc<Mutex<Vec<Note>>>,
        note: Note,
    }
    impl Check for LastNoteCheck {
        fn id(&self) -> &'static str {
            "last-note"
        }
        fn run(&self, cx: &mut CheckCx) -> Result<CheckResult, ToolError> {
            let dir = notes::notes_dir(&cx.ws.inbox_dir());
            notes::hand_over_note(&dir, &self.note, &self.note.text, false)?;
            self.notes.lock().unwrap().push(self.note.clone());
            assert_eq!(notes::claim(&dir), std::slice::from_ref(&self.note.text));
            Ok(CheckResult::new(self.id(), cx.round, true, "The build works."))
        }
    }
    struct LastNoteKind {
        notes: Arc<Mutex<Vec<Note>>>,
        note: Note,
        copy: Arc<CopyDuringNoteRelay>,
        deferred: AtomicBool,
        finishing: Mutex<Option<std::sync::mpsc::Sender<()>>>,
    }
    impl TargetKind for LastNoteKind {
        fn id(&self) -> &'static str {
            "last-note-kind"
        }
        fn words(&self) -> KindWords {
            kind("website").words()
        }
        fn detect(&self, _: &DetectCx) -> Option<u32> {
            Some(u32::MAX)
        }
        fn default_stack(&self, _: &DetectCx) -> &'static str {
            "Rust (console)"
        }
        fn goal(&self) -> &'static str {
            "a website"
        }
        fn checks(&self, _: &Workspace) -> Vec<Box<dyn Check>> {
            if self.copy.held.lock().unwrap().is_some() {
                self.deferred.store(true, Ordering::SeqCst);
                if let Some(tx) = self.finishing.lock().unwrap().take() {
                    tx.send(()).unwrap();
                }
            }
            vec![Box::new(LastNoteCheck { notes: self.notes.clone(), note: self.note.clone() })]
        }
        fn record_requests_reserved(
            &self,
            ws: &mut Workspace,
            requests: &[&str],
            guard: &craft_anything_engine::workspace::ProjectGuard,
        ) -> Result<(), ToolError> {
            kind("website").record_requests_reserved(ws, requests, guard)
        }
    }

    for stopped in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.capture_dir()).unwrap();
        ws.manifest.stack = "Rust (console)".into();
        ws.manifest.capture_deep = Some(false);
        ws.manifest.awaiting_check = true;
        ws.save().unwrap();
        let asked = AskedQuestion { deep: false, ..AskedQuestion::new("What should stay?".into(), "The layout.".into(), true, "Fixture".into(), None, 0) };
        questions::add(&ws, asked.clone()).unwrap();
        let mut worker = check_worker(&ws, false);
        let stop = worker.stop.clone();
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let (tx, ready) = std::sync::mpsc::channel();
        let last = Arc::new(LastNoteKind {
            notes: worker.notes.clone(),
            note: Note {
                id: 901,
                text: "Translate the site into German".into(),
                shown: "Translate the site into German".into(),
                pictures: Vec::new(),
                questions: vec![asked],
                added: std::time::SystemTime::now(),
            },
            copy: Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(true), exclusive: true, held: Mutex::new(None) }),
            deferred: AtomicBool::new(false),
            finishing: Mutex::new(Some(tx)),
        });
        last.copy.arm(&mut worker, &ws, &last.note.shown);
        let seen = Arc::default();
        let slot = ModelSlot {
            name: "Scripted".into(),
            model: Box::new(Scripted { turns: Default::default(), seen: Arc::clone(&seen) }),
            local: true,
            effort: None,
            max_turns: 10,
            context_tokens: 0,
            tools: Default::default(),
        };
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
        let mut opts = RunOptions::default();
        opts.kinds.register(last.clone());
        let (result, worker, ws) = std::thread::scope(|scope| {
            let running = scope.spawn(move || {
                let result = worker.run(&mut ws, entry, Some(api), None, super::super::KeptHistory { in_mode: true, elsewhere: false }, &opts);
                (result, worker, ws)
            });
            let finishing = ready.recv_timeout(Duration::from_secs(15));
            if stopped || finishing.is_err() {
                stop.cancel();
            }
            drop(last.copy.held.lock().unwrap().take());
            let result = running.join().unwrap();
            finishing.expect("the final no-prompt acknowledgement must meet the copy reservation");
            result
        });
        assert!(seen.lock().unwrap().is_empty(), "a hook-delivered note never starts another prompt");
        assert!(worker.notes.lock().unwrap().is_empty());
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);
        if stopped {
            assert_eq!(result.unwrap_err().code, ErrorCode::Cancelled);
            assert_ne!(Workspace::open(&ws.root).unwrap().manifest.status, Status::Ready);
            assert_eq!(questions::untold(&ws, false).is_empty(), worker.pending_read.is_empty(), "an acknowledgement may finish while cancellation waits");
        } else {
            result.unwrap();
            assert!(last.deferred.load(Ordering::SeqCst), "success must follow an observed busy terminal acknowledgement");
            assert!(worker.pending_read.is_empty(), "success cannot drop the last deferred acknowledgement");
            assert!(questions::untold(&ws, false).is_empty());
            assert!(!notes::was_read(&notes::notes_dir(&ws.inbox_dir()), 901));
            let saved = Workspace::open(&ws.root).unwrap();
            assert_eq!(saved.manifest.status, Status::Ready);
            assert_eq!(saved.manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
        }
    }
}

#[test]
fn older_hook_settings_finish_before_a_newer_prompt_including_busy_acknowledgement() {
    use craft_anything_engine::workspace::WebsiteLanguage;

    for busy in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        run.add_note("Translate the site into German".into(), "Translate the site into German".into(), Vec::new());
        assert_eq!(notes::claim(&notes::notes_dir(&ws.inbox_dir())).len(), 1);
        let newer = run.add_note("Translate the site into Spanish".into(), "Translate the site into Spanish".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let copy = Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(busy), exclusive: true, held: Mutex::new(None) });
        worker.self_check = Some((kind("website"), 90.0));
        copy.arm(&mut worker, &ws, "Translate the site into German");
        let first = worker.added(&mut ws, false, true);
        let added = if busy {
            assert!(matches!(first, Err(ref error) if error.code == ErrorCode::TimedOut), "a newer request waits for the old acknowledgement");
            assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [newer]);
            assert_eq!(worker.pending_read.len(), 1);
            drop(copy.held.lock().unwrap().take());
            worker.added(&mut ws, false, true).unwrap().unwrap()
        } else {
            first.unwrap().unwrap()
        };
        assert!(worker.pending_read.is_empty());
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "es".into() }));
        worker.relay_read_notes(&mut ws).unwrap();
        assert_eq!(
            Workspace::open(&ws.root).unwrap().manifest.website_language,
            Some(WebsiteLanguage::Requested { tag: "es".into() }),
            "late cleanup cannot overwrite the newer setting"
        );
        deliver_added(&mut worker, &mut ws, &added);
        drop(added);
        assert!(run.take_notes().is_empty());
    }
}

#[test]
fn a_newer_prepared_note_survives_a_restart_after_an_older_hook_ack_times_out() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Pending notes", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    run.add_note("The earlier hook request".into(), "Earlier".into(), Vec::new());
    let note_dir = notes::notes_dir(&ws.inbox_dir());
    assert_eq!(notes::claim(&note_dir).len(), 1);
    let newer = run.add_note("Keep the newer request".into(), "Newer".into(), vec![PathBuf::from("pictures/newer.png")]);
    let expected = notes::Carried::from(run.waiting().iter().find(|note| note.id == newer).unwrap()).note;
    let mut worker = notes_worker(&ws, &run);
    let kind = Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(true), exclusive: true, held: Mutex::new(None) });
    worker.self_check = Some((kind.clone(), 90.0));
    kind.arm(&mut worker, &ws, "Earlier");
    let result = worker.added(&mut ws, false, true);
    assert!(matches!(result, Err(error) if error.code == ErrorCode::TimedOut));
    assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [newer]);
    assert_eq!(worker.pending_read.len(), 1);
    assert!(notes::claim(&note_dir).is_empty(), "the hook cannot steal a locally prepared request");
    drop(kind.held.lock().unwrap().take());
    drop(worker);
    drop(run);
    assert_eq!(notes::take_left(&note_dir, true), [expected], "closing the app must not lose an originally durable unaccepted request");
}

#[test]
fn a_refused_fresh_session_returns_the_lost_sessions_notes_once() {
    struct LostThenRefused {
        attempts: usize,
        empty_first: bool,
        lost: bool,
    }
    impl Conversation for LostThenRefused {
        fn send(&mut self, text: &str) {
            let _ = self.try_send(text);
        }
        fn try_send(&mut self, _: &str) -> Result<(), ToolError> {
            self.attempts += 1;
            self.lost = false;
            if self.attempts == 2 + usize::from(self.empty_first) {
                return Err(ToolError::invalid("The fresh worker could not start."));
            }
            Ok(())
        }
        fn session_lost(&self) -> bool {
            self.lost
        }
        fn last_turn_empty(&self) -> bool {
            self.empty_first && self.attempts == 1
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            self.lost = !self.last_turn_empty();
            let mut events = Vec::new();
            if self.lost {
                events.push(AgentEvent::Error { message: "The saved session is gone.".into(), remediation: None, log: None });
            }
            events.push(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            });
            events
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    for (empty_first, busy_fresh_cap) in [(false, false), (true, false), (false, true)] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Fresh session", "Build it", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note("Keep this unreceived request".into(), "Keep the request".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let held: Arc<Mutex<Option<craft_anything_engine::workspace::ProjectGuard>>> = Arc::default();
        if busy_fresh_cap {
            worker.spend.cap = Some(Arc::new(AtomicU64::new(crate::cli_agents::NO_SPENDING_CAP)));
            worker.spend.agent_on_key = true;
            worker.gate = Some(ledger::SpendGate::for_project(ws.identity().unwrap()));
            let held = Arc::clone(&held);
            let feed = Arc::clone(&worker.feed);
            let identity = ws.identity().unwrap().clone();
            let first = AtomicBool::new(true);
            worker.wake = Wake::new(move || {
                let fresh = matches!(feed.lock().unwrap().items().last(), Some(feed::FeedItem::Step { text, .. }) if text.contains("Starting a new one"));
                if fresh && first.swap(false, Ordering::SeqCst) {
                    *held.lock().unwrap() = Some(identity.reserve_exclusive().unwrap());
                }
            });
        }
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let mut agent = LostThenRefused { attempts: 0, empty_first, lost: false };
        let error = worker
            .builder_turn(&mut ws, &mut agent, &added.prompt, false, Some("Fresh project context".into()), &mut AppFingerprintCache::default())
            .unwrap_err();
        if busy_fresh_cap {
            assert_eq!(error.code, ErrorCode::TimedOut);
            assert!(error.message.contains("could not be saved for a restart"));
            assert_eq!(agent.attempts, 1, "the fresh cap failed before a new adapter accepted the old notes");
            drop(held.lock().unwrap().take());
            assert!(worker.finish_note_returns().unwrap(), "completion retries the confirmed return after the copy releases its owner");
        } else {
            assert_eq!(error.message, "The fresh worker could not start.");
            assert_eq!(agent.attempts, 2 + usize::from(empty_first));
        }
        drop(added);
        assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [id]);
        let again = worker.added(&mut ws, false, true).unwrap().unwrap();
        deliver_added(&mut worker, &mut ws, &again);
        drop(again);
        assert!(run.take_notes().is_empty());
        assert_eq!(
            events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(),
            1,
            "a refused fresh submission does not duplicate delivery on resend"
        );
    }
}

#[test]
fn pause_completion_retries_confirmed_returns_after_its_status_waits_for_a_copy() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Paused return", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note("Keep these unreceived instructions".into(), "Original request".into(), Vec::new());
    let folder = notes::notes_dir(&ws.inbox_dir());
    assert_eq!(notes::claim(&folder).len(), 1);
    let mut worker = notes_worker(&ws, &run);
    worker.relay_read_notes(&mut ws).unwrap();
    let copy = ws.reserve_exclusive().unwrap();
    let error = worker.give_back_taken(&ws, ToolError::cancelled());
    assert!(error.message.contains("could not be saved for a restart"));
    worker.stop.cancel();
    let (tx, events) = std::sync::mpsc::channel();
    worker.tx = tx;
    let (ok, message, paused) = std::thread::scope(|scope| {
        let thread = scope.spawn(move || {
            let (ok, message, paused) = run_outcome_reporting(Ok(Err(error)), &mut ws, |event| worker.emit(event));
            let (ok, message) = worker.finish_records(ok, message);
            (ok, message, paused)
        });
        let waiting = events.recv_timeout(Duration::from_secs(10));
        drop(copy);
        assert!(matches!(waiting, Ok(RunEvent::Step { text, .. }) if text.contains("before saving the paused status")));
        thread.join().unwrap()
    });
    assert!(!ok && paused && message.contains("returned instructions have now been saved"), "{message}");
    assert!(run.returned_notes.lock().unwrap().pending.is_empty());
    drop(run);
    let (waiting, read) = notes::recover(&folder, &[]).unwrap();
    assert!(read.is_empty(), "the old hook receipt is retired only after the return is saved");
    assert_eq!(waiting.iter().map(|note| note.id).collect::<Vec<_>>(), [id]);
    assert!(waiting[0].delivered, "completion does not add another feed delivery on restart");
}

#[test]
fn completion_cannot_claim_an_unmatched_return_was_saved() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Missing return payload", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let mut worker = notes_worker(&ws, &run);
    worker.returned_notes.lock().unwrap().pending.insert(7, notes::ReturnProgress::default());
    let (ok, message) = worker.finish_records(true, "The builder finished.".into());
    assert!(!ok && message.contains("returned instructions could not be saved"), "{message}");
    assert!(!message.contains("have now been saved"));
    assert!(worker.returned_notes.lock().unwrap().pending.contains_key(&7), "a missing payload cannot release the unresolved ownership record");
}

#[test]
fn cancellation_during_a_pre_submit_scan_preserves_the_unreceived_notes() {
    struct Empty {
        sends: usize,
    }
    impl Conversation for Empty {
        fn send(&mut self, _: &str) {
            self.sends += 1;
        }
        fn last_turn_empty(&self) -> bool {
            true
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            vec![AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            }]
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    for retry in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Cancelled scan", "Build it", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note("Keep this request".into(), "Keep this request".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let mut agent = Empty { sends: 0 };
        let mut fingerprints = AppFingerprintCache::default();
        let mut scans = 0;
        let error = worker
            .builder_turn_scanning(&mut ws, &mut agent, &added.prompt, false, None, |ws, stop| {
                scans += 1;
                if scans == if retry { 3 } else { 1 } {
                    stop.cancel();
                }
                fingerprints.scan(ws, stop)
            })
            .unwrap_err();
        assert_eq!(error.code, ErrorCode::Cancelled);
        assert_eq!(agent.sends, usize::from(retry), "the cancelled scan cannot start another turn");
        drop(added);
        assert_eq!(
            run.take_notes().iter().map(|note| note.id).collect::<Vec<_>>(),
            [id],
            "notes remain available before the first send and after an empty attempt"
        );
    }
}

#[test]
fn cancellation_during_a_post_turn_scan_returns_the_accepted_notes_and_their_answers() {
    use craft_anything_engine::questions::{self, AskedQuestion};

    struct Empty {
        sends: usize,
    }
    impl Conversation for Empty {
        fn send(&mut self, _: &str) {
            self.sends += 1;
        }
        fn last_turn_empty(&self) -> bool {
            true
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            vec![AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            }]
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Cancelled scan", "Build it", TargetRef::None).unwrap();
    std::fs::create_dir_all(ws.app_dir()).unwrap();
    let asked = AskedQuestion { deep: false, ..AskedQuestion::new("What should stay?".into(), "The layout.".into(), true, "Fixture".into(), None, 0) };
    questions::add(&ws, asked).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note("Keep this request".into(), "Keep this request".into(), Vec::new());
    let mut worker = notes_worker(&ws, &run);
    let (tx, events) = std::sync::mpsc::channel();
    worker.tx = tx;
    let added = worker.added(&mut ws, false, true).unwrap().unwrap();
    let mut agent = Empty { sends: 0 };
    let mut fingerprints = AppFingerprintCache::default();
    let mut scans = 0;
    let result = worker.builder_turn_scanning(&mut ws, &mut agent, &added.prompt, false, None, |ws, stop| {
        scans += 1;
        if scans == 2 {
            stop.cancel();
        }
        fingerprints.scan(ws, stop)
    });
    if result.is_ok() {
        questions::mark_told(&ws, &added.questions).unwrap();
    }
    assert_eq!(result.expect_err("a cancelled scan cannot masquerade as changed files").code, ErrorCode::Cancelled);
    assert_eq!((scans, agent.sends), (2, 1), "the accepted empty turn is not retried after cancellation");
    drop(added);
    let returned = run.try_take_notes().unwrap();
    assert_eq!(returned.iter().map(|note| note.id).collect::<Vec<_>>(), [id]);
    assert_eq!(returned[0].questions.len(), 1);
    assert_eq!(questions::untold(&ws, false).len(), 1, "the caller cannot acknowledge answers after a cancelled turn");
    assert!(run.waiting().is_empty());
    assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);

    let (waiting, read) = notes::recover(&notes::notes_dir(&ws.inbox_dir()), &[]).unwrap();
    assert!(read.is_empty());
    assert_eq!(waiting.len(), 1, "closing after Pause must retain the accepted empty turn's unreceived note");
    assert_eq!(waiting[0].note, notes::Carried::from(&returned[0]).note);
    assert!(waiting[0].delivered, "the already recorded feed delivery travels with the durable return");
    let restarted = bare_run(&Workspace::open(&ws.root).unwrap());
    restarted.restore_waiting(waiting).unwrap();
    let mut next = notes_worker(&ws, &restarted);
    let (tx, resumed_events) = std::sync::mpsc::channel();
    next.tx = tx;
    let added = next.added(&mut ws, false, true).unwrap().unwrap();
    deliver_added(&mut next, &mut ws, &added);
    drop(added);
    assert!(restarted.waiting().is_empty());
    assert!(!resumed_events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "resending after restart cannot duplicate the feed row");
}

#[test]
fn a_paused_hook_acknowledgement_survives_restart_without_resending_its_note() {
    use craft_anything_engine::questions::{self, AskedQuestion};
    use craft_anything_engine::workspace::WebsiteLanguage;

    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
    let asked = AskedQuestion { deep: false, ..AskedQuestion::new("What should stay?".into(), "The layout.".into(), true, "Fixture".into(), None, 0) };
    questions::add(&ws, asked).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note("Translate the site into German".into(), "Translate the site into German".into(), Vec::new());
    let note_dir = notes::notes_dir(&ws.inbox_dir());
    assert_eq!(notes::claim(&note_dir).len(), 1);
    let mut worker = notes_worker(&ws, &run);
    worker.self_check = Some((kind("website"), 90.0));
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.relay_read_notes(&mut ws).unwrap();
    assert_eq!(worker.pending_read.len(), 1);
    worker.stop.cancel();
    assert_eq!(worker.finish_read_notes(&mut ws).unwrap_err().code, ErrorCode::Cancelled);
    drop(worker);
    drop(run);
    drop(copy);

    let (waiting, read) = notes::recover(&note_dir, &[]).unwrap();
    assert!(waiting.is_empty(), "the hook already received this request");
    assert_eq!(read.len(), 1);
    assert_eq!(read[0].note.id, id);
    assert_eq!(read[0].note.questions.len(), 1, "recovery retains the exact attached answer identity");
    assert!(notes::was_read(&note_dir, id), "loading the acknowledgement does not consume its receipt");
    assert_eq!(questions::untold(&ws, false).len(), 1);
    let mut next = check_worker(&ws, false);
    next.self_check = Some((kind("website"), 90.0));
    next.pending_read = read;
    let (tx, events) = std::sync::mpsc::channel();
    next.tx = tx;
    next.finish_read_notes(&mut ws).unwrap();
    assert!(next.pending_read.is_empty());
    assert!(questions::untold(&ws, false).is_empty());
    assert!(!notes::was_read(&note_dir, id));
    assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
    assert!(!events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "resuming bookkeeping neither resends nor republishes the delivered note");
}

#[test]
fn a_failed_durable_withdrawal_keeps_the_request_and_reports_the_error() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Withdraw", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note("Keep this if withdrawal fails".into(), "Keep this".into(), Vec::new());
    let note_dir = notes::notes_dir(&ws.inbox_dir());
    assert!(notes::take_for_prompt(&note_dir, id).unwrap());
    let path = note_dir.join(format!("{id}.prompt.json"));
    let saved = std::fs::read(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(run.try_unsend(id).is_err());
    assert_eq!(run.waiting().len(), 1, "a failed removal cannot report a successful take-back");
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, saved).unwrap();
    assert_eq!(run.try_unsend(id).unwrap().unwrap().id, id);
    assert!(notes::take_left(&note_dir, true).is_empty(), "the withdrawn request cannot come back after restart");
    let memory_only = run.add_note("A request with no file".into(), "Memory only".into(), Vec::new());
    std::fs::remove_file(note_dir.join(format!("{memory_only}.json"))).unwrap();
    assert_eq!(run.try_unsend(memory_only).unwrap().unwrap().id, memory_only, "absence still allows withdrawal of a memory-only note");

    let delivered = run.add_note("Another worker already received this".into(), "Already received".into(), Vec::new());
    let kept = run.waiting();
    assert_eq!(notes::claim(&note_dir), ["Another worker already received this"]);
    notes::finish_acknowledgement(&note_dir, &notes::Carried::from(&kept[0])).unwrap();
    assert!(!notes::was_read_checked(&note_dir, delivered).unwrap(), "the other worker completed its hook acknowledgement");
    assert!(run.try_unsend(delivered).unwrap().is_none(), "a cleaned-up hook receipt cannot be reported as a successful withdrawal");
    assert_eq!(run.waiting(), kept, "a retained window keeps its delivered note until its normal acknowledgement path handles it");
}

#[test]
fn every_builder_submission_reserves_its_owner_even_without_pending_notes() {
    struct Submitted {
        owner: craft_anything_engine::workspace::ProjectIdentity,
        sends: usize,
    }
    impl Conversation for Submitted {
        fn send(&mut self, _: &str) {
            assert!(matches!(self.owner.reserve_exclusive(), Err(error) if error.code == ErrorCode::TimedOut));
            self.sends += 1;
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            let _available_after_spawn = self.owner.reserve_exclusive().unwrap();
            vec![AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 1,
                output_tokens: 1,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            }]
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    for retry in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
        let mut worker = check_worker(&ws, false);
        let mut agent = Submitted { owner: ws.identity().unwrap().clone(), sends: 0 };
        worker.converse_turn(&mut ws, &mut agent, "A current request", retry, false).unwrap();
        assert_eq!(agent.sends, 1);
        ws.clone().delete().unwrap();
        let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
        assert_eq!(worker.converse_turn(&mut ws, &mut agent, "A stale retry", retry, false).unwrap_err().code, ErrorCode::FileChanged);
        assert_eq!(agent.sends, 1, "the replacement cannot become the original run's working directory");
        assert!(!replacement.app_dir().exists());
    }
}

#[test]
fn two_empty_builder_attempts_return_prepared_notes_but_a_successful_retry_consumes_once() {
    #[derive(Clone, Copy)]
    enum Second {
        Empty,
        Reply,
        Refused,
        Cancelled,
        AcceptedFailure,
    }
    struct EmptyThenReply {
        attempts: usize,
        sent: Vec<String>,
        second: Second,
    }
    impl Conversation for EmptyThenReply {
        fn send(&mut self, text: &str) {
            let _ = self.try_send(text);
        }
        fn try_send(&mut self, text: &str) -> Result<(), ToolError> {
            self.attempts += 1;
            if self.attempts == 2 {
                match self.second {
                    Second::Refused => return Err(ToolError::invalid("The second prompt was refused.")),
                    Second::Cancelled => return Err(ToolError::new(ErrorCode::Cancelled, "Stopped before accepting another prompt.")),
                    _ => {}
                }
            }
            self.sent.push(text.into());
            Ok(())
        }
        fn last_turn_empty(&self) -> bool {
            matches!(self.second, Second::Empty) || self.sent.len() == 1
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            let mut events = Vec::new();
            if !self.last_turn_empty() {
                events.push(if matches!(self.second, Second::AcceptedFailure) {
                    AgentEvent::Error { message: "The accepted turn failed.".into(), remediation: None, log: None }
                } else {
                    AgentEvent::TextDelta { text: "Built it.".into() }
                });
            }
            events.push(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            });
            events
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    for second in [Second::Empty, Second::Reply, Second::Refused, Second::Cancelled, Second::AcceptedFailure] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Empty turns", "Build it", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.app_dir()).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note("Keep the unreceived request".into(), "Keep this request".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let mut agent = EmptyThenReply { attempts: 0, sent: Vec::new(), second };
        let result = worker.builder_turn(&mut ws, &mut agent, &added.prompt, false, None, &mut AppFingerprintCache::default());
        assert_eq!(agent.attempts, 2, "the same builder invocation retries an empty result once");
        assert_eq!(agent.sent.len(), if matches!(second, Second::Refused | Second::Cancelled) { 1 } else { 2 });
        assert!(agent.sent.iter().all(|text| text == &added.prompt));
        drop(added);
        match second {
            Second::Reply => {
                assert_eq!(result.unwrap(), "Built it.");
                assert!(run.take_notes().is_empty());
            }
            Second::AcceptedFailure => {
                assert_eq!(result.unwrap_err().message, "The accepted turn failed.");
                assert!(run.take_notes().is_empty(), "an accepted retry's failure must not replay its request");
            }
            _ => {
                assert_eq!(
                    result.unwrap_err().message,
                    match second {
                        Second::Empty => EMPTY_TURN,
                        Second::Refused => "The second prompt was refused.",
                        _ => "Stopped before accepting another prompt.",
                    }
                );
                assert_eq!(run.take_notes().iter().map(|note| note.id).collect::<Vec<_>>(), [id], "two empty attempts must return their prepared notes");
            }
        }
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1, "one invocation records its accepted request once");
        assert!(run.returned_notes.lock().unwrap().displayed.is_empty());
    }
}

#[test]
fn refused_api_submissions_preserve_notes_until_send_or_retry_is_accepted() {
    use crate::agent::tests::mailbox_conversation;

    for retry in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Refused prompt", "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note("Keep the refused request".into(), "Keep this request".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let (mut closed, requests, _output) = mailbox_conversation();
        drop(requests);
        let error = worker.converse_turn(&mut ws, &mut closed, &added.prompt, retry, false).unwrap_err();
        assert_eq!(error.message, "The assistant isn't running any more.");
        assert!(closed.poll().is_empty(), "a checked refusal must not leave turn events for the next attempt");
        assert!(!closed.is_busy());
        closed.send("event-only send");
        assert_eq!(closed.poll().iter().filter(|event| matches!(event, AgentEvent::Error { .. })).count(), 1);
        closed.retry("event-only retry");
        assert_eq!(closed.poll().iter().filter(|event| matches!(event, AgentEvent::Error { .. })).count(), 1);
        drop(added);
        assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [id], "a locally refused submission must keep its prepared notes");
        assert!(notes::notes_dir(&ws.inbox_dir()).join(format!("{id}.prompt.json")).is_file(), "the refused request also remains durable");
        assert!(!events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })));

        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let (mut accepted, requests, output) = mailbox_conversation();
        output
            .send(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            })
            .unwrap();
        worker.converse_turn(&mut ws, &mut accepted, &added.prompt, retry, false).unwrap();
        assert_eq!(requests.try_recv().unwrap().0, (!retry).then(|| added.prompt.clone()));
        drop(added);
        assert!(run.take_notes().is_empty(), "an accepted send or retry consumes its prepared batch");
        assert!(notes::take_left(&notes::notes_dir(&ws.inbox_dir()), true).is_empty(), "an accepted send or retry cannot replay after restarting");
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);
    }
}

#[test]
fn local_acceptance_and_durable_receipts_share_the_copy_reservation() {
    struct Accepted {
        identity: craft_anything_engine::workspace::ProjectIdentity,
        dir: PathBuf,
        broken_receipt: Option<u64>,
        sends: usize,
    }
    impl Conversation for Accepted {
        fn send(&mut self, text: &str) {
            self.try_send(text).unwrap();
        }
        fn try_send(&mut self, _: &str) -> Result<(), ToolError> {
            self.sends += 1;
            assert_eq!(self.sends, 1, "receipt failures cannot start a fresh conversation for an accepted prompt");
            assert!(
                matches!(self.identity.reserve_exclusive(), Err(error) if error.code == ErrorCode::TimedOut),
                "acceptance must still own the project reservation"
            );
            if let Some(id) = self.broken_receipt {
                std::fs::create_dir(self.dir.join(format!("{id}.accepted.json"))).unwrap();
            }
            Ok(())
        }
        fn session_lost(&self) -> bool {
            self.broken_receipt.is_some()
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            let _copy = self.identity.reserve_exclusive().unwrap();
            assert!(notes::take_left(&self.dir, true).is_empty(), "the first copy after acceptance cannot recover an accepted prompt");
            vec![AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            }]
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }

    for damaged in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Acceptance", "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        let first = run.add_note("The first request".into(), "First".into(), Vec::new());
        let second = run.add_note("The second request".into(), "Second".into(), Vec::new());
        let mut worker = notes_worker(&ws, &run);
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        let note_dir = notes::notes_dir(&ws.inbox_dir());
        let mut agent = Accepted { identity: ws.identity().unwrap().clone(), dir: note_dir.clone(), broken_receipt: damaged.then_some(first), sends: 0 };
        let result = worker.turn_with_wait(&mut ws, &mut agent, &added.prompt, false, Some("Fresh context".into()), |_, _| panic!("no retry is due"));
        if damaged {
            assert!(result.is_err(), "the actual receipt error remains visible");
        } else {
            result.unwrap();
        }
        assert_eq!(agent.sends, 1);
        assert!(worker.accepted_in_turn, "acceptance survives a later receipt error");
        drop(added);
        assert!(run.try_take_notes().unwrap().is_empty(), "accepted notes cannot return to the unaccepted queue");
        assert!(run.waiting().is_empty());
        assert!(notes::take_left(&note_dir, true).is_empty(), "one failed receipt must not leave this or later accepted notes recoverable");
        if damaged {
            assert!(notes::recover(&note_dir, &[]).is_err(), "an uncertain accepted handoff must require reconciliation");
            assert!(note_dir.join(format!("{first}.sending.json")).is_file(), "the potentially accepted request remains durable");
            assert!(!note_dir.join(format!("{second}.sending.json")).exists(), "a failed first receipt must not skip the next accepted note's receipt");
        }
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 2);
    }
}

#[test]
fn carried_notes_survive_a_real_workers_preflight_or_first_submission_refusal() {
    use crate::agent::tests::mailbox_conversation;

    struct RefusingAdapter {
        preflight: bool,
        submissions: Arc<std::sync::atomic::AtomicUsize>,
    }
    impl crate::cli_agents::AgentAdapter for RefusingAdapter {
        fn ids(&self) -> &'static [&'static str] {
            &["carried-refusal"]
        }
        fn args(&self, _: &crate::cli_agents::ArgsCx) -> Vec<String> {
            panic!("a locally refused submission must not launch the agent")
        }
        fn check_tool_server(&self, _: &CancelToken) -> Result<(), ToolError> {
            if self.preflight { Err(ToolError::invalid("The fixture refused preflight.")) } else { Ok(()) }
        }
        fn validate_model(&self, _: &crate::BackendConfig, _: &crate::BackendOptions, _: Option<&Path>, _: &crate::model::Stop) -> Result<(), ToolError> {
            self.submissions.fetch_add(1, Ordering::SeqCst);
            Err(ToolError::invalid("The fixture refused its first submission."))
        }
    }
    struct RefusalKind;
    impl TargetKind for RefusalKind {
        fn id(&self) -> &'static str {
            "carried-refusal"
        }
        fn words(&self) -> KindWords {
            kind("app").words()
        }
        fn detect(&self, _: &DetectCx) -> Option<u32> {
            Some(u32::MAX)
        }
        fn default_stack(&self, _: &DetectCx) -> &'static str {
            "Anything"
        }
        fn goal(&self) -> &'static str {
            "an app"
        }
        fn checks(&self, _: &Workspace) -> Vec<Box<dyn Check>> {
            Vec::new()
        }
    }

    for queued in [false, true] {
        for memory_only in [false, true] {
            for preflight in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let mut ws = Workspace::create(dir.path(), "Carried request", "Build an app", TargetRef::None).unwrap();
                ws.manifest.stack = "Anything".into();
                ws.manifest.capture_deep = Some(true);
                ws.manifest.agent_session = Some("kept-session".into());
                ws.manifest.agent_session_by = Some("carried-refusal".into());
                ws.save().unwrap();
                std::fs::create_dir_all(ws.capture_dir()).unwrap();
                std::fs::create_dir_all(ws.app_dir()).unwrap();
                let note = Note {
                    id: 17,
                    text: "Keep this carried instruction".into(),
                    shown: "The retained instruction".into(),
                    pictures: Vec::new(),
                    questions: Vec::new(),
                    added: std::time::UNIX_EPOCH + Duration::from_secs(17),
                };
                let note_dir = notes::notes_dir(&ws.inbox_dir());
                if !memory_only {
                    notes::hand_over_note(&note_dir, &note, &note.text, false).unwrap();
                }
                let engine = Arc::new(Engine::new(craft_anything_engine::testing::session()));
                let hub = AiHub::with_stores(engine, dir.path().join("settings.toml"), crate::KeyStore::file_only(dir.path().join("keys.toml")));
                let mut config = hub.config();
                config.upsert(crate::BackendEntry {
                    config: crate::BackendConfig {
                        name: "Refusing builder".into(),
                        kind: BackendKind::AgentCli,
                        model: "carried-refusal".into(),
                        base_url: None,
                        ssh_host: None,
                        enabled: true,
                    },
                    options: crate::BackendOptions { command: Some(std::env::current_exe().unwrap().display().to_string()), ..Default::default() },
                });
                hub.engine.session().settings.ai = config.to_table().unwrap();
                let submissions = Arc::new(std::sync::atomic::AtomicUsize::new(0));
                let mut options = RunOptions {
                    message: Some(note.text.clone()),
                    shown: Some(note.shown.clone()),
                    asked: note.added,
                    carried_notes: vec![notes::Carried::from(&note)],
                    ..Default::default()
                };
                if queued {
                    queued_request::save(&ws, &options).unwrap();
                    options = RunOptions::default();
                }
                options.backend = Some("Refusing builder".into());
                options.adapters.register(Arc::new(RefusingAdapter { preflight, submissions: submissions.clone() }));
                options.kinds.register(Arc::new(RefusalKind));
                let run = RebuildRun::start(&hub, Workspace::open(&ws.root).unwrap(), options).unwrap();
                let began = Instant::now();
                loop {
                    assert!(began.elapsed() < Duration::from_secs(30), "the refusing worker never finished");
                    match run.rx.recv_timeout(Duration::from_secs(30)).unwrap() {
                        RunEvent::Finished { ok, message, .. } => {
                            assert!(!ok);
                            assert!(message.contains(if preflight { "refused preflight" } else { "refused its first submission" }), "{message}");
                            break;
                        }
                        RunEvent::Note { .. } => panic!("the carried request already owns the initial feed row"),
                        _ => {}
                    }
                }
                assert_eq!(submissions.load(Ordering::SeqCst), usize::from(!preflight));
                assert_eq!(run.try_pending_notes().unwrap().iter().map(|note| note.id).collect::<Vec<_>>(), [note.id]);
                assert!(note_dir.join(format!("{}.prompt.json", note.id)).is_file(), "even a memory-only handoff must survive closing after refusal");
                assert!(!note_dir.join(format!("{}.sending.json", note.id)).exists());
                assert!(queued_request::restore(&ws, &mut RunOptions::default()).unwrap().is_none(), "starting the worker retired the queued snapshot");
                drop(run);

                // Restart from disk, with none of the earlier run's in-memory ownership.
                let (waiting, acknowledgements) = notes::recover(&note_dir, &[]).unwrap();
                assert!(acknowledgements.is_empty());
                assert_eq!(waiting.len(), 1);
                assert_eq!(waiting[0].note, notes::Carried::from(&note).note);
                assert!(waiting[0].delivered);
                let restarted = bare_run(&ws);
                restarted.restore_waiting(waiting).unwrap();
                let mut worker = notes_worker(&ws, &restarted);
                let added = worker.added(&mut ws, false, true).unwrap().unwrap();
                assert_eq!(added.prompt.matches(&note.text).count(), 1, "the carried words are not appended a second time");
                let (mut accepted, requests, output) = mailbox_conversation();
                output
                    .send(AgentEvent::TurnDone {
                        backend: "fixture".into(),
                        input_tokens: 0,
                        output_tokens: 0,
                        tokens_unknown: false,
                        cost_usd: None,
                        cost_is_estimate: false,
                    })
                    .unwrap();
                worker.converse_turn(&mut ws, &mut accepted, &added.prompt, false, false).unwrap();
                assert_eq!(requests.try_recv().unwrap().0, Some(added.prompt.clone()));
                drop(added);
                assert!(restarted.waiting().is_empty());
                assert!(notes::recover(&note_dir, &[]).unwrap().0.is_empty(), "acceptance consumes the durable retained payload");
                assert_eq!(feed::load(&ws).iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text() == note.shown)).count(), 1);
            }
        }
    }
}

#[test]
fn an_extractor_turn_does_not_accept_the_carried_builder_request() {
    use crate::agent::tests::mailbox_conversation;
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Separate consumers", "Build an app", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let id = run.add_note("The builder's retained instruction".into(), "Retained instruction".into(), Vec::new());
    let carried = notes::Carried::from(&run.waiting()[0]);
    run.acknowledge_notes(&[id]);
    let (waiting, _) = notes::recover(&notes::notes_dir(&ws.inbox_dir()), std::slice::from_ref(&carried)).unwrap();
    run.restore_waiting(waiting).unwrap();
    let mut worker = notes_worker(&ws, &run);
    worker.hold_carried_notes(std::slice::from_ref(&carried));
    let (mut agent, requests, output) = mailbox_conversation();
    let done = || AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 0,
        output_tokens: 0,
        tokens_unknown: false,
        cost_usd: None,
        cost_is_estimate: false,
    };
    output.send(done()).unwrap();
    worker.converse(&mut ws, &mut agent, "Only extract the original's files").unwrap();
    assert_eq!(requests.try_recv().unwrap().0.as_deref(), Some("Only extract the original's files"));
    assert!(worker.carried_notes.is_some());
    assert!(notes::notes_dir(&ws.inbox_dir()).join(format!("{id}.prompt.json")).is_file());
    output.send(done()).unwrap();
    worker.converse_turn(&mut ws, &mut agent, &carried.note.text, false, false).unwrap();
    assert_eq!(requests.try_recv().unwrap().0, Some(carried.note.text));
    assert!(worker.carried_notes.is_none());
    assert!(notes::recover(&notes::notes_dir(&ws.inbox_dir()), &[]).unwrap().0.is_empty());
}

#[test]
fn prepared_notes_survive_progress_failure_and_next_turn_cancellation() {
    use crate::agent::tests::{Scripted, turn};
    use crate::agent::{ApiConversation, EngineHost, LoopConfig, ModelSlot};
    use crate::model::{Block, ChatModel, Delta, Stop, StopReason, TurnRequest, TurnResult};
    use craft_anything_engine::workspace::progress::BUILD_PROGRESS_FILE;

    struct NoteDuringTurn {
        script: Scripted,
        notes: Arc<Mutex<Vec<Note>>>,
        inbox: Inbox,
    }
    impl ChatModel for NoteDuringTurn {
        fn turn(&mut self, request: &TurnRequest<'_>, delta: &mut dyn FnMut(Delta), stop: &Stop) -> Result<TurnResult, ToolError> {
            let note = Note {
                id: 901,
                text: "The pending follow-up".into(),
                shown: "The pending follow-up".into(),
                pictures: Vec::new(),
                questions: Vec::new(),
                added: std::time::SystemTime::now(),
            };
            self.inbox.with_reservation(|inbox| notes::hand_over(&notes::notes_dir(inbox), note.id, &note.text, Some(&notes::Carried::from(&note).note)))?;
            self.notes.lock().unwrap().push(note);
            self.script.turn(request, delta, stop)
        }
        fn model(&self) -> String {
            self.script.model()
        }
    }

    struct FailAfterPreparation {
        stop: Option<CancelToken>,
    }
    impl TargetKind for FailAfterPreparation {
        fn id(&self) -> &'static str {
            "prepared-note-fixture"
        }
        fn words(&self) -> KindWords {
            kind("app").words()
        }
        fn detect(&self, _: &DetectCx) -> Option<u32> {
            Some(u32::MAX)
        }
        fn default_stack(&self, _: &DetectCx) -> &'static str {
            "Rust (console)"
        }
        fn goal(&self) -> &'static str {
            "an app"
        }
        fn checks(&self, _: &Workspace) -> Vec<Box<dyn Check>> {
            Vec::new()
        }
        fn record_requests_reserved(
            &self,
            ws: &mut Workspace,
            requests: &[&str],
            guard: &craft_anything_engine::workspace::ProjectGuard,
        ) -> Result<(), ToolError> {
            guard.check_exclusive(ws.identity()?)?;
            if requests.contains(&"The pending follow-up") {
                if let Some(stop) = &self.stop {
                    stop.cancel();
                } else {
                    let path = ws.root.join(BUILD_PROGRESS_FILE);
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
            }
            Ok(())
        }
    }

    for cancelled in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Prepared notes", "Build an app", TargetRef::None).unwrap();
        std::fs::create_dir_all(ws.capture_dir()).unwrap();
        ws.manifest.stack = "Rust (console)".into();
        ws.save().unwrap();
        let mut worker = check_worker(&ws, false);
        let (tx, rx) = std::sync::mpsc::channel();
        worker.tx = tx;
        let seen = Arc::default();
        let model = NoteDuringTurn {
            script: Scripted {
                turns: [turn(vec![Block::Text { text: "Completed the first request".into() }], StopReason::EndTurn)].into(),
                seen: Arc::clone(&seen),
            },
            notes: worker.notes.clone(),
            inbox: worker.inbox.clone(),
        };
        let slot = ModelSlot {
            name: "Scripted".into(),
            model: Box::new(model),
            local: true,
            effort: None,
            max_turns: 10,
            context_tokens: 0,
            tools: Default::default(),
        };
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
        let mut opts = RunOptions { message: Some("Build the first request".into()), ..RunOptions::default() };
        opts.kinds.register(Arc::new(FailAfterPreparation { stop: cancelled.then(|| worker.stop.clone()) }));
        let error = worker.run(&mut ws, entry, Some(api), None, super::super::KeptHistory::default(), &opts).unwrap_err();
        assert_eq!(seen.lock().unwrap().len(), 1, "the prepared follow-up has not reached a second model turn");
        if cancelled {
            assert_eq!(error.code, ErrorCode::Cancelled);
        } else {
            assert!(error.message.contains("build-progress.json"), "the actual progress-write error is retained: {error:?}");
        }
        assert_eq!(
            worker.notes.lock().unwrap().iter().map(|note| note.text.as_str()).collect::<Vec<_>>(),
            ["The pending follow-up"],
            "pre-send failures must restore the prepared request"
        );
        assert!(!rx.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "a pre-send failure cannot publish a delivered-note event");
        let expected = notes::Carried::from(&worker.notes.lock().unwrap()[0]).note;
        assert_eq!(notes::take_left(&notes::notes_dir(&ws.inbox_dir()), true), [expected], "the originally durable request also survives closing the app");
    }
}

#[test]
fn hook_claimed_notes_never_enter_a_prompt_after_any_busy_relay_stage() {
    for stage in 0..3 {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Claimed notes", "Build it", TargetRef::None).unwrap();
        let mut run = bare_run(&ws);
        let id = run.add_note("Already delivered by the hook".into(), "Already delivered".into(), Vec::new());
        let notes_dir = notes::notes_dir(&ws.inbox_dir());
        assert_eq!(notes::claim(&notes_dir).len(), 1);
        let mut worker = notes_worker(&ws, &run);
        let (tx, rx) = std::sync::mpsc::channel();
        worker.tx = tx;
        let copy = (stage == 0).then(|| ws.identity().unwrap().reserve_exclusive().unwrap());
        let kind = Arc::new(CopyDuringNoteRelay { first: AtomicBool::new(true), exclusive: stage == 1, held: Mutex::new(None) });
        if stage != 0 {
            worker.self_check = Some((kind.clone(), 1.0));
            kind.arm(&mut worker, &ws, "Already delivered");
        }
        worker.relay_read_notes(&mut ws).unwrap();
        run.running.store(false, Ordering::SeqCst);
        assert!(run.take_notes().is_empty(), "finished-run handoff cannot resend a hook-claimed note");
        assert!(run.waiting().is_empty(), "the busy relay separates delivered notes from unsent requests");
        assert_eq!(worker.pending_read.len(), 1, "the busy relay leaves its acknowledgement pending");
        if stage == 0 {
            worker.emit(RunEvent::Finished { ok: true, message: "Finished while copying".into(), paused: false });
            drop(worker);
            assert_eq!(
                run.feed_now().iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text() == "Already delivered")).count(),
                1,
                "a hook-delivered note must remain in the finished feed while acknowledgement is busy"
            );
            assert!(run.take_notes().is_empty(), "worker exit cannot return a delivered note to the next run");
            assert_eq!(rx.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);
            continue;
        }
        assert!(worker.added(&mut ws, true, true).unwrap().is_none(), "a busy acknowledgement cannot turn a hook-claimed note into a prompt");
        assert_eq!(worker.pending_read.len(), 1, "a busy acknowledgement preserves its pending note");
        assert!(notes::was_read(&notes_dir, id), "a busy acknowledgement must preserve the hook's claim marker");
        drop(copy);
        drop(kind.held.lock().unwrap().take());
        assert!(worker.added(&mut ws, true, true).unwrap().is_none(), "a hook-claimed note must never re-enter the next prompt after a busy relay");
        assert!(worker.pending_read.is_empty(), "the final no-prompt check acknowledges the delivered note after the reservation is released");
        assert!(!notes::was_read(&notes_dir, id), "a completed acknowledgement clears the hook's claim marker");
        assert_eq!(rx.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1, "delivery is published before acknowledgement succeeds");
        worker.relay_read_notes(&mut ws).unwrap();
        assert!(run.waiting().is_empty());
        assert!(!notes::was_read(&notes_dir, id));
        assert_eq!(worker.taken_in_turn.len(), 1);
        worker.relay_read_notes(&mut ws).unwrap();
        assert_eq!(rx.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 0, "retrying acknowledgement cannot publish delivery again");
        assert_eq!(
            run.feed_now().iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text() == "Already delivered")).count(),
            1,
            "acknowledgement retries keep exactly one delivered note in the feed"
        );
    }
}

#[test]
fn extraction_directory_creation_keeps_the_original_project_identity() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "Original", "Build it", TargetRef::None).unwrap();
    ws.clone().delete().unwrap();
    assert_eq!(create_original_dir(&ws).expect_err("extraction must not recreate a deleted project").code, ErrorCode::NotFound);
    assert!(!ws.app_dir().exists(), "deletion's terminal reservation must not grow new payload");
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    assert_eq!(create_original_dir(&ws).expect_err("extraction must reject a replacement project").code, ErrorCode::FileChanged);
    assert!(!replacement.app_dir().exists());
    create_original_dir(&replacement).unwrap();
    assert!(replacement.app_dir().join("Original").is_dir(), "a current owner can prepare extraction");
}

#[test]
fn finished_note_handoff_keeps_ownership_and_explicit_lost_conversation_returns() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Finished notes", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let claimed = run.add_note("The hook already got this".into(), "Read request".into(), Vec::new());
    let notes_dir = notes::notes_dir(&ws.inbox_dir());
    assert_eq!(notes::claim(&notes_dir).len(), 1);
    let mut worker = notes_worker(&ws, &run);
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    worker.relay_read_notes(&mut ws).unwrap();
    assert_eq!(worker.pending_read.len(), 1);
    run.running.store(false, Ordering::SeqCst);
    assert!(run.take_notes().is_empty(), "a finished run cannot hand a hook-delivered note to another run");
    assert!(notes::was_read(&notes_dir, claimed), "the busy acknowledgement has not removed the marker");
    let error = worker.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "The conversation was lost"));
    assert!(error.message.starts_with("The conversation was lost"));
    assert!(error.message.contains("could not be saved for a restart"), "a busy durable return must be reported");
    assert!(worker.pending_read.is_empty(), "returned notes are no longer pending delivery acknowledgement");
    let error = run.try_take_notes().unwrap_err();
    assert_eq!(error.code, ErrorCode::TimedOut, "a memory-only handoff cannot discard the authority needed to complete this confirmed return");
    let waiting = run.waiting();
    assert_eq!(waiting.iter().map(|note| note.id).collect::<Vec<_>>(), [claimed], "a blocked return leaves ownership with the original run");
    {
        let retained = run.returned_notes.lock().unwrap();
        assert!(retained.displayed.contains(&claimed));
        assert!(retained.pending.contains_key(&claimed));
        assert_eq!(retained.origins.get(&claimed), Some(&notes::Carried::from(&waiting[0])));
    }
    assert!(notes::was_read(&notes_dir, claimed), "the blocked return must not clear the old hook receipt");
    drop(copy);
    let returned = run.take_notes();
    assert_eq!(returned.iter().map(|note| note.id).collect::<Vec<_>>(), [claimed], "explicit lost-conversation returns override their old read markers");
    {
        let retained = run.returned_notes.lock().unwrap();
        assert!(retained.displayed.is_empty(), "successful handoff releases the returned IDs");
        assert!(retained.pending.is_empty() && retained.origins.is_empty(), "the now-durable handoff releases its in-memory return authority");
    }
    assert!(notes_dir.join(format!("{claimed}.prompt.json")).is_file(), "releasing the copy lets the confirmed return become recoverable before handoff");
    assert!(!notes::was_read(&notes_dir, claimed), "the completed confirmed return retires its old hook receipt");

    // A hook may finish after the last relay. Finished-run handoff checks that claim too,
    // without taking a write reservation from an unrelated source copy.
    let late = run.add_note("Claimed after the last relay".into(), "Late claim".into(), Vec::new());
    assert_eq!(notes::claim(&notes_dir).len(), 1);
    let unread = run.add_note("Still waiting".into(), "Still waiting".into(), Vec::new());
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    let left = run.take_notes();
    assert_eq!(left.iter().map(|note| note.id).collect::<Vec<_>>(), [unread], "a late read marker cannot become the next prompt");
    assert!(notes::was_read(&notes_dir, late));
    drop(copy);

    // Prompt-delivered notes belong to the same turn as hook-delivered notes: a backend
    // explicitly losing that conversation must return both kinds, even after send returned.
    struct Lost {
        sent: Vec<String>,
        empty_first: bool,
    }
    impl Conversation for Lost {
        fn send(&mut self, text: &str) {
            self.sent.push(text.into());
        }
        fn session_lost(&self) -> bool {
            !self.last_turn_empty()
        }
        fn last_turn_empty(&self) -> bool {
            self.empty_first && self.sent.len() == 1
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            let mut events = Vec::new();
            if !self.last_turn_empty() {
                events.push(AgentEvent::Error { message: "The prepared conversation was lost".into(), remediation: None, log: None });
            }
            events.push(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 0,
                output_tokens: 0,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            });
            events
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    std::fs::create_dir_all(ws.app_dir()).unwrap();
    for (empty_first, resend) in [(false, false), (true, false), (false, true)] {
        let prompt_note = run.add_note("Recover the accepted prompt".into(), "Recover the prompt".into(), Vec::new());
        let added = worker.added(&mut ws, true, true).unwrap().unwrap();
        let (sent, events) = std::sync::mpsc::channel();
        worker.tx = sent;
        let mut lost = Lost { sent: Vec::new(), empty_first };
        let error = worker.builder_turn(&mut ws, &mut lost, &added.prompt, true, None, &mut AppFingerprintCache::default()).unwrap_err();
        assert_eq!(error.message, "The prepared conversation was lost");
        assert_eq!(lost.sent.len(), 1 + usize::from(empty_first), "an empty turn retries the same builder invocation exactly once");
        assert!(lost.sent.iter().all(|sent| sent == &added.prompt));
        drop(added);
        if resend {
            assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [prompt_note]);
            assert!(run.returned_notes.lock().unwrap().displayed.contains(&prompt_note));
            let again = worker.added(&mut ws, true, true).unwrap().unwrap();
            deliver_added(&mut worker, &mut ws, &again);
            drop(again);
            assert!(run.take_notes().is_empty(), "an accepted resend consumes the returned note");
        } else {
            assert_eq!(
                run.take_notes().iter().map(|note| note.id).collect::<Vec<_>>(),
                [prompt_note],
                "a lost conversation returns its accepted prompt notes, including after an empty-turn retry"
            );
        }
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1, "returning a note cannot publish a duplicate delivery");
        assert!(run.returned_notes.lock().unwrap().displayed.is_empty());
    }

    // An invalid marker is an error, not proof that the builder received anything. The same
    // retained run can hand its queue over once the bad record is removed.
    let malformed = run.add_note("Keep this undecided request".into(), "Undecided".into(), Vec::new());
    std::fs::create_dir(notes_dir.join(format!("{malformed}.read.json"))).unwrap();
    assert!(run.take_notes().is_empty());
    assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [malformed], "failed claim classification must preserve the entire queue");
    std::fs::remove_dir(notes_dir.join(format!("{malformed}.read.json"))).unwrap();
    assert_eq!(run.take_notes().iter().map(|note| note.id).collect::<Vec<_>>(), [malformed]);

    let stale = run.add_note("Keep the original owner's request".into(), "Original owner".into(), Vec::new());
    ws.clone().delete().unwrap();
    let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
    assert!(run.take_notes().is_empty());
    assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [stale], "failed identity checks must not consume the old queue");
    assert!(!notes::notes_dir(&replacement.inbox_dir()).exists());
}

#[test]
fn returned_notes_keep_one_feed_row_through_the_run_set_handoff() {
    // 0 = immediate, 1 = queued, 2 = queued then stopped/reopened in a new RunSet.
    for route in 0..3 {
        // Equal words from a genuinely new explicit request must still get their own row.
        for explicit in [None, Some("Brand new request"), Some("The returned request")] {
            let dir = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(dir.path(), "Returned note", "Build it", TargetRef::None).unwrap();
            let blocker = Workspace::create(dir.path(), "Blocker", "Other work", TargetRef::None).unwrap();
            let run = bare_run(&ws);
            let id = run.add_note("Keep the returned instructions".into(), "The returned request".into(), Vec::new());
            let mut worker = notes_worker(&ws, &run);
            let added = worker.added(&mut ws, false, true).unwrap().unwrap();
            deliver_added(&mut worker, &mut ws, &added);
            drop(added);
            worker.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "The conversation was lost"));
            worker.emit(RunEvent::Finished { ok: false, message: "The conversation was lost".into(), paused: false });
            let pending = run.try_pending_notes().unwrap();
            assert_eq!(pending.iter().map(|note| note.id).collect::<Vec<_>>(), [id]);
            let (waiting, _) = notes::recover(&notes::notes_dir(&ws.inbox_dir()), &[]).unwrap();
            assert_eq!(waiting.len(), 1);
            assert!(waiting[0].delivered, "the note has already been published in the feed");

            let mut session = craft_anything_engine::testing::session();
            session.settings.ai = toml::from_str("[[backends]]\nname = \"Agent\"\nkind = \"agent_cli\"\nmodel = \"claude-code\"\n").unwrap();
            let hub = AiHub::new(Arc::new(Engine::new(session)));
            let runs = StandIns::new();
            let seen = Arc::new(Mutex::new(Vec::<RunOptions>::new()));
            let make_set = || {
                let mut starter = runs.starter();
                let requests = seen.clone();
                let root = ws.identity().unwrap().root().to_path_buf();
                RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
                    if ws.root == root {
                        requests.lock().unwrap().push(opts.clone());
                    }
                    starter(hub, ws, opts)
                }))
            };
            let mut set = make_set();
            if route != 0 {
                set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
            }
            let opts = if let Some(text) = explicit {
                RunOptions { message: Some(text.into()), shown: Some(text.into()), ..RunOptions::default() }
            } else {
                RunOptions::default()
            };
            set.start_with_notes(&hub, ws.clone(), opts, &pending).unwrap();
            if route == 1 {
                assert!(runs.finish(&blocker.root));
                set.poll(&hub);
            } else if route == 2 {
                assert_eq!(set.stop(&ws.root), Stopped::Unqueued);
                set.stop_all();
                drop(set);
                set = make_set();
                set.start(&hub, Workspace::open(&ws.root).unwrap(), RunOptions::default()).unwrap();
            }
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 1);
            let request = seen[0].message.as_deref().unwrap();
            assert!(request.contains("Keep the returned instructions"), "unreceived instructions must still reach the successor");
            if let Some(text) = explicit {
                assert!(request.contains(text));
            }
            let feed = set.get_mut(&ws.root).unwrap().feed_now();
            assert_eq!(
                feed.iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text().contains("The returned request"))).count(),
                if explicit == Some("The returned request") { 2 } else { 1 },
                "a returned note's delivered flag must survive both immediate and queued UI handoffs"
            );
            if explicit == Some("Brand new request") {
                assert_eq!(feed.iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text().contains("Brand new request"))).count(), 1);
            }
            set.stop_all();
        }
    }
}

#[test]
fn an_unsaved_returned_note_keeps_its_feed_identity_in_the_retained_run() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Retained return", "Build it", TargetRef::None).unwrap();
    let hub = AiHub::new(Arc::new(Engine::new(craft_anything_engine::testing::session())));
    let runs = StandIns::new();
    let mut set = RunSet::new(1).with_starter(runs.starter());
    set.start(&hub, ws.clone(), RunOptions::default()).unwrap();
    let run = set.get(&ws.root).unwrap();
    let id = run.add_note("Keep the memory-only return".into(), "Already displayed".into(), Vec::new());
    let mut worker = notes_worker(&ws, run);
    let added = worker.added(&mut ws, false, true).unwrap().unwrap();
    deliver_added(&mut worker, &mut ws, &added);
    drop(added);
    let prompt = notes::notes_dir(&ws.inbox_dir()).join(format!("{id}.prompt.json"));
    std::fs::create_dir(&prompt).unwrap();
    let error = worker.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "Lost conversation"));
    assert!(error.message.contains("could not be saved for a restart"));
    std::fs::remove_dir(prompt).unwrap();
    assert!(notes::displayed(&notes::notes_dir(&ws.inbox_dir())).unwrap().is_empty(), "there is no durable display metadata to use");
    assert!(runs.finish(&ws.root));
    let pending = set.get(&ws.root).unwrap().try_pending_notes().unwrap();
    assert_eq!(pending.len(), 1);
    set.start_with_notes(&hub, ws.clone(), RunOptions::default(), &pending).unwrap();
    let feed = set.get_mut(&ws.root).unwrap().feed_now();
    assert_eq!(
        feed.iter().filter(|item| matches!(item, feed::FeedItem::User(user) if user.text() == "Already displayed")).count(),
        1,
        "a retained returned note keeps its display identity even after a failed durable return"
    );
    set.stop_all();
}

#[test]
fn a_fresh_session_sends_each_carried_identity_once_and_keeps_new_hook_notes() {
    struct LostThenFresh {
        dir: PathBuf,
        sent: Vec<String>,
        refuse_fresh: bool,
        lost: bool,
    }
    impl Conversation for LostThenFresh {
        fn send(&mut self, text: &str) {
            let _ = self.try_send(text);
        }
        fn try_send(&mut self, text: &str) -> Result<(), ToolError> {
            self.sent.push(text.into());
            self.lost = false;
            if self.refuse_fresh && self.sent.len() == 2 {
                return Err(ToolError::invalid("The fresh submission was refused."));
            }
            Ok(())
        }
        fn session_lost(&self) -> bool {
            self.lost
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            self.lost = self.sent.len() == 1;
            let event = if self.lost {
                assert_eq!(notes::claim(&self.dir).len(), 1, "only the later hook note is still unclaimed");
                AgentEvent::Error { message: "The saved session is gone.".into(), remediation: None, log: None }
            } else {
                AgentEvent::TextDelta { text: "The fresh session received both instructions.".into() }
            };
            vec![
                event,
                AgentEvent::TurnDone {
                    backend: "fixture".into(),
                    input_tokens: 1,
                    output_tokens: 1,
                    tokens_unknown: false,
                    cost_usd: None,
                    cost_is_estimate: false,
                },
            ]
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }

    for same_words in [false, true] {
        for refused in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(temp.path(), "Fresh carried request", "Build it", TargetRef::None).unwrap();
            let run = bare_run(&ws);
            let carried_text = "Keep the carried instructions exactly once";
            let hook_text = if same_words { carried_text } else { "Keep the newly read hook instructions too" };
            let carried_id = run.add_note(carried_text.into(), "Carried request".into(), Vec::new());
            let carried = notes::Carried::from(&run.waiting()[0]);
            let dir = notes::notes_dir(&ws.inbox_dir());
            notes::recover(&dir, std::slice::from_ref(&carried)).unwrap();
            let mut worker = notes_worker(&ws, &run);
            worker.hold_carried_notes(std::slice::from_ref(&carried));
            let hook_id = run.add_note(hook_text.into(), "New hook request".into(), Vec::new());
            let hook = notes::Carried::from(&run.waiting()[0]);
            let fresh = format!("Fresh project context\n\n{carried_text}");
            let mut agent = LostThenFresh { dir: dir.clone(), sent: Vec::new(), refuse_fresh: refused, lost: false };
            let result = worker.turn_with_wait(&mut ws, &mut agent, carried_text, false, Some(fresh), |_, _| panic!("no provider retry is due"));
            assert_eq!(agent.sent.len(), 2);
            assert_eq!(agent.sent[1].matches(carried_text).count(), if same_words { 2 } else { 1 }, "the carried note is already in fresh context");
            if !same_words {
                assert_eq!(agent.sent[1].matches(hook_text).count(), 1, "a distinct later hook note still joins the fresh prompt");
            }
            if refused {
                assert_eq!(result.unwrap_err().message, "The fresh submission was refused.");
                assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), [carried_id, hook_id]);
                drop(worker);
                drop(run);
                let fresh_ws = Workspace::open(&ws.root).unwrap();
                let (waiting, reads) = notes::recover(&notes::notes_dir(&fresh_ws.inbox_dir()), &[]).unwrap();
                assert!(reads.is_empty());
                assert_eq!(waiting.iter().map(|note| notes::Carried { id: note.id, note: note.note.clone() }).collect::<Vec<_>>(), [carried, hook]);
            } else {
                assert_eq!(result.unwrap(), "The fresh session received both instructions.");
                assert_eq!(
                    worker.taken_in_turn.iter().map(|note| note.id).collect::<Vec<_>>(),
                    [carried_id, hook_id],
                    "recovery still owns the complete delivery batch"
                );
                assert!(run.waiting().is_empty());
            }
        }
    }
}

#[test]
fn an_empty_fresh_session_retries_the_submitted_context_without_reopening_the_lost_session() {
    struct FreshThenEmpty {
        dir: PathBuf,
        sent: Vec<String>,
        fresh_start: bool,
        outcome: &'static str,
        lost: bool,
        empty: bool,
    }
    impl Conversation for FreshThenEmpty {
        fn send(&mut self, text: &str) {
            let _ = self.try_send(text);
        }
        fn try_send(&mut self, text: &str) -> Result<(), ToolError> {
            self.sent.push(text.into());
            self.lost = false;
            self.empty = false;
            if self.sent.len() == 2 + usize::from(self.fresh_start) && self.outcome == "refused" {
                return Err(ToolError::invalid("The empty-turn retry was refused."));
            }
            Ok(())
        }
        fn session_lost(&self) -> bool {
            self.lost
        }
        fn session_id(&self) -> Option<String> {
            (!self.lost).then(|| (if self.fresh_start { "fresh-session" } else { "original-session" }).into())
        }
        fn last_turn_empty(&self) -> bool {
            self.empty
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            let turn = self.sent.len();
            self.empty = turn == 1 + usize::from(self.fresh_start);
            self.lost = (self.fresh_start && turn == 1) || (turn == 2 + usize::from(self.fresh_start) && self.outcome == "lost");
            if self.fresh_start && turn == 1 {
                assert_eq!(notes::claim(&self.dir).len(), 1, "the saved session's hook claims the later note");
            }
            let mut events = Vec::new();
            if self.lost {
                events.push(AgentEvent::Error { message: "The current session was lost.".into(), remediation: None, log: None });
            } else if !self.empty {
                events.push(AgentEvent::TextDelta { text: "The retry received its complete context.".into() });
            }
            events.push(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: u64::from(!self.empty),
                output_tokens: u64::from(!self.empty),
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            });
            events
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }

    for fresh_start in [false, true] {
        for outcome in ["accepted", "refused", "lost"] {
            let temp = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(temp.path(), "Empty fresh context", "Build it", TargetRef::None).unwrap();
            let run = bare_run(&ws);
            let carried_text = "Keep the original carried request";
            let hook_text = "Keep the newly claimed hook request";
            let carried_id = run.add_note(carried_text.into(), "Carried request".into(), Vec::new());
            let carried = notes::Carried::from(&run.waiting()[0]);
            let dir = notes::notes_dir(&ws.inbox_dir());
            notes::recover(&dir, std::slice::from_ref(&carried)).unwrap();
            let mut worker = notes_worker(&ws, &run);
            worker.hold_carried_notes(std::slice::from_ref(&carried));
            let mut expected_ids = vec![carried_id];
            if fresh_start {
                expected_ids.push(run.add_note(hook_text.into(), "Hook request".into(), Vec::new()));
            }
            let mut agent = FreshThenEmpty { dir: dir.clone(), sent: Vec::new(), fresh_start, outcome, lost: false, empty: false };
            let fresh = fresh_start.then(|| format!("Fresh project context\n\n{carried_text}"));
            let result = worker.builder_turn_scanning(&mut ws, &mut agent, carried_text, false, fresh, |_, _| Ok("unchanged files".into()));
            assert_eq!(agent.sent.len(), 2 + usize::from(fresh_start), "an empty retry cannot reuse the consumed fresh-session fallback");
            let first_current = usize::from(fresh_start);
            assert_eq!(agent.sent[first_current + 1], agent.sent[first_current], "retry exactly the prompt accepted by the current session");
            assert_eq!(agent.sent[first_current].matches(carried_text).count(), 1);
            if fresh_start {
                assert!(agent.sent[first_current].starts_with("Fresh project context"));
                assert_eq!(agent.sent[first_current].matches(hook_text).count(), 1, "the retry keeps the hook note added during fresh recovery");
            } else {
                assert_eq!(agent.sent[first_current], carried_text, "without a fresh start the original prompt is retained");
            }
            if outcome == "accepted" {
                assert_eq!(result.unwrap(), "The retry received its complete context.");
                assert!(run.waiting().is_empty());
            } else {
                assert!(result.is_err());
                assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), expected_ids);
                drop(worker);
                drop(run);
                let (waiting, read) = notes::recover(&dir, &[]).unwrap();
                assert!(read.is_empty());
                assert_eq!(waiting.iter().map(|note| note.id).collect::<Vec<_>>(), expected_ids, "a failed retry leaves every accepted note recoverable");
            }
        }
    }
}

#[test]
fn a_batch_refusal_restores_later_notes_and_reports_each_failed_rollback() {
    struct Refused {
        dir: PathBuf,
        blocked: Vec<u64>,
        sends: usize,
    }
    impl Conversation for Refused {
        fn send(&mut self, text: &str) {
            let _ = self.try_send(text);
        }
        fn try_send(&mut self, _: &str) -> Result<(), ToolError> {
            self.sends += 1;
            for id in &self.blocked {
                std::fs::create_dir(self.dir.join(format!("{id}.prompt.json"))).unwrap();
            }
            Err(ToolError::invalid("The adapter refused this batch.").with_remediation("Fix the adapter settings."))
        }
        fn poll(&mut self) -> Vec<AgentEvent> {
            panic!("a refused turn is never polled")
        }
        fn answer_consent(&mut self, _: &str, _: bool) {}
        fn stop(&mut self) {}
        fn is_busy(&self) -> bool {
            false
        }
    }
    let temp = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(temp.path(), "Refused batch", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let ids: Vec<_> = ["First", "Second", "Third"].into_iter().map(|text| run.add_note(text.into(), text.into(), Vec::new())).collect();
    let identities: Vec<_> = run.waiting().iter().map(notes::Carried::from).collect();
    let mut worker = notes_worker(&ws, &run);
    let added = worker.added(&mut ws, false, true).unwrap().unwrap();
    let dir = notes::notes_dir(&ws.inbox_dir());
    let mut agent = Refused { dir: dir.clone(), blocked: ids[..2].to_vec(), sends: 0 };
    let error = worker.converse_turn(&mut ws, &mut agent, &added.prompt, false, false).unwrap_err();
    assert_eq!(agent.sends, 1);
    assert_eq!(error.code, ErrorCode::BadInput);
    assert!(error.message.starts_with("The adapter refused this batch."), "the submission error remains primary");
    assert!(error.remediation.as_deref().unwrap().contains("Fix the adapter settings."));
    for id in &ids[..2] {
        assert!(error.message.contains(&format!("Note {id}:")), "each failed rollback is reported");
        assert!(dir.join(format!("{id}.sending.json")).is_file());
    }
    assert!(!dir.join(format!("{}.sending.json", ids[2])).exists(), "an earlier restore failure cannot skip the third note");
    assert!(dir.join(format!("{}.prompt.json", ids[2])).is_file());
    drop(added);
    assert_eq!(run.waiting().iter().map(|note| note.id).collect::<Vec<_>>(), ids);
    for id in &ids[..2] {
        std::fs::remove_dir(dir.join(format!("{id}.prompt.json"))).unwrap();
    }
    let retried = refuse_prompts(&dir, &ids[..2], ToolError::invalid("Confirmed refusal cleanup"));
    assert_eq!(retried.message, "Confirmed refusal cleanup");
    drop(worker);
    drop(run);
    let fresh_ws = Workspace::open(&ws.root).unwrap();
    let (waiting, read) = notes::recover(&notes::notes_dir(&fresh_ws.inbox_dir()), &[]).unwrap();
    assert!(read.is_empty());
    assert_eq!(waiting.iter().map(|note| notes::Carried { id: note.id, note: note.note.clone() }).collect::<Vec<_>>(), identities);
}

#[test]
fn confirmed_returns_attempt_every_note_and_retry_only_the_failed_returns() {
    let temp = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(temp.path(), "Confirmed return batch", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let ids: Vec<_> = ["First return", "Second return", "Third return"].into_iter().map(|text| run.add_note(text.into(), text.into(), Vec::new())).collect();
    let originals = run.waiting();
    let mut worker = notes_worker(&ws, &run);
    let added = worker.added(&mut ws, false, true).unwrap().unwrap();
    deliver_added(&mut worker, &mut ws, &added);
    drop(added);
    let dir = notes::notes_dir(&ws.inbox_dir());
    for id in &ids[..2] {
        std::fs::create_dir(dir.join(format!("{id}.prompt.json"))).unwrap();
    }
    let error = worker.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "The accepted conversation was lost."));
    for id in &ids[..2] {
        assert!(error.message.contains(&format!("Note {id}:")), "every failed confirmed return is reported: {}", error.message);
    }
    assert!(dir.join(format!("{}.prompt.json", ids[2])).is_file(), "the first failed return cannot skip later accepted notes");
    assert_eq!(run.waiting(), originals);
    assert!(run.try_pending_notes().is_err(), "a still-blocked confirmed return cannot silently become a new request");
    assert_eq!(run.waiting(), originals);
    for id in &ids[..2] {
        std::fs::remove_dir(dir.join(format!("{id}.prompt.json"))).unwrap();
    }
    assert!(notes::restage_note(&dir, &originals[0], None).is_err(), "ordinary restaging must keep the old acceptance proof");
    assert!(notes::restage_note(&dir, &originals[1], None).is_err());
    assert_eq!(run.try_pending_notes().unwrap(), originals, "the retained run can retry its own confirmed return after repair");
    assert!(run.returned_notes.lock().unwrap().pending.is_empty());
    drop(worker);
    drop(run);
    let (waiting, read) = notes::recover(&dir, &[]).unwrap();
    assert!(read.is_empty());
    assert_eq!(
        waiting.iter().map(|note| notes::Carried { id: note.id, note: note.note.clone() }).collect::<Vec<_>>(),
        originals.iter().map(notes::Carried::from).collect::<Vec<_>>()
    );
    assert!(waiting.iter().all(|note| note.delivered), "repairing a return does not add another feed row");
}

#[test]
fn a_restarted_return_keeps_the_original_undated_identity_until_acceptance() {
    use crate::agent::tests::mailbox_conversation;

    let temp = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(temp.path(), "Legacy returned note", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let id = 7;
    let original = notes::Carried {
        id,
        note: notes::Left { text: "Keep this old request once".into(), shown: "The old request".into(), pictures: Vec::new(), added: None },
    };
    let dir = notes::notes_dir(&ws.inbox_dir());
    notes::hand_over(&dir, id, &original.note.text, Some(&original.note)).unwrap();
    let (waiting, _) = notes::recover(&dir, std::slice::from_ref(&original)).unwrap();
    run.restore_waiting(waiting).unwrap();
    let mut worker = notes_worker(&ws, &run);
    worker.hold_carried_notes(std::slice::from_ref(&original));
    let (mut agent, sent, output) = mailbox_conversation();
    let done = || AgentEvent::TurnDone {
        backend: "fixture".into(),
        input_tokens: 1,
        output_tokens: 1,
        tokens_unknown: false,
        cost_usd: None,
        cost_is_estimate: false,
    };
    output.send(done()).unwrap();
    worker.converse_turn(&mut ws, &mut agent, &original.note.text, false, false).unwrap();
    assert_eq!(sent.try_recv().unwrap().0.as_deref(), Some(original.note.text.as_str()));
    let error = worker.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "The accepted conversation was lost."));
    assert!(!error.message.contains("could not be saved"));
    drop(worker);
    drop(run);

    let (waiting, _) = notes::recover(&dir, &[]).unwrap();
    let next = bare_run(&ws);
    next.restore_waiting(waiting).unwrap();
    let runtime = notes::Carried::from(&next.waiting()[0]);
    assert!(runtime.note.added.is_some());
    let mut next_worker = notes_worker(&ws, &next);
    assert!(next_worker.carried_in_prompt.is_empty(), "this restart has no queued snapshot to supply the old identity");
    let added = next_worker.added(&mut ws, false, true).unwrap().unwrap();
    let prepared: serde_json::Value = serde_json::from_slice(&std::fs::read(dir.join(format!("{id}.prompt.json"))).unwrap()).unwrap();
    assert_eq!(prepared["returned"], serde_json::to_value(&original).unwrap(), "restaging retains the confirmed return's original identity");
    output.send(done()).unwrap();
    next_worker.converse_turn(&mut ws, &mut agent, &added.prompt, false, false).unwrap();
    assert_eq!(sent.try_recv().unwrap().0.unwrap().matches(&original.note.text).count(), 1);
    drop(added);
    drop(next_worker);
    drop(next);
    assert!(notes::recover(&dir, &[]).unwrap().0.is_empty());
    for identity in [&original, &runtime] {
        let error = notes::recover(&dir, std::slice::from_ref(identity)).err().expect("both old and runtime snapshots must observe acceptance");
        assert_eq!(error.code, ErrorCode::FileChanged);
        assert!(error.message.contains("already accepted"));
    }
}

#[test]
fn a_failed_return_cleanup_cannot_retire_another_workers_new_acceptance() {
    let temp = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(temp.path(), "Consumed returned note", "Build it", TargetRef::None).unwrap();
    let older = bare_run(&ws);
    let id = older.add_note("Keep this returned request once".into(), "Returned request".into(), Vec::new());
    let original = notes::Carried::from(&older.waiting()[0]);
    let mut first = notes_worker(&ws, &older);
    let added = first.added(&mut ws, false, true).unwrap().unwrap();
    deliver_added(&mut first, &mut ws, &added);
    drop(added);
    let dir = notes::notes_dir(&ws.inbox_dir());
    let blocked = dir.join(format!("{id}.read.json"));
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    let error = first.give_back_taken(&ws, ToolError::new(ErrorCode::ProgramFailed, "The accepted conversation was lost."));
    assert!(error.message.contains("could not be saved for a restart"));
    drop(copy);
    // The slot is validated before publication now. Inject the cleanup obstruction only
    // after the real retry has published, retaining that same progress in the older run.
    let note = older.waiting()[0].clone();
    {
        let mut returned = older.returned_notes.lock().unwrap();
        let origin = returned.origin(&note).cloned().unwrap();
        let progress = returned.pending.get_mut(&id).unwrap();
        assert!(
            older
                .inbox
                .with_reservation(|_| { notes::return_note_with(&dir, &note, Some(&origin), progress, || {}, || std::fs::create_dir(&blocked).unwrap()) })
                .is_err()
        );
    }
    assert!(dir.join(format!("{id}.prompt.json")).is_file(), "the return was published before its cleanup failed");
    std::fs::remove_dir(blocked).unwrap();

    let (waiting, read) = notes::recover(&dir, &[]).unwrap();
    assert!(read.is_empty());
    let newer = bare_run(&ws);
    newer.restore_waiting(waiting).unwrap();
    let mut second = notes_worker(&ws, &newer);
    let added = second.added(&mut ws, false, true).unwrap().unwrap();
    deliver_added(&mut second, &mut ws, &added);
    drop(added);
    let receipts: Vec<_> = std::fs::read_dir(dir.join("accepted"))
        .unwrap()
        .map(|entry| {
            let path = entry.unwrap().path();
            let bytes = std::fs::read(&path).unwrap();
            (path, bytes)
        })
        .collect();
    assert!(!receipts.is_empty());
    let error = older.try_pending_notes().unwrap_err();
    assert_eq!(error.code, ErrorCode::FileChanged);
    assert!(error.message.contains("previously returned note"));
    let retained: Vec<_> = older.waiting().iter().map(notes::Carried::from).collect();
    assert_eq!(retained.as_slice(), std::slice::from_ref(&original), "the stale window keeps the request for reconciliation");
    assert!(!dir.join(format!("{id}.prompt.json")).exists(), "a stale confirmed-return retry cannot recreate a consumed payload");
    assert!(!dir.join(format!("{id}.sending.json")).exists());
    for (path, bytes) in &receipts {
        assert_eq!(std::fs::read(path).unwrap(), *bytes, "the newer worker's receipt must remain unchanged");
    }
    assert!(notes::recover(&dir, &[]).unwrap().0.is_empty());
    let error = notes::recover(&dir, &[original]).err().expect("the successor's acceptance still prevents replay");
    assert_eq!(error.code, ErrorCode::FileChanged);
    assert!(error.message.contains("already accepted"));
}

#[test]
fn a_second_saved_request_cannot_replay_a_workers_accepted_carried_note() {
    use crate::agent::tests::mailbox_conversation;

    for missing_time in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(temp.path(), "Saved carried request", "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        let dir = notes::notes_dir(&ws.inbox_dir());
        let carried = if missing_time {
            let carried = notes::Carried {
                id: 7,
                note: notes::Left {
                    text: "The instructions carried by both snapshots".into(),
                    shown: "Shared instructions".into(),
                    pictures: Vec::new(),
                    added: None,
                },
            };
            notes::hand_over(&dir, carried.id, &carried.note.text, Some(&carried.note)).unwrap();
            carried
        } else {
            run.add_note("The instructions carried by both snapshots".into(), "Shared instructions".into(), Vec::new());
            notes::Carried::from(&run.waiting()[0])
        };
        let id = carried.id;
        let (waiting, _) = notes::recover(&dir, std::slice::from_ref(&carried)).unwrap();
        run.notes.lock().unwrap().clear();
        run.restore_waiting(waiting).unwrap();
        let mut worker = notes_worker(&ws, &run);
        worker.hold_carried_notes(std::slice::from_ref(&carried));
        let later = RunOptions {
            message: Some(format!("{}\n\nKeep this later request intact", carried.note.text)),
            shown: Some("Shared instructions and a later request".into()),
            carried_notes: vec![carried.clone()],
            ..RunOptions::default()
        };
        queued_request::save(&ws, &later).unwrap();
        let backup = ws.root.join("inbox/queued-request.json");
        let saved = std::fs::read(&backup).unwrap();
        let (mut agent, requests, output) = mailbox_conversation();
        output
            .send(AgentEvent::TurnDone {
                backend: "fixture".into(),
                input_tokens: 1,
                output_tokens: 1,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            })
            .unwrap();
        worker.converse_turn(&mut ws, &mut agent, &carried.note.text, false, false).unwrap();
        assert_eq!(requests.try_recv().unwrap().0.as_deref(), Some(carried.note.text.as_str()));
        assert!(run.waiting().is_empty());
        drop(worker);
        drop(run);
        let fresh_ws = Workspace::open(&ws.root).unwrap();
        let mut restored = RunOptions::default();
        assert!(queued_request::restore(&fresh_ws, &mut restored).unwrap().is_some());
        assert_eq!(restored.message, later.message);
        assert_eq!(restored.carried_notes, later.carried_notes);
        let error = notes::recover(&notes::notes_dir(&fresh_ws.inbox_dir()), &restored.carried_notes)
            .err()
            .expect("acceptance survives deleting the temporary note record");
        assert_eq!(error.code, ErrorCode::FileChanged);
        assert!(error.message.contains("already accepted"));
        assert_eq!(std::fs::read(&backup).unwrap(), saved, "rejecting a stale carried note keeps all newer request text available");
        assert!(!dir.join(format!("{id}.prompt.json")).exists());
        assert!(!dir.join(format!("{id}.json")).exists());
    }
}

#[test]
fn a_rejected_note_save_cannot_claim_another_workers_waiting_payload() {
    for changed_text in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(temp.path(), "Conflicting note save", "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        let note = Note {
            id: 7,
            text: "Keep this window's instructions".into(),
            shown: "This window's note".into(),
            pictures: Vec::new(),
            questions: Vec::new(),
            added: std::time::UNIX_EPOCH + Duration::from_secs(7),
        };
        let mut foreign = note.clone();
        if changed_text {
            foreign.text = "Keep the other window's instructions".into();
        } else {
            foreign.added += Duration::from_secs(1);
        }
        let dir = notes::notes_dir(&ws.inbox_dir());
        notes::hand_over_note(&dir, &foreign, &foreign.text, false).unwrap();
        let path = dir.join(format!("{}.json", note.id));
        let before = std::fs::read(&path).unwrap();
        assert_eq!(run.add_waiting_note(note.clone(), false, None).unwrap_err().code, ErrorCode::FileChanged);
        assert_eq!(run.waiting().as_slice(), std::slice::from_ref(&note), "a refused save retains this window's request for reconciliation");

        let mut worker = notes_worker(&ws, &run);
        let (tx, events) = std::sync::mpsc::channel();
        worker.tx = tx;
        let error = worker.added(&mut ws, false, true).err().expect("a refused save must not authorize claiming a foreign payload");
        assert_eq!(error.code, ErrorCode::FileChanged);
        assert_eq!(std::fs::read(&path).unwrap(), before);
        for suffix in ["prompt.json", "sending.json", "read.json"] {
            assert!(!dir.join(format!("{}.{suffix}", note.id)).exists(), "the other request remains unclaimed");
        }
        assert_eq!(run.waiting().as_slice(), std::slice::from_ref(&note), "a failed preparation keeps the unsaved request available");
        assert!(!events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "a refused preparation cannot publish a delivery");

        // Once its owner withdraws the competing request, this retained note really is
        // memory-only. It can still take the ordinary preparation and acceptance path.
        assert!(notes::take_back_note(&dir, &foreign, None).unwrap());
        let added = worker.added(&mut ws, false, true).unwrap().unwrap();
        assert!(added.prompt.contains(&note.text));
        assert!(!events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "preparing the retry does not publish delivery");
        deliver_added(&mut worker, &mut ws, &added);
        drop(added);
        assert!(run.waiting().is_empty());
        assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);
        let error = notes::recover(&dir, &[notes::Carried::from(&note)]).err().expect("the successful retry is durably accepted");
        assert_eq!(error.code, ErrorCode::FileChanged);
        assert!(error.message.contains("already accepted"));
    }
}
