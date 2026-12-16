use super::*;
use std::collections::BTreeMap;
use std::fs;
use std::time::UNIX_EPOCH;

fn note_fixture() -> super::super::Note {
    super::super::Note {
        id: 7,
        text: "Keep the original instructions".into(),
        shown: "Original request".into(),
        pictures: vec![PathBuf::from("pictures/original.png")],
        questions: Vec::new(),
        added: UNIX_EPOCH + Duration::from_secs(7),
    }
}

fn original_identity(note: &super::super::Note, legacy: bool) -> Carried {
    let mut identity = Carried::from(note);
    if legacy {
        identity.note.added = None;
    }
    identity
}

/// Include every payload and receipt, so a refusal cannot silently damage another request.
fn disk_state(dir: &Path) -> BTreeMap<PathBuf, Option<Vec<u8>>> {
    let mut state = BTreeMap::new();
    let mut directories = vec![dir.to_path_buf()];
    while let Some(directory) = directories.pop() {
        let entries = match fs::read_dir(&directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound && directory.as_path() == dir => continue,
            Err(error) => panic!("could not inspect {}: {error}", directory.display()),
        };
        for entry in entries {
            let entry = entry.unwrap();
            let path = entry.path();
            let relative = path.strip_prefix(dir).unwrap().to_path_buf();
            if entry.file_type().unwrap().is_dir() {
                state.insert(relative, None);
                directories.push(path);
            } else {
                state.insert(relative, Some(fs::read(path).unwrap()));
            }
        }
    }
    state
}

fn assert_changed<T>(result: Result<T, ToolError>, operation: &str) {
    let Err(error) = result else { panic!("{operation} unexpectedly succeeded") };
    assert_eq!(error.code, ErrorCode::FileChanged, "{operation}: {}", error.message);
}

#[test]
fn a_withdrawn_prepared_note_cannot_be_recreated_from_a_cached_copy() {
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = note_fixture();
        let origin = original_identity(&note, legacy);
        hand_over(&dir, note.id, &note.text, Some(&origin.note)).unwrap();
        assert!(take_for_prompt(&dir, note.id).unwrap());
        let cached = note.clone();

        assert!(take_back_note(&dir, &note, Some(&origin)).unwrap());
        assert!(was_withdrawn(&dir, &origin).unwrap());
        assert!(was_withdrawn(&dir, &Carried::from(&cached)).unwrap());
        assert!(!was_accepted(&dir, &origin).unwrap(), "withdrawal is not delivery");
        let withdrawn = disk_state(&dir);
        clear(&dir);
        assert_eq!(disk_state(&dir), withdrawn, "routine cleanup must retain withdrawal evidence");
        assert_changed(hand_over_note(&dir, &cached, &cached.text, false), "cached waiting note restoration");
        assert_eq!(disk_state(&dir), withdrawn);

        for saved_origin in [None, Some(&origin)] {
            assert_changed(begin_prompt(&dir, &cached, saved_origin), "cached prompt submission");
            assert_eq!(disk_state(&dir), withdrawn);
            assert_changed(restage_note(&dir, &cached, saved_origin), "cached restaging");
            assert_eq!(disk_state(&dir), withdrawn);
            assert_changed(return_note(&dir, &cached, saved_origin, &mut ReturnProgress::default()), "cached confirmed return");
            assert_eq!(disk_state(&dir), withdrawn);
        }
        for identity in [&origin, &Carried::from(&cached)] {
            assert_changed(recover(&dir, std::slice::from_ref(identity)), "cached queued request recovery");
            assert_eq!(disk_state(&dir), withdrawn);
        }

        // Legacy recovery must not move the evidence aside after an unrelated unreadable entry.
        let receipt = withdrawal_path(&dir, &origin).unwrap();
        let original_receipt = fs::read(&receipt).unwrap();
        fs::create_dir(pending(&dir, note.id + 1)).unwrap();
        assert!(take_left(&dir, true).is_empty());
        assert_eq!(fs::read(receipt).unwrap(), original_receipt);
        assert_changed(begin_prompt(&dir, &cached, Some(&origin)), "submission after failed legacy cleanup");
    }
}

