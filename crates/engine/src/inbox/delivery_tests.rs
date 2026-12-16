use super::*;
use crate::feed::{self, FeedItem};
use crate::workspace::{TargetRef, Workspace};
use std::sync::mpsc;

fn workspace() -> (tempfile::TempDir, Workspace, Inbox) {
    let dir = tempfile::tempdir().unwrap();
    let ws = Workspace::create(dir.path(), "delivery", "Keep my replies", TargetRef::None).unwrap();
    let inbox = Inbox::new(ws.inbox_dir());
    (dir, ws, inbox)
}

fn question(inbox: &Inbox, title: &str) -> String {
    inbox.post(RequestKind::Question, title, "", vec![], true, None).unwrap()
}

fn reply(text: &str) -> Answer {
    Answer { text: Some(text.into()), ..Default::default() }
}

fn saved_answer(items: &[FeedItem], id: &str) -> Option<(String, Option<String>)> {
    items.iter().find_map(|item| match item {
        FeedItem::Ask { request, answer: Some(shown), submission } if request.id == id => Some((shown.clone(), submission.clone())),
        _ => None,
    })
}

fn waiting_card(items: &[FeedItem], id: &str) -> bool {
    items.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id))
}

#[test]
fn a_copy_lock_timeout_keeps_the_question_waiter_active() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
    let (observed, waiting) = mpsc::channel();
    let (resume, resumed) = mpsc::channel();
    std::thread::scope(|scope| {
        let (inbox, id) = (&inbox, &id);
        let waiter = scope.spawn(move || {
            inbox.try_wait_observing(id, Duration::from_secs(30), &|| false, read_answer, delivery::sync_directory, || {
                observed.send(()).unwrap();
                resumed.recv_timeout(Duration::from_secs(10)).unwrap();
            })
        });
        let observation = waiting.recv_timeout(Duration::from_secs(10));
        drop(copy);
        observation.expect("a busy project must retry the still-active question after its lock timeout");
        inbox.answer(id, &reply("Blue")).unwrap();
        resume.send(()).unwrap();
        assert_eq!(waiter.join().unwrap().unwrap(), Some(reply("Blue")));
    });
    assert!(inbox.request_withdrawn(&id).unwrap());
    assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none(), "the saved reply is returned only once");
}

#[test]
fn a_published_reply_wins_interruption_while_a_copy_holds_the_project() {
    for cancelled in [true, false] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep this reply?");
        let submission = inbox.answer_recorded(&ws, &id, &reply("Keep these words"), "Keep these words").unwrap();
        let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
        let (observed, waiting) = mpsc::channel();
        let (resume, resumed) = mpsc::channel();
        std::thread::scope(|scope| {
            let (inbox, id) = (&inbox, &id);
            let waiter = scope.spawn(move || {
                let announced = std::cell::Cell::new(false);
                inbox.try_wait(id, Duration::ZERO, &|| {
                    if !announced.replace(true) {
                        observed.send(()).unwrap();
                        resumed.recv_timeout(Duration::from_secs(10)).unwrap();
                    }
                    cancelled
                })
            });
            let observation = waiting.recv_timeout(Duration::from_secs(10));
            drop(copy);
            resume.send(()).unwrap();
            observation.expect("interruption must be observed while the project reservation is held");
            assert_eq!(waiter.join().unwrap().unwrap(), Some(reply("Keep these words")), "a published reply wins both cancellation and expiry");
        });
        assert!(inbox.request_withdrawn(&id).unwrap());
        assert!(inbox.submission_delivered(&id, &submission).unwrap());
        assert!(inbox.try_wait(&id, Duration::ZERO, &|| true).unwrap().is_none(), "the reply is returned only once");
        assert_eq!(saved_answer(&feed::for_display(&ws), &id), Some(("Keep these words".into(), Some(submission))));
    }
}

#[test]
fn an_interrupted_published_reply_has_a_bounded_wait_and_keeps_its_recovery_id() {
    for cancelled in [true, false] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep this reply?");
        inbox.answer_recorded(&ws, &id, &reply("Keep these words"), "Keep these words").unwrap();
        let publication: Vec<_> = ["request", "answer", "delivery"]
            .into_iter()
            .map(|kind| {
                let path = inbox.path(&id, kind).unwrap();
                let bytes = std::fs::read(&path).unwrap();
                (path, bytes)
            })
            .collect();
        let copy = ws.reserve_exclusive().unwrap();
        let (finished, result) = mpsc::channel();
        let error = std::thread::scope(|scope| {
            let (inbox, id) = (&inbox, &id);
            scope.spawn(move || {
                let _ = finished.send(inbox.try_wait(id, Duration::ZERO, &|| cancelled));
            });
            let result = result.recv_timeout(Duration::from_secs(10));
            drop(copy);
            result.expect("an interrupted waiter must finish while the project remains busy").unwrap_err()
        });
        assert_eq!(error.code, if cancelled { ErrorCode::Cancelled } else { ErrorCode::TimedOut });
        assert!(error.remediation.as_deref().is_some_and(|text| text.contains(&id) && text.contains("same ID")));
        for (path, bytes) in publication {
            assert_eq!(std::fs::read(path).unwrap(), bytes, "recovery keeps every published byte");
        }
        assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("Keep these words")));
        assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none(), "recovery hands out the reply once");
    }
}

#[test]
fn persistence_failure_leaves_the_request_waiting_without_publishing() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    std::fs::create_dir(ws.root.join(feed::FEED_FILE)).unwrap();
    let error = inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap_err();
    assert_eq!(error.code, ErrorCode::BadInput);
    assert!(!inbox.path(&id, "answer").unwrap().exists());
    assert_eq!(inbox.pending()[0].id, id);
    std::fs::remove_dir(ws.root.join(feed::FEED_FILE)).unwrap();
    let submission = inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap();
    assert_eq!(saved_answer(&feed::load(&ws), &id), Some(("Blue".into(), Some(submission))));
}

