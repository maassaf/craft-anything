use super::*;

fn receipt_note() -> Note {
    Note {
        id: 7,
        text: "Translate the site into German".into(),
        shown: "Translate the site into German".into(),
        pictures: Vec::new(),
        questions: Vec::new(),
        added: std::time::UNIX_EPOCH + Duration::from_secs(7),
    }
}

fn stop_before_receipt(ws: &Workspace, note: &Note) {
    use craft_anything_engine::tools::deep;

    deep::stop_for(&ws.root).unwrap();
    // Drive the stored request/stop ordering directly; no wall-clock delay decides
    // whether this note would authorize resuming analysis.
    let stopped = note.added.checked_sub(Duration::from_secs(1)).unwrap().duration_since(std::time::UNIX_EPOCH).unwrap();
    let record = deep::StopRecord { version: deep::STOP_VERSION, stopped_at_ns: u64::try_from(stopped.as_nanos()).unwrap() };
    std::fs::write(ws.root.join(deep::STOPPED), serde_json::to_vec(&record).unwrap()).unwrap();
}

#[test]
fn a_superseded_hook_receipt_cannot_apply_settings_or_resume_stopped_analysis() {
    use craft_anything_engine::tools::deep;
    use craft_anything_engine::workspace::WebsiteLanguage;

    for returned in [false, true] {
        for missing_time in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(temp.path(), "Superseded hook acknowledgement", "Build it", TargetRef::None).unwrap();
            let website = kind("website");
            website.record_requests(&mut ws, &["Translate the site into French"]).unwrap();
            let before_language = ws.manifest.website_language.clone();
            let dir = notes::notes_dir(&ws.inbox_dir());
            let note = receipt_note();
            let mut original = notes::Carried::from(&note);
            if missing_time {
                original.note.added = None;
            }
            notes::hand_over(&dir, note.id, &note.text, Some(&original.note)).unwrap();
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&note.text));
            let observed = notes::read_note(&dir, &note, Some(&original)).unwrap().unwrap();
            let mut worker = check_worker(&ws, false);
            worker.self_check = Some((website, 90.0));
            worker.pending_read.push(observed);
            let receipt = dir.join(format!("{}.read.json", note.id));
            let before_receipt = std::fs::read(&receipt).unwrap();
            let prepared = dir.join(format!("{}.prompt.json", note.id));
            let before_prepared = if returned {
                let mut progress = notes::ReturnProgress::default();
                let result = notes::return_note_with(
                    &dir,
                    &note,
                    Some(&original),
                    &mut progress,
                    || {},
                    || {
                        std::fs::write(dir.join("accepted"), b"temporarily obstructed receipt folder").unwrap();
                    },
                );
                assert!(result.is_err(), "the confirmed return was published before cleanup failed");
                std::fs::remove_file(dir.join("accepted")).unwrap();
                Some(std::fs::read(&prepared).unwrap())
            } else {
                None
            };
            stop_before_receipt(&ws, &note);
            let stop_before = std::fs::read(ws.root.join(deep::STOPPED)).unwrap();

            worker.finish_read_notes(&mut ws).unwrap();
            assert!(worker.pending_read.is_empty(), "an obsolete receipt does not block its finished worker");
            if let Some(before_prepared) = before_prepared {
                assert!(deep::stopped(&ws.root), "a superseded receipt cannot resume analysis for its old request");
                assert_eq!(std::fs::read(ws.root.join(deep::STOPPED)).unwrap(), stop_before);
                assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, before_language);
                assert_eq!(std::fs::read(&receipt).unwrap(), before_receipt);
                assert_eq!(std::fs::read(&prepared).unwrap(), before_prepared);
                assert!(!dir.join("accepted").exists(), "the old receipt cannot accept the waiting return again");
                let (waiting, read) = notes::recover(&dir, &[]).unwrap();
                assert!(read.is_empty());
                assert_eq!(waiting.len(), 1);
                assert_eq!(waiting[0].returned.as_ref(), Some(&original));
            } else {
                assert!(!deep::stopped(&ws.root), "a current hook acknowledgement still resumes analysis for its new request");
                assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
                assert!(!receipt.exists());
                assert!(notes::recover(&dir, std::slice::from_ref(&original)).is_err(), "the acknowledged request cannot be submitted again");
            }
        }
    }
}