#[test]
fn a_fresh_memory_only_note_can_be_submitted_or_withdrawn() {
    for withdraw in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = note_fixture();
        let identity = Carried::from(&note);
        assert!(!dir.exists(), "the fixture has never published a note or receipt");

        if withdraw {
            assert!(take_back_note(&dir, &note, None).unwrap());
            assert!(was_withdrawn(&dir, &identity).unwrap());
            assert!(!was_accepted(&dir, &identity).unwrap());
            assert_changed(begin_prompt(&dir, &note, None), "withdrawn memory-only request");
            assert!(!sending(&dir, note.id).exists());
        } else {
            begin_prompt(&dir, &note, None).unwrap();
            assert!(sending(&dir, note.id).is_file());
            accept_prompt(&dir, &note, None).unwrap();
            assert!(was_accepted(&dir, &identity).unwrap());
            assert!(!was_withdrawn(&dir, &identity).unwrap());
            assert!(!sending(&dir, note.id).exists());
        }
    }
}

#[test]
fn a_withdrawal_does_not_block_a_different_note_reusing_the_numeric_id() {
    for legacy in [false, true] {
        for change_text in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let old = note_fixture();
            let origin = original_identity(&old, legacy);
            hand_over(&dir, old.id, &old.text, Some(&origin.note)).unwrap();
            assert!(take_back_note(&dir, &old, Some(&origin)).unwrap());
            let receipt = withdrawal_path(&dir, &origin).unwrap();
            let old_proof = fs::read(&receipt).unwrap();

            let mut newer = old.clone();
            if change_text {
                newer.text = "A different request using the old number".into();
            } else {
                newer.added += Duration::from_secs(1);
            }
            let identity = Carried::from(&newer);
            assert!(!was_withdrawn(&dir, &identity).unwrap());
            begin_prompt(&dir, &newer, None).unwrap();
            accept_prompt(&dir, &newer, None).unwrap();
            assert!(was_accepted(&dir, &identity).unwrap());
            assert!(was_withdrawn(&dir, &origin).unwrap());
            assert_eq!(fs::read(&receipt).unwrap(), old_proof, "accepting a newer request preserves the old withdrawal");
            assert_changed(begin_prompt(&dir, &old, Some(&origin)), "old request after the reused id was accepted");
        }
    }
}

#[test]
fn acceptance_and_withdrawal_remain_distinct_across_a_confirmed_return() {
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = note_fixture();
        let identity = Carried::from(&note);
        let origin = original_identity(&note, legacy);
        begin_prompt(&dir, &note, Some(&origin)).unwrap();
        accept_prompt(&dir, &note, Some(&origin)).unwrap();
        let accepted_state = disk_state(&dir);

        assert!(!matches!(take_back_note(&dir, &note, Some(&origin)), Ok(true)), "an already delivered note cannot be withdrawn");
        assert_eq!(disk_state(&dir), accepted_state);
        assert!(was_accepted(&dir, &origin).unwrap());
        assert!(!was_withdrawn(&dir, &origin).unwrap());

        return_note(&dir, &note, Some(&origin), &mut ReturnProgress::default()).unwrap();
        assert!(!was_accepted(&dir, &origin).unwrap());
        assert!(!was_accepted(&dir, &identity).unwrap());
        assert!(!was_withdrawn(&dir, &origin).unwrap());
        assert!(take_back_note(&dir, &note, Some(&origin)).unwrap());
        assert!(was_withdrawn(&dir, &origin).unwrap());
        assert!(was_withdrawn(&dir, &identity).unwrap());
        assert!(!was_accepted(&dir, &identity).unwrap());
        assert_changed(return_note(&dir, &note, Some(&origin), &mut ReturnProgress::default()), "return after an explicit withdrawal");
    }
}