#[test]
fn failed_publication_keeps_words_pending_and_a_retry_delivers_them() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    let answer_path = inbox.path(&id, "answer").unwrap();
    std::fs::create_dir(&answer_path).unwrap();
    assert!(inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").is_err());
    assert_eq!(saved_answer(&feed::load(&ws), &id).unwrap().0, "Blue");
    let displayed = feed::for_display(&ws);
    assert!(saved_answer(&displayed, &id).is_none(), "saved words are not a delivered card");
    assert!(displayed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
    assert!(displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Blue") && message.contains("isn't confirmed"))));
    std::fs::remove_dir(&answer_path).unwrap();
    let submission = inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap();
    assert!(inbox.submission_delivered(&id, &submission).unwrap());
    assert_eq!(saved_answer(&feed::for_display(&ws), &id), Some(("Blue".into(), Some(submission.clone()))));
    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| true).unwrap(), Some(reply("Blue")), "the published reply wins cancellation");
    assert!(!answer_path.exists());
    assert!(inbox.submission_delivered(&id, &submission).unwrap(), "the confirmed receipt survives consumption");
}

#[test]
fn withdrawal_keeps_undelivered_words_without_an_answerable_old_card() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    std::fs::create_dir(inbox.path(&id, "answer").unwrap()).unwrap();
    assert!(inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").is_err());
    assert!(inbox.try_wait(&id, Duration::ZERO, &|| true).unwrap().is_none());
    let displayed = feed::for_display(&ws);
    assert!(!displayed.iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)));
    assert!(displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Blue"))));
    assert_eq!(saved_answer(&feed::load(&ws), &id).unwrap().0, "Blue", "display projection does not discard the saved words");
}

#[test]
fn a_busy_feed_reports_failure_before_answer_publication() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    let held = craft_anything_platform::fs::open_lock_file(&ws.root.join(feed::FEED_LOCK), true).unwrap();
    held.try_lock().unwrap();
    assert_eq!(inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap_err().code, ErrorCode::TimedOut);
    assert!(!inbox.path(&id, "answer").unwrap().exists());
    assert!(!ws.root.join(feed::FEED_FILE).exists());
    assert_eq!(inbox.pending()[0].id, id);
    drop(held);
    inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap();
    assert_eq!(saved_answer(&feed::for_display(&ws), &id).unwrap().0, "Blue");
}

#[test]
fn a_reserved_request_stays_listed_during_reentrant_feed_persistence() {
    for succeeds in [false, true] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Which colour?");
        let (entered, saving) = mpsc::channel();
        let (release, ready) = mpsc::channel();
        std::thread::scope(|scope| {
            let writing_inbox = inbox.clone();
            let writing_ws = ws.clone();
            let writing_id = id.clone();
            let writing = scope.spawn(move || {
                writing_inbox.answer_with(&writing_id, &reply("Blue"), "Blue", |request, submission, guard| {
                    // This re-enters load_for_write -> pending while the reservation is held.
                    // Locking request data would make Windows skip it; a blocking shared read
                    // would wait on this operation itself.
                    feed::record_submission(&writing_ws, request, "Blue", submission, guard.unwrap())?;
                    entered
                        .send((
                            writing_inbox.pending().iter().any(|request| request.id == writing_id),
                            waiting_card(&feed::for_display(&writing_ws), &writing_id),
                        ))
                        .unwrap();
                    ready.recv_timeout(Duration::from_secs(10)).unwrap();
                    if succeeds { Ok(()) } else { Err(ToolError::new(ErrorCode::FileError, "The caller could not finish saving.")) }
                })
            });
            let inside = saving.recv_timeout(Duration::from_secs(3)).unwrap();
            let other = inbox.open_request_lock(&id).unwrap();
            let reserved = matches!(other.try_lock(), Err(std::fs::TryLockError::WouldBlock));
            drop(other);
            let listed = inbox.pending().iter().any(|request| request.id == id);
            let displayed = waiting_card(&feed::for_display(&ws), &id);
            release.send(()).unwrap();
            let result = writing.join().unwrap();
            assert!(reserved, "the real coordination file is exclusively locked during persistence");
            assert!(inside.0 && inside.1 && listed && displayed, "a reservation must leave the waiting request readable inside and outside persistence");
            assert_eq!(result.is_ok(), succeeds);
        });
        if !succeeds {
            assert!(waiting_card(&feed::for_display(&ws), &id), "a failed publication keeps the question answerable");
        }
        inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap();
        assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("Blue")));
        assert!(!inbox.request_lock_path(&id).unwrap().exists(), "cleanup follows terminal request removal");
    }
}

#[test]
fn an_unreadable_request_is_not_proof_that_a_saved_reply_was_withdrawn() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    assert!(
        inbox
            .answer_with(&id, &reply("Blue"), "Blue", |request, submission, guard| {
                feed::record_submission(&ws, request, "Blue", submission, guard.unwrap())?;
                Err(ToolError::new(ErrorCode::FileError, "The caller could not finish saving."))
            })
            .is_err()
    );
    let path = inbox.path(&id, "request").unwrap();
    let request = std::fs::read(&path).unwrap();
    let saved = std::fs::read(ws.root.join(feed::FEED_FILE)).unwrap();
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    assert!(inbox.pending().is_empty());
    assert!(waiting_card(&feed::for_display(&ws), &id), "an unreadable entry must not be treated as a withdrawn request");
    assert_eq!(std::fs::read(ws.root.join(feed::FEED_FILE)).unwrap(), saved);
    std::fs::remove_dir(&path).unwrap();
    std::fs::write(&path, request).unwrap();
    assert!(inbox.try_wait(&id, Duration::ZERO, &|| true).unwrap().is_none());
    assert!(!waiting_card(&feed::for_display(&ws), &id), "actual withdrawal removes the old answerable card");
}

#[cfg(windows)]
#[test]
fn a_windows_exclusive_data_lock_does_not_mean_the_waiting_request_was_withdrawn() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    assert!(
        inbox
            .answer_with(&id, &reply("Blue"), "Blue", |request, submission, guard| {
                feed::record_submission(&ws, request, "Blue", submission, guard.unwrap())?;
                Err(ToolError::new(ErrorCode::FileError, "The caller could not finish saving."))
            })
            .is_err()
    );
    let path = inbox.path(&id, "request").unwrap();
    let held = craft_anything_platform::fs::open_lock_file(&path, false).unwrap();
    held.try_lock().unwrap();
    assert!(craft_anything_platform::fs::read_file_capped(&path, MAX_REQUEST_BYTES).is_err(), "Windows denies the second handle's data read");
    let displayed = waiting_card(&feed::for_display(&ws), &id);
    drop(held);
    assert!(displayed, "a Windows data-file lock must not hide a known waiting card");
    inbox.answer_recorded(&ws, &id, &reply("Blue"), "Blue").unwrap();
    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("Blue")));
}

