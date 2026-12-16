use super::*;

const OLD_READ_LIMIT: u64 = 16 * 1024 * 1024;

#[test]
fn accepted_large_notes_can_be_withdrawn_including_json_escape_expansion() {
    for (label, text) in [("Plain large note", "x".repeat(6 * 1024 * 1024)), ("Escaped large note", "\0".repeat(1024 * 1024))] {
        let temp = tempfile::tempdir().unwrap();
        let ws = Workspace::create(temp.path(), label, "Build it", TargetRef::None).unwrap();
        let run = bare_run(&ws);
        let id = run.add_note(text.clone(), text.clone(), Vec::new());
        let dir = notes::notes_dir(&ws.inbox_dir());
        let path = dir.join(format!("{id}.json"));
        assert!(std::fs::metadata(&path).unwrap().len() > OLD_READ_LIMIT, "the accepted record exceeds the former reader's cap");

        let withdrawn = run.try_unsend(id).unwrap().expect("an accepted unread note remains withdrawable");
        assert!(withdrawn.text == text && withdrawn.shown == text, "{label}: withdrawal returns the complete original content");
        assert!(run.waiting().is_empty());
        assert!(!path.exists());
        assert!(notes::claim(&dir).is_empty(), "withdrawal leaves nothing for the hook to deliver");
    }
}

#[test]
fn a_large_unversioned_note_can_be_recovered_and_withdrawn() {
    let temp = tempfile::tempdir().unwrap();
    let ws = Workspace::create(temp.path(), "Legacy large note", "Build it", TargetRef::None).unwrap();
    let dir = notes::notes_dir(&ws.inbox_dir());
    std::fs::create_dir_all(&dir).unwrap();
    let text = "l".repeat(6 * 1024 * 1024);
    let left = notes::Left { text: text.clone(), shown: text.clone(), pictures: Vec::new(), added: None };
    let path = dir.join("7.json");
    // This is the unversioned format written before note submission receipts existed.
    let bytes = serde_json::to_vec(&serde_json::json!({"id": 7, "text": &text, "left": &left})).unwrap();
    assert!(bytes.len() as u64 > OLD_READ_LIMIT);
    std::fs::write(&path, bytes).unwrap();

    let (waiting, read) = notes::recover(&dir, &[]).unwrap();
    assert!(read.is_empty());
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].note == left, "recovery preserves the original words and absent legacy time");
    let run = bare_run(&ws);
    run.restore_waiting(waiting).unwrap();
    let withdrawn = run.try_unsend(7).unwrap().expect("restoring a legacy time must not prevent withdrawal");
    assert!(withdrawn.text == text && withdrawn.shown == text);
    assert!(run.waiting().is_empty());
    assert!(!path.exists());
    assert!(notes::claim(&dir).is_empty());
}

#[test]
fn a_return_that_grows_past_the_old_read_limit_can_finish_cleanup_and_be_withdrawn() {
    let temp = tempfile::tempdir().unwrap();
    let ws = Workspace::create(temp.path(), "Large returned note", "Build it", TargetRef::None).unwrap();
    let run = bare_run(&ws);
    let text = "r".repeat(3 * 1024 * 1024);
    let id = run.add_note(text.clone(), text.clone(), Vec::new());
    let dir = notes::notes_dir(&ws.inbox_dir());
    assert!(std::fs::metadata(dir.join(format!("{id}.json"))).unwrap().len() < OLD_READ_LIMIT);
    let note = run.waiting().pop().unwrap();
    notes::begin_prompt(&dir, &note, None).unwrap();
    notes::accept_prompt(&dir, &note, None).unwrap();

    let blocked = dir.join(format!("{id}.read.json"));
    let mut progress = notes::ReturnProgress::default();
    // Fail cleanup only after the confirmed return is published, retaining the same
    // progress for the retry. The returned/original identities make this record larger.
    assert!(notes::return_note_with(&dir, &note, None, &mut progress, || {}, || std::fs::create_dir(&blocked).unwrap()).is_err());
    let prepared = dir.join(format!("{id}.prompt.json"));
    assert!(std::fs::metadata(&prepared).unwrap().len() > OLD_READ_LIMIT);
    assert!(blocked.is_dir(), "the first attempt reached publication before its cleanup failed");
    std::fs::remove_dir(&blocked).unwrap();

    notes::return_note(&dir, &note, None, &mut progress).unwrap();
    assert!(!dir.join(format!("{id}.json")).exists(), "the retry finishes the earlier payload cleanup");
    let withdrawn = run.try_unsend(id).unwrap().expect("the returned note is waiting again");
    assert!(withdrawn.text == text && withdrawn.shown == text);
    assert!(run.waiting().is_empty());
    assert!(!prepared.exists());
    assert!(!blocked.exists());
    assert!(notes::claim(&dir).is_empty(), "the returned request was withdrawn, not delivered twice");
}
