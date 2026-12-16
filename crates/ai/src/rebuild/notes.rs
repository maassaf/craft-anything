//! Notes the person adds while the builder works, handed over at the builder's next step instead
//! of after its whole turn. The run writes each one to `inbox/notes/<id>.json`; a coding agent
//! that runs a command after every tool call (Claude Code's PostToolUse hook, running
//! `craft-anything-cli builder-notes <dir>`) claims what's there by renaming it to
//! `<id>.read.json` and gives the text to the model; the run sees the rename and shows the note as
//! read. The rename is the one moment a note changes hands, so "take back" works until then.
//! Notes nobody claimed still go in after the turn, as before. A note's file also keeps the
//! person's own words ([`Left`]), so a note still waiting when the app closes isn't lost: the
//! next run takes it as its own waiting note ([`take_left`]).
//! A local prompt claims a durable note as `<id>.prompt.json`. Before submission it becomes
//! `<id>.sending.json`, so a crash or failed receipt cannot replay a possibly accepted prompt.
//! Confirmed refusals return to the prepared state; hook receipts survive until acknowledged.

use craft_anything_evidence::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const NOTE_VERSION: u32 = 1;
const ACCEPTANCES: &str = "accepted";
const WITHDRAWALS: &str = "withdrawn";
const ACCEPTANCE_VERSION: u32 = 1;

fn check_version(file: &serde_json::Value) -> Result<(), craft_anything_evidence::ToolError> {
    match file.get("version") {
        None => Ok(()), // Earlier notes had no version or delivery metadata.
        Some(version) if version.as_u64() == Some(u64::from(NOTE_VERSION)) => Ok(()),
        _ => Err(craft_anything_evidence::ToolError::unsupported("The saved note has an unsupported format and is left unchanged.")),
    }
}

/// Where a project's notes wait for the builder.
pub fn notes_dir(inbox: &Path) -> PathBuf {
    inbox.join("notes")
}

fn pending(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.json"))
}

fn read(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.read.json"))
}

fn prompt(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.prompt.json"))
}

fn sending(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.sending.json"))
}

fn accepted(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("{id}.accepted.json"))
}

/// A note as the person sent it: what a later run sends if this one ends before handing it over.
/// `text` is without the Just-ask answers the hand-over text may add, so a run in the other mode
/// adds only the ones it may show.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Left {
    pub text: String,
    pub shown: String,
    #[serde(default)]
    pub pictures: Vec<PathBuf>,
    /// When the person added it, so a later run doesn't take it for a request made after a stop
    /// ([`craft_anything_engine::tools::deep::resume_for`]). An older version's note has none.
    #[serde(default)]
    pub added: Option<std::time::SystemTime>,
}

/// A saved waiting note already included in a following request. Both its id and its original
/// contents must match: a later note reusing an old id still belongs to the next run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, schemars::JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Carried {
    pub id: u64,
    pub note: Left,
}

/// Delivery bookkeeping keeps the exact receipt observed before a later reservation.
/// In particular, restoring an undated legacy note must not replace its saved identity
/// with the timestamp used by its in-memory note.
#[derive(Debug, Clone)]
pub(super) struct ReadNote {
    pub note: super::Note,
    pub receipt: Carried,
    fingerprint: String,
}

impl From<&super::Note> for Carried {
    fn from(note: &super::Note) -> Self {
        Self { id: note.id, note: Left { text: note.text.clone(), shown: note.shown.clone(), pictures: note.pictures.clone(), added: Some(note.added) } }
    }
}

impl Carried {
    /// Older records did not save a request time; restoring one gives its runtime note a
    /// time without changing the identity of the original serialized request.
    pub(super) fn matches_note(&self, note: &super::Note) -> bool {
        self.id == note.id
            && self.note.text == note.text
            && self.note.shown == note.shown
            && self.note.pictures == note.pictures
            && self.note.added.is_none_or(|added| added == note.added)
    }
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct AcceptanceReceipt {
    version: u32,
    identity: String,
}

fn acceptance_fingerprint(note: &Carried) -> Result<String, ToolError> {
    let value = serde_json::to_value(note).map_err(|error| ToolError::internal(error.to_string()))?;
    Ok(craft_anything_evidence::sha256_hex(craft_anything_evidence::canonical_json(&value).as_bytes()))
}

fn regular_note_directory(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_dir() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(ToolError::invalid(format!("The note receipt folder is not a regular directory: {}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ToolError::io(path.display(), error)),
    }
}

fn regular_note_file(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(path) {
        Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => Ok(true),
        Ok(_) => Err(ToolError::invalid(format!("The note receipt is not a regular file: {}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ToolError::io(path.display(), error)),
    }
}

/// Lifecycle reservations exclude copy/delete but allow two workers. This stable sibling
/// lock serializes note ownership transitions without disappearing when old notes are cleared.
fn with_submission_lock<T>(dir: &Path, action: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
    let parent = dir.parent().ok_or_else(|| ToolError::invalid("The waiting notes have no parent folder."))?;
    std::fs::create_dir_all(parent).map_err(|error| ToolError::io(parent.display(), error))?;
    regular_note_directory(parent)?;
    let path = dir.with_extension("submission.lock");
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let since = Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => break,
            Err(std::fs::TryLockError::WouldBlock) if since.elapsed() < Duration::from_secs(2) => std::thread::sleep(Duration::from_millis(5)),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another worker is updating this project's note submission.")
                    .with_remediation("Keep the request and retry after that submission finishes."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
    action()
}

fn acceptance_path(dir: &Path, note: &Carried) -> Result<PathBuf, ToolError> {
    proof_path(dir, ACCEPTANCES, note)
}

#[cfg(test)]
fn withdrawal_path(dir: &Path, note: &Carried) -> Result<PathBuf, ToolError> {
    proof_path(dir, WITHDRAWALS, note)
}

fn proof_path(dir: &Path, kind: &str, note: &Carried) -> Result<PathBuf, ToolError> {
    Ok(dir.join(kind).join(format!("{}.json", acceptance_fingerprint(note)?)))
}

fn has_receipt(dir: &Path, note: &Carried) -> Result<bool, ToolError> {
    has_proof(dir, ACCEPTANCES, note)
}

fn was_withdrawn(dir: &Path, note: &Carried) -> Result<bool, ToolError> {
    has_proof(dir, WITHDRAWALS, note)
}

fn has_proof(dir: &Path, kind: &str, note: &Carried) -> Result<bool, ToolError> {
    if !regular_note_directory(dir)? || !regular_note_directory(&dir.join(kind))? {
        return Ok(false);
    }
    let path = proof_path(dir, kind, note)?;
    if !regular_note_file(&path)? {
        return Ok(false);
    }
    let bytes = craft_anything_platform::fs::read_file_capped(&path, 4096)?;
    if !regular_note_file(&path)? {
        return Err(ToolError::new(ErrorCode::FileChanged, "The note ownership receipt changed while it was read."));
    }
    let receipt: AcceptanceReceipt = serde_json::from_slice(&bytes).map_err(|error| ToolError::invalid(error.to_string()))?;
    if receipt.version != ACCEPTANCE_VERSION {
        return Err(ToolError::unsupported("The note ownership receipt has an unsupported format and is left unchanged."));
    }
    if receipt.identity != acceptance_fingerprint(note)? {
        return Err(ToolError::invalid("The note ownership receipt names a different saved identity."));
    }
    Ok(true)
}

/// Earlier versions could leave this full-payload acceptance marker after cleanup failed.
/// Preserve that evidence too; malformed or linked records cannot mean "never accepted".
fn legacy_acceptance(dir: &Path, id: u64) -> Result<Option<Carried>, ToolError> {
    recorded_identity(dir, &accepted(dir, id), id, true)
}

fn recorded_identity(dir: &Path, path: &Path, id: u64, require_left: bool) -> Result<Option<Carried>, ToolError> {
    let Some(value) = recorded_file(dir, path, id)? else { return Ok(None) };
    let left = value.get("left").cloned().unwrap_or(serde_json::Value::Null);
    if left.is_null() && !require_left {
        return Ok(None);
    }
    let note = serde_json::from_value(left).map_err(|error| ToolError::invalid(format!("The note delivery receipt cannot identify its request: {error}")))?;
    Ok(Some(Carried { id, note }))
}

fn recorded_file(dir: &Path, path: &Path, id: u64) -> Result<Option<serde_json::Value>, ToolError> {
    if !regular_note_directory(dir)? {
        return Ok(None);
    }
    if !regular_note_file(path)? {
        return Ok(None);
    }
    let bytes = read_note_payload(path)?;
    if !regular_note_file(path)? {
        return Err(ToolError::new(ErrorCode::FileChanged, "The note delivery receipt changed while it was read."));
    }
    let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|error| ToolError::invalid(error.to_string()))?;
    check_version(&value)?;
    if value.get("id").and_then(serde_json::Value::as_u64) != Some(id) {
        return Err(ToolError::invalid("The note delivery receipt names a different note."));
    }
    Ok(Some(value))
}

/// Notes have no fixed payload limit, and legacy records can be large too. Bound each
/// read to the opened file's size so every written payload stays readable without allowing
/// a growing file to extend the read. Small ownership proofs keep their separate limit.
fn read_note_payload(path: &Path) -> Result<Vec<u8>, ToolError> {
    if !regular_note_file(path)? {
        return Err(ToolError::io(path.display(), std::io::Error::from(std::io::ErrorKind::NotFound)));
    }
    let (mut file, metadata) = craft_anything_platform::fs::open_regular_file(path)?;
    let bytes = craft_anything_platform::fs::read_open_file_capped(&mut file, path, &metadata, metadata.len())?;
    let after = file.metadata().map_err(|error| ToolError::io(path.display(), error))?;
    if !regular_note_file(path)? || bytes.len() as u64 != metadata.len() || after.len() != metadata.len() {
        return Err(ToolError::new(ErrorCode::FileChanged, "The saved note changed size or disappeared while it was read."));
    }
    Ok(bytes)
}

fn original_identity(file: &serde_json::Value, identity: &Carried) -> Result<Option<Carried>, ToolError> {
    let value = file.get("original").filter(|value| !value.is_null()).or_else(|| file.get("returned"));
    let original: Option<Carried> = serde_json::from_value(value.cloned().unwrap_or(serde_json::Value::Null))
        .map_err(|error| ToolError::invalid(format!("The note's original identity cannot be read: {error}")))?;
    check_origin(identity, original.as_ref())?;
    Ok(original)
}

fn check_origin(identity: &Carried, origin: Option<&Carried>) -> Result<(), ToolError> {
    if let Some(origin) = origin {
        let mut original = identity.clone();
        original.note.added = origin.note.added;
        if &original != origin || (origin.note.added.is_some() && origin.note.added != identity.note.added) {
            return Err(ToolError::invalid("The note names a different original saved identity."));
        }
    }
    Ok(())
}

/// A numeric filename is only a slot. A different process can reuse it after the earlier
/// payload was accepted, so check every record before replacing or retiring any of them.
fn check_slot_owner(dir: &Path, identity: &Carried, original: Option<&Carried>) -> Result<(), ToolError> {
    for path in [pending(dir, identity.id), prompt(dir, identity.id), read(dir, identity.id), sending(dir, identity.id)] {
        if let Some(saved) = recorded_identity(dir, &path, identity.id, true)?
            && saved != *identity
            && original != Some(&saved)
        {
            return Err(ToolError::new(ErrorCode::FileChanged, "Another note owns this saved note slot; its records were left unchanged.")
                .with_remediation("Keep this window open and reconcile the other window's waiting notes before retrying."));
        }
    }
    Ok(())
}

fn was_accepted(dir: &Path, note: &Carried) -> Result<bool, ToolError> {
    let receipt = has_receipt(dir, note)?;
    let legacy = legacy_acceptance(dir, note.id)?;
    Ok(receipt || legacy.as_ref() == Some(note))
}

fn record_acceptance(dir: &Path, note: &Carried) -> Result<(), ToolError> {
    record_proof(dir, ACCEPTANCES, note)
}

fn record_proof(dir: &Path, kind: &str, note: &Carried) -> Result<(), ToolError> {
    if has_proof(dir, kind, note)? {
        return Ok(());
    }
    std::fs::create_dir_all(dir).map_err(|error| ToolError::io(dir.display(), error))?;
    regular_note_directory(dir)?;
    let directory = dir.join(kind);
    match std::fs::create_dir(&directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(ToolError::io(directory.display(), error)),
    }
    regular_note_directory(&directory)?;
    let receipt = AcceptanceReceipt { version: ACCEPTANCE_VERSION, identity: acceptance_fingerprint(note)? };
    let bytes = serde_json::to_vec(&receipt).map_err(|error| ToolError::internal(error.to_string()))?;
    craft_anything_engine::project::write_atomic(&proof_path(dir, kind, note)?, &bytes)
}

fn withdrawn_carried() -> ToolError {
    ToolError::new(ErrorCode::FileChanged, "This saved note was withdrawn and cannot be submitted again.")
        .with_remediation("Keep any new instructions as a new note instead of reusing the withdrawn request.")
}

fn check_not_withdrawn(dir: &Path, identity: &Carried, origin: Option<&Carried>) -> Result<(), ToolError> {
    check_origin(identity, origin)?;
    if was_withdrawn(dir, identity)? || origin.map(|original| was_withdrawn(dir, original)).transpose()?.unwrap_or(false) {
        return Err(withdrawn_carried());
    }
    Ok(())
}

fn check_unsubmitted(dir: &Path, identity: &Carried, origin: Option<&Carried>) -> Result<(), ToolError> {
    check_not_withdrawn(dir, identity, origin)?;
    check_slot_owner(dir, identity, origin)?;
    if was_accepted(dir, identity)? || origin.map(|original| was_accepted(dir, original)).transpose()?.unwrap_or(false) {
        return Err(accepted_carried());
    }
    if regular_note_file(&sending(dir, identity.id))? {
        return Err(ToolError::new(ErrorCode::FileChanged, "The note already has an unfinished submission."));
    }
    Ok(())
}

fn retire_acceptance(dir: &Path, note: &Carried) -> Result<(), ToolError> {
    if has_receipt(dir, note)? {
        let path = acceptance_path(dir, note)?;
        std::fs::remove_file(&path).map_err(|error| ToolError::io(path.display(), error))?;
    }
    if legacy_acceptance(dir, note.id)?.as_ref() == Some(note) {
        let path = accepted(dir, note.id);
        std::fs::remove_file(&path).map_err(|error| ToolError::io(path.display(), error))?;
    }
    Ok(())
}

fn accepted_carried() -> ToolError {
    ToolError::new(
        ErrorCode::FileChanged,
        "A note included in this request was already accepted by the builder. The request has been kept without sending it again.",
    )
    .with_remediation("Read the builder's conversation and keep any new instructions before retrying.")
}

/// Leave a note for the builder's next step: `text` is what the agent's hook hands over.
pub fn hand_over(dir: &Path, id: u64, text: &str, left: Option<&Left>) -> Result<(), craft_anything_evidence::ToolError> {
    with_submission_lock(dir, || {
        if let Some(left) = left {
            let identity = Carried { id, note: left.clone() };
            check_unsubmitted(dir, &identity, None)?;
            if regular_note_file(&read(dir, id))? {
                return Err(ToolError::new(ErrorCode::FileChanged, "The note was already read by the builder."));
            }
            if let Some(prepared) = recorded_file(dir, &prompt(dir, id), id)? {
                matching_prepared_copy(dir, id)?;
                if prepared.get("text").and_then(serde_json::Value::as_str) != Some(text) {
                    return Err(ToolError::new(ErrorCode::FileChanged, "The prepared note has different delivery text and was left unchanged."));
                }
                // The prompt already owns this delivery. Keep its answers and return
                // metadata instead of publishing a second, different pending copy.
                return Ok(());
            }
        } else {
            // Old hook-only records have no recoverable Left identity. They cannot replace
            // a typed request or any record that has already changed hands.
            for path in [pending(dir, id), prompt(dir, id), read(dir, id), sending(dir, id)] {
                if let Some(saved) = recorded_file(dir, &path, id)?
                    && (path != pending(dir, id)
                        || !saved.get("left").is_none_or(serde_json::Value::is_null)
                        || saved.get("text").and_then(serde_json::Value::as_str) != Some(text))
                {
                    return Err(ToolError::new(ErrorCode::FileChanged, "This note number already belongs to a different saved request."));
                }
            }
        }
        save_note(&pending(dir, id), id, text, left, &[], false, None)
    })
}

#[derive(Default)]
struct NoteOrigins<'a> {
    returned: Option<&'a Carried>,
    original: Option<&'a Carried>,
}

fn save_note(
    path: &Path,
    id: u64,
    text: &str,
    left: Option<&Left>,
    questions: &[craft_anything_engine::questions::AskedQuestion],
    delivered: bool,
    returned: Option<&Carried>,
) -> Result<(), craft_anything_evidence::ToolError> {
    save_note_with_original(path, id, text, left, questions, delivered, NoteOrigins { returned, original: returned })
}

fn save_note_with_original(
    path: &Path,
    id: u64,
    text: &str,
    left: Option<&Left>,
    questions: &[craft_anything_engine::questions::AskedQuestion],
    delivered: bool,
    origins: NoteOrigins<'_>,
) -> Result<(), ToolError> {
    let dir = path.parent().ok_or_else(|| craft_anything_evidence::ToolError::invalid("The waiting note has no folder."))?;
    std::fs::create_dir_all(dir).map_err(|e| craft_anything_evidence::ToolError::io(dir.display(), e))?;
    let bytes =
        serde_json::to_vec(&serde_json::json!({"version": NOTE_VERSION, "id": id, "text": text, "left": left, "questions": questions, "delivered": delivered,
            "returned": origins.returned, "original": origins.original}))
        .map_err(|e| craft_anything_evidence::ToolError::internal(e.to_string()))?;
    craft_anything_engine::project::write_atomic(path, &bytes)
}

#[cfg(test)]
pub(super) fn hand_over_note(dir: &Path, note: &super::Note, text: &str, delivered: bool) -> Result<(), ToolError> {
    hand_over_note_from(dir, note, text, delivered, None)
}

pub(super) fn hand_over_note_from(dir: &Path, note: &super::Note, text: &str, delivered: bool, origin: Option<&Carried>) -> Result<(), ToolError> {
    hand_over_note_from_after_prepare(dir, note, text, delivered, origin, || Ok(()))
}

fn hand_over_note_from_after_prepare(
    dir: &Path,
    note: &super::Note,
    text: &str,
    delivered: bool,
    origin: Option<&Carried>,
    prepared: impl FnOnce() -> Result<(), ToolError>,
) -> Result<(), ToolError> {
    with_submission_lock(dir, || {
        let identity = Carried::from(note);
        check_unsubmitted(dir, &identity, origin)?;
        if regular_note_file(&read(dir, note.id))? {
            return Err(ToolError::new(ErrorCode::FileChanged, "The note was already read by the builder."));
        }
        let was_prepared = regular_note_file(&prompt(dir, note.id))?;
        if was_prepared {
            // Refuse a genuinely different pair before changing either copy. Collapse an
            // identical pair first, so a crash can never expose old and rewritten payloads.
            retire_matching_pending(dir, note.id)?;
        }
        let path = if was_prepared { prompt(dir, note.id) } else { pending(dir, note.id) };
        save_note_with_original(
            &path,
            note.id,
            text,
            Some(&identity.note),
            &note.questions,
            delivered,
            NoteOrigins { original: origin, ..NoteOrigins::default() },
        )?;
        if was_prepared {
            // Keep this exact, fully rewritten record prepared until one atomic rename
            // publishes it for the hook. Legacy timestamps and provenance move together.
            prepared()?;
            let pending = pending(dir, note.id);
            std::fs::rename(&path, &pending).map_err(|error| ToolError::io(pending.display(), error))?;
        }
        Ok(())
    })
}

pub(super) struct Waiting {
    pub id: u64,
    pub note: Left,
    pub delivered: bool,
    pub returned: Option<Carried>,
    pub original: Option<Carried>,
}

/// The notes an earlier run left waiting (the app closed before the builder took them, #1620),
/// oldest first. A file without the person's words (from before they were kept) can't be sent
/// safely and is left out, as is one that isn't a note; read notes were handed over already. A
/// folder or file that can't be read is an error, not "no notes".
fn waiting(dir: &Path, carried: &[Carried]) -> std::io::Result<Vec<Waiting>> {
    let entries = match std::fs::read_dir(dir) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        if let Some(id) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.strip_suffix(".prompt.json").or_else(|| name.strip_suffix(".json")))
            .and_then(|n| n.parse::<u64>().ok())
        {
            files.push((id, entry.path()));
        }
    }
    files.sort_unstable();
    // A restart may see the atomic restaging write before its older prepared name was
    // removed. Both names are the same request; the ordinary pending record comes first.
    files.dedup_by_key(|(id, _)| *id);
    let mut notes = Vec::new();
    for (id, path) in files {
        // Even an old empty or unidentifiable payload occupies its numeric slot. Preserve
        // its bytes, but never allocate that slot to the next real request after a restart.
        let next = id.checked_add(1).ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidData, "The saved note identity is too large."))?;
        super::NEXT_NOTE_ID.fetch_max(next, std::sync::atomic::Ordering::Relaxed);
        let bytes = std::fs::read(path)?;
        let Ok(file) = serde_json::from_slice::<serde_json::Value>(&bytes) else { continue };
        check_version(&file).map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.message))?;
        if let Some(note) = file.get("left").and_then(|left| serde_json::from_value::<Left>(left.clone()).ok())
            && !note.text.trim().is_empty()
            && !carried.iter().any(|c| c.id == id && c.note == note)
        {
            let returned: Option<Carried> = serde_json::from_value(file.get("returned").cloned().unwrap_or(serde_json::Value::Null))
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))?;
            if let Some(origin) = &returned {
                let mut restored = note.clone();
                restored.added = origin.note.added;
                if origin.id != id || origin.note != restored || (origin.note.added.is_some() && origin.note.added != note.added) {
                    return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "The returned note names a different saved identity."));
                }
            }
            let original = original_identity(&file, &Carried { id, note: note.clone() })
                .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error.message))?;
            notes.push(Waiting { id, note, delivered: file.get("delivered").and_then(serde_json::Value::as_bool).unwrap_or(false), returned, original });
        }
    }
    Ok(notes)
}