#[test]
fn old_and_recreated_sidecar_handles_cannot_revive_a_terminal_request() {
    for recreated in [false, true] {
        for delivered in [false, true] {
            let (_dir, ws, inbox) = workspace();
            let id = question(&inbox, "Which colour?");
            let answer = reply("Blue");
            let receipt = delivery::Receipt::new(&id, &answer, "Blue").unwrap();
            let request = craft_anything_platform::fs::open_lock_file(&inbox.path(&id, "request").unwrap(), false).unwrap();
            let coordination = inbox.open_request_lock(&id).unwrap();
            let result = inbox.answer_inner(
                &id,
                &answer,
                &encode_answer(&answer).unwrap(),
                Some(&receipt),
                |_, _, _| panic!("a terminal request was persisted again"),
                |_| {
                    if delivered {
                        inbox.answer_recorded(&ws, &id, &answer, "Blue").unwrap();
                    }
                    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| true).unwrap(), delivered.then(|| answer.clone()));
                    let coordination = if recreated {
                        drop(coordination);
                        inbox.open_request_lock(&id).unwrap()
                    } else {
                        coordination
                    };
                    Ok((request, coordination))
                },
            );
            if delivered {
                result.expect("confirmed delivery stays idempotent through old or delete-pending lock handles");
            } else {
                assert!(result.is_err(), "a withdrawn request cannot be revived by either lock identity");
            }
            assert!(!inbox.path(&id, "request").unwrap().exists());
            assert!(!inbox.path(&id, "answer").unwrap().exists());
        }
    }
}

#[test]
fn identical_retries_after_publication_and_consumption_do_not_persist_twice() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Continue?");
    let answer = Answer { allow: Some(true), always: true, ..Default::default() };
    let submission = inbox.answer_recorded(&ws, &id, &answer, "Allowed").unwrap();
    for consumed in [false, true] {
        if consumed {
            assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(answer.clone()));
        }
        assert_eq!(inbox.answer_with(&id, &answer, "Allowed", |_, _, _| panic!("identical retry persisted again")).unwrap(), submission);
        assert_eq!(
            inbox.answer_with(&id, &answer, "Different shown text", |_, _, _| panic!("different reply persisted")).unwrap_err().code,
            ErrorCode::NotFound
        );
        let other = Answer { always: false, ..answer.clone() };
        assert_eq!(inbox.answer_with(&id, &other, "Allowed", |_, _, _| panic!("different payload persisted")).unwrap_err().code, ErrorCode::NotFound);
    }
}

#[test]
fn consumption_between_the_publication_check_and_request_open_keeps_exact_retries_idempotent() {
    for same_reply in [true, false] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Which colour?");
        let answer = reply("Blue");
        let attempted = if same_reply { answer.clone() } else { reply("Red") };
        let shown = attempted.as_text();
        let receipt = delivery::Receipt::new(&id, &attempted, &shown).unwrap();
        let result = inbox.answer_inner(
            &id,
            &attempted,
            &encode_answer(&attempted).unwrap(),
            Some(&receipt),
            |_, _, _| panic!("a reply consumed during the retry must not persist again"),
            |path| {
                // The initial publication check already found no answer. Complete a real
                // writer and waiter before the retry's safe request open can find the entry.
                inbox.answer_recorded(&ws, &id, &answer, "Blue").unwrap();
                assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(answer.clone()));
                assert!(!path.exists());
                inbox.open_request_files(&id, path)
            },
        );
        if same_reply {
            result.expect("an exact reply consumed before opening its request is still delivered");
        } else {
            assert_eq!(result.unwrap_err().code, ErrorCode::NotFound, "changed replies remain refused after consumption");
        }
        assert_eq!(saved_answer(&feed::for_display(&ws), &id).unwrap().0, "Blue");
    }
}

#[test]
fn consuming_an_answer_between_metadata_and_read_does_not_leave_a_false_read_error() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    let answer = reply("Blue");
    let submission = inbox.answer_recorded(&ws, &id, &answer, "Blue").unwrap();
    let answer_path = inbox.path(&id, "answer").unwrap();
    let read = read_answer_using(&answer_path, |path| {
        assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(answer.clone()));
        craft_anything_platform::fs::read_file_capped(path, MAX_ANSWER_BYTES)
    });
    assert_eq!(read.expect("a consumed answer is absent rather than an unreadable retained answer"), None);
    assert_eq!(inbox.answer_with(&id, &answer, "Blue", |_, _, _| panic!("the delivered reply persisted again")).unwrap(), submission);

    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(ws.root.join("missing-target"), &answer_path).unwrap();
        assert_eq!(read_answer(&answer_path).unwrap_err().code, ErrorCode::FileError, "an existing dangling link is still a read failure");
        assert!(std::fs::symlink_metadata(&answer_path).unwrap().file_type().is_symlink());
    }
}

#[test]
fn publication_reads_the_confirmed_receipt_after_an_answer_is_consumed() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which colour?");
    let answer = reply("Blue");
    let submission = inbox.answer_recorded(&ws, &id, &answer, "Blue").unwrap();
    let published = inbox
        .published_using(&id, |path| {
            // `published` has read the staged receipt. The actual waiter now confirms it
            // and removes the answer before this reader can inspect publication evidence.
            assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(answer.clone()));
            read_answer(path)
        })
        .unwrap();
    assert_eq!(published, Some((delivery::answer_hash(&answer).unwrap(), Some(submission.clone()))), "consumption must not undo delivery evidence");
    assert_eq!(saved_answer(&feed::for_display(&ws), &id), Some(("Blue".into(), Some(submission))));
}