#[test]
fn a_later_receipt_failure_does_not_drop_an_already_acknowledged_requests_effects() {
    use craft_anything_engine::tools::deep;

    let temp = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(temp.path(), "Partial hook acknowledgement", "Build it", TargetRef::None).unwrap();
    let dir = notes::notes_dir(&ws.inbox_dir());
    let first = receipt_note();
    let mut second = first.clone();
    second.id += 1;
    second.text = "Keep the later request".into();
    second.shown = second.text.clone();
    second.added += Duration::from_secs(1);
    for note in [&first, &second] {
        notes::hand_over_note(&dir, note, &note.text, false).unwrap();
    }
    assert_eq!(notes::claim(&dir).len(), 2);
    let (_, captured) = notes::recover(&dir, &[]).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.pending_read = captured;
    let later_receipt = dir.join(format!("{}.read.json", second.id));
    let before = std::fs::read(&later_receipt).unwrap();
    std::fs::write(&later_receipt, b"{temporarily unreadable receipt").unwrap();
    stop_before_receipt(&ws, &first);

    assert!(worker.finish_read_notes(&mut ws).is_err(), "the later receipt still reports its read failure");
    assert!(!deep::stopped(&ws.root), "the already acknowledged request keeps its post-delivery effects despite the later failure");
    assert!(!dir.join(format!("{}.read.json", first.id)).exists(), "the first acknowledgement already committed");
    assert!(!worker.pending_read.is_empty(), "the failed acknowledgement remains retryable");
    std::fs::write(&later_receipt, before).unwrap();
    stop_before_receipt(&ws, &second);
    worker.finish_read_notes(&mut ws).unwrap();
    assert!(worker.pending_read.is_empty() && !later_receipt.exists());
    assert!(!deep::stopped(&ws.root), "the remaining current acknowledgement still runs its effects on retry");
}

#[test]
fn a_foreign_read_receipt_does_not_deliver_a_retained_note() {
    use craft_anything_engine::workspace::WebsiteLanguage;

    for missing_time in [false, true] {
        for changed_text in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(temp.path(), "Read receipt ownership", "Rebuild this website in French", TargetRef::None).unwrap();
            let website = kind("website");
            website.record_requests(&mut ws, &[]).unwrap();
            let before_language = ws.manifest.website_language.clone();
            let run = bare_run(&ws);
            let note = receipt_note();
            let mut original = notes::Carried::from(&note);
            if missing_time {
                original.note.added = None;
            }
            let origin = missing_time.then_some(original);
            let mut foreign = note.clone();
            if changed_text {
                foreign.text = "Keep the other window's instructions".into();
                foreign.shown = foreign.text.clone();
            } else {
                foreign.added += Duration::from_secs(1);
            }
            let dir = notes::notes_dir(&ws.inbox_dir());
            notes::hand_over_note(&dir, &foreign, &foreign.text, false).unwrap();
            assert_eq!(run.add_waiting_note(note.clone(), false, origin.clone()).unwrap_err().code, ErrorCode::FileChanged);
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&foreign.text));
            let receipt = dir.join(format!("{}.read.json", note.id));
            let before = std::fs::read(&receipt).unwrap();
            let mut worker = notes_worker(&ws, &run);
            worker.self_check = Some((website, 90.0));
            let (tx, events) = std::sync::mpsc::channel();
            worker.tx = tx;

            worker.relay_read_notes(&mut ws).unwrap();
            assert_eq!(run.waiting().as_slice(), std::slice::from_ref(&note), "a foreign receipt must not consume this window's retained note");
            assert!(worker.pending_read.is_empty() && worker.taken_in_turn.is_empty());
            assert!(!worker.reset_progress_after_notes);
            assert!(!events.try_iter().any(|event| matches!(event, RunEvent::Note { .. })), "a foreign delivery cannot publish this window's feed entry");
            assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, before_language);
            assert_eq!(std::fs::read(&receipt).unwrap(), before, "another worker's receipt is not acknowledged");
            assert_eq!(run.try_pending_notes().unwrap().as_slice(), std::slice::from_ref(&note));
            let retained = run.try_take_notes().unwrap();
            assert_eq!(retained.as_slice(), std::slice::from_ref(&note), "a finished run must still hand back its own undelivered note");
            assert_eq!(run.add_waiting_note(retained[0].clone(), false, origin.clone()).unwrap_err().code, ErrorCode::FileChanged);

            // Its own worker can acknowledge B. A's retained modern or original legacy
            // identity then matches a genuine hook delivery without another model prompt.
            let (_, read) = notes::recover(&dir, &[]).unwrap();
            let mut owner = check_worker(&ws, false);
            owner.pending_read = read;
            owner.finish_read_notes(&mut ws).unwrap();
            let delivered = if let Some(original) = &origin {
                notes::hand_over(&dir, note.id, &note.text, Some(&original.note)).unwrap();
                note.clone()
            } else {
                // The other window saves this same request after a new answer arrives.
                // Its identity is unchanged, but the actual hook payload has newer context.
                let question = AskedQuestion {
                    deep: false,
                    ..AskedQuestion::new("Which detail should stay?".into(), "Keep the original layout.".into(), true, "Fixture".into(), None, 0)
                };
                craft_anything_engine::questions::add(&ws, question).unwrap();
                let writer = bare_run(&ws);
                writer.add_waiting_note(note.clone(), false, None).unwrap();
                let delivered = writer.waiting().remove(0);
                assert_eq!(delivered.questions.len(), 1);
                assert!(run.waiting()[0].questions.is_empty(), "the old window has not adopted the newly attached answer");
                delivered
            };
            let claimed = notes::claim(&dir);
            assert_eq!(claimed.len(), 1);
            assert!(claimed[0].ends_with(&note.text));
            for question in &delivered.questions {
                assert!(claimed[0].contains(&question.answer), "the hook actually received the newly attached answer");
            }
            worker.relay_read_notes(&mut ws).unwrap();
            assert!(run.waiting().is_empty() && worker.pending_read.is_empty());
            assert_eq!(worker.taken_in_turn.as_slice(), std::slice::from_ref(&delivered), "delivery bookkeeping keeps the hook's actual answers");
            assert!(craft_anything_engine::questions::untold(&ws, false).is_empty());
            assert_eq!(events.try_iter().filter(|event| matches!(event, RunEvent::Note { .. })).count(), 1);
            assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
            assert!(!receipt.exists());
            assert!(notes::claim(&dir).is_empty(), "acknowledging the matching receipt never resends it");
        }
    }
}

