//! A follow-up waiting for a build slot: the person's dated request pieces, copied attachments
//! and identities of waiting notes it already carries. Restarting uses the current
//! builder, mode and limits, and never starts a run by itself.

use super::{RequestDisplay, RunOptions, Workspace, notes};
use craft_anything_engine::versioned;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::fs::{read_file_capped, write_atomic};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const FILE: &str = "inbox/queued-request.json";
const LOCK: &str = "inbox/queued-request.lock";
const STARTED: &str = "inbox/queued-request-starts";
const VERSION: u32 = 5;
const MAX_BYTES: u64 = 16 * 1024 * 1024;
const STEPS: &[versioned::Step<Value>] = &[v1_to_v2, v2_to_v3, v3_to_v4, v4_to_v5];
const _: () = assert!(1 + STEPS.len() == VERSION as usize);

fn v1_to_v2(doc: &mut Value) -> Result<(), String> {
    let doc = doc.as_object_mut().ok_or("the queued request is not an object")?;
    if doc.contains_key("carried_notes") {
        return Err("version 1 did not record carried notes".into());
    }
    // Older requests had no proof that a waiting note was included; keep those notes.
    doc.insert("carried_notes".into(), serde_json::json!([]));
    doc.insert("version".into(), Value::from(2));
    Ok(())
}

fn v2_to_v3(doc: &mut Value) -> Result<(), String> {
    let doc = doc.as_object_mut().ok_or("the queued request is not an object")?;
    if doc.contains_key("asked") {
        return Err("version 2 did not record the request time".into());
    }
    // Its original time is unknown. Restarting or copying the file must not make this older
    // request new enough to clear a later Ghidra stop.
    doc.insert("asked".into(), serde_json::to_value(UNIX_EPOCH).map_err(|e| e.to_string())?);
    doc.insert("version".into(), Value::from(3));
    Ok(())
}

fn v3_to_v4(doc: &mut Value) -> Result<(), String> {
    let doc = doc.as_object_mut().ok_or("the queued request is not an object")?;
    if doc.contains_key("feed_display") {
        return Err("version 3 did not record a feed display override".into());
    }
    doc.insert("feed_display".into(), Value::Null);
    doc.insert("version".into(), Value::from(4));
    Ok(())
}

fn v4_to_v5(doc: &mut Value) -> Result<(), String> {
    let doc = doc.as_object_mut().ok_or("the queued request is not an object")?;
    if doc.contains_key("request_parts") {
        return Err("version 4 did not record separately dated request pieces".into());
    }
    // Earlier merges lost the original request's time and boundaries. Preserve their whole
    // payload and display as one opaque piece; neither split words nor invent earlier times.
    let part = serde_json::json!({
        "kind": "legacy",
        "asked": doc.get("asked").cloned().unwrap_or(Value::Null),
        "message": doc.get("message").cloned().unwrap_or(Value::Null),
        "shown": doc.get("shown").cloned().unwrap_or(Value::Null),
        "shown_pictures": doc.get("shown_pictures").cloned().unwrap_or_else(|| serde_json::json!([])),
        "feed_display": doc.get("feed_display").cloned().unwrap_or(Value::Null),
    });
    doc.insert("request_parts".into(), serde_json::json!([part]));
    doc.insert("version".into(), Value::from(5));
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub(super) enum PartKind {
    Request,
    Note,
    Legacy,
}

/// One original request or note, kept separately so another queue merge retains its time.
/// A legacy piece preserves an older aggregate whose original boundaries are unavailable.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RequestPart {
    pub(super) kind: PartKind,
    pub(super) asked: SystemTime,
    pub(super) message: Option<String>,
    pub(super) shown: Option<String>,
    #[serde(default)]
    pub(super) shown_pictures: Vec<PathBuf>,
    #[serde(default)]
    pub(super) feed_display: Option<RequestDisplay>,
}

impl RequestPart {
    pub(super) fn from_options(opts: &RunOptions) -> Self {
        Self {
            kind: PartKind::Request,
            asked: opts.asked,
            message: opts.message.clone(),
            shown: opts.shown.clone(),
            shown_pictures: opts.shown_pictures.clone(),
            feed_display: opts.feed_display.clone(),
        }
    }