#[test]
fn publication_pairs_a_changed_retry_with_its_current_submission() {
    for changed_answer in [false, true] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Which colour?");
        assert!(
            inbox
                .answer_with(&id, &reply("Blue"), "Earlier words", |request, submission, guard| {
                    feed::record_submission(&ws, request, "Earlier words", submission, guard.unwrap())?;
                    Err(ToolError::new(ErrorCode::FileError, "The caller could not finish saving."))
                })
                .is_err()
        );
        let previous = saved_answer(&feed::load(&ws), &id).unwrap().1.unwrap();
        let answer = reply(if changed_answer { "Green" } else { "Blue" });
        let mut current = None;
        let published = inbox
            .published_using(&id, |path| {
                if current.is_none() {
                    // The observer has read the old staged receipt. The real writer now
                    // replaces it and publishes, with either changed words or a changed Answer.
                    current = Some(inbox.answer_recorded(&ws, &id, &answer, "Current words").unwrap());
                }
                read_answer(path)
            })
            .expect("a changed retry must not be paired with its earlier receipt");
        let current = current.unwrap();
        assert_ne!(current, previous);
        assert_eq!(published, Some((delivery::answer_hash(&answer).unwrap(), Some(current.clone()))), "publication must carry the current submission identity");
        assert!(!inbox.submission_delivered(&id, &previous).unwrap());
        assert_eq!(saved_answer(&feed::for_display(&ws), &id), Some(("Current words".into(), Some(current))));
    }
}

#[test]
fn an_accepted_save_finishes_before_cancellation_or_allows_withdrawal_on_failure() {
    enum WaitEvent {
        Blocked,
        Finished(Result<Option<Answer>, ToolError>),
    }
    for succeeds in [true, false] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep this reply?");
        let (entered, saving) = mpsc::channel();
        let (release, ready) = mpsc::channel();
        let (finished, waited) = mpsc::channel();
        std::thread::scope(|scope| {
            let writing_inbox = inbox.clone();
            let writing_ws = ws.clone();
            let writing_id = id.clone();
            let writing = scope.spawn(move || {
                writing_inbox.answer_with(&writing_id, &reply("Keep these words"), "Keep these words", |request, submission, guard| {
                    entered.send(()).unwrap();
                    ready.recv_timeout(Duration::from_secs(10)).unwrap();
                    if !succeeds {
                        return Err(ToolError::new(ErrorCode::FileError, "The save failed."));
                    }
                    feed::record_submission(&writing_ws, request, "Keep these words", submission, guard.unwrap())
                })
            });
            saving.recv_timeout(Duration::from_secs(3)).unwrap();
            let other_handle = inbox.open_request_lock(&id).unwrap();
            let locked = matches!(other_handle.try_lock(), Err(std::fs::TryLockError::WouldBlock));
            drop(other_handle);
            scope.spawn(|| {
                let mut announced = false;
                let result = inbox.try_wait_observing(&id, Duration::ZERO, &|| true, read_answer, delivery::sync_directory, || {
                    if !announced {
                        announced = true;
                        finished.send(WaitEvent::Blocked).unwrap();
                    }
                });
                finished.send(WaitEvent::Finished(result)).unwrap();
            });
            let observed = waited.recv_timeout(Duration::from_secs(3));
            release.send(()).unwrap();
            let written = writing.join().unwrap();
            assert!(locked, "the actual request coordination file is locked during persistence");
            assert!(matches!(observed, Ok(WaitEvent::Blocked)), "the waiter must observe the held reservation before the writer is released");
            assert_eq!(written.is_ok(), succeeds);
            let WaitEvent::Finished(answer) = waited.recv_timeout(Duration::from_secs(3)).unwrap() else { panic!("the waiter reported its reservation twice") };
            assert_eq!(answer.unwrap(), succeeds.then(|| reply("Keep these words")));
        });
        assert!(!inbox.path(&id, "request").unwrap().exists());
        assert!(!inbox.path(&id, "answer").unwrap().exists());
        assert!(!inbox.request_lock_path(&id).unwrap().exists(), "a terminal request releases its sidecar");
        assert_eq!(saved_answer(&feed::for_display(&ws), &id).is_some(), succeeds);
    }
}

#[test]
fn competing_submitters_cannot_overwrite_an_accepted_answer() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which reply?");
    let (entered, saving) = mpsc::channel();
    let (release, ready) = mpsc::channel();
    std::thread::scope(|scope| {
        let writing_inbox = inbox.clone();
        let writing_ws = ws.clone();
        let writing_id = id.clone();
        let first = scope.spawn(move || {
            writing_inbox.answer_with(&writing_id, &reply("First"), "First", |request, submission, guard| {
                entered.send(()).unwrap();
                ready.recv_timeout(Duration::from_secs(10)).unwrap();
                feed::record_submission(&writing_ws, request, "First", submission, guard.unwrap())
            })
        });
        saving.recv_timeout(Duration::from_secs(3)).unwrap();
        let second = scope.spawn(|| inbox.answer_with(&id, &reply("Second"), "Second", |_, _, _| panic!("a competing reply was persisted")));
        release.send(()).unwrap();
        first.join().unwrap().unwrap();
        assert_eq!(second.join().unwrap().unwrap_err().code, ErrorCode::NotFound);
    });
    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("First")));
    assert_eq!(saved_answer(&feed::for_display(&ws), &id).unwrap().0, "First");
}