#[test]
fn invalid_withdrawal_evidence_preserves_the_waiting_payload() {
    for invalid in ["corrupt", "future", "mismatch"] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = note_fixture();
        let identity = Carried::from(&note);
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        let receipt = withdrawal_path(&dir, &identity).unwrap();
        fs::create_dir_all(receipt.parent().unwrap()).unwrap();
        let bytes = match invalid {
            "corrupt" => b"{broken".to_vec(),
            "future" => serde_json::to_vec(&serde_json::json!({"version": 2, "identity": acceptance_fingerprint(&identity).unwrap()})).unwrap(),
            _ => br#"{"version":1,"identity":"different"}"#.to_vec(),
        };
        fs::write(&receipt, bytes).unwrap();
        let before = disk_state(&dir);

        assert!(take_back_note(&dir, &note, None).is_err(), "{invalid}: withdrawal must report uncertain evidence");
        assert_eq!(disk_state(&dir), before, "{invalid}: a failed withdrawal keeps the payload");
        assert!(begin_prompt(&dir, &note, None).is_err(), "{invalid}: missing valid proof does not mean a fresh note");
        assert_eq!(disk_state(&dir), before);
        assert!(recover(&dir, std::slice::from_ref(&identity)).is_err(), "{invalid}");
        assert_eq!(disk_state(&dir), before);
        assert!(restage_note(&dir, &note, None).is_err(), "{invalid}");
        assert_eq!(disk_state(&dir), before);
        assert!(return_note(&dir, &note, None, &mut ReturnProgress::default()).is_err(), "{invalid}");
        assert_eq!(disk_state(&dir), before, "{invalid}: neither payload nor invalid proof is replaced");
    }
}

#[test]
fn a_confirmed_return_preserves_every_foreign_slot_and_can_retry_after_it_is_released() {
    for legacy in [false, true] {
        for change_text in [false, true] {
            for slot in ["pending", "prompt", "read", "sending"] {
                let temp = tempfile::tempdir().unwrap();
                let dir = notes_dir(temp.path());
                let old = note_fixture();
                let origin = original_identity(&old, legacy);
                begin_prompt(&dir, &old, Some(&origin)).unwrap();
                accept_prompt(&dir, &old, Some(&origin)).unwrap();

                let mut newer = old.clone();
                if change_text {
                    newer.text = "A newer request owns this number".into();
                } else {
                    newer.added += Duration::from_secs(1);
                }
                let newer_identity = Carried::from(&newer);
                hand_over_note(&dir, &newer, &newer.text, false).unwrap();
                match slot {
                    "prompt" => assert!(take_for_prompt(&dir, newer.id).unwrap()),
                    "read" => assert_eq!(claim(&dir), [newer.text.clone()]),
                    "sending" => {
                        assert!(take_for_prompt(&dir, newer.id).unwrap());
                        begin_prompt(&dir, &newer, None).unwrap();
                    }
                    _ => {}
                }
                let before = disk_state(&dir);
                let mut progress = ReturnProgress::default();
                assert_changed(return_note(&dir, &old, Some(&origin), &mut progress), slot);
                assert_eq!(disk_state(&dir), before, "{slot}: a refused return cannot overwrite, delete or retire another identity");
                assert!(was_accepted(&dir, &origin).unwrap(), "{slot}: the old acceptance must remain recoverable too");

                // The same retained return remains legitimate after the other owner leaves
                // the slot. Its retry must preserve that newer owner's independent receipt.
                let newer_proof = match slot {
                    "read" => {
                        finish_acknowledgement(&dir, &Carried::from(&newer)).unwrap();
                        acceptance_path(&dir, &newer_identity).unwrap()
                    }
                    "sending" => {
                        accept_prompt(&dir, &newer, None).unwrap();
                        acceptance_path(&dir, &newer_identity).unwrap()
                    }
                    _ => {
                        assert!(take_back_note(&dir, &newer, None).unwrap());
                        withdrawal_path(&dir, &newer_identity).unwrap()
                    }
                };
                let newer_bytes = fs::read(&newer_proof).unwrap();
                return_note(&dir, &old, Some(&origin), &mut progress).unwrap();
                assert_eq!(fs::read(newer_proof).unwrap(), newer_bytes, "{slot}: a different identity's proof survives the old return");
                assert!(!was_accepted(&dir, &origin).unwrap());
                let (waiting, read) = recover(&dir, &[]).unwrap();
                assert!(read.is_empty());
                assert_eq!(waiting.len(), 1);
                assert_eq!(waiting[0].note, Carried::from(&old).note);
                assert_eq!(waiting[0].returned.as_ref(), Some(&origin));
            }
        }
    }
}