fn left(dir: &Path, carried: &[Carried]) -> std::io::Result<Vec<Left>> {
    waiting(dir, carried).map(|notes| notes.into_iter().map(|note| note.note).collect())
}

pub(super) fn displayed(dir: &Path) -> Result<Vec<Carried>, craft_anything_evidence::ToolError> {
    waiting(dir, &[])
        .map(|notes| notes.into_iter().filter(|note| note.delivered).map(|note| Carried { id: note.id, note: note.note }).collect())
        .map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))
}

/// Keep the hook's original receipts through startup, including its exact attached answers.
/// A receipt is bookkeeping work, never a request to send to the builder again.
pub(super) fn pending_acknowledgements(dir: &Path) -> Result<Vec<ReadNote>, craft_anything_evidence::ToolError> {
    let entries = match std::fs::read_dir(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        result => result.map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))?,
    };
    let mut notes = Vec::new();
    for entry in entries {
        let entry = entry.map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))?;
        let name = entry.file_name();
        let Some(id) = name.to_str().and_then(|name| name.strip_suffix(".read.json")).and_then(|id| id.parse::<u64>().ok()) else { continue };
        let note = read_note_record(dir, id)?;
        // A hook-only legacy receipt has no acknowledgement payload, but its numeric
        // slot is still occupied and must not be allocated to the next new note.
        let next = id.checked_add(1).ok_or_else(|| ToolError::new(ErrorCode::OverLimit, "The saved note identity is too large."))?;
        super::NEXT_NOTE_ID.fetch_max(next, std::sync::atomic::Ordering::Relaxed);
        if let Some(note) = note {
            notes.push(note);
        }
    }
    notes.sort_by_key(|note| note.note.id);
    Ok(notes)
}

/// Finish a recorded acceptance before checking for uncertain local submissions. Workers
/// call this outside the submission lock; recovery uses the already-locked implementation.
pub(super) fn check_handoffs(dir: &Path) -> Result<(), craft_anything_evidence::ToolError> {
    with_submission_lock(dir, || check_handoffs_locked(dir))
}

fn check_handoffs_locked(dir: &Path) -> Result<(), ToolError> {
    let entries = match std::fs::read_dir(dir) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        result => result.map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))?,
    };
    let uncertain = || {
        ToolError::new(
            ErrorCode::FileChanged,
            "A previous note submission may already have reached the builder. Its saved request has been kept without sending it again.",
        )
        .with_remediation("Check the builder's conversation before retrying or removing the saved note submission.")
    };
    for entry in entries {
        let entry = entry.map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))?;
        let name = entry.file_name();
        let Some(number) = name.to_str().and_then(|name| name.strip_suffix(".sending.json")) else { continue };
        let id = number.parse::<u64>().map_err(|_| uncertain())?;
        let path = entry.path();
        let file = recorded_file(dir, &path, id)?.ok_or_else(uncertain)?;
        let note = serde_json::from_value(file.get("left").cloned().unwrap_or(serde_json::Value::Null))
            .map_err(|error| ToolError::invalid(format!("The submitting note cannot identify its request: {error}")))?;
        let identity = Carried { id, note };
        let origin = original_identity(&file, &identity)?;
        check_not_withdrawn(dir, &identity, origin.as_ref())?;
        check_slot_owner(dir, &identity, origin.as_ref())?;
        if !has_receipt(dir, &identity)? {
            return Err(uncertain());
        }
        // Acceptance writes the runtime proof first. A crash can leave the original
        // legacy identity unrecorded, so preserve it before retiring the last payload.
        if let Some(origin) = &origin {
            record_acceptance(dir, origin)?;
        }
        std::fs::remove_file(&path).map_err(|error| ToolError::io(path.display(), error))?;
    }
    Ok(())
}

pub(super) fn recover(dir: &Path, carried: &[Carried]) -> Result<(Vec<Waiting>, Vec<ReadNote>), craft_anything_evidence::ToolError> {
    with_submission_lock(dir, || recover_locked(dir, carried))
}

fn recover_locked(dir: &Path, carried: &[Carried]) -> Result<(Vec<Waiting>, Vec<ReadNote>), ToolError> {
    recover_locked_with(dir, carried, |_| {})
}

