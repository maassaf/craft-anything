use super::*;
use std::fs;
use std::time::UNIX_EPOCH;

fn note(id: u64, text: &str) -> super::super::Note {
    super::super::Note { id, text: text.into(), shown: text.into(), pictures: Vec::new(), questions: Vec::new(), added: UNIX_EPOCH + Duration::from_secs(id) }
}

fn accept(dir: &Path, note: &super::super::Note) {
    begin_prompt(dir, note, None).unwrap();
    accept_prompt(dir, note, None).unwrap();
}

#[test]
fn a_terminal_carried_batch_preserves_pending_notes_and_confirmed_returns() {
    for terminal in ["accepted", "read", "withdrawn"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(1, "Still waiting for the original builder");
        let returned = note(2, "Explicitly returned by an empty turn");
        let last = note(3, "Already handled by another worker");
        let returned_identity = Carried::from(&returned);
        let last_identity = Carried::from(&last);

        hand_over_note(&dir, &returned, &returned.text, false).unwrap();
        accept(&dir, &returned);
        hand_over_note(&dir, &last, &last.text, false).unwrap();
        let terminal_path = match terminal {
            "accepted" => {
                accept(&dir, &last);
                acceptance_path(&dir, &last_identity).unwrap()
            }
            "read" => {
                assert_eq!(claim_checked(&dir).unwrap().texts.as_slice(), std::slice::from_ref(&last.text));
                read(&dir, last.id)
            }
            _ => {
                assert_eq!(terminal, "withdrawn");
                assert!(take_back_note(&dir, &last, None).unwrap());
                withdrawal_path(&dir, &last_identity).unwrap()
            }
        };
        // This is the durable publication boundary of return_note: the explicit return
        // exists, but interruption has not yet retired its old acceptance proof.
        save_note(&prompt(&dir, returned.id), returned.id, &returned.text, Some(&returned_identity.note), &[], true, Some(&returned_identity)).unwrap();
        hand_over_note(&dir, &first, &first.text, false).unwrap();
        let first_bytes = fs::read(pending(&dir, first.id)).unwrap();
        let returned_bytes = fs::read(prompt(&dir, returned.id)).unwrap();
        let proof = acceptance_path(&dir, &returned_identity).unwrap();
        let proof_bytes = fs::read(&proof).unwrap();
        let terminal_bytes = fs::read(&terminal_path).unwrap();
        let carried = [Carried::from(&first), returned_identity.clone(), last_identity];

        let error = recover(&dir, &carried).err().expect("a terminal member must reject the saved request");
        assert_eq!(error.code, ErrorCode::FileChanged, "{terminal}");
        assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), first_bytes, "{terminal}: the original hook keeps its pending note");
        assert!(!prompt(&dir, first.id).exists());
        assert_eq!(fs::read(prompt(&dir, returned.id)).unwrap(), returned_bytes);
        assert_eq!(fs::read(&proof).expect("a rejected batch cannot retire another member's return evidence"), proof_bytes);
        assert_eq!(fs::read(terminal_path).unwrap(), terminal_bytes);

        let (waiting, _) = recover(&dir, std::slice::from_ref(&returned_identity)).unwrap();
        assert!(waiting.iter().any(|waiting| waiting.id == returned.id && waiting.delivered), "the confirmed return remains eligible for a valid successor");
        assert!(!was_accepted(&dir, &returned_identity).unwrap());
        assert_eq!(
            claim_checked(&dir).unwrap().texts.as_slice(),
            std::slice::from_ref(&first.text),
            "the original builder can still claim the earlier pending note"
        );
        accept(&dir, &returned);
        assert!(was_accepted(&dir, &returned_identity).unwrap());
    }
}