#[test]
fn a_legacy_identity_survives_restarting_before_withdrawal() {
    for carried_in_prompt in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let legacy = original_identity(&note_fixture(), true);
        hand_over(&dir, legacy.id, &legacy.note.text, Some(&legacy.note)).unwrap();
        let carried: &[Carried] = if carried_in_prompt { std::slice::from_ref(&legacy) } else { &[] };
        let (mut waiting, read) = recover(&dir, carried).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        let saved = waiting.pop().unwrap();
        assert_eq!(saved.delivered, carried_in_prompt);

        // Follow restore_waiting's legacy fallback using only the recovered record. The
        // first runtime timestamp is new; it must not replace the old serialized identity.
        let cached_original = saved
            .original
            .clone()
            .or_else(|| saved.returned.clone())
            .or_else(|| saved.note.added.is_none().then(|| Carried { id: saved.id, note: saved.note.clone() }))
            .unwrap();
        let restore = |saved: &Waiting| super::super::Note {
            id: saved.id,
            text: saved.note.text.clone(),
            shown: saved.note.shown.clone(),
            pictures: saved.note.pictures.clone(),
            questions: Vec::new(),
            added: saved.note.added.unwrap_or(UNIX_EPOCH + Duration::from_secs(41)),
        };
        let runtime = restore(&saved);
        if saved.delivered {
            restage_note(&dir, &runtime, Some(&cached_original)).unwrap();
        } else {
            hand_over_note_from(&dir, &runtime, &runtime.text, false, Some(&cached_original)).unwrap();
        }

        // A second process has only the newly persisted record, not the first process's
        // in-memory legacy value. Its withdrawal must still invalidate both cached forms.
        let (mut waiting, read) = recover(&dir, &[]).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        let restarted = waiting.pop().unwrap();
        assert!(restarted.note.added.is_some());
        assert!(restarted.returned.is_none(), "preserving an original identity is not authority to return an accepted turn");
        let restarted_origin = restarted.original.as_ref().expect("the original identity must survive the disk round trip");
        assert_eq!(restarted_origin, &legacy);
        let restarted_note = restore(&restarted);
        assert!(take_back_note(&dir, &restarted_note, Some(restarted_origin)).unwrap());

        let mut other_cached_runtime = runtime.clone();
        other_cached_runtime.added += Duration::from_secs(1);
        assert_changed(begin_prompt(&dir, &other_cached_runtime, Some(&cached_original)), "another reader of the same legacy request");
        assert_changed(begin_prompt(&dir, &runtime, None), "the previously persisted runtime request");
        assert_changed(recover(&dir, std::slice::from_ref(&cached_original)), "a queued copy of the original legacy request");
    }
}