fn recover_locked_with(dir: &Path, carried: &[Carried], mut prepared: impl FnMut(u64)) -> Result<(Vec<Waiting>, Vec<ReadNote>), ToolError> {
    check_handoffs_locked(dir)?;
    let mut read = pending_acknowledgements(dir)?;
    let mut notes = waiting(dir, &[]).map_err(|error| craft_anything_evidence::ToolError::io(dir.display(), error))?;
    let mut withdrawn = Vec::new();
    // Validate every occupied slot before any recovery cleanup. A reused numeric id must
    // not let an older return retire another request's payload or ownership evidence.
    for note in &notes {
        let identity = Carried { id: note.id, note: note.note.clone() };
        let origin = note.original.as_ref().or(note.returned.as_ref());
        check_slot_owner(dir, &identity, origin)?;
        matching_prepared_copy(dir, note.id)?;
        let current_withdrawn = was_withdrawn(dir, &identity)?;
        let original_withdrawn = origin.map(|original| was_withdrawn(dir, original)).transpose()?.unwrap_or(false);
        if current_withdrawn || original_withdrawn {
            if regular_note_file(&self::read(dir, note.id))?
                || was_accepted(dir, &identity)?
                || origin.map(|original| was_accepted(dir, original)).transpose()?.unwrap_or(false)
            {
                return Err(ToolError::new(ErrorCode::FileChanged, "The withdrawn note also has delivery evidence; its saved records were left unchanged."));
            }
            withdrawn.push((identity, origin.cloned()));
        }
    }
    for carried in carried {
        check_not_withdrawn(dir, carried, None)?;
        if let Some(saved) = notes.iter().find(|note| note.id == carried.id) {
            if saved.note != carried.note && saved.original.as_ref() != Some(carried) && saved.returned.as_ref() != Some(carried) {
                return Err(ToolError::new(ErrorCode::FileChanged, "A carried note's saved identity changed before this run could start.")
                    .with_remediation("Keep both requests and check the waiting notes before continuing."));
            }
            check_not_withdrawn(dir, &Carried { id: saved.id, note: saved.note.clone() }, saved.original.as_ref().or(saved.returned.as_ref()))?;
        } else {
            check_slot_owner(dir, carried, None)?;
        }
    }
    let mut returned_read = Vec::new();
    for note in notes.iter().filter(|note| note.returned.is_some()) {
        let runtime_match = read.iter().any(|ack| ack.receipt.id == note.id && ack.receipt.note == note.note);
        let original_match = read.iter().any(|ack| Some(&ack.receipt) == note.returned.as_ref());
        if runtime_match || original_match {
            returned_read.push(note.id);
        }
    }
    let already_read = || {
        ToolError::new(
            ErrorCode::FileChanged,
            "A note included in this request was already read by the builder. The request has been kept without sending it again.",
        )
        .with_remediation("Read the builder's conversation and keep any new instructions before retrying.")
    };
    // A refused batch must not claim earlier pending notes or retire a confirmed return's
    // evidence. Validate every carried identity before any cleanup or ownership change.
    for carried in carried {
        let saved = notes.iter().find(|note| note.id == carried.id);
        let identity = saved.map(|note| Carried { id: note.id, note: note.note.clone() }).unwrap_or_else(|| carried.clone());
        let origin = saved.and_then(|note| note.original.as_ref().or(note.returned.as_ref()));
        if let Some(returned) = saved.and_then(|note| note.returned.as_ref()) {
            // This durable return authorizes the receipt cleanup below, but malformed
            // evidence must still stop the whole batch before another note is changed.
            was_accepted(dir, &identity)?;
            was_accepted(dir, returned)?;
        } else {
            check_unsubmitted(dir, &identity, origin)?;
            if was_accepted(dir, carried)? {
                return Err(accepted_carried());
            }
        }
        if regular_note_file(&self::read(dir, carried.id))? && !returned_read.contains(&carried.id) {
            return Err(already_read());
        }
    }
    // A crash can leave the payload after its withdrawal proof. Complete both identities'
    // proof and removal so unrelated waiting notes can recover and the hook can claim them.
    for (identity, origin) in &withdrawn {
        if !take_back_locked(dir, identity, origin.as_ref())? {
            return Err(ToolError::new(ErrorCode::FileChanged, "The withdrawn note acquired delivery evidence before its cleanup could finish."));
        }
    }
    notes.retain(|note| !withdrawn.iter().any(|(identity, _)| identity.id == note.id));
    // A confirmed lost/empty turn writes this explicit return before retiring acceptance.
    // Its durable payload authorizes recovery even if that cleanup was interrupted.
    for note in notes.iter().filter(|note| note.returned.is_some()) {
        retire_acceptance(dir, &Carried { id: note.id, note: note.note.clone() })?;
        if let Some(origin) = &note.returned {
            retire_acceptance(dir, origin)?;
        }
    }
    // A return may have published its prepared record just before interruption prevented
    // retiring the old hook receipt. It supersedes that receipt even when a new request
    // already carries the returned note.
    for id in returned_read {
        retire_read(dir, id)?;
        read.retain(|ack| ack.note.id != id);
    }
    let mut moved = Vec::new();
    for carried in carried {
        let saved = notes.iter().find(|note| note.id == carried.id);
        let identity = saved.map(|note| Carried { id: note.id, note: note.note.clone() }).unwrap_or_else(|| carried.clone());
        let origin = saved.and_then(|note| note.original.as_ref().or(note.returned.as_ref()));
        let claimed = (|| {
            if was_accepted(dir, carried)? {
                return Err(accepted_carried());
            }
            if regular_note_file(&pending(dir, carried.id))? && !regular_note_file(&prompt(dir, carried.id))? {
                moved.push((identity.clone(), origin.cloned(), read_note_payload(&pending(dir, carried.id))?));
            }
            if read.iter().any(|note| note.note.id == carried.id) || !take_for_prompt_locked(dir, &identity, origin)? {
                return Err(already_read());
            }
            Ok(())
        })();
        if let Err(error) = claimed {
            return Err(restore_pending_after_failed_recovery(dir, &moved, error));
        }
        prepared(carried.id);
        // Its text is already in the successor's initial prompt and display decision, but
        // the adapter has not accepted that prompt. Keep it as acceptance work until then.
        if let Some(note) = notes.iter_mut().find(|note| note.id == carried.id) {
            note.delivered = true;
        } else {
            // A retained run may have kept this note only in memory after a failed save.
            // Restage that payload too before the successor can start its worker.
            notes.push(Waiting { id: carried.id, note: carried.note.clone(), delivered: true, returned: None, original: None });
        }
    }
    // The next run restages each waiting note under its original id before starting its
    // worker. Keep the old payload until that write succeeds, including a failed startup.
    Ok((notes, read))
}

fn restore_pending_after_failed_recovery(dir: &Path, moved: &[(Carried, Option<Carried>, Vec<u8>)], error: ToolError) -> ToolError {
    let mut failures = Vec::new();
    for (identity, origin, bytes) in moved.iter().rev() {
        let restored = (|| {
            check_slot_owner(dir, identity, origin.as_ref())?;
            let pending = pending(dir, identity.id);
            let prompt = prompt(dir, identity.id);
            let has_pending = regular_note_file(&pending)?;
            let has_prompt = regular_note_file(&prompt)?;
            if (has_pending && read_note_payload(&pending)? != *bytes) || (has_prompt && read_note_payload(&prompt)? != *bytes) {
                return Err(ToolError::new(ErrorCode::FileChanged, "The saved note changed during recovery and was not overwritten."));
            }
            match (has_pending, has_prompt) {
                (true, false) => Ok(()),
                (true, true) => std::fs::remove_file(&prompt).map_err(|error| ToolError::io(prompt.display(), error)),
                (false, true) => std::fs::rename(&prompt, &pending).map_err(|error| ToolError::io(prompt.display(), error)),
                (false, false) => Err(ToolError::new(ErrorCode::FileChanged, "The saved note disappeared during recovery.")),
            }
        })();
        if let Err(failed) = restored {
            failures.push(format!("note {} ({}): {}", identity.id, prompt(dir, identity.id).display(), failed.for_people()));
        }
    }
    if failures.is_empty() {
        error
    } else {
        ToolError::new(
            error.code,
            format!(
                "{} Recovery could not restore hook eligibility for {}. Conflicting saved records were not overwritten.",
                error.message,
                failures.join("; ")
            ),
        )
        .with_remediation("Keep this request and reconcile those saved note files before retrying recovery.")
    }
}

fn clear_unclaimed(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_str().is_some_and(|name| {
            name == ACCEPTANCES || name == WITHDRAWALS || name.ends_with(".read.json") || name.ends_with(".sending.json") || name.ends_with(".accepted.json")
        }) {
            let _ = std::fs::remove_file(entry.path());
        }
    }
    let _ = std::fs::remove_dir(dir);
}

/// Start a run's notes: an empty folder, and the notes an earlier run left waiting. `wanted`
/// may be false only when the caller already owns every note; a following message should use
/// [`take_uncarried`] to identify the ones it carries. Ids restart with the process, so the old
/// files can't stay. When they can't be read, the folder is moved aside, not deleted.
pub fn take_left(dir: &Path, wanted: bool) -> Vec<Left> {
    take_left_with(dir, wanted, &[])
}

/// Recover waiting notes except those whose exact saved identity the new message carries.
pub fn take_uncarried(dir: &Path, carried: &[Carried]) -> Vec<Left> {
    take_left_with(dir, true, carried)
}

fn take_left_with(dir: &Path, wanted: bool, carried: &[Carried]) -> Vec<Left> {
    with_submission_lock(dir, || Ok(take_left_locked(dir, wanted, carried))).unwrap_or_else(|error| {
        log::warn!("{}", error.for_people());
        Vec::new()
    })
}

fn take_left_locked(dir: &Path, wanted: bool, carried: &[Carried]) -> Vec<Left> {
    if let Err(error) = check_handoffs_locked(dir) {
        log::warn!("{}", error.for_people());
        return Vec::new();
    }
    match left(dir, carried) {
        Ok(notes) => {
            clear_unclaimed(dir);
            if wanted { notes } else { Vec::new() }
        }
        Err(error) if error.kind() == std::io::ErrorKind::InvalidData => {
            log::warn!("The notes waiting in {} use an unsupported format and are left unchanged: {error}", dir.display());
            Vec::new()
        }
        Err(e) => {
            // Moving acceptance evidence out of the active folder would let a stale queued
            // request mistake its accepted note for a memory-only handoff.
            let has_receipts = [ACCEPTANCES, WITHDRAWALS]
                .iter()
                .any(|kind| std::fs::symlink_metadata(dir.join(kind)).map_or_else(|error| error.kind() != std::io::ErrorKind::NotFound, |_| true))
                || std::fs::read_dir(dir).map_or(true, |entries| {
                    entries.into_iter().any(|entry| entry.map_or(true, |entry| entry.file_name().to_str().is_some_and(|name| name.ends_with(".accepted.json"))))
                });
            if has_receipts {
                log::warn!("Couldn't read the notes waiting in {} ({e}); their delivery evidence is left in place.", dir.display());
                return Vec::new();
            }
            let aside = dir
                .with_file_name(format!("notes-unread-{}", std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().as_millis()));
            match std::fs::rename(dir, &aside) {
                Ok(()) => log::warn!("Couldn't read the notes waiting in {} ({e}); they're kept in {}", dir.display(), aside.display()),
                Err(moved) => log::warn!("Couldn't read the notes waiting in {} ({e}), or move them aside ({moved})", dir.display()),
            }
            Vec::new()
        }
    }
}

/// Take a note back before the builder read it: true when it was still waiting.
pub fn take_back(dir: &Path, id: u64) -> Result<bool, ToolError> {
    with_submission_lock(dir, || {
        if regular_note_file(&sending(dir, id))? {
            return Err(ToolError::new(ErrorCode::FileChanged, "This note may already have reached the builder and cannot be taken back."));
        }
        if regular_note_file(&read(dir, id))? {
            return Ok(false);
        }
        for path in [pending(dir, id), prompt(dir, id)] {
            if let Some(identity) = recorded_identity(dir, &path, id, false)? {
                let file = recorded_file(dir, &path, id)?.ok_or_else(|| ToolError::new(ErrorCode::FileChanged, "The waiting note changed."))?;
                let origin = original_identity(&file, &identity)?;
                return take_back_locked(dir, &identity, origin.as_ref());
            }
        }
        // Legacy hook-only records have no Left payload and cannot be restored as cached
        // Carried notes. Their withdrawal still shares the hook's claim lock.
        remove_waiting(dir, id)
    })
}