#[test]
fn separate_requests_keep_both_replies_when_their_writers_loaded_the_same_feed() {
    #[derive(Debug)]
    enum Progress {
        Staged,
        Finished(Result<(), String>),
    }
    let (_dir, ws, inbox) = workspace();
    let first = question(&inbox, "Colour?");
    let second = question(&inbox, "Shape?");
    let mut first_feed = feed::load_for_write(&ws);
    let mut second_feed = first_feed.clone();
    let (events, progress) = mpsc::channel();
    let (release_one, ready_one) = mpsc::channel();
    let (release_two, ready_two) = mpsc::channel();
    std::thread::scope(|scope| {
        let (inbox, root, first, second) = (&inbox, &ws.root, &first, &second);
        let one_events = events.clone();
        let one = scope.spawn(move || {
            let result = inbox.answer_with(first, &reply("Blue"), "Blue", |_, submission, guard| {
                feed::submitted(&mut first_feed, first, "Blue", submission);
                one_events.send(Progress::Staged).unwrap();
                ready_one.recv_timeout(Duration::from_secs(30)).map_err(|error| ToolError::internal(error.to_string()))?;
                feed::save_reserved(root, &mut first_feed, guard.unwrap())
            });
            let _ = one_events.send(Progress::Finished(result.as_ref().map(|_| ()).map_err(ToolError::for_people)));
            result
        });
        let two = scope.spawn(move || {
            let result = inbox.answer_with(second, &reply("Circle"), "Circle", |_, submission, guard| {
                feed::submitted(&mut second_feed, second, "Circle", submission);
                events.send(Progress::Staged).unwrap();
                ready_two.recv_timeout(Duration::from_secs(30)).map_err(|error| ToolError::internal(error.to_string()))?;
                feed::save_reserved(root, &mut second_feed, guard.unwrap())
            });
            let _ = events.send(Progress::Finished(result.as_ref().map(|_| ()).map_err(ToolError::for_people)));
            result
        });
        let first_event = progress.recv_timeout(Duration::from_secs(10));
        let second_event = if matches!(&first_event, Ok(Progress::Staged)) { Some(progress.recv_timeout(Duration::from_secs(10))) } else { None };
        let both_staged = matches!(&first_event, Ok(Progress::Staged)) && matches!(&second_event, Some(Ok(Progress::Staged)));
        if both_staged {
            release_one.send(()).unwrap();
            release_two.send(()).unwrap();
        }
        // An early failure closes both rendezvous channels, so the other callback exits
        // without saving. Only the successful two-entry case releases both staged snapshots.
        drop((release_one, release_two));
        let first_result = one.join().unwrap();
        let second_result = two.join().unwrap();
        let early_error = [&first_event, second_event.as_ref().unwrap_or(&first_event)].into_iter().find_map(|event| match event {
            Ok(Progress::Finished(Err(error))) => Some(error.as_str()),
            _ => None,
        });
        assert!(both_staged, "both writers must stage before either saves: {first_event:?}, {second_event:?}, early error {early_error:?}");
        first_result.unwrap();
        second_result.unwrap();
    });
    let displayed = feed::for_display(&ws);
    assert_eq!(saved_answer(&displayed, &first).unwrap().0, "Blue");
    assert_eq!(saved_answer(&displayed, &second).unwrap().0, "Circle");
    assert_eq!(inbox.try_wait(&first, Duration::ZERO, &|| false).unwrap(), Some(reply("Blue")));
    assert_eq!(inbox.try_wait(&second, Duration::ZERO, &|| false).unwrap(), Some(reply("Circle")));
    assert!(std::fs::metadata(ws.root.join(feed::FEED_LOCK)).unwrap().is_file(), "saving keeps the lock identity in place");
}

#[test]
fn a_new_receipt_does_not_confirm_an_older_reply_with_the_same_shown_text() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "May I continue?");
    let answer_path = inbox.path(&id, "answer").unwrap();
    std::fs::create_dir(&answer_path).unwrap();
    let first = Answer { allow: Some(true), always: false, ..Default::default() };
    let second = Answer { always: true, ..first.clone() };
    assert!(inbox.answer_recorded(&ws, &id, &first, "Allowed").is_err());
    let mut stale = feed::load_for_write(&ws);
    let old_id = saved_answer(&stale, &id).unwrap().1.unwrap();
    std::fs::remove_dir(&answer_path).unwrap();
    let new_id = inbox.answer_recorded(&ws, &id, &second, "Allowed").unwrap();
    assert_ne!(old_id, new_id, "the full Answer participates in the submission identity");
    let mut displayed = stale.to_vec();
    feed::project_deliveries(&ws.root, &mut displayed);
    assert!(saved_answer(&displayed, &id).is_none(), "a later receipt cannot validate stale words");
    stale.push(FeedItem::Paused);
    feed::save(&ws.root, &mut stale).unwrap();
    assert_eq!(saved_answer(&feed::load(&ws), &id), Some(("Allowed".into(), Some(new_id))));
}

#[test]
fn a_transient_confirmation_sync_error_recovers_in_the_same_wait() {
    for approval in [false, true] {
        let (_dir, ws, inbox) = workspace();
        let kind = if approval { RequestKind::Approval } else { RequestKind::Question };
        let id = inbox.post(kind, "May I continue?", "", vec![], !approval, None).unwrap();
        let answer = if approval { Answer { allow: Some(true), ..Default::default() } } else { reply("Yes") };
        let submission = inbox.answer_recorded(&ws, &id, &answer, "Yes").unwrap();
        let mut syncs = 0;
        let received = inbox
            .try_wait_using(&id, Duration::from_secs(30), &|| false, |dir| {
                syncs += 1;
                if syncs == 1 { Err(ToolError::new(ErrorCode::FileError, "Directory sync temporarily failed.")) } else { delivery::sync_directory(dir) }
            })
            .expect("a single wait must recover its published answer after a transient finalization failure");
        assert_eq!(syncs, 2);
        assert_eq!(received, Some(answer));
        assert!(inbox.request_withdrawn(&id).unwrap());
        assert!(inbox.submission_delivered(&id, &submission).unwrap());
        assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none(), "the recovered answer is handed out only once");
    }
}

#[test]
fn persistent_confirmation_errors_stop_without_handing_out_an_answer() {
    for code in [ErrorCode::FileError, ErrorCode::NoPermission] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        let submission = inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
        let request_path = inbox.path(&id, "request").unwrap();
        let answer_path = inbox.path(&id, "answer").unwrap();
        let receipt_path = inbox.path(&id, "delivery").unwrap();
        let request_bytes = std::fs::read(&request_path).unwrap();
        let answer_bytes = std::fs::read(&answer_path).unwrap();
        let mut receipt_bytes = None;
        let mut syncs = 0;
        let error = inbox
            .try_wait_using(&id, Duration::from_secs(30), &|| false, |_| {
                syncs += 1;
                // A healthy Published read between failures must not restart the short
                // finalization budget and consume the question's full timeout.
                assert!(syncs < 20, "persistent finalization failures must not use the question's full timeout");
                let current = std::fs::read(&receipt_path).unwrap();
                if let Some(previous) = &receipt_bytes {
                    assert_eq!(&current, previous, "retries retain the same publication evidence");
                } else {
                    receipt_bytes = Some(current);
                }
                Err(ToolError::new(code, "Directory sync remains inaccessible."))
            })
            .expect_err("an uncompleted finalization must not hand out an answer");
        assert!(syncs > 1, "the active waiter must attempt bounded recovery before returning the error");
        assert_eq!(error.code, code);
        let guidance = error.remediation.unwrap();
        assert!(guidance.contains(&id), "persistent recovery errors must identify the original request");
        assert!(guidance.contains("No answer was returned"));
        assert!(guidance.contains("creates a new request"));
        assert!(!inbox.request_withdrawn(&id).unwrap());
        assert_eq!(std::fs::read(&request_path).unwrap(), request_bytes);
        assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
        assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes.unwrap());
        assert!(inbox.submission_delivered(&id, &submission).unwrap(), "publication evidence is retained without claiming a caller handoff");
        assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("Yes")));
        assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none());
    }
}