#[test]
fn a_failed_carried_move_restores_pending_notes_and_reports_every_unrestored_owner() {
    for obstruct_restore in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(1, "First pending request");
        let second = note(2, "Second pending request");
        let last = note(3, "The later move will fail");
        let already_prepared = note(4, "Already owned by the prepared path");
        let foreign = note(second.id, "A different owner must remain untouched");
        for note in [&first, &second, &last, &already_prepared] {
            hand_over_note(&dir, note, &note.text, false).unwrap();
        }
        assert!(take_for_prompt_note(&dir, &already_prepared, None).unwrap().is_none());
        let first_bytes = fs::read(pending(&dir, first.id)).unwrap();
        let second_bytes = fs::read(pending(&dir, second.id)).unwrap();
        let last_bytes = fs::read(pending(&dir, last.id)).unwrap();
        let prepared_bytes = fs::read(prompt(&dir, already_prepared.id)).unwrap();
        let carried = [Carried::from(&first), Carried::from(&already_prepared), Carried::from(&second), Carried::from(&last)];
        let conflict = prompt(&dir, last.id).join("foreign-file");
        let mut foreign_bytes = None;

        let error = with_submission_lock(&dir, || {
            recover_locked_with(&dir, &carried, |id| {
                if id == second.id {
                    // A real later filesystem conflict appears after the whole batch was
                    // checked and two pending-only notes were successfully moved.
                    fs::create_dir(prompt(&dir, last.id)).unwrap();
                    fs::write(&conflict, b"Keep the unrelated obstruction").unwrap();
                    if obstruct_restore {
                        let identity = Carried::from(&foreign);
                        save_note(&pending(&dir, second.id), second.id, &foreign.text, Some(&identity.note), &[], false, None).unwrap();
                        foreign_bytes = Some(fs::read(pending(&dir, second.id)).unwrap());
                    }
                }
            })
        })
        .err()
        .expect("the later filesystem conflict must reject the start");

        assert_eq!(
            fs::read(pending(&dir, first.id)).expect("a failed later move must restore earlier pending notes"),
            first_bytes,
            "restoring an earlier note must continue after another restoration fails"
        );
        assert!(!prompt(&dir, first.id).exists());
        assert_eq!(fs::read(prompt(&dir, already_prepared.id)).unwrap(), prepared_bytes, "a pre-existing prepared record is never rolled back");
        assert!(!pending(&dir, already_prepared.id).exists());
        assert_eq!(fs::read(pending(&dir, last.id)).unwrap(), last_bytes);
        assert_eq!(fs::read(&conflict).unwrap(), b"Keep the unrelated obstruction");
        if let Some(foreign_bytes) = foreign_bytes {
            assert_eq!(fs::read(pending(&dir, second.id)).unwrap(), foreign_bytes, "rollback cannot replace a foreign owner");
            assert_eq!(fs::read(prompt(&dir, second.id)).unwrap(), second_bytes, "the original payload remains available for reconciliation");
            assert!(error.message.contains("could not restore") && error.message.contains(&format!("note {}", second.id)), "{}", error.for_people());
        } else {
            assert_eq!(fs::read(pending(&dir, second.id)).unwrap(), second_bytes);
            assert!(!prompt(&dir, second.id).exists());
            fs::remove_file(&conflict).unwrap();
            fs::remove_dir(prompt(&dir, last.id)).unwrap();
            assert_eq!(claim_checked(&dir).unwrap().texts, [first.text.clone(), second.text.clone(), last.text.clone()]);
        }
    }
}

#[test]
fn recovery_finishes_an_interrupted_withdrawal_and_keeps_other_notes_deliverable() {
    for legacy in [false, true] {
        for prepared in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let withdrawn = note(1, "The person has withdrawn this request");
            let waiting = note(2, "An unrelated request still needs delivery");
            let identity = Carried::from(&withdrawn);
            let mut original = identity.clone();
            if legacy {
                original.note.added = None;
            }
            hand_over_note_from(&dir, &withdrawn, &withdrawn.text, false, Some(&original)).unwrap();
            if prepared {
                assert!(take_for_prompt_note(&dir, &withdrawn, Some(&original)).unwrap().is_none());
            }
            let payload = if prepared { prompt(&dir, withdrawn.id) } else { pending(&dir, withdrawn.id) };
            let bytes = fs::read(&payload).unwrap();
            // take_back_locked writes the current proof first. Simulate interruption
            // before the legacy proof or either waiting payload could be removed.
            record_proof(&dir, WITHDRAWALS, &identity).unwrap();
            hand_over_note(&dir, &waiting, &waiting.text, false).unwrap();
            let waiting_bytes = fs::read(pending(&dir, waiting.id)).unwrap();
            for cached in [&identity, &original] {
                let error = recover(&dir, std::slice::from_ref(cached)).err().expect("a queued copy must still observe withdrawal");
                assert_eq!(error.code, ErrorCode::FileChanged);
                assert_eq!(fs::read(&payload).unwrap(), bytes);
                assert_eq!(fs::read(pending(&dir, waiting.id)).unwrap(), waiting_bytes);
            }

            if !prepared {
                let foreign = note(withdrawn.id, "A different owner of the prepared slot");
                let foreign_identity = Carried::from(&foreign);
                let path = prompt(&dir, foreign.id);
                save_note(&path, foreign.id, &foreign.text, Some(&foreign_identity.note), &[], false, None).unwrap();
                let foreign_bytes = fs::read(&path).unwrap();
                assert!(recover(&dir, &[]).is_err(), "withdrawal cleanup must validate every occupied slot first");
                assert_eq!(fs::read(&path).unwrap(), foreign_bytes);
                assert_eq!(fs::read(&payload).unwrap(), bytes);
                fs::remove_file(path).unwrap();
            }

            let (notes, reads) = recover(&dir, &[]).expect("an interrupted withdrawal must not block unrelated waiting notes");
            assert!(reads.is_empty());
            assert_eq!(notes.len(), 1);
            assert_eq!(notes[0].note, Carried::from(&waiting).note);
            assert!(!pending(&dir, withdrawn.id).exists() && !prompt(&dir, withdrawn.id).exists());
            assert!(was_withdrawn(&dir, &identity).unwrap() && was_withdrawn(&dir, &original).unwrap());
            assert!(!was_accepted(&dir, &identity).unwrap());
            for cached in [&identity, &original] {
                assert!(recover(&dir, std::slice::from_ref(cached)).is_err(), "finishing cleanup cannot revive an old queued snapshot");
                assert_eq!(fs::read(pending(&dir, waiting.id)).unwrap(), waiting_bytes);
            }
            assert_eq!(
                claim_checked(&dir).unwrap().texts.as_slice(),
                std::slice::from_ref(&waiting.text),
                "unrelated waiting notes can be delivered after restart"
            );
        }
    }
}

