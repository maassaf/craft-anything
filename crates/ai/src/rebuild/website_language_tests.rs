use super::*;
use craft_anything_engine::workspace::WebsiteLanguage;

fn note(id: u64, text: &str) -> Note {
    Note { id, text: text.into(), shown: text.into(), pictures: Vec::new(), questions: Vec::new(), added: std::time::SystemTime::now() }
}

#[test]
fn website_language_follows_delivered_notes_and_survives_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
    let website = kind("website");
    website.record_requests(&mut ws, &[]).unwrap();
    let mut worker = check_worker(&ws, false);
    worker.self_check = Some((website.clone(), 90.0));
    let inbox = notes::notes_dir(&ws.inbox_dir());
    let german = "Set the page language to de";
    let waiting = note(71, german);
    notes::hand_over_note(&inbox, &waiting, german, false).unwrap();
    worker.notes.lock().unwrap().push(waiting);
    worker.relay_read_notes(&mut ws).unwrap();
    assert_eq!(ws.manifest.website_language, Some(WebsiteLanguage::Requested { tag: "fr".into() }), "queued notes are still retractable");
    assert_eq!(notes::claim(&inbox), [german]);
    worker.relay_read_notes(&mut ws).unwrap();
    assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
    assert!(worker.notes.lock().unwrap().is_empty());
    // A following turn consumes these together, in delivery order; the final explicit request wins.
    for (id, text) in [(72, "Translate the site into Italian"), (73, "Restore the original language"), (74, "Make the header blue")] {
        let waiting = note(id, text);
        notes::hand_over_note(&inbox, &waiting, text, false).unwrap();
        worker.notes.lock().unwrap().push(waiting);
    }
    let added = worker.added(&mut ws, false, true).unwrap().unwrap();
    assert!(added.prompt.contains("Restore the original language"));
    assert!(notes::claim(&inbox).is_empty(), "a hook cannot deliver the same notes again");
    deliver_added(&mut worker, &mut ws, &added);
    ws.reload().unwrap();
    website.record_requests(&mut ws, &[]).unwrap();
    assert_eq!(ws.manifest.website_language, Some(WebsiteLanguage::Original));
}

#[test]
fn website_language_write_failure_keeps_notes_and_refuses_the_check() {
    for claimed in [false, true] {
        let dir = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
        let website = kind("website");
        website.record_requests(&mut ws, &[]).unwrap();
        let before = ws.manifest.website_language.clone();
        let mut worker = check_worker(&ws, false);
        worker.self_check = Some((website, 90.0));
        let inbox = notes::notes_dir(&ws.inbox_dir());
        let waiting = note(71, "Translate the site into German");
        notes::hand_over_note(&inbox, &waiting, &waiting.text, false).unwrap();
        worker.notes.lock().unwrap().push(waiting);
        if claimed {
            notes::claim(&inbox);
        }
        // A deterministic write refusal, including on privileged test runners.
        ws.manifest.version = craft_anything_engine::workspace::MANIFEST_VERSION + 1;
        let error = if claimed { worker.relay_read_notes(&mut ws).unwrap_err() } else { worker.added(&mut ws, false, true).err().unwrap() };
        assert_eq!(error.code, ErrorCode::NotSupported);
        assert_eq!(ws.manifest.website_language, before);
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, before);
        assert_eq!(worker.notes.lock().unwrap().len(), usize::from(!claimed), "an undelivered note stays in the unread queue after a failed save");
        assert_eq!(worker.pending_read.len(), usize::from(claimed), "a delivered note stays pending acknowledgement after a failed save");
        assert_eq!(notes::was_read(&inbox, 71), claimed);
        assert!(notes::claim(&inbox).is_empty(), "a claimed or taken-back note cannot also be delivered by a hook");
        ws.reload().unwrap();
        if claimed {
            worker.relay_read_notes(&mut ws).unwrap();
        } else {
            let added = worker.added(&mut ws, false, true).unwrap().unwrap();
            assert!(added.prompt.contains("Translate the site into German"));
            deliver_added(&mut worker, &mut ws, &added);
        }
        assert!(worker.notes.lock().unwrap().is_empty());
        assert!(worker.pending_read.is_empty());
        assert_eq!(Workspace::open(&ws.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "de".into() }));
    }
}

#[test]
fn website_language_changes_invalidate_a_kept_check() {
    use std::cell::Cell;
    let dir = tempfile::tempdir().unwrap();
    let mut ws = Workspace::create(dir.path(), "Site", "Rebuild this website in French", TargetRef::None).unwrap();
    std::fs::create_dir_all(ws.app_dir()).unwrap();
    std::fs::write(ws.app_dir().join("index.html"), "<html lang='fr'></html>").unwrap();
    let website = kind("website");
    website.record_requests(&mut ws, &[]).unwrap();
    let worker = check_worker(&ws, false);
    let calls = Cell::new(0);
    let check = |ws: &Workspace, round| {
        worker
            .checks_unless_unchanged(ws, website.as_ref(), round, |current| {
                calls.set(calls.get() + 1);
                Ok(vec![CheckResult::new(CheckResult::WEB_VISUAL, round, true, format!("{:?}", current.manifest.website_language))])
            })
            .unwrap()
    };
    assert!(check(&ws, 1)[0].note.contains("fr"));
    check(&ws, 2);
    assert_eq!(calls.get(), 1, "unchanged language keeps the successful round");
    let mut other = Workspace::open(&ws.root).unwrap();
    website.record_requests(&mut other, &["Translate the site into German"]).unwrap();
    ws.save().unwrap();
    assert_eq!(ws.manifest.website_language, Some(WebsiteLanguage::Requested { tag: "fr".into() }), "the run's handle is still stale");
    assert!(check(&ws, 3)[0].note.contains("de"), "the new request must be checked even when the build is unchanged");
    assert_eq!(calls.get(), 2);
    website.record_requests(&mut other, &["Restore the original language"]).unwrap();
    assert!(check(&ws, self_check::SELF_CHECK_ROUND)[0].note.contains("Original"));
    assert_eq!(calls.get(), 3, "resetting the language checks again too");
}