#[test]
fn finalization_retries_recheck_the_published_answer() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Keep it?");
    inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
    let answer_path = inbox.path(&id, "answer").unwrap();
    let changed = serde_json::to_vec(&reply("Changed outside the inbox")).unwrap();
    let mut syncs = 0;
    let error = inbox
        .try_wait_using(&id, Duration::from_secs(30), &|| false, |_| {
            syncs += 1;
            assert_eq!(syncs, 1, "a retry must re-read publication before finalizing it again");
            std::fs::write(&answer_path, &changed).unwrap();
            Err(ToolError::new(ErrorCode::FileError, "Directory sync temporarily failed."))
        })
        .expect_err("changed publication must not borrow the previously read answer");
    assert_eq!(error.code, ErrorCode::GarbledOutput);
    assert!(inbox.request_withdrawn(&id).unwrap());
    assert_eq!(std::fs::read(&answer_path).unwrap(), changed);
}

#[test]
fn a_failed_confirmation_sync_keeps_publication_evidence_for_retry() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Keep it?");
    let submission = inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
    let request_bytes = std::fs::read(inbox.path(&id, "request").unwrap()).unwrap();
    let answer_bytes = std::fs::read(inbox.path(&id, "answer").unwrap()).unwrap();
    let error = inbox
        .try_wait_using(&id, Duration::ZERO, &|| false, |_| Err(ToolError::new(ErrorCode::FileError, "Directory sync failed.")))
        .expect_err("confirmation failure must not hand the answer to its caller");
    assert_eq!(error.code, ErrorCode::FileError, "failed confirmation is not an answer handoff");
    assert_eq!(std::fs::read(inbox.path(&id, "request").unwrap()).unwrap(), request_bytes);
    assert_eq!(std::fs::read(inbox.path(&id, "answer").unwrap()).unwrap(), answer_bytes);
    let receipt_bytes = std::fs::read(inbox.path(&id, "delivery").unwrap()).unwrap();
    assert!(inbox.submission_delivered(&id, &submission).unwrap());
    assert_eq!(inbox.answer_recorded(&ws, &id, &reply("Changed"), "Changed").unwrap_err().code, ErrorCode::NotFound);
    inbox.answer_with(&id, &reply("Yes"), "Yes", |_, _, _| panic!("ambiguous publication repeated persistence")).unwrap();
    assert_eq!(std::fs::read(inbox.path(&id, "request").unwrap()).unwrap(), request_bytes);
    assert_eq!(std::fs::read(inbox.path(&id, "answer").unwrap()).unwrap(), answer_bytes);
    assert_eq!(std::fs::read(inbox.path(&id, "delivery").unwrap()).unwrap(), receipt_bytes);
    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap(), Some(reply("Yes")));
    assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none(), "only the successful retry hands the answer to its caller");
    assert!(!inbox.path(&id, "answer").unwrap().exists());
}

#[test]
fn a_failed_request_withdrawal_returns_no_answer_and_keeps_publication_for_retry() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Keep it?");
    let submission = inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
    let request_path = inbox.path(&id, "request").unwrap();
    let answer_path = inbox.path(&id, "answer").unwrap();
    let receipt_path = inbox.path(&id, "delivery").unwrap();
    let request_bytes = std::fs::read(&request_path).unwrap();
    let answer_bytes = std::fs::read(&answer_path).unwrap();
    assert_eq!(delivery::read(inbox.dir(), &id).unwrap().unwrap().state, delivery::State::Staged);
    assert!(inbox.submission_delivered(&id, &submission).unwrap(), "a matching published answer is evidence before any waiter consumes it");
    let (request, reservation) = inbox.open_request_files(&id, &request_path).unwrap();
    reservation.try_lock().unwrap();
    let error = inbox
        .finish_wait_using(
            &id,
            &request,
            read_answer(&answer_path).unwrap().unwrap(),
            delivery::read(inbox.dir(), &id).unwrap(),
            delivery::sync_directory,
            |path, request| {
                assert_eq!(path, request_path);
                assert_eq!(request.metadata().unwrap().len(), request_bytes.len() as u64);
                Err(ToolError::new(ErrorCode::NoPermission, "Request removal and tombstoning were refused."))
            },
        )
        .expect_err("failed request withdrawal must not return an answer");
    assert_eq!(error.code, ErrorCode::NoPermission);
    assert!(error.remediation.unwrap().contains("No answer was returned."));
    assert_eq!(std::fs::read(&request_path).unwrap(), request_bytes);
    assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
    assert_eq!(
        delivery::read(inbox.dir(), &id).unwrap().unwrap().state,
        delivery::State::Delivered,
        "confirmation retains publication, not caller acknowledgement"
    );
    let receipt_bytes = std::fs::read(&receipt_path).unwrap();
    drop((request, reservation));
    assert_eq!(inbox.answer_recorded(&ws, &id, &reply("Changed"), "Changed").unwrap_err().code, ErrorCode::NotFound);
    inbox.answer_with(&id, &reply("Yes"), "Yes", |_, _, _| panic!("the published reply must not be persisted twice")).unwrap();
    assert_eq!(std::fs::read(&request_path).unwrap(), request_bytes);
    assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
    assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);
    assert_eq!(inbox.try_wait(&id, Duration::from_secs(30), &|| false).unwrap(), Some(reply("Yes")));
    assert!(inbox.try_wait(&id, Duration::from_secs(30), &|| false).unwrap().is_none(), "only the successful retry hands the answer to its caller");
}