/// A memory-only request needs the same lasting withdrawal evidence as a prepared one:
/// another worker may already hold its complete payload even when this window has no file.
pub(super) fn take_back_note(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<bool, ToolError> {
    with_submission_lock(dir, || take_back_locked(dir, &Carried::from(note), origin))
}

fn take_back_locked(dir: &Path, identity: &Carried, origin: Option<&Carried>) -> Result<bool, ToolError> {
    check_origin(identity, origin)?;
    check_slot_owner(dir, identity, origin)?;
    // Validate both proof files before writing either of them. Existing valid withdrawals
    // are idempotent, so a failed payload removal can be completed on the next attempt.
    was_withdrawn(dir, identity)?;
    if let Some(origin) = origin {
        was_withdrawn(dir, origin)?;
    }
    if regular_note_file(&sending(dir, identity.id))? {
        return Err(ToolError::new(ErrorCode::FileChanged, "This note may already have reached the builder and cannot be taken back."));
    }
    if regular_note_file(&read(dir, identity.id))?
        || was_accepted(dir, identity)?
        || origin.map(|original| was_accepted(dir, original)).transpose()?.unwrap_or(false)
    {
        return Ok(false);
    }
    record_proof(dir, WITHDRAWALS, identity)?;
    if let Some(origin) = origin {
        record_proof(dir, WITHDRAWALS, origin)?;
    }
    remove_waiting(dir, identity.id)?;
    Ok(true)
}

fn remove_waiting(dir: &Path, id: u64) -> Result<bool, ToolError> {
    let mut removed = false;
    for path in [pending(dir, id), prompt(dir, id)] {
        match std::fs::remove_file(&path) {
            Ok(()) => removed = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(ToolError::io(path.display(), error)),
        }
    }
    Ok(removed)
}

#[cfg(test)]
pub(super) fn take_for_prompt(dir: &Path, id: u64) -> Result<bool, ToolError> {
    with_submission_lock(dir, || {
        for path in [pending(dir, id), prompt(dir, id), read(dir, id)] {
            if let Some(identity) = recorded_identity(dir, &path, id, false)? {
                let file = recorded_file(dir, &path, id)?.ok_or_else(|| ToolError::new(ErrorCode::FileChanged, "The waiting note changed."))?;
                let origin = original_identity(&file, &identity)?;
                return take_for_prompt_locked(dir, &identity, origin.as_ref());
            }
        }
        take_for_prompt_paths(dir, id)
    })
}

/// Claim a particular waiting request against the hook, retaining its durable contents
/// until acceptance. Only a request without a withdrawal or delivery proof is memory-only.
/// Return the captured hook receipt when that hook claimed the request first.
pub(super) fn take_for_prompt_note(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<Option<ReadNote>, ToolError> {
    with_submission_lock(dir, || {
        if take_for_prompt_locked(dir, &Carried::from(note), origin)? {
            return Ok(None);
        }
        read_note(dir, note, origin)?.map(Some).ok_or_else(|| ToolError::new(ErrorCode::FileChanged, "The hook receipt no longer identifies this note."))
    })
}

fn take_for_prompt_locked(dir: &Path, identity: &Carried, origin: Option<&Carried>) -> Result<bool, ToolError> {
    check_unsubmitted(dir, identity, origin)?;
    if regular_note_file(&read(dir, identity.id))? {
        return Ok(false);
    }
    take_for_prompt_paths(dir, identity.id)
}

fn take_for_prompt_paths(dir: &Path, id: u64) -> Result<bool, ToolError> {
    // Recovery can fail on a later carried member. Leave an existing pair intact until
    // actual submission, rather than overwriting a prepared record outside its rollback log.
    if matching_prepared_copy(dir, id)? {
        return Ok(true);
    }
    regular_note_file(&pending(dir, id))?;
    regular_note_file(&prompt(dir, id))?;
    match std::fs::rename(pending(dir, id), prompt(dir, id)) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            if regular_note_file(&prompt(dir, id))? {
                Ok(true)
            } else {
                was_read_checked(dir, id).map(|claimed| !claimed)
            }
        }
        Err(error) => Err(ToolError::io(dir.display(), error)),
    }
}

fn matching_prepared_copy(dir: &Path, id: u64) -> Result<bool, ToolError> {
    if !regular_note_file(&pending(dir, id))? || !regular_note_file(&prompt(dir, id))? {
        return Ok(false);
    }
    if read_note_payload(&pending(dir, id))? != read_note_payload(&prompt(dir, id))? {
        return Err(ToolError::new(ErrorCode::FileChanged, "The pending and prepared copies of this note differ and were left unchanged.")
            .with_remediation("Keep both saved copies and reconcile their delivered text and answers before continuing."));
    }
    Ok(true)
}

fn retire_matching_pending(dir: &Path, id: u64) -> Result<(), ToolError> {
    if matching_prepared_copy(dir, id)? {
        std::fs::remove_file(pending(dir, id)).map_err(|error| ToolError::io(dir.display(), error))?;
    }
    Ok(())
}

/// Publish uncertainty before invoking the adapter. Memory-only notes need a record too:
/// the adapter may accept them just before the process or filesystem fails.
pub(super) fn begin_prompt(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<(), craft_anything_evidence::ToolError> {
    begin_prompt_with(dir, note, origin, || {})
}

fn begin_prompt_with(dir: &Path, note: &super::Note, origin: Option<&Carried>, checked: impl FnOnce()) -> Result<(), ToolError> {
    with_submission_lock(dir, || {
        let identity = Carried::from(note);
        if !take_for_prompt_locked(dir, &identity, origin)? {
            return Err(ToolError::new(ErrorCode::FileChanged, "The note was already read by the builder."));
        }
        checked();
        retire_matching_pending(dir, note.id)?;
        if !regular_note_file(&prompt(dir, note.id))? {
            save_note_with_original(
                &prompt(dir, note.id),
                note.id,
                &note.text,
                Some(&identity.note),
                &note.questions,
                false,
                NoteOrigins { original: origin, ..NoteOrigins::default() },
            )?;
        }
        std::fs::rename(prompt(dir, note.id), sending(dir, note.id)).map_err(|error| ToolError::io(dir.display(), error))
    })
}

pub(super) fn refuse_prompt(dir: &Path, id: u64) -> Result<(), craft_anything_evidence::ToolError> {
    with_submission_lock(dir, || {
        let path = sending(dir, id);
        let identity = recorded_identity(dir, &path, id, true)?.ok_or_else(|| ToolError::invalid("The note has no submission record to return."))?;
        let file = recorded_file(dir, &path, id)?.ok_or_else(|| ToolError::new(ErrorCode::FileChanged, "The submitting note changed."))?;
        let origin = original_identity(&file, &identity)?;
        check_not_withdrawn(dir, &identity, origin.as_ref())?;
        check_slot_owner(dir, &identity, origin.as_ref())?;
        std::fs::rename(path, prompt(dir, id)).map_err(|error| ToolError::io(dir.display(), error))
    })
}

/// Record local acceptance while the same project reservation still covers the send. A
/// failed rename leaves the pre-submission uncertainty record, never a recoverable prompt.
pub(super) fn accept_prompt(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<(), craft_anything_evidence::ToolError> {
    with_submission_lock(dir, || accept_prompt_locked(dir, note, origin))
}

fn accept_prompt_locked(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<(), ToolError> {
    let id = note.id;
    let identity = Carried::from(note);
    check_not_withdrawn(dir, &identity, origin)?;
    check_slot_owner(dir, &identity, origin)?;
    if !regular_note_file(&sending(dir, id))? {
        return Err(ToolError::invalid("The note has no pre-submission record to acknowledge."));
    }
    // Retain any earlier incarnation of this numeric id before replacing its legacy marker.
    if let Some(previous) = legacy_acceptance(dir, id)? {
        record_acceptance(dir, &previous)?;
    }
    record_acceptance(dir, &identity)?;
    if let Some(origin) = origin {
        record_acceptance(dir, origin)?;
    }
    match std::fs::rename(sending(dir, id), accepted(dir, id)) {
        Ok(()) => {
            let _ = std::fs::remove_file(accepted(dir, id));
            Ok(())
        }
        Err(error) => Err(craft_anything_evidence::ToolError::io(dir.display(), error)),
    }
}

/// Keep a failed confirmed return's publication boundary in the retained run. A published
/// payload may already have been consumed by another worker before cleanup can be retried.
#[derive(Default)]
pub(super) struct ReturnProgress {
    published: bool,
}

/// Publish a confirmed return before retiring its old marker. Once published, only finish
/// the matching prepared record; never recreate a return another worker already consumed.
pub(super) fn return_note(dir: &Path, note: &super::Note, origin: Option<&Carried>, progress: &mut ReturnProgress) -> Result<(), ToolError> {
    return_note_with(dir, note, origin, progress, || {}, || {})
}

pub(super) fn return_note_with(
    dir: &Path,
    note: &super::Note,
    origin: Option<&Carried>,
    progress: &mut ReturnProgress,
    checked: impl FnOnce(),
    published: impl FnOnce(),
) -> Result<(), ToolError> {
    with_submission_lock(dir, || return_note_locked(dir, note, origin, progress, checked, published))
}

fn return_note_locked(
    dir: &Path,
    note: &super::Note,
    origin: Option<&Carried>,
    progress: &mut ReturnProgress,
    checked: impl FnOnce(),
    published: impl FnOnce(),
) -> Result<(), ToolError> {
    let identity = Carried::from(note);
    let original = origin.unwrap_or(&identity);
    if !original.matches_note(note) {
        return Err(ToolError::invalid("The returned note names a different saved identity."));
    }
    check_not_withdrawn(dir, &identity, Some(original))?;
    if progress.published {
        // Another worker can recover and consume a published return even when this caller's
        // cleanup failed. Its stale in-memory authority must never recreate that payload or
        // retire the newer acceptance. Only finish the matching prepared return still on disk.
        let changed = || {
            ToolError::new(ErrorCode::FileChanged, "The previously returned note is no longer waiting under its original saved identity.")
                .with_remediation("Keep this window open and check the other builder's conversation before sending these instructions again.")
        };
        let bytes = read_note_payload(&prompt(dir, note.id)).map_err(|error| if error.code == ErrorCode::NotFound { changed() } else { error })?;
        let value: serde_json::Value = serde_json::from_slice(&bytes).map_err(|_| changed())?;
        check_version(&value)?;
        let saved: Option<Left> = serde_json::from_value(value.get("left").cloned().unwrap_or_default()).map_err(|_| changed())?;
        let returned: Option<Carried> = serde_json::from_value(value.get("returned").cloned().unwrap_or_default()).map_err(|_| changed())?;
        if value.get("id").and_then(serde_json::Value::as_u64) != Some(note.id)
            || value.get("text").and_then(serde_json::Value::as_str) != Some(note.text.as_str())
            || value.get("delivered").and_then(serde_json::Value::as_bool) != Some(true)
            || saved.as_ref() != Some(&identity.note)
            || returned.as_ref() != Some(original)
        {
            return Err(changed());
        }
    }
    check_slot_owner(dir, &identity, Some(original))?;
    checked();
    if !progress.published {
        save_note(&prompt(dir, note.id), note.id, &note.text, Some(&identity.note), &note.questions, true, Some(original))?;
        progress.published = true;
    }
    published();
    retire_acceptance(dir, &identity)?;
    retire_acceptance(dir, original)?;
    for path in [read(dir, note.id), pending(dir, note.id), sending(dir, note.id)] {
        match std::fs::remove_file(&path) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(craft_anything_evidence::ToolError::io(path.display(), error)),
        }
    }
    Ok(())
}

/// Restoring already displayed instructions is not proof of a lost turn. In particular it
/// cannot retire an acceptance recorded by another queued request in the meantime.
pub(super) fn restage_note(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<(), ToolError> {
    with_submission_lock(dir, || {
        let identity = Carried::from(note);
        if !take_for_prompt_locked(dir, &identity, origin)? {
            return Err(ToolError::new(ErrorCode::FileChanged, "The displayed note was already read by the builder and cannot be restaged."));
        }
        let file = recorded_file(dir, &prompt(dir, note.id), note.id)?;
        let returned: Option<Carried> = serde_json::from_value(file.as_ref().and_then(|file| file.get("returned")).cloned().unwrap_or(serde_json::Value::Null))
            .map_err(|error| ToolError::invalid(format!("The returned note's identity cannot be read: {error}")))?;
        check_origin(&identity, returned.as_ref())?;
        // An original legacy identity is provenance, not authority to undo acceptance.
        // Preserve an existing confirmed return, but never invent one while restaging.
        retire_matching_pending(dir, note.id)?;
        save_note_with_original(
            &prompt(dir, note.id),
            note.id,
            &note.text,
            Some(&identity.note),
            &note.questions,
            true,
            NoteOrigins { returned: returned.as_ref(), original: origin },
        )
    })
}

/// The builder has read the note (it was claimed).
pub fn was_read(dir: &Path, id: u64) -> bool {
    read(dir, id).is_file()
}

pub(super) fn was_read_checked(dir: &Path, id: u64) -> Result<bool, craft_anything_evidence::ToolError> {
    let path = read(dir, id);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.is_file() => Ok(true),
        Ok(_) => Err(craft_anything_evidence::ToolError::invalid(format!("The note read marker isn't a regular file: {}", path.display()))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(craft_anything_evidence::ToolError::io(path.display(), error)),
    }
}

/// A read marker proves delivery only for the full request it records, not every note
/// occupying the same numeric slot. Keep its saved identity for acknowledgement's CAS.
pub(super) fn read_note(dir: &Path, note: &super::Note, origin: Option<&Carried>) -> Result<Option<ReadNote>, ToolError> {
    let identity = Carried::from(note);
    check_origin(&identity, origin)?;
    let Some(mut observed) = read_note_record(dir, note.id)? else { return Ok(None) };
    if observed.receipt != identity && origin != Some(&observed.receipt) {
        return Ok(None);
    }
    // A second writer can attach newer answers while keeping the same request identity.
    // Acknowledge the answers actually delivered, retaining only this window's runtime time.
    observed.note.added = note.added;
    Ok(Some(observed))
}

fn read_note_record(dir: &Path, id: u64) -> Result<Option<ReadNote>, ToolError> {
    let Some(file) = recorded_file(dir, &read(dir, id), id)? else { return Ok(None) };
    let Some(left) = file.get("left").filter(|left| !left.is_null()) else { return Ok(None) };
    let left: Left = serde_json::from_value(left.clone()).map_err(|error| ToolError::invalid(error.to_string()))?;
    let questions = recorded_questions(&file)?;
    let receipt = Carried { id, note: left.clone() };
    Ok(Some(ReadNote {
        note: super::Note { id, text: left.text, shown: left.shown, pictures: left.pictures, questions, added: left.added.unwrap_or(std::time::UNIX_EPOCH) },
        receipt,
        fingerprint: receipt_fingerprint(&file),
    }))
}

fn recorded_questions(file: &serde_json::Value) -> Result<Vec<craft_anything_engine::questions::AskedQuestion>, ToolError> {
    let questions = file.get("questions").cloned().unwrap_or_else(|| serde_json::json!([]));
    serde_json::from_value(questions).map_err(|error| ToolError::invalid(error.to_string()))
}

fn receipt_fingerprint(file: &serde_json::Value) -> String {
    craft_anything_evidence::sha256_hex(craft_anything_evidence::canonical_json(file).as_bytes())
}

/// Done with a note: its files go.
pub fn forget(dir: &Path, id: u64) {
    let _ = with_submission_lock(dir, || {
        let _ = std::fs::remove_file(pending(dir, id));
        let _ = std::fs::remove_file(read(dir, id));
        let _ = std::fs::remove_file(prompt(dir, id));
        Ok(())
    });
}

#[cfg(test)]
pub(super) fn finish_acknowledgement(dir: &Path, expected: &Carried) -> Result<(), ToolError> {
    finish_acknowledgement_with(dir, expected, || {})
}

#[cfg(test)]
fn finish_acknowledgement_with(dir: &Path, expected: &Carried, recorded: impl FnOnce()) -> Result<(), ToolError> {
    let Some(observed) = read_note_record(dir, expected.id)? else { return Ok(()) };
    if observed.receipt != *expected {
        return Ok(());
    }
    acknowledge_read_note(dir, &observed, || {
        recorded();
        Ok(())
    })
    .map(|_| ())
}

/// Apply delivery effects only while the complete enumerated receipt still owns the slot.
/// Answers and rendered hook text are part of that identity, even for the same saved note.
pub(super) fn acknowledge_read_note(dir: &Path, expected: &ReadNote, recorded: impl FnOnce() -> Result<(), ToolError>) -> Result<bool, ToolError> {
    with_submission_lock(dir, || {
        let identity = &expected.receipt;
        let id = identity.id;
        let Some(file) = recorded_file(dir, &read(dir, id), id)? else { return Ok(false) };
        if receipt_fingerprint(&file) != expected.fingerprint {
            return Ok(false);
        }
        if let Some(prepared) = recorded_file(dir, &prompt(dir, id), id)? {
            let returned: Option<Carried> = serde_json::from_value(prepared.get("returned").cloned().unwrap_or(serde_json::Value::Null))
                .map_err(|error| ToolError::invalid(format!("The returned note's identity cannot be read: {error}")))?;
            if let Some(returned) = returned {
                let note = serde_json::from_value(prepared.get("left").cloned().unwrap_or(serde_json::Value::Null))
                    .map_err(|error| ToolError::invalid(format!("The returned note cannot identify its request: {error}")))?;
                let restored = Carried { id, note };
                check_origin(&restored, Some(&returned))?;
                if identity == &restored || identity == &returned {
                    return Ok(false);
                }
            }
        }
        let origin = original_identity(&file, identity)?;
        check_not_withdrawn(dir, identity, origin.as_ref())?;
        check_slot_owner(dir, identity, origin.as_ref())?;
        recorded()?;
        record_acceptance(dir, identity)?;
        if let Some(origin) = &origin {
            record_acceptance(dir, origin)?;
        }
        retire_read(dir, id)?;
        Ok(true)
    })
}

fn retire_read(dir: &Path, id: u64) -> Result<(), ToolError> {
    match std::fs::remove_file(read(dir, id)) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(craft_anything_evidence::ToolError::io(dir.display(), error)),
    }
}

/// Start a run with no notes left over from an earlier one (ids restart with the process).
pub fn clear(dir: &Path) {
    let _ = with_submission_lock(dir, || {
        clear_unclaimed(dir);
        Ok(())
    });
}

/// For the agent's hook: claim every waiting note, oldest first, and return their texts. A note
/// another claimer (or "take back") got first is skipped.
pub fn claim(dir: &Path) -> Vec<String> {
    match claim_checked(dir) {
        Ok(claimed) => {
            if let Some(error) = &claimed.error {
                log::warn!("The builder received only some of the waiting notes: {}", error.for_people());
            }
            claimed.texts
        }
        Err(error) => {
            log::warn!("The builder left the waiting notes unclaimed: {}", error.for_people());
            Vec::new()
        }
    }
}

/// Successfully claimed notes, with any later failure that left other notes undelivered.
/// A partial claim must still reach the builder: those texts already have read receipts.
#[derive(Debug, Default)]
pub struct ClaimedNotes {
    pub texts: Vec<String>,
    pub error: Option<ToolError>,
}

impl ClaimedNotes {
    /// Keep partial delivery and its failure in the hook's normal context. An error exit
    /// would discard that context even though these notes were already marked read.
    pub fn hook_output(&self) -> Option<String> {
        hook_output_with_error(&self.texts, self.error.as_ref())
    }
}

/// The command hook must distinguish a failed claim from an empty inbox. In particular,
/// preflight failures leave every note waiting. A later rename failure returns any texts
/// already claimed, together with the failure, so their delivery is not silently lost.
pub fn claim_checked(dir: &Path) -> Result<ClaimedNotes, ToolError> {
    claim_checked_with(dir, |_| {})
}

fn claim_checked_with(dir: &Path, mut claimed: impl FnMut(u64)) -> Result<ClaimedNotes, ToolError> {
    with_submission_lock(dir, || {
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(ClaimedNotes::default()),
            Err(error) => return Err(ToolError::io(dir.display(), error)),
        };
        let mut ids = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| ToolError::io(dir.display(), error))?;
            if let Some(id) = entry.file_name().to_str().and_then(|name| name.strip_suffix(".json")).and_then(|name| name.parse::<u64>().ok()) {
                ids.push(id);
            }
        }
        ids.sort_unstable();
        ids.dedup();
        let mut waiting = Vec::new();
        for id in ids {
            if let Some(text) = prepare_claim_locked(dir, id).map_err(|mut error| {
                error.message = format!("Waiting note {id}: {}", error.message);
                error
            })? {
                waiting.push((id, text));
            }
        }
        let remaining: Vec<_> = waiting.iter().map(|(id, _)| *id).collect();
        let mut result = ClaimedNotes::default();
        for (index, (id, text)) in waiting.into_iter().enumerate() {
            if let Err(error) = std::fs::rename(pending(dir, id), read(dir, id)) {
                let ids = remaining[index..].iter().map(u64::to_string).collect::<Vec<_>>().join(", ");
                let error = ToolError::io(format!("Waiting note {id} ({})", pending(dir, id).display()), error)
                    .with_remediation(format!("Notes {ids} were not delivered. Resolve this error and retry the hook to deliver the remaining notes."));
                if result.texts.is_empty() {
                    return Err(error);
                }
                result.error = Some(error);
                return Ok(result);
            }
            result.texts.push(text);
            claimed(id);
        }
        Ok(result)
    })
}