#[test]
fn a_stale_acknowledgement_preserves_a_reused_ids_read_receipt() {
    for missing_time in [false, true] {
        for changed_text in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(temp.path(), "Acknowledgement ownership", "Build it", TargetRef::None).unwrap();
            let dir = notes::notes_dir(&ws.inbox_dir());
            let note = receipt_note();
            let mut original = notes::Carried::from(&note);
            if missing_time {
                original.note.added = None;
            }
            notes::hand_over(&dir, note.id, &note.text, Some(&original.note)).unwrap();
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&note.text));
            let (_, captured) = notes::recover(&dir, &[]).unwrap();
            assert_eq!(captured.len(), 1);
            let mut delayed = check_worker(&ws, false);
            delayed.pending_read = captured.clone();
            let mut first = check_worker(&ws, false);
            first.pending_read = captured;
            first.finish_read_notes(&mut ws).unwrap();
            let receipt = dir.join(format!("{}.read.json", note.id));
            assert!(!receipt.exists());
            let accepted = notes::recover(&dir, std::slice::from_ref(&original)).err().expect("the exact original identity was acknowledged");
            assert_eq!(accepted.code, ErrorCode::FileChanged);
            assert!(accepted.message.contains("already accepted"));
            let proofs: Vec<_> = std::fs::read_dir(dir.join("accepted"))
                .unwrap()
                .map(|entry| {
                    let path = entry.unwrap().path();
                    let bytes = std::fs::read(&path).unwrap();
                    (path, bytes)
                })
                .collect();

            let mut newer = note.clone();
            if changed_text {
                newer.text = "A later request uses this numeric slot".into();
                newer.shown = newer.text.clone();
            } else {
                newer.added += Duration::from_secs(1);
            }
            notes::hand_over_note(&dir, &newer, &newer.text, false).unwrap();
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&newer.text));
            let before = std::fs::read(&receipt).unwrap();
            delayed.finish_read_notes(&mut ws).unwrap();
            assert_eq!(
                std::fs::read(&receipt).expect("a stale acknowledgement must leave the newer read receipt in place"),
                before,
                "an acknowledgement may retire only the full identity captured before the slot was reused"
            );
            assert!(delayed.pending_read.is_empty(), "the obsolete acknowledgement does not block its finished worker");
            assert_eq!(std::fs::read_dir(dir.join("accepted")).unwrap().count(), proofs.len(), "the stale worker cannot create acceptance for the new note");
            for (path, bytes) in proofs {
                assert_eq!(std::fs::read(path).unwrap(), bytes, "the original completed acknowledgement stays intact");
            }

            let (waiting, captured) = notes::recover(&dir, &[]).unwrap();
            assert!(waiting.is_empty());
            assert_eq!(captured.len(), 1, "the new worker retains its own recovery bookkeeping");
            let mut current = check_worker(&ws, false);
            current.pending_read = captured;
            current.finish_read_notes(&mut ws).unwrap();
            assert!(!receipt.exists());
            let accepted = notes::recover(&dir, &[notes::Carried::from(&newer)]).err().expect("the new worker can acknowledge its own exact receipt");
            assert_eq!(accepted.code, ErrorCode::FileChanged);
            assert!(accepted.message.contains("already accepted"));
        }
    }
}