#[test]
fn a_completed_legacy_marker_allows_a_new_timestamp_without_losing_old_acceptance() {
    for versioned in [false, true] {
        for legacy_time in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let old = note_fixture();
            let original = original_identity(&old, legacy_time);
            // The valid full-payload marker left by older versions after accepted-record
            // cleanup failed. Unlike an active sending slot, it cannot reserve the id forever.
            let mut record = serde_json::json!({
                "version": 1,
                "id": old.id,
                "text": old.text,
                "left": original.note,
                "questions": [],
                "delivered": false,
                "returned": null
            });
            if !versioned {
                record.as_object_mut().unwrap().remove("version");
            }
            fs::create_dir_all(&dir).unwrap();
            fs::write(accepted(&dir, old.id), serde_json::to_vec(&record).unwrap()).unwrap();
            assert!(was_accepted(&dir, &original).unwrap());

            let mut newer = old.clone();
            newer.added += Duration::from_secs(1);
            begin_prompt(&dir, &newer, None).unwrap();
            accept_prompt(&dir, &newer, None).unwrap();
            assert!(was_accepted(&dir, &Carried::from(&newer)).unwrap());
            assert!(was_accepted(&dir, &original).unwrap(), "reusing an id must preserve the older completed identity");
            assert_changed(recover(&dir, std::slice::from_ref(&original)), "an old queue snapshot after legacy id reuse");
        }
    }
}

#[test]
fn an_accepted_original_cannot_be_published_again_by_an_ordinary_restore() {
    for legacy in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = note_fixture();
        let origin = original_identity(&note, legacy);
        begin_prompt(&dir, &note, Some(&origin)).unwrap();
        accept_prompt(&dir, &note, Some(&origin)).unwrap();
        let before = disk_state(&dir);

        let mut cached = note.clone();
        if legacy {
            cached.added += Duration::from_secs(1);
        }
        assert_changed(
            hand_over_note_from(&dir, &cached, &cached.text, false, Some(&origin)),
            "ordinary restoration after another worker accepted the original",
        );
        assert_eq!(disk_state(&dir), before, "acceptance must survive a stale restore even after payload cleanup");
        assert!(claim(&dir).is_empty(), "the hook cannot deliver the accepted note a second time");

        let mut newer = cached.clone();
        newer.text = "A genuinely different request under the reused id".into();
        hand_over_note(&dir, &newer, &newer.text, false).unwrap();
        assert_eq!(claim(&dir), [newer.text.clone()]);
        finish_acknowledgement(&dir, &Carried::from(&newer)).unwrap();
        assert!(was_accepted(&dir, &Carried::from(&newer)).unwrap());
        assert!(was_accepted(&dir, &origin).unwrap(), "the new request cannot erase the older original's acceptance");
    }
}

#[test]
fn restaging_a_recovered_memory_only_note_preserves_a_new_foreign_payload() {
    for changed_text in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let cached = note_fixture();
        let identity = Carried::from(&cached);
        let (waiting, read) = recover(&dir, std::slice::from_ref(&identity)).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].note, identity.note);
        assert!(waiting[0].delivered, "the recovered carried note already has a feed row");
        assert!(!pending(&dir, cached.id).exists() && !prompt(&dir, cached.id).exists());

        let mut foreign = cached.clone();
        if changed_text {
            foreign.text = "The other window saved this after recovery".into();
        } else {
            foreign.added += Duration::from_secs(1);
        }
        hand_over_note(&dir, &foreign, &foreign.text, false).unwrap();
        let before = disk_state(&dir);
        assert_changed(restage_note(&dir, &cached, None), "displayed restoration after the slot changed owners");
        assert_eq!(disk_state(&dir), before, "the later owner's payload must neither move nor be replaced");

        assert!(take_back_note(&dir, &foreign, None).unwrap());
        restage_note(&dir, &cached, None).unwrap();
        let prepared = fs::read(prompt(&dir, cached.id)).unwrap();
        restage_note(&dir, &cached, None).unwrap();
        assert_eq!(fs::read(prompt(&dir, cached.id)).unwrap(), prepared, "an empty or matching slot still permits ordinary restaging");
        begin_prompt(&dir, &cached, None).unwrap();
        accept_prompt(&dir, &cached, None).unwrap();
        assert!(was_accepted(&dir, &identity).unwrap());
        assert!(was_withdrawn(&dir, &Carried::from(&foreign)).unwrap());
    }
}