fn prepare_claim_locked(dir: &Path, id: u64) -> Result<Option<String>, ToolError> {
    let Some(file) = recorded_file(dir, &pending(dir, id), id)? else { return Ok(None) };
    let text = file.get("text").and_then(serde_json::Value::as_str).ok_or_else(|| ToolError::invalid("The waiting note has no delivery text."))?;
    recorded_questions(&file)?;
    if let Some(identity) = recorded_identity(dir, &pending(dir, id), id, false)? {
        let origin = original_identity(&file, &identity)?;
        check_unsubmitted(dir, &identity, origin.as_ref())?;
    } else if regular_note_file(&prompt(dir, id))? || regular_note_file(&sending(dir, id))? {
        return Err(ToolError::new(ErrorCode::FileChanged, "This note number already belongs to another submission."));
    }
    // A writer may have published pending before retiring its matching prepared copy.
    // Leave both to the prompt path, which consolidates them before submission. Claiming
    // only pending would strand an accepted prompt after the hook was acknowledged.
    if regular_note_file(&read(dir, id))? || regular_note_file(&prompt(dir, id))? {
        return Ok(None);
    }
    Ok(Some(text.to_owned()))
}

/// The notes as context for the builder's next step, or nothing: what a coding agent's hook
/// prints, and what the API-backend loop adds after a step's tool results.
pub fn context(texts: &[String]) -> Option<String> {
    if texts.is_empty() {
        return None;
    }
    let list = texts.iter().map(|t| format!("- {t}")).collect::<Vec<_>>().join("\n");
    // Stated as facts: the agent reads it as context, not as an order from the tool.
    Some(format!(
        "The person added this while you were working:\n{list}\nIt applies to the work from here on, and your reply can say how you took it into account."
    ))
}

/// What the hook prints for the agent: the notes as context for its next step, or nothing.
pub fn hook_output(texts: &[String]) -> Option<String> {
    hook_output_with_error(texts, None)
}

fn hook_output_with_error(texts: &[String], error: Option<&ToolError>) -> Option<String> {
    let mut context = context(texts)?;
    if let Some(error) = error {
        context.push_str("\n\nSome waiting notes were not delivered: ");
        context.push_str(&error.for_people());
    }
    Some(serde_json::json!({"hookSpecificOutput": {"hookEventName": "PostToolUse", "additionalContext": context}}).to_string())
}

#[cfg(test)]
#[path = "note_claim_tests.rs"]
mod claim_tests;

#[cfg(test)]
#[path = "notes_ownership_tests.rs"]
mod ownership_tests;