#[test]
fn a_stale_acknowledgement_cannot_restore_an_older_language_request() {
    use craft_anything_engine::workspace::WebsiteLanguage;

    for replaced in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(temp.path(), "Stale language acknowledgement", "Build it", TargetRef::None).unwrap();
        let dir = notes::notes_dir(&ws.inbox_dir());
        let note = receipt_note();
        notes::hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&note.text));
        let (_, captured) = notes::recover(&dir, &[]).unwrap();
        let mut delayed = check_worker(&ws, false);
        delayed.self_check = Some((kind("website"), 90.0));
        delayed.pending_read = captured.clone();
        let mut current = check_worker(&ws, false);
        current.pending_read = captured;
        current.finish_read_notes(&mut ws).unwrap();
        kind("website").record_requests(&mut ws, &["Translate the site into French"]).unwrap();

        let mut newer = note.clone();
        newer.text = "Translate the site into Spanish".into();
        newer.shown = newer.text.clone();
        newer.added += Duration::from_secs(1);
        if replaced {
            notes::hand_over_note(&dir, &newer, &newer.text, false).unwrap();
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&newer.text));
        }
        delayed.finish_read_notes(&mut ws).unwrap();
        assert!(delayed.pending_read.is_empty());
        assert_eq!(
            Workspace::open(&ws.root).unwrap().manifest.website_language,
            Some(WebsiteLanguage::Requested { tag: "fr".into() }),
            "a retired or replaced receipt cannot apply its old language request"
        );

        if !replaced {
            notes::hand_over_note(&dir, &newer, &newer.text, false).unwrap();
            assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&newer.text));
        }
        let (_, captured) = notes::recover(&dir, &[]).unwrap();
        current.self_check = Some((kind("website"), 90.0));
        current.pending_read = captured;
        current.finish_read_notes(&mut ws).unwrap();
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "es".into() }));
    }
}

#[test]
fn a_stale_acknowledgement_preserves_a_new_delivery_of_the_same_note() {
    for changed_answers in [false, true] {
        let temp = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(temp.path(), "Repeated note delivery", "Build it", TargetRef::None).unwrap();
        let dir = notes::notes_dir(&ws.inbox_dir());
        let note = receipt_note();
        let origin = notes::Carried::from(&note);
        notes::hand_over_note_from(&dir, &note, &note.text, false, Some(&origin)).unwrap();
        assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&note.text));
        let (_, captured) = notes::recover(&dir, &[]).unwrap();
        let mut delayed = check_worker(&ws, false);
        delayed.pending_read = captured;

        // A confirmed empty turn returns the same request. Its next hook delivery may
        // carry a newly answered question or a different rendered context around it.
        let mut progress = notes::ReturnProgress::default();
        notes::return_note(&dir, &note, Some(&origin), &mut progress).unwrap();
        let mut newer = note.clone();
        let text = if changed_answers {
            let question = AskedQuestion {
                deep: false,
                ..AskedQuestion::new("Which layout should stay?".into(), "The original layout".into(), true, "Fixture".into(), None, 0)
            };
            craft_anything_engine::questions::add(&ws, question.clone()).unwrap();
            newer.questions.push(question);
            note.text.clone()
        } else {
            format!("The builder has this additional context.\n{}", note.text)
        };
        assert_eq!(notes::Carried::from(&newer), origin, "the saved request identity has not changed");
        notes::hand_over_note_from(&dir, &newer, &text, false, Some(&origin)).unwrap();
        assert_eq!(notes::claim(&dir).as_slice(), std::slice::from_ref(&text));
        let receipt = dir.join(format!("{}.read.json", note.id));
        let before = std::fs::read(&receipt).unwrap();
        delayed.finish_read_notes(&mut ws).unwrap();
        assert_eq!(std::fs::read(&receipt).expect("the earlier delivery cannot retire its successor's receipt"), before);
        assert!(!dir.join("accepted").exists(), "the stale delivery cannot create acceptance for its successor");
        if changed_answers {
            assert_eq!(craft_anything_engine::questions::untold(&ws, false), newer.questions);
        }

        let (_, captured) = notes::recover(&dir, &[]).unwrap();
        assert_eq!(captured.len(), 1);
        let mut current = check_worker(&ws, false);
        current.pending_read = captured;
        current.finish_read_notes(&mut ws).unwrap();
        assert!(!receipt.exists());
        assert!(craft_anything_engine::questions::untold(&ws, false).is_empty());
        assert_eq!(notes::recover(&dir, std::slice::from_ref(&origin)).err().unwrap().code, ErrorCode::FileChanged);
    }
}