#[test]
fn a_request_tombstoned_before_withdrawal_error_still_hands_out_its_answer_once() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Keep it?");
    let submission = inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
    let request_path = inbox.path(&id, "request").unwrap();
    let answer_path = inbox.path(&id, "answer").unwrap();
    let (request, reservation) = inbox.open_request_files(&id, &request_path).unwrap();
    reservation.try_lock().unwrap();
    let answer = inbox
        .finish_wait_using(
            &id,
            &request,
            read_answer(&answer_path).unwrap().unwrap(),
            delivery::read(inbox.dir(), &id).unwrap(),
            delivery::sync_directory,
            |path, request| {
                // The real tombstone write succeeds, then its sync reports an error. Refusing
                // the handoff would lose it: later waits already see an ended request.
                request.set_len(0).map_err(|error| ToolError::io(path.display(), error))?;
                Err(ToolError::new(ErrorCode::FileError, "The tombstone sync failed after truncation."))
            },
        )
        .expect("a request already terminal after a withdrawal error must hand out its answer once");
    assert_eq!(answer, reply("Yes"));
    assert!(inbox.request_withdrawn(&id).unwrap());
    assert!(!inbox.request_lock_path(&id).unwrap().exists());
    assert!(inbox.submission_delivered(&id, &submission).unwrap());
    drop((request, reservation));
    assert!(inbox.try_wait(&id, Duration::from_secs(30), &|| false).unwrap().is_none(), "an ended request must not hand the answer out again");
    inbox.answer_with(&id, &reply("Yes"), "Yes", |_, _, _| panic!("the consumed reply must not be persisted twice")).unwrap();
    assert_eq!(inbox.answer_recorded(&ws, &id, &reply("Changed"), "Changed").unwrap_err().code, ErrorCode::NotFound);
}

#[test]
fn a_transient_wait_read_error_recovers_before_delivering_once() {
    for code in [ErrorCode::FileError, ErrorCode::NoPermission] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
        let mut reads = 0;
        let answer = inbox
            .try_wait_observing(
                &id,
                Duration::from_secs(10),
                &|| false,
                |path| {
                    reads += 1;
                    if reads == 1 { Err(ToolError::new(code, "The answer was temporarily unreadable.")) } else { read_answer(path) }
                },
                delivery::sync_directory,
                || {},
            )
            .expect("a transient read failure must leave the waiter able to recover");
        assert!(reads > 1);
        assert_eq!(answer, Some(reply("Yes")));
        assert!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap().is_none());
    }
}

#[test]
fn persistent_access_errors_stop_before_the_question_timeout() {
    for code in [ErrorCode::FileError, ErrorCode::NoPermission] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
        let answer_path = inbox.path(&id, "answer").unwrap();
        let receipt_path = inbox.path(&id, "delivery").unwrap();
        let answer_bytes = std::fs::read(&answer_path).unwrap();
        let receipt_bytes = std::fs::read(&receipt_path).unwrap();
        let mut reads = 0;
        let error = inbox
            .try_wait_observing(
                &id,
                Duration::from_secs(30),
                &|| false,
                |_| {
                    reads += 1;
                    // The guard makes a regression fail after repeated observations instead
                    // of waiting for the ask deadline. No short wall-clock assertion is used.
                    assert!(reads < 20, "persistent access failures must not use the question's full timeout");
                    Err(ToolError::new(code, "The answer remains inaccessible."))
                },
                delivery::sync_directory,
                || {},
            )
            .unwrap_err();
        assert_eq!(error.code, code);
        assert!(inbox.request_withdrawn(&id).unwrap());
        assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
        assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);
    }
}

#[test]
fn an_unreadable_wait_retires_its_question_without_changing_evidence() {
    for unreadable_answer in [false, true] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
        let answer_path = inbox.path(&id, "answer").unwrap();
        let receipt_path = inbox.path(&id, "delivery").unwrap();
        if !unreadable_answer {
            std::fs::write(&receipt_path, b"unreadable delivery evidence").unwrap();
        }
        let answer_bytes = std::fs::read(&answer_path).unwrap();
        let receipt_bytes = std::fs::read(&receipt_path).unwrap();
        let error = inbox
            .try_wait_observing(
                &id,
                Duration::ZERO,
                &|| false,
                |path| {
                    if unreadable_answer { Err(ToolError::new(ErrorCode::FileError, "The answer could not be read.")) } else { read_answer(path) }
                },
                delivery::sync_directory,
                || {},
            )
            .unwrap_err();
        assert!(error.remediation.is_some());
        assert!(inbox.request_withdrawn(&id).unwrap(), "an abandoned unreadable wait must not leave a question accepting replies");
        assert!(!inbox.request_lock_path(&id).unwrap().exists());
        assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
        assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);
        assert!(inbox.answer_recorded(&ws, &id, &reply("Changed"), "Changed").is_err());
    }
}

