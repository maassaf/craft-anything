use super::*;
use std::fs;

fn note(id: u64) -> super::super::Note {
    super::super::Note {
        id,
        text: format!("Keep request {id} for the builder"),
        shown: format!("Request {id}"),
        pictures: Vec::new(),
        questions: Vec::new(),
        added: std::time::UNIX_EPOCH + Duration::from_secs(id),
    }
}

#[test]
fn a_missing_hook_directory_is_empty_but_a_directory_error_is_reported() {
    let temp = tempfile::tempdir().unwrap();
    let dir = notes_dir(temp.path());
    let empty = claim_checked(&dir).unwrap();
    assert!(empty.texts.is_empty() && empty.error.is_none());
    assert!(empty.hook_output().is_none());

    let bytes = b"This is a file, not a note directory";
    fs::write(&dir, bytes).unwrap();
    let error = claim_checked(&dir).unwrap_err();
    assert!(error.message.contains(&dir.display().to_string()));
    assert_eq!(fs::read(&dir).unwrap(), bytes);
}

#[test]
fn hook_preflight_reports_bad_candidates_without_claiming_earlier_notes() {
    for failure in ["malformed", "future", "directory", "missing_text"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(7);
        hand_over_note(&dir, &first, &first.text, false).unwrap();
        let before = fs::read(pending(&dir, first.id)).unwrap();
        let bad_path = pending(&dir, 8);
        let bytes: &[u8] = match failure {
            "malformed" => b"{not json",
            "future" => br#"{"version":2,"id":8,"text":"Keep the future note"}"#,
            _ => br#"{"version":1,"id":8}"#,
        };
        if failure == "directory" {
            fs::create_dir(&bad_path).unwrap();
        } else {
            fs::write(&bad_path, bytes).unwrap();
        }

        let error = claim_checked(&dir).unwrap_err();
        assert!(error.message.contains("Waiting note 8"), "{failure}: {error:?}");
        assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), before, "{failure}");
        assert!(!read(&dir, first.id).exists() && !read(&dir, 8).exists(), "preflight must finish before any note changes hands: {failure}");
        if failure == "directory" {
            assert!(bad_path.is_dir());
            fs::remove_dir(&bad_path).unwrap();
        } else {
            assert_eq!(fs::read(&bad_path).unwrap(), bytes, "{failure}");
            fs::remove_file(&bad_path).unwrap();
        }
        let retried = claim_checked(&dir).unwrap();
        assert_eq!(retried.texts.as_slice(), std::slice::from_ref(&first.text));
        assert!(retried.error.is_none());
    }
}