    pub(super) fn combined(parts: &[Self]) -> Option<Self> {
        let (first, rest) = parts.split_first()?;
        if rest.is_empty() {
            return Some(first.clone());
        }
        let message = parts.iter().filter_map(|part| part.message.as_deref()).collect::<Vec<_>>().join("\n\n");
        let shown = parts.iter().filter_map(|part| part.shown.as_deref().or(part.message.as_deref())).collect::<Vec<_>>().join("\n\n");
        let mut visible = Vec::new();
        let mut pictures = Vec::new();
        for part in parts {
            let (shown, shown_pictures) = match &part.feed_display {
                Some(display) => (&display.shown, &display.pictures),
                None => (&part.shown, &part.shown_pictures),
            };
            if let Some(shown) = shown {
                visible.push(shown.as_str());
                pictures.extend(shown_pictures.iter().cloned());
            }
        }
        Some(Self {
            kind: PartKind::Request,
            asked: parts.iter().filter(|part| part.message.is_some()).map(|part| part.asked).max().unwrap_or(first.asked),
            message: Some(message),
            shown: Some(shown),
            shown_pictures: parts.iter().flat_map(|part| part.shown_pictures.iter().cloned()).collect(),
            feed_display: Some(RequestDisplay { shown: (!visible.is_empty()).then(|| visible.join("\n\n")), pictures }),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub(super) struct QueuedRequest {
    version: u32,
    message: String,
    asked: SystemTime,
    shown: Option<String>,
    #[serde(default)]
    shown_pictures: Vec<PathBuf>,
    #[serde(default)]
    feed_display: Option<RequestDisplay>,
    #[serde(default)]
    carried_notes: Vec<notes::Carried>,
    request_parts: Vec<RequestPart>,
}

impl QueuedRequest {
    pub(super) fn from_options(opts: &RunOptions) -> Option<Self> {
        let message = opts.message.as_ref().filter(|m| !m.trim().is_empty())?;
        Some(Self {
            version: VERSION,
            message: message.clone(),
            asked: opts.asked,
            shown: opts.shown.clone(),
            shown_pictures: opts.shown_pictures.clone(),
            feed_display: opts.feed_display.clone(),
            carried_notes: opts.carried_notes.clone(),
            request_parts: if opts.request_parts.is_empty() { vec![RequestPart::from_options(opts)] } else { opts.request_parts.clone() },
        })
    }
}

fn unreadable(reason: impl std::fmt::Display) -> ToolError {
    ToolError::invalid(format!("Couldn't read the queued request ({reason}); it is left unchanged."))
        .with_remediation(format!("Keep a copy of {FILE} and repair it before starting another build."))
}

fn check_parts(saved: &QueuedRequest) -> Result<(), ToolError> {
    let combined = RequestPart::combined(&saved.request_parts).ok_or_else(|| unreadable("the request has no dated pieces"))?;
    if combined.message.as_deref() != Some(saved.message.as_str())
        || combined.shown != saved.shown
        || combined.shown_pictures != saved.shown_pictures
        || combined.feed_display != saved.feed_display
        || !saved.request_parts.iter().any(|part| part.message.is_some() && part.asked == saved.asked)
    {
        return Err(unreadable("the dated pieces do not match the saved request"));
    }
    Ok(())
}

fn load(ws: &Workspace) -> Result<Option<QueuedRequest>, ToolError> {
    let identity = ws.identity()?;
    identity.check_read(&ws.root)?;
    let path = ws.root.join(FILE);
    let bytes = match read_file_capped(&path, MAX_BYTES) {
        Ok(bytes) => bytes,
        // A dangling link also reads as not found. Only an absent path can be replaced without
        // losing a saved request or the person's link to it.
        Err(e) if e.code == ErrorCode::NotFound && std::fs::symlink_metadata(&path).is_err_and(|e| e.kind() == std::io::ErrorKind::NotFound) => {
            identity.check_read(&ws.root)?;
            return Ok(None);
        }
        Err(e) => return Err(unreadable(e.message)),
    };
    identity.check_read(&ws.root)?;
    let mut doc: Value = serde_json::from_slice(&bytes).map_err(unreadable)?;
    let found = doc.get("version").and_then(Value::as_u64).and_then(|v| u32::try_from(v).ok()).ok_or_else(|| unreadable("invalid version"))?;
    if found > VERSION {
        return Err(ToolError::unsupported("The queued request was saved by a newer Craft Anything and is left unchanged.")
            .with_remediation("Update Craft Anything before continuing this request."));
    }
    versioned::upgrade(&mut doc, found, 1, STEPS).map_err(unreadable)?;
    let saved: QueuedRequest = serde_json::from_value(doc).map_err(unreadable)?;
    if saved.message.trim().is_empty() {
        return Err(unreadable("the request has no words"));
    }
    check_parts(&saved)?;
    Ok(Some(saved))
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct StartReceipt {
    version: u32,
    snapshot: String,
}

fn snapshot(saved: &QueuedRequest) -> Result<String, ToolError> {
    let mut value = serde_json::to_value(saved).map_err(|error| ToolError::internal(error.to_string()))?;
    if matches!(saved.request_parts.as_slice(), [part] if part.kind == PartKind::Legacy) {
        // A pure migration is still the same old request. Its durable v4 start receipt must
        // prevent replay before and after saving it as v5. New dated combinations use all v5 data.
        if let Some(doc) = value.as_object_mut() {
            doc.remove("request_parts");
            doc.insert("version".into(), Value::from(4));
        }
    }
    Ok(craft_anything_evidence::sha256_hex(craft_anything_evidence::canonical_json(&value).as_bytes()))
}

fn receipt_path(ws: &Workspace, saved: &QueuedRequest) -> Result<PathBuf, ToolError> {
    Ok(ws.root.join(STARTED).join(format!("{}.json", snapshot(saved)?)))
}

fn has_started(ws: &Workspace, saved: &QueuedRequest) -> Result<bool, ToolError> {
    let identity = ws.identity()?;
    identity.check_read(&ws.root)?;
    match std::fs::symlink_metadata(ws.root.join(STARTED)) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(unreadable("its start receipts are not in a regular directory")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            identity.check_read(&ws.root)?;
            return Ok(false);
        }
        Err(error) => return Err(unreadable(format!("its start receipt directory could not be read: {error}"))),
    }
    let path = receipt_path(ws, saved)?;
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => {}
        Ok(_) => return Err(unreadable("its start receipt is not a regular, non-link file")),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            identity.check_read(&ws.root)?;
            return Ok(false);
        }
        Err(error) => return Err(unreadable(format!("its start receipt could not be inspected: {error}"))),
    }
    let bytes = match read_file_capped(&path, 4096) {
        Ok(bytes) => bytes,
        Err(error)
            if error.code == ErrorCode::NotFound && std::fs::symlink_metadata(&path).is_err_and(|error| error.kind() == std::io::ErrorKind::NotFound) =>
        {
            identity.check_read(&ws.root)?;
            return Ok(false);
        }
        Err(error) => return Err(unreadable(format!("its start receipt could not be read: {}", error.message))),
    };
    identity.check_read(&ws.root)?;
    let receipt: StartReceipt = serde_json::from_slice(&bytes).map_err(unreadable)?;
    if receipt.version != 1 {
        return Err(ToolError::unsupported("The queued request's start receipt uses an unsupported version and is left unchanged.")
            .with_remediation("Update Craft Anything before continuing this request."));
    }
    if receipt.snapshot != snapshot(saved)? {
        return Err(unreadable("its start receipt names another request"));
    }
    Ok(true)
}

fn regular_directory(path: &std::path::Path) -> Result<(), ToolError> {
    match std::fs::create_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(ToolError::io(path.display(), error)),
    }
    let metadata = std::fs::symlink_metadata(path).map_err(|error| ToolError::io(path.display(), error))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(ToolError::invalid(format!("{} is not a regular queued-request directory.", path.display())));
    }
    Ok(())
}