#[test]
fn unreadable_malformed_and_newer_receipts_are_left_unchanged() {
    for content in
        [None, Some(b"not json".to_vec()), Some(br#"{"format":"craft-anything-inbox-delivery","version":2,"new_payload":{"state":"future"}}"#.to_vec())]
    {
        let (_dir, _ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        let path = inbox.path(&id, "delivery").unwrap();
        match &content {
            Some(bytes) => std::fs::write(&path, bytes).unwrap(),
            None => std::fs::create_dir(&path).unwrap(),
        }
        let error = inbox.answer_with(&id, &reply("Yes"), "Yes", |_, _, _| panic!("an unreadable receipt permitted persistence")).unwrap_err();
        assert!(error.remediation.is_some());
        if content.as_deref().is_some_and(|bytes| bytes.starts_with(br#"{"format"#)) {
            assert_eq!(error.code, ErrorCode::NotSupported, "inspect future versions before decoding their changed shape");
        }
        match content {
            Some(bytes) => assert_eq!(std::fs::read(&path).unwrap(), bytes),
            None => assert!(path.is_dir()),
        }
        assert!(!inbox.path(&id, "answer").unwrap().exists());
    }
}

#[test]
fn a_replaced_answer_cannot_borrow_a_different_submissions_receipt() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Which reply?");
    inbox.answer_recorded(&ws, &id, &reply("Original"), "Original").unwrap();
    let path = inbox.path(&id, "answer").unwrap();
    let replacement = serde_json::to_vec(&reply("Changed externally")).unwrap();
    std::fs::write(&path, &replacement).unwrap();
    let receipt_path = inbox.path(&id, "delivery").unwrap();
    let receipt_bytes = std::fs::read(&receipt_path).unwrap();
    let mut read_once = false;
    let error = inbox
        .try_wait_observing(
            &id,
            Duration::from_secs(30),
            &|| false,
            |path| {
                assert!(!read_once, "a permanent answer mismatch must not poll again");
                read_once = true;
                read_answer(path)
            },
            delivery::sync_directory,
            || {},
        )
        .unwrap_err();
    assert_eq!(error.code, ErrorCode::GarbledOutput);
    assert!(inbox.request_withdrawn(&id).unwrap());
    assert_eq!(std::fs::read(&path).unwrap(), replacement);
    assert_eq!(std::fs::read(&receipt_path).unwrap(), receipt_bytes);
    assert!(saved_answer(&feed::for_display(&ws), &id).is_none());
}

#[test]
fn invalid_receipts_fail_without_polling_a_real_wait() {
    #[derive(Debug, PartialEq)]
    enum ReceiptFault {
        Malformed,
        Newer,
        Oversized,
        Nonregular,
    }

    for (kind, code) in [
        (ReceiptFault::Malformed, ErrorCode::GarbledOutput),
        (ReceiptFault::Newer, ErrorCode::NotSupported),
        (ReceiptFault::Oversized, ErrorCode::OverLimit),
        (ReceiptFault::Nonregular, ErrorCode::BadInput),
    ] {
        let (_dir, ws, inbox) = workspace();
        let id = question(&inbox, "Keep it?");
        inbox.answer_recorded(&ws, &id, &reply("Yes"), "Yes").unwrap();
        let answer_path = inbox.path(&id, "answer").unwrap();
        let receipt_path = inbox.path(&id, "delivery").unwrap();
        match kind {
            ReceiptFault::Malformed => std::fs::write(&receipt_path, b"not a delivery record").unwrap(),
            ReceiptFault::Newer => std::fs::write(&receipt_path, br#"{"format":"craft-anything-inbox-delivery","version":2}"#).unwrap(),
            ReceiptFault::Oversized => std::fs::write(&receipt_path, vec![b' '; 4097]).unwrap(),
            ReceiptFault::Nonregular => {
                std::fs::remove_file(&receipt_path).unwrap();
                std::fs::create_dir(&receipt_path).unwrap();
            }
        }
        let answer_bytes = std::fs::read(&answer_path).unwrap();
        let receipt_bytes = if kind == ReceiptFault::Nonregular { None } else { Some(std::fs::read(&receipt_path).unwrap()) };
        let mut read_once = false;
        let error = inbox
            .try_wait_observing(
                &id,
                Duration::from_secs(30),
                &|| false,
                |path| {
                    assert!(!read_once, "a permanent delivery-record error must not poll again: {kind:?}");
                    read_once = true;
                    read_answer(path)
                },
                delivery::sync_directory,
                || {},
            )
            .unwrap_err();
        assert_eq!(error.code, code, "{kind:?}");
        assert!(inbox.request_withdrawn(&id).unwrap(), "{kind:?}");
        assert_eq!(std::fs::read(&answer_path).unwrap(), answer_bytes);
        if let Some(bytes) = receipt_bytes {
            assert_eq!(std::fs::read(&receipt_path).unwrap(), bytes);
        } else {
            assert!(receipt_path.is_dir());
        }
    }
}

#[test]
fn v5_answers_remain_legacy_and_v6_preserves_submission_identity() {
    let (_dir, ws, inbox) = workspace();
    let id = question(&inbox, "Legacy question");
    let request = inbox.pending().pop().unwrap();
    let old = serde_json::json!({"version":5,"items":[{"Ask":{"request":request,"answer":"Old answer"}}]});
    std::fs::write(ws.root.join(feed::FEED_FILE), serde_json::to_vec(&old).unwrap()).unwrap();
    assert_eq!(saved_answer(&feed::for_display(&ws), &id), Some(("Old answer".into(), None)));
    let submission = inbox.answer_recorded(&ws, &id, &reply("New answer"), "New answer").unwrap();
    let raw: serde_json::Value = serde_json::from_slice(&std::fs::read(ws.root.join(feed::FEED_FILE)).unwrap()).unwrap();
    assert_eq!(raw["version"], 6);
    assert_eq!(saved_answer(&feed::load(&ws), &id), Some(("New answer".into(), Some(submission))));
}

#[test]
fn oversized_requests_are_refused_before_persistence_or_publication() {
    let (_dir, _ws, inbox) = workspace();
    let id = question(&inbox, "Small request");
    let path = inbox.path(&id, "request").unwrap();
    let oversized = vec![b' '; MAX_REQUEST_BYTES as usize + 1];
    std::fs::write(&path, &oversized).unwrap();
    let error = inbox.answer_with(&id, &reply("Yes"), "Yes", |_, _, _| panic!("oversized request was persisted")).unwrap_err();
    assert_eq!(error.code, ErrorCode::OverLimit);
    assert_eq!(std::fs::read(&path).unwrap(), oversized);
    assert!(!inbox.path(&id, "answer").unwrap().exists());
    assert!(!inbox.path(&id, "delivery").unwrap().exists());
    assert_eq!(inbox.post(RequestKind::Question, &"x".repeat(MAX_REQUEST_BYTES as usize), "", vec![], true, None).unwrap_err().code, ErrorCode::OverLimit);
}

#[test]
fn oversized_answers_are_bounded_on_read_and_rejected_before_staging_on_write() {
    let (_dir, _ws, inbox) = workspace();
    let id = question(&inbox, "Which reply?");
    let path = inbox.path(&id, "answer").unwrap();
    let file = std::fs::File::create(&path).unwrap();
    file.set_len(MAX_ANSWER_BYTES + 1).unwrap();
    drop(file);
    assert_eq!(inbox.try_wait(&id, Duration::ZERO, &|| false).unwrap_err().code, ErrorCode::OverLimit);
    assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_ANSWER_BYTES + 1, "the unreadable original stays unchanged");
    assert!(inbox.request_withdrawn(&id).unwrap(), "an expired unreadable wait no longer accepts replies");
    assert!(!inbox.request_lock_path(&id).unwrap().exists());
    let next = question(&inbox, "A new reply?");
    let large = Answer { text: Some("x".repeat(MAX_ANSWER_BYTES as usize + 1)), ..Default::default() };
    let error = inbox.answer_with(&next, &large, "Keep my short shown words", |_, _, _| panic!("oversized answer reached persistence")).unwrap_err();
    assert_eq!(error.code, ErrorCode::OverLimit);
    assert!(!inbox.path(&next, "answer").unwrap().exists());
    assert!(!inbox.path(&next, "delivery").unwrap().exists(), "the submission was not staged");
    assert!(inbox.path(&next, "request").unwrap().is_file());
}