#[test]
fn a_later_claim_rename_failure_delivers_prior_text_and_retries_only_remaining_notes() {
    let temp = tempfile::tempdir().unwrap();
    let dir = notes_dir(temp.path());
    let first = note(7);
    let second = note(8);
    let third = note(9);
    for note in [&first, &second, &third] {
        hand_over_note(&dir, note, &note.text, false).unwrap();
    }
    let before_first = fs::read(pending(&dir, first.id)).unwrap();
    let before_second = fs::read(pending(&dir, second.id)).unwrap();
    let before_third = fs::read(pending(&dir, third.id)).unwrap();

    let partial = claim_checked_with(&dir, |id| {
        assert_eq!(id, first.id, "only the first rename can succeed before the blocker is removed");
        // Create a real filesystem failure after preflight, without mocking the rename.
        fs::create_dir(read(&dir, second.id)).unwrap();
    })
    .unwrap();
    assert_eq!(partial.texts.as_slice(), std::slice::from_ref(&first.text));
    let error = partial.error.as_ref().expect("a failed rename cannot look like a complete delivery");
    assert!(error.message.contains("Waiting note 8"));
    assert!(!pending(&dir, first.id).exists());
    assert_eq!(fs::read(read(&dir, first.id)).unwrap(), before_first);
    assert_eq!(fs::read(pending(&dir, second.id)).unwrap(), before_second);
    assert_eq!(fs::read(pending(&dir, third.id)).unwrap(), before_third);
    assert!(!read(&dir, third.id).exists());

    let rendered: serde_json::Value = serde_json::from_str(&partial.hook_output().unwrap()).unwrap();
    assert_eq!(rendered["hookSpecificOutput"]["hookEventName"], "PostToolUse");
    let context = rendered["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
    assert!(context.contains(&first.text), "the already-read note must actually reach the builder");
    assert!(!context.contains(&second.text) && !context.contains(&third.text), "unclaimed notes are not part of the delivered request");
    assert!(context.contains(&error.message), "the filesystem failure must be visible in normal hook context");
    assert!(context.contains("Notes 8, 9 were not delivered") && context.contains("retry the hook"));

    fs::remove_dir(read(&dir, second.id)).unwrap();
    let retried = claim_checked(&dir).unwrap();
    assert_eq!(retried.texts, [second.text, third.text]);
    assert!(retried.error.is_none());
    assert_eq!(fs::read(read(&dir, first.id)).unwrap(), before_first);
    assert_eq!(fs::read(read(&dir, second.id)).unwrap(), before_second);
    assert_eq!(fs::read(read(&dir, third.id)).unwrap(), before_third);
    let empty = claim_checked(&dir).unwrap();
    assert!(empty.texts.is_empty() && empty.error.is_none() && empty.hook_output().is_none(), "retry must not replay read notes");
}

#[test]
fn the_hook_leaves_matching_pending_and_prepared_copies_for_prompt_submission() {
    let temp = tempfile::tempdir().unwrap();
    let dir = notes_dir(temp.path());
    let prepared = note(7);
    hand_over_note(&dir, &prepared, &prepared.text, false).unwrap();
    assert!(take_for_prompt(&dir, prepared.id).unwrap());
    // Interrupted hand-over: pending was published, but its matching prepared copy was
    // not yet retired. Neither copy may be stranded by a hook claiming just pending.
    fs::copy(prompt(&dir, prepared.id), pending(&dir, prepared.id)).unwrap();
    let before_pending = fs::read(pending(&dir, prepared.id)).unwrap();
    let before_prompt = fs::read(prompt(&dir, prepared.id)).unwrap();
    let ordinary = note(8);
    hand_over_note(&dir, &ordinary, &ordinary.text, false).unwrap();

    let claimed = claim_checked(&dir).unwrap();
    assert_eq!(claimed.texts.as_slice(), std::slice::from_ref(&ordinary.text), "ordinary pending notes still go through the hook");
    assert!(claimed.error.is_none());
    assert_eq!(fs::read(pending(&dir, prepared.id)).unwrap(), before_pending);
    assert_eq!(fs::read(prompt(&dir, prepared.id)).unwrap(), before_prompt);
    assert!(!read(&dir, prepared.id).exists());
    finish_acknowledgement(&dir, &Carried::from(&ordinary)).unwrap();

    let (waiting, read) = recover(&dir, &[]).unwrap();
    assert_eq!(waiting.len(), 1, "the prepared request is still recoverable exactly once");
    assert_eq!(waiting[0].id, prepared.id);
    assert!(read.is_empty());
    begin_prompt(&dir, &prepared, None).unwrap();
    assert!(!pending(&dir, prepared.id).exists() && !prompt(&dir, prepared.id).exists());
    accept_prompt(&dir, &prepared, None).unwrap();
    let (waiting, read) = recover(&dir, &[]).unwrap();
    assert!(waiting.is_empty() && read.is_empty(), "no accepted prepared residue may block the next startup");
}

#[test]
fn hook_preflight_validates_answers_before_claiming_any_note() {
    for questions in [serde_json::Value::Null, serde_json::json!(["not a question record"])] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(7);
        let bad = note(8);
        for note in [&first, &bad] {
            hand_over_note(&dir, note, &note.text, false).unwrap();
        }
        let path = pending(&dir, bad.id);
        let mut file: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        file["questions"] = questions;
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        let first_bytes = fs::read(pending(&dir, first.id)).unwrap();
        let bad_bytes = fs::read(&path).unwrap();
        let error = claim_checked(&dir).expect_err("invalid answers must be rejected before hook delivery");
        assert!(error.message.contains("Waiting note 8"));
        assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), first_bytes);
        assert_eq!(fs::read(&path).unwrap(), bad_bytes);
        assert!(!read(&dir, first.id).exists() && !read(&dir, bad.id).exists());

        // Older records omitted the field. They remain readable as an empty answer list.
        file.as_object_mut().unwrap().remove("questions");
        fs::write(&path, serde_json::to_vec(&file).unwrap()).unwrap();
        assert_eq!(claim_checked(&dir).unwrap().texts, [first.text, bad.text]);
        let (waiting, receipts) = recover(&dir, &[]).unwrap();
        assert!(waiting.is_empty());
        assert_eq!(receipts.len(), 2);
        assert!(receipts.iter().all(|receipt| receipt.note.questions.is_empty()));
    }
}