/// A shared lifecycle reservation excludes copy/delete; this stable lock also serializes
/// queue writers in different windows. Never remove or replace the coordination file.
fn with_request_lock<T>(ws: &Workspace, action: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    let _project = ws.reserve()?;
    regular_directory(&ws.inbox_dir())?;
    let path = ws.root.join(LOCK);
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let since = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if since.elapsed() < Duration::from_secs(2) => {
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another window is updating this project's queued request.")
                    .with_remediation("Keep the request and retry after that update finishes."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
    action()
}

/// Check the current backup without replacing a queued run's options or cleanup identity.
/// An absent record is fine; malformed, newer or unreadable records still stop a start.
pub(super) fn validate(ws: &Workspace) -> Result<(), ToolError> {
    if let Some(saved) = load(ws)? {
        has_started(ws, &saved)?;
    }
    Ok(())
}

/// Restore before deciding whether the run needs Study or a queued build slot. A new explicit
/// message takes precedence, but an unreadable older request is never silently discarded.
pub(super) fn restore(ws: &Workspace, opts: &mut RunOptions) -> Result<Option<QueuedRequest>, ToolError> {
    let saved = load(ws)?;
    if let Some(saved) = &saved
        && has_started(ws, saved)?
    {
        // The claim precedes launching the worker. A surviving backup can mean delayed
        // cleanup or interruption before launch; neither proves that its words were sent.
        // Preserve the replay barrier, but make an implicit Continue explain the ambiguity.
        if opts.message.as_deref().is_none_or(|message| message.trim().is_empty()) {
            return Err(ToolError::new(
                ErrorCode::FileChanged,
                "The saved request has an unresolved start claim. Its instructions and receipt have been kept without starting another build.",
            )
            .with_remediation("Check the earlier build's conversation and saved request, then send an explicit new message with any instructions still needed.")
            .with_details(serde_json::json!({"queued_request_already_started": true, "queued_request_start_unconfirmed": true})));
        }
        // A genuinely new explicit message does not depend on the old claim or consume it.
        return Ok(None);
    }
    if opts.message.is_none()
        && let Some(saved) = &saved
    {
        opts.message = Some(saved.message.clone());
        opts.asked = saved.asked;
        opts.shown.clone_from(&saved.shown);
        opts.shown_pictures.clone_from(&saved.shown_pictures);
        opts.feed_display.clone_from(&saved.feed_display);
        opts.carried_notes.clone_from(&saved.carried_notes);
        opts.request_parts.clone_from(&saved.request_parts);
    }
    Ok(saved)
}

pub(super) fn save(ws: &Workspace, opts: &RunOptions) -> Result<(), ToolError> {
    save_with_mode(ws, opts, SaveMode::Replace)
}

/// Continue may add retained notes, but only to the exact unstarted request it restored.
/// An explicit new request uses `save` instead and intentionally replaces the old backup.
pub(super) fn save_continued(ws: &Workspace, opts: &RunOptions, expected: Option<&QueuedRequest>) -> Result<(), ToolError> {
    save_with_mode(ws, opts, SaveMode::Continue(expected))
}

enum SaveMode<'a> {
    Replace,
    Continue(Option<&'a QueuedRequest>),
}

fn save_with_mode(ws: &Workspace, opts: &RunOptions, mode: SaveMode<'_>) -> Result<(), ToolError> {
    let saved = QueuedRequest::from_options(opts);
    if let Some(saved) = &saved {
        check_parts(saved)?;
    } else if matches!(mode, SaveMode::Replace) {
        return Ok(());
    }
    with_request_lock(ws, || {
        // A newer or broken record may have appeared since the caller read it.
        let current = load(ws)?;
        let current_started = current.as_ref().map(|current| has_started(ws, current)).transpose()?.unwrap_or(false);
        if let SaveMode::Continue(expected) = mode
            && current.as_ref().filter(|_| !current_started) != expected
        {
            return Err(ToolError::new(ErrorCode::FileChanged, "The queued request changed in another window after Continue read it.")
                .with_remediation("Keep these instructions and reopen the project's current request before continuing."));
        }
        let Some(saved) = &saved else { return Ok(()) };
        if has_started(ws, saved)? {
            return Err(already_started());
        }
        // A valid legacy record can fit on disk even when its migrated representation repeats
        // the payload in a dated piece. Requeue the unchanged snapshot without rewriting it.
        if current.as_ref() == Some(saved) {
            return Ok(());
        }
        let bytes = serde_json::to_vec(saved).map_err(|e| ToolError::internal(e.to_string()))?;
        if bytes.len() as u64 > MAX_BYTES {
            return Err(ToolError::new(ErrorCode::OverLimit, "The queued request is too large to keep.")
                .with_remediation("Shorten the request or attach its material as files."));
        }
        write_atomic(&ws.root.join(FILE), &bytes)
    })
}

fn already_started() -> ToolError {
    ToolError::new(ErrorCode::FileChanged, "This saved request has already started in another run.")
        .with_remediation("Read that run's conversation before sending a new request.")
        .with_details(serde_json::json!({"queued_request_already_started": true}))
}

pub(super) fn is_replay(error: &ToolError) -> bool {
    error.code == ErrorCode::FileChanged && error.details.as_ref().is_some_and(|details| details["queued_request_already_started"] == true)
}

/// Claim the exact saved snapshot durably before a starter can launch its worker. A receipt
/// survives successful cleanup, so a second reader of the old snapshot cannot start it again.
/// A later snapshot remains independent, including when an older in-memory queue starts first.
pub(super) fn start<T>(ws: &Workspace, saved: Option<&QueuedRequest>, starter: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    start_checked(ws, saved, || validate(ws), false, starter)
}

/// A new explicit request does not depend on an older snapshot remaining unconsumed. Only
/// retire a backup this start actually claimed; another window's receipt stays its own.
pub(super) fn start_replacing<T>(ws: &Workspace, saved: Option<&QueuedRequest>, starter: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    if saved.is_none() {
        return starter();
    }
    start_checked(ws, saved, || validate(ws), true, starter)
}

/// An immediate Continue still depends on the snapshot it just restored. Compare it while
/// holding the same lock that records its start; already queued requests use `start` instead.
pub(super) fn start_continued<T>(ws: &Workspace, saved: Option<&QueuedRequest>, starter: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    start_checked(
        ws,
        saved,
        || {
            let current = load(ws)?;
            let current_started = current.as_ref().map(|current| has_started(ws, current)).transpose()?.unwrap_or(false);
            if current.as_ref().filter(|_| !current_started) != saved {
                return Err(ToolError::new(ErrorCode::FileChanged, "The saved request changed in another window after Continue read it.")
                    .with_remediation("Keep these instructions and reopen the project's current request before continuing."));
            }
            Ok(())
        },
        false,
        starter,
    )
}

fn start_checked<T>(
    ws: &Workspace,
    saved: Option<&QueuedRequest>,
    check_current: impl FnOnce() -> Result<(), ToolError>,
    allow_consumed: bool,
    starter: impl FnOnce() -> Result<T, ToolError>,
) -> Result<T, ToolError> {
    let claimed = with_request_lock(ws, || {
        // A known replay cannot overwrite the winning run's status, even if a later,
        // unrelated backup is unreadable. New attempts still validate that backup.
        let consumed = saved.map(|saved| has_started(ws, saved)).transpose()?.unwrap_or(false);
        if consumed && !allow_consumed {
            return Err(already_started());
        }
        check_current()?;
        let Some(saved) = saved.filter(|_| !consumed) else { return Ok(None) };
        regular_directory(&ws.root.join(STARTED))?;
        let receipt = StartReceipt { version: 1, snapshot: snapshot(saved)? };
        let bytes = serde_json::to_vec(&receipt).map_err(|error| ToolError::internal(error.to_string()))?;
        write_atomic(&receipt_path(ws, saved)?, &bytes)?;
        Ok(Some(saved))
    })?;
    let Some(saved) = claimed else { return starter() };
    match starter() {
        Ok(run) => {
            finished(ws, saved);
            Ok(run)
        }
        Err(mut error) => {
            let restored = with_request_lock(ws, || {
                if has_started(ws, saved)? {
                    let path = receipt_path(ws, saved)?;
                    std::fs::remove_file(&path).map_err(|error| ToolError::io(path.display(), error))?;
                }
                Ok(())
            });
            if let Err(restore) = restored {
                error.message = format!(
                    "{} The saved request's start marker could not be removed, so it will not be offered automatically: {}",
                    error.message, restore.message
                );
                error.remediation =
                    Some("Keep the saved request and check its start receipt after the project operation or storage problem is resolved.".into());
            }
            Err(error)
        }
    }
}

/// The durable start receipt already prevents replay. Cleanup can be delayed without changing
/// that guarantee, and a comparison under the queue lock cannot remove a later request.
fn finished(ws: &Workspace, saved: &QueuedRequest) {
    let remove = with_request_lock(ws, || {
        if load(ws)?.as_ref() == Some(saved) {
            let path = ws.root.join(FILE);
            match std::fs::remove_file(&path) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(ToolError::io(path.display(), e)),
            }
        }
        Ok(())
    });
    if let Err(e) = remove {
        log::warn!("The build started, but its queued backup couldn't be cleared. Its start receipt prevents automatic replay: {}", e.message);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::workspace::TargetRef;

    fn project() -> (tempfile::TempDir, Workspace) {
        let dir = tempfile::tempdir().unwrap();
        let ws = Workspace::create(dir.path(), "queued", "A notes app", TargetRef::None).unwrap();
        (dir, ws)
    }

    fn request(message: &str) -> RunOptions {
        RunOptions { message: Some(message.into()), ..Default::default() }
    }

    #[test]
    fn a_literal_v1_record_restores_words_and_pictures_without_old_run_settings() {
        let (_dir, ws) = project();
        std::fs::create_dir_all(ws.inbox_dir()).unwrap();
        std::fs::write(ws.root.join(FILE), br#"{"version":1,"message":"Add a search box","shown":"Add search","shown_pictures":["attachments/search.png"]}"#)
            .unwrap();
        let mut opts = RunOptions { backend: Some("Current builder".into()), max_rounds: 2, clean_room: Some(true), ..Default::default() };
        restore(&ws, &mut opts).unwrap();
        assert_eq!(opts.message.as_deref(), Some("Add a search box"));
        assert_eq!(opts.shown.as_deref(), Some("Add search"));
        assert_eq!(opts.shown_pictures, [PathBuf::from("attachments/search.png")]);
        assert_eq!(opts.backend.as_deref(), Some("Current builder"));
        assert_eq!(opts.max_rounds, 2);
        assert_eq!(opts.clean_room, Some(true));
        assert!(opts.carried_notes.is_empty(), "a version-1 request proves no waiting notes were carried");
    }

    #[test]
    fn a_saved_request_restores_its_carried_note_identities() {
        let (_dir, ws) = project();
        let asked = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(1_234_567_890);
        let note = notes::Carried {
            id: 7,
            note: notes::Left {
                text: "Add a search box".into(),
                shown: "Add search".into(),
                pictures: vec![PathBuf::from("attachments/search.png")],
                added: Some(asked),
            },
        };
        let opts = RunOptions { carried_notes: vec![note.clone()], asked, ..request("Add a search box") };
        save(&ws, &opts).unwrap();
        let mut restored = RunOptions::default();
        restore(&Workspace::open(&ws.root).unwrap(), &mut restored).unwrap();
        assert_eq!(restored.carried_notes, [note]);
        assert_eq!(restored.message, opts.message);
        assert_eq!(restored.asked, asked, "the queued request keeps its original time, including subsecond precision");
        assert_eq!(load(&ws).unwrap().unwrap().version, VERSION);
    }

    #[test]
    fn legacy_request_migrations_preserve_payload_and_the_original_start_receipt() {
        for version in 1..=4 {
            for resave in [false, true] {
                let (_dir, ws) = project();
                let asked = UNIX_EPOCH + Duration::from_nanos(30_123_456_789);
                let carried = notes::Carried {
                    id: 7,
                    note: notes::Left {
                        text: "Keep the header blue\nAttachment: attachments/layout.png".into(),
                        shown: "Keep the header blue".into(),
                        pictures: vec![PathBuf::from("attachments/layout.png")],
                        added: Some(UNIX_EPOCH + Duration::from_secs(30)),
                    },
                };
                let expected = RunOptions {
                    message: Some("Rebuild this website in French\n\nKeep the header blue\nAttachment: attachments/layout.png".into()),
                    shown: Some("Rebuild this website in French\n\nKeep the header blue".into()),
                    shown_pictures: vec![PathBuf::from("attachments/request.png"), PathBuf::from("attachments/layout.png")],
                    feed_display: (version == 4)
                        .then(|| RequestDisplay { shown: Some("Keep the header blue".into()), pictures: vec![PathBuf::from("attachments/layout.png")] }),
                    carried_notes: if version == 1 { Vec::new() } else { vec![carried] },
                    asked: if version <= 2 { UNIX_EPOCH } else { asked },
                    ..Default::default()
                };
                // This is the complete canonical v4 value used by the already published receipt
                // protocol, independently of v5's serialization and its additional pieces.
                let v4 = serde_json::json!({
                    "version": 4,
                    "message": expected.message,
                    "asked": expected.asked,
                    "shown": expected.shown,
                    "shown_pictures": expected.shown_pictures,
                    "feed_display": expected.feed_display,
                    "carried_notes": expected.carried_notes,
                });
                let key = craft_anything_evidence::sha256_hex(craft_anything_evidence::canonical_json(&v4).as_bytes());
                let mut old = v4.clone();
                old["version"] = Value::from(version);
                let object = old.as_object_mut().unwrap();
                if version <= 3 {
                    object.remove("feed_display");
                }
                if version <= 2 {
                    object.remove("asked");
                }
                if version == 1 {
                    object.remove("carried_notes");
                }
                let bytes = serde_json::to_vec(&old).unwrap();
                std::fs::write(ws.root.join(FILE), &bytes).unwrap();
                let mut restored = RunOptions { backend: Some("Current builder".into()), max_rounds: 2, clean_room: Some(true), ..Default::default() };
                let saved = restore(&Workspace::open(&ws.root).unwrap(), &mut restored).unwrap().unwrap();
                assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes, "migration must not rewrite the old backup");
                assert_eq!(restored.message, expected.message);
                assert_eq!(restored.shown, expected.shown, "the original settings source remains intact");
                assert_eq!(restored.shown_pictures, expected.shown_pictures);
                assert_eq!(restored.feed_display, expected.feed_display);
                assert_eq!(restored.carried_notes, expected.carried_notes);
                assert_eq!(restored.asked, expected.asked);
                assert_eq!(restored.backend.as_deref(), Some("Current builder"));
                assert_eq!(restored.max_rounds, 2);
                assert_eq!(restored.clean_room, Some(true));
                assert!(matches!(restored.request_parts.as_slice(), [part] if part.kind == PartKind::Legacy));
                assert_eq!(snapshot(&saved).unwrap(), key, "version {version}: reading must retain the existing v4 receipt identity");
                if resave {
                    save(&ws, &restored).unwrap();
                    let current = load(&ws).unwrap().unwrap();
                    assert_eq!(current.version, VERSION);
                    assert_eq!(current.request_parts, saved.request_parts);
                    assert_eq!(snapshot(&current).unwrap(), key, "requeueing the single legacy piece must retain that same receipt identity");
                }
                let before = std::fs::read(ws.root.join(FILE)).unwrap();
                let receipt = serde_json::to_vec(&serde_json::json!({ "version": 1, "snapshot": key })).unwrap();
                std::fs::create_dir_all(ws.root.join(STARTED)).unwrap();
                let receipt_path = ws.root.join(STARTED).join(format!("{key}.json"));
                std::fs::write(&receipt_path, &receipt).unwrap();
                let mut another = RunOptions::default();
                assert_eq!(restore(&ws, &mut another).unwrap_err().code, ErrorCode::FileChanged);
                assert!(another.message.is_none(), "the old start receipt prevents replay after either form of migration");
                assert_eq!(save(&ws, &restored).unwrap_err().code, ErrorCode::FileChanged);
                assert_eq!(start::<()>(&ws, Some(&saved), || panic!("an old receipt still owns this exact request")).unwrap_err().code, ErrorCode::FileChanged);
                assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
                assert_eq!(std::fs::read(receipt_path).unwrap(), receipt);
            }
        }
    }

    #[test]
    fn separately_dated_requests_with_equal_aggregate_words_keep_distinct_start_receipts() {
        let (_dir, ws) = project();
        let make = |seconds| {
            let original = RunOptions { asked: UNIX_EPOCH + Duration::from_secs(seconds), ..request("Use French") };
            let parts = vec![
                RequestPart::from_options(&original),
                RequestPart {
                    kind: PartKind::Note,
                    asked: UNIX_EPOCH + Duration::from_secs(30),
                    message: Some("Keep the header blue".into()),
                    shown: Some("Keep the header blue".into()),
                    shown_pictures: Vec::new(),
                    feed_display: None,
                },
            ];
            let combined = RequestPart::combined(&parts).unwrap();
            RunOptions {
                message: combined.message,
                shown: combined.shown,
                shown_pictures: combined.shown_pictures,
                feed_display: combined.feed_display,
                asked: combined.asked,
                request_parts: parts,
                ..Default::default()
            }
        };
        let first = make(10);
        let later = make(20);
        assert_eq!(first.message, later.message);
        assert_eq!(first.shown, later.shown);
        assert_eq!(first.asked, later.asked, "the aggregate date alone cannot identify the original request");
        save(&ws, &first).unwrap();
        let first = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
        start(&ws, Some(&first), || Ok(())).unwrap();
        save(&ws, &later).expect("an earlier receipt must not claim a request with a different original time");
        let later = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
        assert_ne!(snapshot(&first).unwrap(), snapshot(&later).unwrap());
        start(&ws, Some(&later), || Ok(())).unwrap();
    }

    #[test]
    fn reusing_a_large_legacy_backup_keeps_size_and_receipt_checks() {
        let (_dir, ws) = project();
        let message = "x".repeat(9 * 1024 * 1024);
        let bytes = serde_json::to_vec(&serde_json::json!({ "version": 4, "message": &message, "asked": UNIX_EPOCH })).unwrap();
        assert!(bytes.len() as u64 <= MAX_BYTES, "the original backup is within the existing read limit");
        std::fs::write(ws.root.join(FILE), &bytes).unwrap();
        let mut restored = RunOptions::default();
        let saved = restore(&ws, &mut restored).unwrap().unwrap();
        assert!(serde_json::to_vec(&saved).unwrap().len() as u64 > MAX_BYTES, "duplicating the migrated piece would exceed the unchanged limit");
        save(&ws, &restored).unwrap();
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes);

        let mut changed = RunOptions::default();
        restore(&ws, &mut changed).unwrap();
        changed.message.as_mut().unwrap().push('!');
        changed.request_parts[0].message.as_mut().unwrap().push('!');
        assert_eq!(save(&ws, &changed).unwrap_err().code, ErrorCode::OverLimit, "a changed request cannot borrow the legacy size exception");
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes);
        let (_fresh_dir, fresh) = project();
        assert_eq!(save(&fresh, &request(&message)).unwrap_err().code, ErrorCode::OverLimit, "a new request still uses the current format's limit");
        assert!(!fresh.root.join(FILE).exists());

        regular_directory(&ws.root.join(STARTED)).unwrap();
        let receipt = receipt_path(&ws, &saved).unwrap();
        std::fs::write(&receipt, b"{incomplete").unwrap();
        assert!(save(&ws, &restored).is_err(), "even an unchanged backup must validate its existing receipt");
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes);
        let proof = serde_json::to_vec(&StartReceipt { version: 1, snapshot: snapshot(&saved).unwrap() }).unwrap();
        std::fs::write(&receipt, &proof).unwrap();
        assert_eq!(save(&ws, &restored).unwrap_err().code, ErrorCode::FileChanged, "an already started snapshot must not be requeued");
        assert_eq!(std::fs::read(&receipt).unwrap(), proof);
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes);

        std::fs::remove_file(&receipt).unwrap();
        save(&ws, &request("A later, different saved request")).unwrap();
        let later = std::fs::read(ws.root.join(FILE)).unwrap();
        assert_eq!(save(&ws, &restored).unwrap_err().code, ErrorCode::OverLimit, "the old oversized in-memory snapshot cannot overwrite a later backup");
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), later);
    }

    #[test]
    fn continuing_reports_an_unresolved_start_claim_without_replaying_the_backup() {
        let (_dir, ws) = project();
        save(&ws, &request("Already delivered request")).unwrap();
        let original = load(&ws).unwrap().unwrap();
        regular_directory(&ws.root.join(STARTED)).unwrap();
        let receipt = receipt_path(&ws, &original).unwrap();
        let proof = serde_json::to_vec(&StartReceipt { version: 1, snapshot: snapshot(&original).unwrap() }).unwrap();
        std::fs::write(&receipt, &proof).unwrap();
        let mut continued = RunOptions::default();
        let before = std::fs::read(ws.root.join(FILE)).unwrap();
        let error = restore(&ws, &mut continued).unwrap_err();
        assert!(error.message.contains("unresolved start claim") && is_replay(&error));
        assert!(continued.message.is_none(), "the claimed payload must not be restored or silently replaced by a generic Continue");
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
        continued.message = Some("A retained note to continue with".into());
        let expected = restore(&ws, &mut continued).unwrap();
        assert!(expected.is_none(), "an explicit new request does not need to reuse the unconfirmed claim");
        save_continued(&ws, &continued, expected.as_ref()).unwrap();
        assert_eq!(load(&ws).unwrap().unwrap().message, "A retained note to continue with");
        assert_eq!(std::fs::read(&receipt).unwrap(), proof, "the old acceptance remains durable");
        assert!(has_started(&ws, &original).unwrap());
    }

    #[test]
    fn older_requests_without_a_time_do_not_clear_a_later_stop() {
        use craft_anything_engine::tools::deep;
        for bytes in [
            r#"{"version":1,"message":"Old request","shown":null,"shown_pictures":[]}"#,
            r#"{"version":2,"message":"Old request","shown":null,"shown_pictures":[],"carried_notes":[]}"#,
        ] {
            let (_dir, ws) = project();
            std::fs::create_dir_all(ws.inbox_dir()).unwrap();
            let path = ws.root.join(FILE);
            std::fs::write(&path, bytes).unwrap();
            let root = ws.root.clone();
            drop(ws);
            deep::stop_for(&root).unwrap();
            let marker = std::fs::read(root.join(deep::STOPPED)).unwrap();
            let ws = Workspace::open(&root).unwrap();
            let after_stop = std::time::SystemTime::now() + std::time::Duration::from_secs(1);
            let mut restored = RunOptions { asked: after_stop, ..Default::default() };

            restore(&ws, &mut restored).unwrap();
            deep::resume_for(&root, restored.asked).unwrap();

            assert!(deep::stopped(&root), "an unknown original time must not become a new request after restart");
            assert_eq!(std::fs::read(root.join(deep::STOPPED)).unwrap(), marker);
            assert_eq!(restored.message.as_deref(), Some("Old request"));
            assert_eq!(std::fs::read_to_string(&path).unwrap(), bytes, "migration on read does not consume or rewrite the backup");

            let mut fresh = RunOptions { asked: after_stop, ..request("A genuinely new request") };
            restore(&ws, &mut fresh).unwrap();
            deep::resume_for(&root, fresh.asked).unwrap();
            assert!(!deep::stopped(&root), "a new explicit request still supersedes the earlier stop");
            assert_eq!(fresh.message.as_deref(), Some("A genuinely new request"));
            assert_eq!(fresh.asked, after_stop);
        }
    }

    #[test]
    fn an_explicit_new_request_wins_but_failed_starts_leave_the_backup() {
        let (_dir, ws) = project();
        save(&ws, &request("Earlier request")).unwrap();
        let before = std::fs::read(ws.root.join(FILE)).unwrap();
        let mut opts = request("New request");
        let saved = restore(&ws, &mut opts).unwrap();
        assert_eq!(opts.message.as_deref(), Some("New request"));
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before, "reading is not consumption");
        start(&ws, saved.as_ref(), || Ok(())).unwrap();
        assert!(!ws.root.join(FILE).exists(), "a successful explicit replacement retires the old request");
    }

    #[test]
    fn finishing_an_older_start_keeps_a_later_request() {
        for during_start in [false, true] {
            for fails in [false, true] {
                let (_dir, ws) = project();
                save(&ws, &request("Earlier request")).unwrap();
                let saved = restore(&ws, &mut RunOptions::default()).unwrap();
                if !during_start {
                    save(&ws, &request("Later request")).unwrap();
                }
                let result: Result<(), _> = start(&ws, saved.as_ref(), || {
                    if during_start {
                        save(&ws, &request("Later request")).unwrap();
                    }
                    if fails { Err(ToolError::invalid("The starter refused.")) } else { Ok(()) }
                });
                assert_eq!(result.is_err(), fails);
                let mut next = RunOptions::default();
                restore(&ws, &mut next).unwrap();
                assert_eq!(next.message.as_deref(), Some("Later request"), "neither success cleanup nor failure rollback may remove the later snapshot");
            }
        }
    }

    #[test]
    fn a_copy_delaying_cleanup_cannot_make_a_started_request_replayable() {
        let (_dir, ws) = project();
        save(&ws, &request("Start only once")).unwrap();
        let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
        let before = std::fs::read(ws.root.join(FILE)).unwrap();
        let mut copy = None;

        start(&ws, Some(&saved), || {
            copy = Some(ws.identity().unwrap().reserve_exclusive().unwrap());
            Ok(())
        })
        .unwrap();

        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before, "the copy held off cleanup after the starter succeeded");
        drop(copy);
        let mut restored = RunOptions::default();
        let error = restore(&ws, &mut restored).unwrap_err();
        assert!(error.message.contains("unresolved start claim"), "delayed cleanup is indistinguishable from interruption before launch");
        assert!(restored.message.is_none(), "a residual backup is not a second queued request");
        assert_eq!(start::<()>(&ws, Some(&saved), || panic!("the stale reader cannot start twice")).unwrap_err().code, ErrorCode::FileChanged);
        let mut fresh = request("A genuinely new explicit request");
        assert!(restore(&ws, &mut fresh).unwrap().is_none(), "the old receipt does not claim the new explicit request");
        start(&ws, None, || Ok(())).unwrap();
        save(&ws, &fresh).unwrap();
        let mut next = RunOptions::default();
        restore(&ws, &mut next).unwrap();
        assert_eq!(next.message, fresh.message);
    }

    #[test]
    fn two_readers_of_one_saved_snapshot_start_it_once() {
        use std::sync::{
            Arc, Barrier,
            atomic::{AtomicUsize, Ordering},
        };
        let (_dir, ws) = project();
        save(&ws, &request("One saved request")).unwrap();
        let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
        let ready = Arc::new(Barrier::new(2));
        let starts = Arc::new(AtomicUsize::new(0));
        let results = std::thread::scope(|scope| {
            let workers: Vec<_> = (0..2)
                .map(|_| {
                    let ready = ready.clone();
                    let starts = starts.clone();
                    let saved = &saved;
                    let ws = &ws;
                    scope.spawn(move || {
                        ready.wait();
                        start(ws, Some(saved), || {
                            starts.fetch_add(1, Ordering::SeqCst);
                            Ok(())
                        })
                    })
                })
                .collect();
            workers.into_iter().map(|worker| worker.join().unwrap()).collect::<Vec<_>>()
        });
        assert_eq!(starts.load(Ordering::SeqCst), 1);
        assert_eq!(results.iter().filter(|result| result.is_ok()).count(), 1);
        assert_eq!(results.into_iter().find_map(Result::err).unwrap().code, ErrorCode::FileChanged);
        assert!(!ws.root.join(FILE).exists());
        assert_eq!(start::<()>(&ws, Some(&saved), || panic!("cleanup cannot reopen the old claim")).unwrap_err().code, ErrorCode::FileChanged);
    }

    #[test]
    fn a_confirmed_start_failure_restores_its_snapshot_or_reports_the_retained_marker() {
        for blocked in [false, true] {
            let (_dir, ws) = project();
            save(&ws, &request("Keep the refused start")).unwrap();
            let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let before = std::fs::read(ws.root.join(FILE)).unwrap();
            let mut copy = None;
            let result: Result<(), _> = start(&ws, Some(&saved), || {
                if blocked {
                    copy = Some(ws.identity().unwrap().reserve_exclusive().unwrap());
                }
                Err(ToolError::new(ErrorCode::ProgramFailed, "The starter refused this request."))
            });
            let error = result.unwrap_err();
            drop(copy);
            assert_eq!(error.code, ErrorCode::ProgramFailed);
            assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
            let mut next = RunOptions::default();
            let restored = restore(&ws, &mut next);
            if blocked {
                assert!(error.message.contains("start marker could not be removed"), "{}", error.message);
                assert!(error.remediation.as_deref().unwrap().contains("start receipt"));
                assert!(
                    restored.unwrap_err().message.contains("unresolved start claim") && next.message.is_none(),
                    "an uncertain rollback remains visible and fail-closed"
                );
            } else {
                assert_eq!(error.message, "The starter refused this request.");
                assert_eq!(restored.unwrap(), Some(saved.clone()));
                assert_eq!(next.message.as_deref(), Some("Keep the refused start"));
                start(&ws, Some(&saved), || Ok(())).unwrap();
            }
        }
    }

    #[test]
    fn unreadable_start_receipts_block_replay_and_replacement() {
        for receipt in ["{broken", r#"{"version":2,"snapshot":"unknown"}"#, r#"{"version":1,"snapshot":"another request"}"#] {
            let (_dir, ws) = project();
            save(&ws, &request("Preserve the original snapshot")).unwrap();
            let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let before = std::fs::read(ws.root.join(FILE)).unwrap();
            regular_directory(&ws.root.join(STARTED)).unwrap();
            let path = receipt_path(&ws, &saved).unwrap();
            std::fs::write(&path, receipt).unwrap();
            assert!(restore(&ws, &mut RunOptions::default()).is_err());
            assert!(save(&ws, &request("A different new snapshot")).is_err());
            assert!(start::<()>(&ws, Some(&saved), || panic!("an unknown receipt cannot be treated as absent")).is_err());
            assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
            assert_eq!(std::fs::read_to_string(&path).unwrap(), receipt);
            std::fs::remove_file(&path).unwrap();
            std::fs::create_dir(&path).unwrap();
            assert!(restore(&ws, &mut RunOptions::default()).is_err());
            assert!(save(&ws, &request("Do not replace a non-file receipt")).is_err());
            assert!(path.is_dir());
        }

        let (_dir, ws) = project();
        save(&ws, &request("Keep the original request beside an invalid receipt directory")).unwrap();
        let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
        let before = std::fs::read(ws.root.join(FILE)).unwrap();
        let directory = ws.root.join(STARTED);
        let refuses = || {
            assert!(restore(&ws, &mut RunOptions::default()).is_err());
            assert!(save(&ws, &request("Do not discard the original request")).is_err());
            assert!(start::<()>(&ws, Some(&saved), || panic!("an invalid receipt directory cannot permit a start")).is_err());
            assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
        };
        std::fs::write(&directory, "Preserve the non-directory").unwrap();
        refuses();
        assert_eq!(std::fs::read_to_string(&directory).unwrap(), "Preserve the non-directory");
        #[cfg(unix)]
        {
            std::fs::remove_file(&directory).unwrap();
            for exists in [false, true] {
                let target = ws.root.join(if exists { "other-receipts" } else { "missing-receipts" });
                if exists {
                    std::fs::create_dir(&target).unwrap();
                }
                std::os::unix::fs::symlink(&target, &directory).unwrap();
                refuses();
                assert_eq!(std::fs::read_link(&directory).unwrap(), target);
                std::fs::remove_file(&directory).unwrap();
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn linked_start_receipts_block_replay_and_replacement() {
        for valid_target in [false, true] {
            let (_dir, ws) = project();
            save(&ws, &request("Preserve the original snapshot")).unwrap();
            let saved = restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let before = std::fs::read(ws.root.join(FILE)).unwrap();
            regular_directory(&ws.root.join(STARTED)).unwrap();
            let path = receipt_path(&ws, &saved).unwrap();
            let target = ws.root.join("linked-start.json");
            let proof = valid_target.then(|| serde_json::to_vec(&StartReceipt { version: 1, snapshot: snapshot(&saved).unwrap() }).unwrap());
            if let Some(proof) = &proof {
                std::fs::write(&target, proof).unwrap();
            }
            std::os::unix::fs::symlink(&target, &path).unwrap();
            assert!(restore(&ws, &mut RunOptions::default()).is_err(), "a link cannot prove that the original request started");
            assert!(save(&ws, &request("Do not overwrite the original snapshot")).is_err());
            assert!(start::<()>(&ws, Some(&saved), || panic!("a linked receipt cannot permit a start")).is_err());
            assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
            assert_eq!(std::fs::read_link(&path).unwrap(), target);
            assert_eq!(std::fs::read(&target).ok(), proof);
        }
    }

    #[test]
    fn bad_or_newer_records_are_left_unchanged_even_with_an_explicit_request() {
        let (_dir, ws) = project();
        std::fs::create_dir_all(ws.inbox_dir()).unwrap();
        for bytes in [
            "{unfinished",
            r#"{"message":"No version"}"#,
            r#"{"version":0,"message":"No such old format"}"#,
            r#"{"version":1,"message":"Known format","unexpected":true}"#,
            r#"{"version":1,"message":"   "}"#,
            r#"{"version":1,"message":12}"#,
            r#"{"version":2,"message":"No time in this format","asked":{"secs_since_epoch":1,"nanos_since_epoch":0}}"#,
            r#"{"version":3,"message":"Missing request time"}"#,
            r#"{"version":3,"message":"Invalid request time","asked":null}"#,
            r#"{"version":3,"message":"Invalid request time","asked":{"secs_since_epoch":-1,"nanos_since_epoch":0}}"#,
            r#"{"version":3,"message":"No display override in this format","asked":{"secs_since_epoch":1,"nanos_since_epoch":0},"feed_display":null}"#,
            r#"{"version":4,"message":"No dated pieces in this format","asked":{"secs_since_epoch":1,"nanos_since_epoch":0},"request_parts":[]}"#,
        ] {
            std::fs::write(ws.root.join(FILE), bytes).unwrap();
            let mut opts = request("Do not replace unreadable words");
            assert!(restore(&ws, &mut opts).is_err(), "{bytes}");
            assert!(save(&ws, &opts).is_err(), "{bytes}");
            assert_eq!(std::fs::read_to_string(ws.root.join(FILE)).unwrap(), bytes);
        }

        let mut future = serde_json::to_value(QueuedRequest::from_options(&request("Keep the complete future request")).unwrap()).unwrap();
        future["version"] = Value::from(VERSION + 1);
        let bytes = serde_json::to_vec(&future).unwrap();
        std::fs::write(ws.root.join(FILE), &bytes).unwrap();
        let mut opts = request("Do not replace a future format");
        assert!(
            restore(&ws, &mut opts).unwrap_err().message.contains("newer Craft Anything"),
            "every known field is valid, so the version guard must refuse it"
        );
        assert!(save(&ws, &opts).unwrap_err().message.contains("newer Craft Anything"));
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes);
    }

    #[test]
    fn inconsistent_dated_pieces_are_not_rewritten_or_started() {
        let (_dir, ws) = project();
        save(&ws, &request("Keep the original request")).unwrap();
        let saved = load(&ws).unwrap().unwrap();
        let original: Value = serde_json::from_slice(&std::fs::read(ws.root.join(FILE)).unwrap()).unwrap();
        for field in ["message", "shown", "shown_pictures", "feed_display", "asked", "request_parts"] {
            let mut doc = original.clone();
            match field {
                "message" => doc["request_parts"][0][field] = Value::from("Different words"),
                "shown" => doc["request_parts"][0][field] = Value::from("Different settings source"),
                "shown_pictures" => doc["request_parts"][0][field] = serde_json::json!(["attachments/different.png"]),
                "feed_display" => doc["request_parts"][0][field] = serde_json::json!({ "shown": "Different visible words", "pictures": [] }),
                "asked" => doc["request_parts"][0][field] = serde_json::to_value(UNIX_EPOCH).unwrap(),
                _ => doc[field] = serde_json::json!([]),
            }
            let bytes = serde_json::to_vec(&doc).unwrap();
            std::fs::write(ws.root.join(FILE), &bytes).unwrap();
            assert!(restore(&ws, &mut RunOptions::default()).is_err(), "{field}");
            assert!(save(&ws, &request("A new request cannot silently discard the inconsistent record")).is_err(), "{field}");
            assert!(start::<()>(&ws, Some(&saved), || panic!("inconsistent dated pieces must stop the starter")).is_err(), "{field}");
            assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), bytes, "{field}");
        }
    }

    #[test]
    fn oversized_and_non_file_records_are_not_replaced() {
        let (_dir, ws) = project();
        save(&ws, &request("Keep me")).unwrap();
        let before = std::fs::read(ws.root.join(FILE)).unwrap();
        let oversized = request(&"x".repeat(MAX_BYTES as usize));
        assert_eq!(save(&ws, &oversized).unwrap_err().code, ErrorCode::OverLimit);
        assert_eq!(std::fs::read(ws.root.join(FILE)).unwrap(), before);
        std::fs::write(ws.root.join(FILE), vec![b'x'; MAX_BYTES as usize + 1]).unwrap();
        assert!(restore(&ws, &mut RunOptions::default()).is_err());
        assert!(save(&ws, &request("Replacement")).is_err());
        assert_eq!(std::fs::metadata(ws.root.join(FILE)).unwrap().len(), MAX_BYTES + 1);
        std::fs::remove_file(ws.root.join(FILE)).unwrap();
        std::fs::create_dir(ws.root.join(FILE)).unwrap();
        assert!(restore(&ws, &mut RunOptions::default()).is_err());
        assert!(save(&ws, &request("Replacement")).is_err());
        assert!(ws.root.join(FILE).is_dir());
    }

    #[cfg(unix)]
    #[test]
    fn a_dangling_request_link_is_not_treated_as_an_absent_request() {
        let (_dir, ws) = project();
        std::fs::create_dir_all(ws.inbox_dir()).unwrap();
        let path = ws.root.join(FILE);
        std::os::unix::fs::symlink("missing-request.json", &path).unwrap();
        assert!(restore(&ws, &mut RunOptions::default()).is_err());
        assert!(save(&ws, &request("Replacement")).is_err());
        assert!(std::fs::symlink_metadata(&path).unwrap().file_type().is_symlink());
        assert_eq!(std::fs::read_link(&path).unwrap(), PathBuf::from("missing-request.json"));
    }
}