#[test]
fn a_failed_carried_batch_preserves_both_original_waiting_copies() {
    for different_answers in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(1, "Both copies must survive a failed batch");
        let last = note(2, "A later member cannot be prepared");
        hand_over_note(&dir, &first, &first.text, false).unwrap();
        assert!(take_for_prompt(&dir, first.id).unwrap());
        fs::copy(prompt(&dir, first.id), pending(&dir, first.id)).unwrap();
        if different_answers {
            let mut file: serde_json::Value = serde_json::from_slice(&fs::read(prompt(&dir, first.id)).unwrap()).unwrap();
            let question =
                craft_anything_engine::questions::AskedQuestion::new("Which copy?".into(), "The prepared answer".into(), true, "Fixture".into(), None, 0);
            file["questions"] = serde_json::json!([question]);
            fs::write(prompt(&dir, first.id), serde_json::to_vec(&file).unwrap()).unwrap();
        }
        hand_over_note(&dir, &last, &last.text, false).unwrap();
        let before_pending = fs::read(pending(&dir, first.id)).unwrap();
        let before_prompt = fs::read(prompt(&dir, first.id)).unwrap();
        let before_last = fs::read(pending(&dir, last.id)).unwrap();
        let carried = [Carried::from(&first), Carried::from(&last)];
        let error = with_submission_lock(&dir, || {
            recover_locked_with(&dir, &carried, |id| {
                if id == first.id {
                    fs::create_dir(prompt(&dir, last.id)).unwrap();
                }
            })
        });
        assert!(error.is_err(), "differing copies or a later move failure must reject the batch");
        assert_eq!(fs::read(pending(&dir, first.id)).expect("failed recovery must retain the original pending copy"), before_pending);
        assert_eq!(fs::read(prompt(&dir, first.id)).unwrap(), before_prompt, "failed recovery must retain the original prepared copy");
        assert_eq!(fs::read(pending(&dir, last.id)).unwrap(), before_last);
        if different_answers {
            assert!(!prompt(&dir, last.id).exists(), "differing delivery metadata is rejected before any carried move");
            assert!(recover(&dir, &[]).is_err(), "ordinary restart must reject different copies before restaging either one");
            assert!(begin_prompt(&dir, &first, None).is_err());
            assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), before_pending);
            assert_eq!(fs::read(prompt(&dir, first.id)).unwrap(), before_prompt);
        } else {
            fs::remove_dir(prompt(&dir, last.id)).unwrap();
            recover(&dir, &carried).unwrap();
            assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), before_pending);
            assert_eq!(fs::read(prompt(&dir, first.id)).unwrap(), before_prompt);
            accept(&dir, &first);
            accept(&dir, &last);
            let (waiting, read) = recover(&dir, &[]).unwrap();
            assert!(waiting.is_empty() && read.is_empty(), "actual submission consumes identical copies exactly once");
        }
    }
}

#[test]
fn ordinary_recovery_preserves_different_waiting_copies_before_any_cleanup() {
    for field in ["questions", "text"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let first = note(1, "A waiting note with two saved deliveries");
        hand_over_note(&dir, &first, &first.text, false).unwrap();
        assert!(take_for_prompt(&dir, first.id).unwrap());
        fs::copy(prompt(&dir, first.id), pending(&dir, first.id)).unwrap();
        let mut file: serde_json::Value = serde_json::from_slice(&fs::read(prompt(&dir, first.id)).unwrap()).unwrap();
        if field == "questions" {
            let question = craft_anything_engine::questions::AskedQuestion::new(
                "Which answer was prepared?".into(),
                "Keep this original answer".into(),
                true,
                "Fixture".into(),
                None,
                0,
            );
            file[field] = serde_json::json!([question]);
        } else {
            file[field] = serde_json::json!("Different rendered text for the same original note");
        }
        fs::write(prompt(&dir, first.id), serde_json::to_vec(&file).unwrap()).unwrap();
        let before_pending = fs::read(pending(&dir, first.id)).unwrap();
        let before_prompt = fs::read(prompt(&dir, first.id)).unwrap();

        let error = recover(&dir, &[]).err().expect("restart must retain conflicting delivery metadata for reconciliation");
        assert_eq!(error.code, ErrorCode::FileChanged, "{field}");
        assert_eq!(fs::read(pending(&dir, first.id)).unwrap(), before_pending, "{field}");
        assert_eq!(fs::read(prompt(&dir, first.id)).unwrap(), before_prompt, "{field}");
    }
}