#[cfg(test)]
#[path = "notes_recovery_batch_tests.rs"]
mod recovery_batch_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn future_note_formats_stay_untouched_by_recovery_and_hooks() {
        for name in ["7.json", "7.prompt.json", "7.read.json"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join(name);
            let future = br#"{"version":2,"id":7,"text":"Keep the future request","left":{"text":"Keep the future request","shown":"Future"}}"#;
            std::fs::write(&path, future).unwrap();
            assert!(recover(&dir, &[]).is_err());
            assert!(claim(&dir).is_empty());
            assert_eq!(std::fs::read(&path).unwrap(), future);
        }
    }

    #[test]
    fn a_returned_note_supersedes_its_old_hook_receipt_even_when_carried() {
        for carried in [false, true] {
            for missing_time in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let dir = notes_dir(temp.path());
                let note = super::super::Note {
                    id: 7,
                    text: "Return the lost instructions".into(),
                    shown: "The original request".into(),
                    pictures: Vec::new(),
                    questions: Vec::new(),
                    added: std::time::UNIX_EPOCH + std::time::Duration::from_secs(7),
                };
                let identity = Carried::from(&note);
                let mut original = identity.clone();
                if missing_time {
                    original.note.added = None;
                }
                hand_over(&dir, note.id, &note.text, Some(&original.note)).unwrap();
                assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text));
                // Simulate interruption after return_note publishes the recoverable payload
                // but before it retires the original hook receipt, whose time may be unknown.
                save_note(&prompt(&dir, note.id), note.id, &note.text, Some(&identity.note), &[], true, Some(&original)).unwrap();
                let carried_notes = if carried { std::slice::from_ref(&original) } else { &[] };
                let (waiting, read) = recover(&dir, carried_notes).unwrap();
                assert!(read.is_empty(), "a lost conversation's old hook receipt is no longer an acknowledgement to resume");
                assert!(!was_read(&dir, note.id));
                assert_eq!(waiting.len(), 1, "carrying the note in a prompt does not prove the adapter accepted it");
                assert_eq!(waiting[0].note, identity.note);
                assert!(waiting[0].delivered, "the earlier feed row is already recorded in either recovery path");
                assert!(prompt(&dir, note.id).is_file(), "retain the payload until submission is accepted");
            }
        }
    }

    #[test]
    fn a_hook_claimed_carried_note_is_not_recreated_as_memory_only() {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = Left { text: "Already delivered by the hook".into(), shown: "Keep this request".into(), pictures: Vec::new(), added: None };
        hand_over(&dir, 7, &note.text, Some(&note)).unwrap();
        assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text));
        let receipt = std::fs::read(read(&dir, 7)).unwrap();
        let error = recover(&dir, &[Carried { id: 7, note }]).err().expect("a stale carried snapshot cannot replay the hook's request");
        assert_eq!(error.code, craft_anything_evidence::ErrorCode::FileChanged);
        assert!(error.message.contains("already read"));
        assert_eq!(std::fs::read(read(&dir, 7)).unwrap(), receipt);
        assert!(!pending(&dir, 7).exists() && !prompt(&dir, 7).exists());
    }

    #[test]
    fn a_note_changes_hands_once_and_can_be_taken_back_until_then() {
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        assert!(claim(&dir).is_empty(), "no folder, nothing to claim");
        hand_over(&dir, 2, "make the header blue", None).unwrap();
        hand_over(&dir, 10, "add a contact form", None).unwrap();
        hand_over(&dir, 3, "never mind the footer", None).unwrap();
        assert!(take_back(&dir, 3).unwrap(), "still waiting: it can be taken back");
        assert_eq!(claim(&dir), ["make the header blue", "add a contact form"], "oldest first, by number");
        assert!(was_read(&dir, 2) && was_read(&dir, 10) && !was_read(&dir, 3));
        assert!(!take_back(&dir, 2).unwrap(), "read notes can't be taken back");
        assert!(claim(&dir).is_empty(), "each note is handed over once");
        forget(&dir, 2);
        assert!(!was_read(&dir, 2));
        clear(&dir);
        assert!(was_read(&dir, 10), "clearing waiting notes retains unfinished acknowledgement evidence");
        forget(&dir, 10);
        clear(&dir);
        assert!(!dir.exists());
    }

    #[test]
    fn notes_nobody_took_are_left_for_the_next_run() {
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        assert!(left(&dir, &[]).unwrap().is_empty(), "no folder, nothing left");
        let note = |text: &str| Left { text: text.into(), shown: format!("{text} (shown)"), pictures: vec![PathBuf::from("pictures/a.png")], added: None };
        hand_over(&dir, 10, "add a form, with what was asked in Just ask", Some(&note("add a form"))).unwrap();
        hand_over(&dir, 2, "make it blue", Some(&note("make it blue"))).unwrap();
        hand_over(&dir, 3, "taken by the hook", Some(&note("taken by the hook"))).unwrap();
        hand_over(&dir, 4, "from an older version", None).unwrap();
        hand_over(&dir, 5, " ", Some(&note(" "))).unwrap();
        std::fs::write(dir.join("6.json"), b"{not json").unwrap();
        std::fs::rename(dir.join("3.json"), dir.join("3.read.json")).unwrap();
        assert_eq!(left(&dir, &[]).unwrap(), [note("make it blue"), note("add a form")], "oldest first, the person's words without the answers");
        assert!(claim_checked(&dir).is_err(), "the hook must report the malformed waiting note before claiming any others");
        assert!(pending(&dir, 2).is_file() && !read(&dir, 2).exists());
        std::fs::remove_file(dir.join("6.json")).unwrap();
        assert_eq!(claim(&dir)[0], "make it blue", "the hook still reads the hand-over text");
    }

    #[test]
    fn a_run_takes_the_left_notes_and_starts_with_an_empty_folder() {
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        // When it was added goes with it, so a run after a restart doesn't take it for a request
        // made after a stop of Ghidra (#1903 review).
        let added = std::time::UNIX_EPOCH + std::time::Duration::from_nanos(1_794_000_000_123_456_789);
        let note = Left { text: "make it blue".into(), shown: "make it blue".into(), pictures: Vec::new(), added: Some(added) };
        assert!(take_left(&dir, true).is_empty(), "no folder, nothing left");
        hand_over(&dir, 1, "make it blue", Some(&note)).unwrap();
        assert!(take_left(&dir, false).is_empty() && !dir.exists(), "a run with its own message clears them");
        hand_over(&dir, 1, "make it blue", Some(&note)).unwrap();
        assert_eq!(take_left(&dir, true), std::slice::from_ref(&note));
        assert!(!dir.exists(), "their old ids can't clash with this run's");

        // One that can't be read: nothing is deleted, the folder is kept aside.
        hand_over(&dir, 1, "make it blue", Some(&note)).unwrap();
        std::fs::create_dir_all(dir.join("2.json")).unwrap();
        assert!(left(&dir, &[]).is_err());
        assert!(take_left(&dir, true).is_empty() && !dir.exists());
        let lock = dir.with_extension("submission.lock");
        assert!(lock.is_file(), "moving unread notes keeps the permanent coordination file in place");
        let aside: Vec<_> = std::fs::read_dir(d.path()).unwrap().flatten().map(|e| e.path()).filter(|path| path != &lock).collect();
        assert_eq!(aside.len(), 1, "{aside:?}");
        assert!(aside[0].file_name().unwrap().to_string_lossy().starts_with("notes-unread-") && aside[0].join("1.json").is_file());
    }

    #[test]
    fn only_the_exact_waiting_note_carried_by_a_request_is_omitted() {
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        let added = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1);
        let note = Left { text: "make it blue".into(), shown: "Blue".into(), pictures: vec![PathBuf::from("blue.png")], added: Some(added) };
        let carried = Carried::from(&super::super::Note {
            id: 7,
            text: note.text.clone(),
            shown: note.shown.clone(),
            pictures: note.pictures.clone(),
            questions: Vec::new(),
            added,
        });
        hand_over(&dir, 7, &note.text, Some(&note)).unwrap();
        hand_over(&dir, 8, &note.text, Some(&note)).unwrap();
        assert_eq!(take_uncarried(&dir, std::slice::from_ref(&carried)), std::slice::from_ref(&note), "another note with the same words is still waiting");
        let changed = Left { pictures: vec![PathBuf::from("another-blue.png")], ..note };
        hand_over(&dir, 7, &changed.text, Some(&changed)).unwrap();
        assert_eq!(take_uncarried(&dir, &[carried]), [changed], "reusing an id must not discard different content");
    }

    #[test]
    fn a_prepared_prompt_is_recoverable_until_accepted_or_taken_back() {
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        let note = Left {
            text: "make it blue".into(),
            shown: "Blue".into(),
            pictures: vec![PathBuf::from("pictures/blue.png")],
            added: Some(std::time::UNIX_EPOCH + std::time::Duration::from_secs(7)),
        };
        for accepted in [false, true] {
            hand_over(&dir, 7, "make it blue, including its answers", Some(&note)).unwrap();
            assert!(take_for_prompt(&dir, 7).unwrap());
            assert!(!pending(&dir, 7).exists());
            assert!(prompt(&dir, 7).is_file());
            assert!(claim(&dir).is_empty(), "a prepared prompt cannot also be read by the hook");
            assert!(take_for_prompt(&dir, 7).unwrap(), "a refused prompt can be prepared again");
            if accepted {
                let runtime = super::super::Note {
                    id: 7,
                    text: note.text.clone(),
                    shown: note.shown.clone(),
                    pictures: note.pictures.clone(),
                    questions: Vec::new(),
                    added: note.added.unwrap(),
                };
                begin_prompt(&dir, &runtime, None).unwrap();
                accept_prompt(&dir, &runtime, None).unwrap();
                assert!(take_left(&dir, true).is_empty(), "accepted prompts never replay after a restart");
            } else {
                assert_eq!(take_left(&dir, true), std::slice::from_ref(&note), "a restart retains the exact unaccepted request");
            }
        }
        // Each terminal outcome below owns a fresh request: an accepted or withdrawn
        // identity is intentionally no longer reusable as another unaccepted fixture.
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        hand_over(&dir, 7, &note.text, Some(&note)).unwrap();
        assert!(take_for_prompt(&dir, 7).unwrap());
        assert!(take_back(&dir, 7).unwrap());
        assert!(take_left(&dir, true).is_empty(), "taking back a refused prompt removes its durable copy too");
        let d = tempfile::tempdir().unwrap();
        let dir = notes_dir(d.path());
        hand_over(&dir, 7, &note.text, Some(&note)).unwrap();
        assert!(take_for_prompt(&dir, 7).unwrap());
        forget(&dir, 7);
        assert!(take_left(&dir, true).is_empty());
        assert!(take_for_prompt(&dir, 8).unwrap(), "an initially memory-only note remains usable");
        let memory =
            super::super::Note { id: 8, text: note.text, shown: note.shown, pictures: note.pictures, questions: Vec::new(), added: note.added.unwrap() };
        assert!(accept_prompt(&dir, &memory, None).is_err(), "a missing pre-submission record cannot prove that the acceptance receipt was saved");
        begin_prompt(&dir, &memory, None).unwrap();
        assert!(sending(&dir, 8).is_file(), "memory-only notes also have an uncertainty record before submission");
        accept_prompt(&dir, &memory, None).unwrap();
        assert!(take_left(&dir, true).is_empty(), "the accepted memory-only note does not become a recovered request");
        assert!(was_accepted(&dir, &Carried::from(&memory)).unwrap(), "clearing waiting records retains the durable acceptance evidence");
    }

    #[test]
    fn an_obstructed_acceptance_keeps_uncertainty_until_a_confirmed_refusal() {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = super::super::Note {
            id: 7,
            text: "Keep the complete request".into(),
            shown: "Complete request".into(),
            pictures: vec![PathBuf::from("pictures/request.png")],
            questions: Vec::new(),
            added: std::time::SystemTime::now(),
        };
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert!(take_for_prompt(&dir, note.id).unwrap());
        begin_prompt(&dir, &note, None).unwrap();
        let submitted = std::fs::read(sending(&dir, note.id)).unwrap();
        let stored = temp.path().join("blocked-notes");
        std::fs::rename(&dir, &stored).unwrap();
        std::fs::write(&dir, b"temporarily obstructed folder").unwrap();
        assert!(accept_prompt(&dir, &note, None).is_err());
        assert!(std::fs::remove_file(sending(&dir, note.id)).is_err(), "both receipt rename and fallback removal are unavailable");
        assert!(recover(&dir, &[]).is_err());
        std::fs::remove_file(&dir).unwrap();
        std::fs::rename(&stored, &dir).unwrap();
        assert!(recover(&dir, &[]).is_err(), "restoring storage cannot turn an uncertain acceptance into a new request");
        assert_eq!(std::fs::read(sending(&dir, note.id)).unwrap(), submitted, "reconciliation retains the original payload");
        assert!(take_back(&dir, note.id).is_err(), "an uncertain send cannot be reported as withdrawn");
        refuse_prompt(&dir, note.id).unwrap();
        let (waiting, read) = recover(&dir, &[]).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].note, Carried::from(&note).note, "a confirmed refusal still recovers automatically");
    }

    fn accepted_note_fixture() -> super::super::Note {
        super::super::Note {
            id: 7,
            text: "Keep the original instructions".into(),
            shown: "Original request".into(),
            pictures: vec![PathBuf::from("pictures/original.png")],
            questions: Vec::new(),
            added: std::time::UNIX_EPOCH + std::time::Duration::from_secs(7),
        }
    }

    #[test]
    fn an_ignored_blank_payload_still_reserves_its_numeric_slot_after_restart() {
        use std::sync::atomic::Ordering;
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let mut note = accepted_note_fixture();
        note.id = super::super::NEXT_NOTE_ID.load(Ordering::Relaxed).checked_add(1_000_000).unwrap();
        note.text = " \t\n".into();
        note.shown.clone_from(&note.text);
        hand_over(&dir, note.id, &note.text, Some(&Carried::from(&note).note)).unwrap();
        assert!(take_for_prompt(&dir, note.id).unwrap());
        let before = std::fs::read(prompt(&dir, note.id)).unwrap();
        let (waiting, read) = recover(&dir, &[]).unwrap();
        assert!(waiting.is_empty() && read.is_empty(), "empty instructions are not invented as a prompt or an acknowledgement");
        assert!(super::super::NEXT_NOTE_ID.load(Ordering::Relaxed) > note.id);
        assert_eq!(std::fs::read(prompt(&dir, note.id)).unwrap(), before, "unneeded historical bytes remain available for inspection");
    }

    #[test]
    fn an_interrupted_legacy_restage_keeps_one_recoverable_prepared_payload() {
        for paired in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let mut original = Carried::from(&note);
            original.note.added = None;
            hand_over(&dir, note.id, &note.text, Some(&original.note)).unwrap();
            assert!(take_for_prompt(&dir, note.id).unwrap());
            if paired {
                std::fs::copy(prompt(&dir, note.id), pending(&dir, note.id)).unwrap();
            }
            let error = hand_over_note_from_after_prepare(&dir, &note, &note.text, false, Some(&original), || {
                Err(ToolError::internal("interrupted after the atomic prepared rewrite"))
            })
            .unwrap_err();
            assert!(error.message.contains("interrupted"));
            assert!(!pending(&dir, note.id).exists(), "the old pending copy cannot coexist with rewritten timestamp or provenance");
            let (waiting, read) = recover(&dir, &[]).unwrap();
            assert!(read.is_empty());
            assert_eq!(waiting.len(), 1);
            assert_eq!(waiting[0].note, Carried::from(&note).note);
            assert_eq!(waiting[0].original.as_ref(), Some(&original));
            hand_over_note_from(&dir, &note, &note.text, false, Some(&original)).unwrap();
            assert!(!prompt(&dir, note.id).exists());
            assert_eq!(claim(&dir), std::slice::from_ref(&note.text), "recovery publishes the same request to the hook exactly once");
            assert!(claim(&dir).is_empty());
        }
    }

    #[test]
    fn a_handover_preserves_the_prepared_delivery_when_its_text_changes() {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = accepted_note_fixture();
        let identity = Carried::from(&note);
        let text = format!("The original answer context.\n{}", note.text);
        hand_over(&dir, note.id, &text, Some(&identity.note)).unwrap();
        assert!(take_for_prompt_note(&dir, &note, None).unwrap().is_none());
        let before = std::fs::read(prompt(&dir, note.id)).unwrap();

        let error = hand_over(&dir, note.id, &note.text, Some(&identity.note)).expect_err("different delivery text cannot be published beside a prepared note");
        assert_eq!(error.code, ErrorCode::FileChanged);
        assert_eq!(std::fs::read(prompt(&dir, note.id)).unwrap(), before);
        assert!(!pending(&dir, note.id).exists(), "a rejected handover must not leave a conflicting pending record");
        hand_over(&dir, note.id, &text, Some(&identity.note)).unwrap();
        assert_eq!(std::fs::read(prompt(&dir, note.id)).unwrap(), before, "an identical retry keeps the prepared payload and metadata");
        assert!(!pending(&dir, note.id).exists());
        let (waiting, read) = recover(&dir, &[]).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].note, identity.note, "the prepared request remains recoverable after both handover attempts");
    }

    #[test]
    fn legacy_read_markers_reserve_their_ids_without_inventing_acknowledgements() {
        use std::sync::atomic::Ordering;

        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        // Leave room beyond the live allocator so other parallel tests cannot consume
        // this fixture's saved slot before recovery observes it. Never reset the allocator.
        let legacy_id = super::super::NEXT_NOTE_ID.load(Ordering::Relaxed).checked_add(1_000_000).unwrap();
        hand_over(&dir, legacy_id, "Legacy hook-only instructions", None).unwrap();
        assert_eq!(claim(&dir).len(), 1);
        let before = std::fs::read(read(&dir, legacy_id)).unwrap();
        let (waiting, acknowledgements) = recover(&dir, &[]).unwrap();
        assert!(waiting.is_empty() && acknowledgements.is_empty(), "an unidentifiable receipt is never invented as a new request or acknowledgement");

        let mut note = accepted_note_fixture();
        note.id = super::super::NEXT_NOTE_ID.fetch_add(1, Ordering::Relaxed);
        assert!(note.id > legacy_id, "a legacy read marker still reserves its numeric slot after restart");
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text), "the next new request remains deliverable");
        assert_eq!(std::fs::read(read(&dir, legacy_id)).unwrap(), before, "reserving the id does not alter the legacy receipt");
        assert!(!dir.join(ACCEPTANCES).exists(), "no acceptance identity can be invented for the legacy marker");
    }

    #[test]
    fn an_accepted_sending_record_recovers_without_replaying_its_note() {
        for through_recovery in [false, true] {
            for legacy_origin in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let dir = notes_dir(temp.path());
                let note = accepted_note_fixture();
                let identity = Carried::from(&note);
                let mut original = identity.clone();
                original.note.added = None;
                let origin = legacy_origin.then_some(&original);
                begin_prompt(&dir, &note, origin).unwrap();
                // The adapter accepted, but the process stopped after the first durable
                // proof and before the original proof or sending-record rename.
                record_acceptance(&dir, &identity).unwrap();
                let mut other = note.clone();
                other.id += 1;
                other.text = "Keep the unrelated waiting request".into();
                hand_over_note(&dir, &other, &other.text, false).unwrap();
                let before = std::fs::read(pending(&dir, other.id)).unwrap();

                if through_recovery {
                    recover(&dir, &[]).expect("a proven acceptance must not block startup recovery");
                } else {
                    check_handoffs(&dir).expect("the worker's unlocked preflight also finishes a proven acceptance");
                }
                assert!(!sending(&dir, note.id).exists(), "only the already accepted sending payload is retired");
                assert!(was_accepted(&dir, &identity).unwrap());
                if let Some(origin) = origin {
                    assert!(was_accepted(&dir, origin).unwrap(), "finish the original identity's proof before discarding its last payload");
                }
                assert!(begin_prompt(&dir, &note, origin).is_err(), "finishing recovery cannot submit the accepted note again");
                let (waiting, read) = recover(&dir, &[]).unwrap();
                assert!(read.is_empty());
                assert_eq!(waiting.len(), 1);
                assert_eq!(waiting[0].id, other.id);
                assert_eq!(std::fs::read(pending(&dir, other.id)).unwrap(), before);
            }
        }
    }

    #[test]
    fn acceptance_recovery_keeps_the_sending_payload_until_the_original_proof_is_readable() {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = accepted_note_fixture();
        let identity = Carried::from(&note);
        let mut origin = identity.clone();
        origin.note.added = None;
        begin_prompt(&dir, &note, Some(&origin)).unwrap();
        record_acceptance(&dir, &identity).unwrap();
        let proof = acceptance_path(&dir, &origin).unwrap();
        let invalid = b"{incomplete original proof";
        std::fs::write(&proof, invalid).unwrap();
        let before = std::fs::read(sending(&dir, note.id)).unwrap();

        assert!(recover(&dir, &[]).is_err(), "an unreadable original proof cannot authorize disposal of its last payload");
        assert_eq!(std::fs::read(sending(&dir, note.id)).unwrap(), before);
        assert_eq!(std::fs::read(&proof).unwrap(), invalid);
        std::fs::remove_file(&proof).unwrap();
        let (waiting, read) = recover(&dir, &[]).expect("recovery can complete a missing original proof after its obstruction is resolved");
        assert!(waiting.is_empty() && read.is_empty());
        assert!(!sending(&dir, note.id).exists());
        assert!(was_accepted(&dir, &identity).unwrap() && was_accepted(&dir, &origin).unwrap());
    }

    #[test]
    fn starting_a_prepared_note_claims_its_matching_pending_copy() {
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        let note = accepted_note_fixture();
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert!(take_for_prompt_note(&dir, &note, None).unwrap().is_none());
        // A second reader restages the same request between local preparation and send.
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert!(pending(&dir, note.id).is_file());
        assert!(!prompt(&dir, note.id).exists());
        begin_prompt(&dir, &note, None).unwrap();
        assert!(!pending(&dir, note.id).exists(), "submission must consume its matching durable pending copy");
        assert!(sending(&dir, note.id).is_file());
        assert!(claim(&dir).is_empty());
        accept_prompt(&dir, &note, None).unwrap();
        assert!(was_accepted(&dir, &Carried::from(&note)).unwrap());
        let (waiting, read) = recover(&dir, &[]).unwrap();
        assert!(waiting.is_empty(), "acceptance leaves no stale pending request to restore");
        assert!(read.is_empty());
    }

    #[test]
    fn a_confirmed_return_preserves_another_notes_reused_slot() {
        for suffix in ["json", "prompt.json", "read.json", "sending.json"] {
            for changed_text in [false, true] {
                for missing_time in [false, true] {
                    let temp = tempfile::tempdir().unwrap();
                    let dir = notes_dir(temp.path());
                    let note = accepted_note_fixture();
                    let mut origin = Carried::from(&note);
                    if missing_time {
                        origin.note.added = None;
                    }
                    begin_prompt(&dir, &note, Some(&origin)).unwrap();
                    accept_prompt(&dir, &note, Some(&origin)).unwrap();
                    assert!(recover(&dir, &[]).unwrap().0.is_empty(), "acceptance receipts do not reserve a numeric id for a new process");

                    let mut newer = note.clone();
                    if changed_text {
                        newer.text = "The other process's different request".into();
                    } else {
                        newer.added += Duration::from_secs(1);
                    }
                    hand_over_note(&dir, &newer, &newer.text, false).unwrap();
                    match suffix {
                        "prompt.json" => assert!(take_for_prompt(&dir, note.id).unwrap()),
                        "read.json" => assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&newer.text)),
                        "sending.json" => {
                            assert!(take_for_prompt(&dir, note.id).unwrap());
                            begin_prompt(&dir, &newer, None).unwrap();
                        }
                        _ => assert_eq!(suffix, "json"),
                    }
                    let paths = [
                        pending(&dir, note.id),
                        prompt(&dir, note.id),
                        read(&dir, note.id),
                        sending(&dir, note.id),
                        acceptance_path(&dir, &Carried::from(&note)).unwrap(),
                        acceptance_path(&dir, &origin).unwrap(),
                    ];
                    let before: Vec<_> = paths.iter().map(std::fs::read).map(Result::ok).collect();
                    let mut progress = ReturnProgress::default();
                    let error = return_note(&dir, &note, Some(&origin), &mut progress).unwrap_err();
                    assert_eq!(error.code, ErrorCode::FileChanged);
                    assert!(!progress.published, "a conflicting slot must be refused before any return is published");
                    let after: Vec<_> = paths.iter().map(std::fs::read).map(Result::ok).collect();
                    assert_eq!(after, before, "a return must preserve every other request record and both old acceptance receipts ({suffix})");
                    assert!(was_accepted(&dir, &origin).unwrap(), "the failed return still retains its acceptance evidence");
                }
            }
        }
    }

    #[test]
    fn withdrawal_cannot_succeed_during_another_workers_prompt_claim() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};
        use std::sync::mpsc;

        let temp = tempfile::tempdir().unwrap();
        let ws = Workspace::create(temp.path(), "Claim against withdrawal", "Build it", TargetRef::None).unwrap();
        let dir = notes_dir(&ws.inbox_dir());
        let note = accepted_note_fixture();
        hand_over_note(&dir, &note, &note.text, false).unwrap();
        assert!(take_for_prompt(&dir, note.id).unwrap());
        let owner = ws.identity().unwrap().clone();
        let (checked, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let (withdrawn, claimed) = std::thread::scope(|scope| {
            let first_owner = owner.clone();
            let (first_dir, first_note) = (&dir, &note);
            let first = scope.spawn(move || {
                let _project = first_owner.reserve().unwrap();
                begin_prompt_with(first_dir, first_note, None, || {
                    checked.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(10)).unwrap();
                })
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let second = scope.spawn(|| {
                let _project = owner.reserve().unwrap();
                take_back_note(&dir, &note, None)
            });
            let withdrawn = second.join().unwrap();
            release.send(()).unwrap();
            (withdrawn, first.join().unwrap())
        });
        assert!(matches!(withdrawn, Err(error) if error.code == ErrorCode::TimedOut), "a competing claim cannot be reported as a successful withdrawal");
        claimed.unwrap();
        assert!(sending(&dir, note.id).is_file(), "the winning worker retains its pre-submission record");
        assert!(take_back_note(&dir, &note, None).is_err(), "the completed claim is still not withdrawable");
        accept_prompt(&dir, &note, None).unwrap();
        assert!(!take_back_note(&dir, &note, None).unwrap(), "cleaned-up acceptance cannot become a memory-only withdrawal");
    }

    #[test]
    fn a_hook_receipt_still_prevents_withdrawal_after_its_read_marker_is_retired() {
        for missing_time in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let mut origin = Carried::from(&note);
            if missing_time {
                origin.note.added = None;
            }
            hand_over(&dir, note.id, &note.text, Some(&origin.note)).unwrap();
            assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text));
            finish_acknowledgement(&dir, &origin).unwrap();
            assert!(!was_read_checked(&dir, note.id).unwrap());
            assert!(!pending(&dir, note.id).exists() && !prompt(&dir, note.id).exists());
            let receipt = acceptance_path(&dir, &origin).unwrap();
            let before = std::fs::read(&receipt).unwrap();
            assert!(!take_back_note(&dir, &note, Some(&origin)).unwrap(), "a lasting full-identity receipt is still a delivered note");
            assert_eq!(std::fs::read(&receipt).unwrap(), before);

            let mut memory_only = note.clone();
            memory_only.text = "A different unsaved note under the same numeric id".into();
            assert!(take_back_note(&dir, &memory_only, None).unwrap(), "an unrelated receipt does not prevent withdrawing a genuine memory-only note");
            assert_eq!(std::fs::read(&receipt).unwrap(), before);
        }
    }

    #[test]
    fn a_note_writer_cannot_enter_a_checked_return_slot() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};
        use std::sync::mpsc;

        for legacy_writer in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let ws = Workspace::create(temp.path(), "Write against return", "Build it", TargetRef::None).unwrap();
            let dir = notes_dir(&ws.inbox_dir());
            let note = accepted_note_fixture();
            begin_prompt(&dir, &note, None).unwrap();
            accept_prompt(&dir, &note, None).unwrap();
            let mut newer = note.clone();
            newer.text = "Keep the other window's request".into();
            let owner = ws.identity().unwrap().clone();
            let (checked, ready) = mpsc::channel();
            let (release, resume) = mpsc::channel();
            let (written, returned) = std::thread::scope(|scope| {
                let first_owner = owner.clone();
                let (first_dir, first_note) = (&dir, &note);
                let first = scope.spawn(move || {
                    let _project = first_owner.reserve().unwrap();
                    return_note_with(
                        first_dir,
                        first_note,
                        None,
                        &mut ReturnProgress::default(),
                        || {
                            checked.send(()).unwrap();
                            resume.recv_timeout(Duration::from_secs(10)).unwrap();
                        },
                        || {},
                    )
                });
                ready.recv_timeout(Duration::from_secs(5)).unwrap();
                let second = scope.spawn(|| {
                    let _project = owner.reserve().unwrap();
                    if legacy_writer {
                        hand_over(&dir, newer.id, &newer.text, Some(&Carried::from(&newer).note))
                    } else {
                        hand_over_note(&dir, &newer, &newer.text, false)
                    }
                });
                let written = second.join().unwrap();
                release.send(()).unwrap();
                (written, first.join().unwrap())
            });
            assert!(
                matches!(written, Err(error) if error.code == ErrorCode::TimedOut),
                "a writer cannot publish between a return's ownership check and cleanup"
            );
            returned.unwrap();
            let returned = std::fs::read(prompt(&dir, note.id)).unwrap();
            assert_eq!(hand_over_note(&dir, &newer, &newer.text, false).unwrap_err().code, ErrorCode::FileChanged);
            assert_eq!(std::fs::read(prompt(&dir, note.id)).unwrap(), returned, "a later ordinary write cannot clear the other owner's prepared return");
            assert!(!pending(&dir, note.id).exists());
        }
    }

    #[test]
    fn overlapping_shared_reservations_cannot_claim_one_carried_note_twice() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, mpsc};

        let temp = tempfile::tempdir().unwrap();
        let ws = Workspace::create(temp.path(), "Concurrent carried note", "Build it", TargetRef::None).unwrap();
        let dir = notes_dir(&ws.inbox_dir());
        let note = accepted_note_fixture();
        let mut origin = Carried::from(&note);
        origin.note.added = None;
        hand_over(&dir, note.id, &origin.note.text, Some(&origin.note)).unwrap();
        let (waiting, _) = recover(&dir, std::slice::from_ref(&origin)).unwrap();
        assert_eq!(waiting.len(), 1);
        assert_eq!(recover(&dir, std::slice::from_ref(&origin)).unwrap().0.len(), 1);
        // Both readers recovered the same payload. Each worker below holds a shared project
        // reservation. Pause the first after its receipt check, before its durable claim.
        let (checked, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        let accepted = Arc::new(AtomicUsize::new(0));
        let owner = ws.identity().unwrap().clone();
        std::thread::scope(|scope| {
            let first_owner = owner.clone();
            let (first_dir, first_note, first_origin, first_accepted) = (&dir, &note, &origin, &accepted);
            let first = scope.spawn(move || {
                let _project = first_owner.reserve().unwrap();
                begin_prompt_with(first_dir, first_note, Some(first_origin), || {
                    checked.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(10)).unwrap();
                })?;
                first_accepted.fetch_add(1, Ordering::SeqCst);
                accept_prompt(first_dir, first_note, Some(first_origin))
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let second = scope.spawn(|| {
                let _project = owner.reserve().unwrap();
                begin_prompt(&dir, &note, Some(&origin))?;
                accepted.fetch_add(1, Ordering::SeqCst);
                accept_prompt(&dir, &note, Some(&origin))
            });
            let second_result = second.join().unwrap();
            release.send(()).unwrap();
            first.join().unwrap().unwrap();
            assert!(second_result.is_err(), "a concurrent reader cannot pass the first worker's receipt check and claim");
        });
        assert_eq!(accepted.load(Ordering::SeqCst), 1, "only the owner of the durable claim may submit this identity");
        assert!(was_accepted(&dir, &origin).unwrap());
        assert!(was_accepted(&dir, &Carried::from(&note)).unwrap());
        assert!(!sending(&dir, note.id).exists());
        assert!(begin_prompt(&dir, &note, Some(&origin)).is_err(), "a later reader is rejected by the lasting receipt as well");
    }

    #[test]
    fn a_delayed_hook_acknowledgement_cannot_accept_a_confirmed_return_again() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};
        use std::sync::mpsc;

        let temp = tempfile::tempdir().unwrap();
        let ws = Workspace::create(temp.path(), "Concurrent hook acknowledgement", "Build it", TargetRef::None).unwrap();
        let dir = notes_dir(&ws.inbox_dir());
        let note = accepted_note_fixture();
        let mut origin = Carried::from(&note);
        origin.note.added = None;
        hand_over(&dir, note.id, &note.text, Some(&origin.note)).unwrap();
        assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text));
        let owner = ws.identity().unwrap().clone();
        let (recorded, ready) = mpsc::channel();
        let (release, resume) = mpsc::channel();
        std::thread::scope(|scope| {
            let first_owner = owner.clone();
            let (first_dir, first_origin) = (&dir, &origin);
            let acknowledgement = scope.spawn(move || {
                let _project = first_owner.reserve().unwrap();
                finish_acknowledgement_with(first_dir, first_origin, || {
                    recorded.send(()).unwrap();
                    resume.recv_timeout(Duration::from_secs(10)).unwrap();
                })
            });
            ready.recv_timeout(Duration::from_secs(5)).unwrap();
            let returned = scope.spawn(|| {
                let _project = owner.reserve().unwrap();
                let mut progress = ReturnProgress::default();
                let result = return_note(&dir, &note, Some(&origin), &mut progress);
                (result, progress)
            });
            let (result, mut progress) = returned.join().unwrap();
            release.send(()).unwrap();
            acknowledgement.join().unwrap().unwrap();
            if let Err(error) = result {
                assert_eq!(error.code, ErrorCode::TimedOut, "only the acknowledgement's short lock should delay the return");
                let _project = owner.reserve().unwrap();
                return_note(&dir, &note, Some(&origin), &mut progress).unwrap();
            }
        });
        assert!(prompt(&dir, note.id).is_file());
        assert!(!was_read(&dir, note.id));
        assert!(!was_accepted(&dir, &origin).unwrap(), "an older hook acknowledgement cannot recreate acceptance after the confirmed return");
        assert!(!was_accepted(&dir, &Carried::from(&note)).unwrap());
        restage_note(&dir, &note, Some(&origin)).unwrap();
        let (waiting, read) = recover(&dir, &[]).unwrap();
        assert!(read.is_empty());
        assert_eq!(waiting.len(), 1);
        assert_eq!(waiting[0].returned.as_ref(), Some(&origin));
    }

    #[test]
    fn acceptance_keeps_the_exact_identity_after_cleanup_and_id_reuse() {
        for missing_time in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let mut origin = Carried::from(&note);
            if missing_time {
                origin.note.added = None;
            }
            hand_over(&dir, note.id, &note.text, Some(&origin.note)).unwrap();
            take_for_prompt(&dir, note.id).unwrap();
            begin_prompt(&dir, &note, Some(&origin)).unwrap();
            accept_prompt(&dir, &note, Some(&origin)).unwrap();
            assert!(!sending(&dir, note.id).exists() && !accepted(&dir, note.id).exists());
            let receipt = acceptance_path(&dir, &origin).unwrap();
            let bytes = std::fs::read(&receipt).unwrap();
            assert!(take_uncarried(&dir, std::slice::from_ref(&origin)).is_empty());
            clear(&dir);
            assert_eq!(std::fs::read(&receipt).unwrap(), bytes, "routine cleanup cannot erase acceptance evidence");
            let error = recover(&dir, std::slice::from_ref(&origin)).err().expect("a saved copy is not a new memory-only note");
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(error.message.contains("already accepted"));
            assert!(begin_prompt(&dir, &note, Some(&origin)).is_err(), "a second reader that already restored the old snapshot is rejected too");
            assert!(!prompt(&dir, note.id).exists());

            for changed_text in [false, true] {
                let mut newer = note.clone();
                if changed_text {
                    newer.text = "Different instructions under a reused id".into();
                } else {
                    newer.added += std::time::Duration::from_secs(1);
                }
                let identity = Carried::from(&newer);
                let (waiting, read) = recover(&dir, std::slice::from_ref(&identity)).unwrap();
                assert!(read.is_empty());
                assert_eq!(waiting.len(), 1);
                assert_eq!(waiting[0].note, identity.note, "id reuse compares the payload and original time");
                begin_prompt(&dir, &newer, None).unwrap();
                accept_prompt(&dir, &newer, None).unwrap();
                assert!(recover(&dir, std::slice::from_ref(&identity)).is_err());
                assert!(recover(&dir, std::slice::from_ref(&origin)).is_err(), "a later acceptance cannot erase the earlier identity");
            }
            // An unreadable unrelated waiting entry must not move the receipt directory aside.
            std::fs::create_dir(dir.join("8.json")).unwrap();
            assert!(take_left(&dir, true).is_empty());
            assert_eq!(std::fs::read(&receipt).unwrap(), bytes);
        }
    }

    #[test]
    fn confirmed_return_is_durable_before_its_acceptance_is_retired() {
        for interrupted in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let mut origin = Carried::from(&note);
            origin.note.added = None; // The queued request predates saved note times.
            begin_prompt(&dir, &note, Some(&origin)).unwrap();
            accept_prompt(&dir, &note, Some(&origin)).unwrap();
            assert!(restage_note(&dir, &note, None).is_err(), "a display marker is not a confirmed return");
            if interrupted {
                save_note(&prompt(&dir, note.id), note.id, &note.text, Some(&Carried::from(&note).note), &[], true, Some(&origin)).unwrap();
                assert!(was_accepted(&dir, &origin).unwrap(), "the simulated interruption precedes proof retirement");
            } else {
                return_note(&dir, &note, Some(&origin), &mut ReturnProgress::default()).unwrap();
            }
            let (waiting, read) = recover(&dir, &[]).unwrap();
            assert!(read.is_empty());
            assert_eq!(waiting.len(), 1);
            assert_eq!(waiting[0].note, Carried::from(&note).note);
            assert!(waiting[0].delivered);
            assert!(!was_accepted(&dir, &origin).unwrap());
            assert!(!was_accepted(&dir, &Carried::from(&note)).unwrap());
            assert_eq!(recover(&dir, std::slice::from_ref(&origin)).unwrap().0.len(), 1, "a confirmed return retains the legacy carried identity too");
            assert!(claim(&dir).is_empty(), "the prepared return cannot be claimed by the old hook");
            begin_prompt(&dir, &note, Some(&origin)).unwrap();
            accept_prompt(&dir, &note, Some(&origin)).unwrap();
            assert!(recover(&dir, &[origin]).is_err(), "the legitimate resend installs its acceptance again");
        }
    }

    #[test]
    fn legacy_acceptance_and_invalid_receipts_are_never_memory_only() {
        for versioned in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let identity = Carried::from(&note);
            save_note(&accepted(&dir, note.id), note.id, &note.text, Some(&identity.note), &[], false, None).unwrap();
            if !versioned {
                let path = accepted(&dir, note.id);
                let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
                value.as_object_mut().unwrap().remove("version");
                std::fs::write(&path, serde_json::to_vec(&value).unwrap()).unwrap();
            }
            let original = std::fs::read(accepted(&dir, note.id)).unwrap();
            assert!(recover(&dir, std::slice::from_ref(&identity)).is_err());
            clear(&dir);
            assert_eq!(std::fs::read(accepted(&dir, note.id)).unwrap(), original);
            let mut reused = note.clone();
            reused.text = "A different request".into();
            begin_prompt(&dir, &reused, None).unwrap();
            accept_prompt(&dir, &reused, None).unwrap();
            assert!(was_accepted(&dir, &identity).unwrap(), "replacing a legacy marker first preserves its old identity");
        }
        for state in ["corrupt", "future", "mismatch", "directory", "parent_file"] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let identity = Carried::from(&accepted_note_fixture());
            std::fs::create_dir_all(&dir).unwrap();
            record_acceptance(&dir, &identity).unwrap();
            let path = acceptance_path(&dir, &identity).unwrap();
            match state {
                "corrupt" => std::fs::write(&path, b"{broken").unwrap(),
                "future" => std::fs::write(
                    &path,
                    serde_json::to_vec(&serde_json::json!({"version": 2, "identity": acceptance_fingerprint(&identity).unwrap()})).unwrap(),
                )
                .unwrap(),
                "mismatch" => std::fs::write(&path, br#"{"version":1,"identity":"different"}"#).unwrap(),
                "directory" => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::create_dir(&path).unwrap();
                }
                _ => {
                    std::fs::remove_file(&path).unwrap();
                    std::fs::remove_dir(dir.join(ACCEPTANCES)).unwrap();
                    std::fs::write(dir.join(ACCEPTANCES), b"obstructed receipt folder").unwrap();
                }
            }
            let before = std::fs::read(&path).ok();
            assert!(recover(&dir, std::slice::from_ref(&identity)).is_err(), "{state}");
            assert!(begin_prompt(&dir, &accepted_note_fixture(), None).is_err(), "{state}");
            assert!(!pending(&dir, identity.id).exists() && !prompt(&dir, identity.id).exists(), "{state}");
            assert_eq!(std::fs::read(&path).ok(), before, "{state}: invalid evidence remains unchanged");
        }
    }

    #[test]
    fn finished_hook_acknowledgements_retain_the_original_identity() {
        for missing_time in [false, true] {
            let temp = tempfile::tempdir().unwrap();
            let dir = notes_dir(temp.path());
            let note = accepted_note_fixture();
            let mut identity = Carried::from(&note);
            if missing_time {
                identity.note.added = None;
            }
            hand_over(&dir, note.id, &note.text, Some(&identity.note)).unwrap();
            assert_eq!(claim(&dir).as_slice(), std::slice::from_ref(&note.text));
            finish_acknowledgement(&dir, &identity).unwrap();
            assert!(!was_read(&dir, note.id));
            assert!(was_accepted(&dir, &identity).unwrap());
            let error = recover(&dir, std::slice::from_ref(&identity)).err().expect("a finished hook receipt cannot become a memory-only note");
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(error.message.contains("already accepted"));
        }
        let temp = tempfile::tempdir().unwrap();
        let dir = notes_dir(temp.path());
        hand_over(&dir, 7, "Older note without its original words", None).unwrap();
        assert_eq!(claim(&dir).len(), 1);
        let receipt = std::fs::read(read(&dir, 7)).unwrap();
        finish_acknowledgement(&dir, &Carried { id: 7, note: Left::default() }).unwrap();
        assert_eq!(std::fs::read(read(&dir, 7)).unwrap(), receipt, "an unidentifiable old receipt is retained instead of inventing an identity");
        assert!(!dir.join(ACCEPTANCES).exists());
    }

    #[cfg(unix)]
    #[test]
    fn linked_acceptance_receipts_and_directories_fail_closed() {
        use std::os::unix::fs::symlink;
        for parent in [false, true] {
            for dangling in [false, true] {
                let temp = tempfile::tempdir().unwrap();
                let dir = notes_dir(temp.path());
                let note = accepted_note_fixture();
                let identity = Carried::from(&note);
                std::fs::create_dir_all(&dir).unwrap();
                record_acceptance(&dir, &identity).unwrap();
                let source = if parent { dir.join(ACCEPTANCES) } else { acceptance_path(&dir, &identity).unwrap() };
                let target = temp.path().join("receipt-target");
                std::fs::rename(&source, &target).unwrap();
                if dangling {
                    if parent {
                        std::fs::remove_dir_all(&target).unwrap();
                    } else {
                        std::fs::remove_file(&target).unwrap();
                    }
                }
                symlink(&target, &source).unwrap();
                assert!(recover(&dir, std::slice::from_ref(&identity)).is_err());
                assert!(begin_prompt(&dir, &note, None).is_err());
                assert_eq!(std::fs::read_link(&source).unwrap(), target);
                assert!(!prompt(&dir, note.id).exists());
            }
        }
    }

    #[test]
    fn the_hook_hands_the_notes_to_the_model_as_context() {
        assert!(hook_output(&[]).is_none(), "nothing printed when nothing waits");
        let out: serde_json::Value = serde_json::from_str(&hook_output(&["make it blue".into()]).unwrap()).unwrap();
        assert_eq!(out["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let context = out["hookSpecificOutput"]["additionalContext"].as_str().unwrap();
        assert!(context.contains("- make it blue") && context.contains("applies to the work from here on"), "{context}");
    }
}
