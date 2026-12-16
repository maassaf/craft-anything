use super::*;

fn run(ws: &Workspace) -> (RebuildRun, Sender<RunEvent>, Arc<Mutex<feed::FeedLog>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let feed = Arc::new(Mutex::new(feed::FeedLog::open(ws)));
    let activity = feed.lock().unwrap().activity();
    let run = RebuildRun {
        rx,
        stop: CancelToken::default(),
        inbox: Inbox::new(ws.inbox_dir()),
        running: Arc::new(AtomicBool::new(true)),
        preview: Arc::default(),
        notes: Arc::default(),
        returned_notes: Arc::default(),
        clean_room: false,
        feed: feed.clone(),
        root: ws.root.clone(),
        started: Instant::now(),
        activity,
    };
    (run, tx, feed)
}

#[test]
fn a_busy_snapshot_returns_without_waiting_and_keeps_queued_events() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "snapshot", "Keep events", TargetRef::None).unwrap();
    let (mut run, tx, feed) = run(&ws);
    let event = RunEvent::Preview("http://127.0.0.1:3210".into());
    emit_event(&feed, &tx, &Wake::default(), event.clone());
    let held = feed.lock().unwrap();
    assert!(run.try_snapshot().is_none(), "a UI snapshot cannot wait on the held writer mutex");
    drop(held);
    assert_eq!(run.poll(), vec![event], "a failed snapshot did not consume bookkeeping events");
}

#[test]
fn a_snapshot_keeps_visual_events_once_and_returns_all_bookkeeping() {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "snapshot", "Keep events", TargetRef::None).unwrap();
    let (mut run, tx, feed) = run(&ws);
    let id = run.inbox.post(craft_anything_engine::inbox::RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
    let question = run.inbox.pending().pop().unwrap();
    let events = vec![
        RunEvent::Agent(AgentEvent::TextDelta { text: "Before".into() }),
        RunEvent::Ask(question),
        RunEvent::Preview("http://127.0.0.1:3210".into()),
        RunEvent::Finished { ok: true, message: "Done".into(), paused: false },
    ];
    for event in &events {
        emit_event(&feed, &tx, &Wake::default(), event.clone());
    }
    let (items, drained) = run.try_snapshot().unwrap();
    assert_eq!(drained, events, "Ask, Preview and Finished bookkeeping belongs to the caller");
    assert_eq!(items.iter().filter(|item| matches!(item, feed::FeedItem::Agent { text, .. } if text == "Before")).count(), 1);
    assert_eq!(items.iter().filter(|item| matches!(item, feed::FeedItem::Ask { request, .. } if request.id == id)).count(), 1);
    assert!(run.poll().is_empty(), "the same events cannot be counted twice");
    let (again, drained) = run.try_snapshot().unwrap();
    assert_eq!(again, items);
    assert!(drained.is_empty());
    let later = RunEvent::Note { shown: "After the snapshot".into(), pictures: Vec::new() };
    emit_event(&feed, &tx, &Wake::default(), later.clone());
    let after = run.poll();
    assert_eq!(after, vec![later]);
    let mut visible = items;
    for event in after {
        feed::apply(&mut visible, &event);
    }
    assert_eq!(visible.iter().filter(|item| matches!(item, feed::FeedItem::User(text) if text.text() == "After the snapshot")).count(), 1);
}
