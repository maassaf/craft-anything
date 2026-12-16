//! The inbox: how an agent working on a project asks the person something — a question with
//! choices, or approval for an action — and waits for the answer the app writes back.
//!
//! It is a folder, so it works across processes (the app, our MCP server started by a coding
//! agent, the in-process agent loop): `<id>.request.json` is written by the asker and
//! `<id>.answer.json` by the app. Both are written atomically, owner-only, because a request can
//! carry the person's own words and an answer can carry a typed reply or an approval; the asker
//! removes both once it has read the answer. Ids are generated here and validated on every path
//! join.

use crate::project::write_atomic;
use craft_anything_evidence::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

mod delivery;

/// Make sure the project's reserved `inbox` folder exists as a real directory. Creates only that
/// folder (never the project root) and never follows a link; returns its path.
pub fn ensure_dir(root: &Path) -> Result<PathBuf, ToolError> {
    let inbox = root.join("inbox");
    let mut directory = std::fs::DirBuilder::new();
    directory.recursive(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        directory.mode(0o700);
    }
    // `inbox` was already reserved in older projects. Create only this record directory: a
    // missing project root must remain missing, and a linked inbox must not be followed.
    match directory.create(&inbox) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(ToolError::io(inbox.display(), error)),
    }
    let metadata = std::fs::symlink_metadata(&inbox).map_err(|error| ToolError::io(inbox.display(), error))?;
    if !metadata.is_dir() || metadata.file_type().is_symlink() {
        return Err(ToolError::invalid("This project's inbox isn't a regular directory.")
            .with_remediation("Move it out of the way and try again; Craft Anything won't write through a link."));
    }
    Ok(inbox)
}

/// The session's inbox folder (kept in `Session::ext`). Set by `mcp --inbox <dir>` or by the
/// workflow that runs the in-process agent.
#[derive(Debug, Clone)]
pub struct InboxDir {
    pub inbox: Inbox,
}

impl InboxDir {
    /// A freshly requested standalone/CLI inbox. Project workflows preserve their existing
    /// workspace identity with `for_project`, rather than rebinding a path later.
    pub fn new(dir: PathBuf) -> Self {
        Self { inbox: Inbox::new(dir) }
    }

    pub fn for_project(ws: &crate::workspace::Workspace) -> Self {
        Self { inbox: Inbox::for_project(ws, ws.inbox_dir()) }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RequestKind {
    /// A question; the answer is a choice and/or free text.
    Question,
    /// Permission for an action; the answer is allow/deny.
    Approval,
}

/// Something waiting for the person.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Request {
    pub id: String,
    pub kind: RequestKind,
    /// The question, or a one-line description of the action ("Run `npm install`").
    pub title: String,
    /// Optional context in plain words.
    #[serde(default)]
    pub detail: String,
    /// Suggested answers, shown as buttons.
    #[serde(default)]
    pub choices: Vec<String>,
    /// Whether a typed answer is accepted too.
    #[serde(default)]
    pub allow_text: bool,
    /// For approvals: the action's kind, so "always allow" can be remembered per kind.
    #[serde(default)]
    pub action: Option<String>,
    pub created_ms: u64,
}

/// The person's answer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Answer {
    #[serde(default)]
    pub choice: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    /// Approvals: true to allow.
    #[serde(default)]
    pub allow: Option<bool>,
    /// Approvals: allow this kind of action for the rest of the project.
    #[serde(default)]
    pub always: bool,
}

impl Answer {
    /// The answer as one line of text for an agent.
    pub fn as_text(&self) -> String {
        match (&self.choice, self.text.as_deref().map(str::trim).filter(|t| !t.is_empty())) {
            (Some(c), Some(t)) => format!("{c} — {t}"),
            (Some(c), None) => c.clone(),
            (None, Some(t)) => t.to_string(),
            (None, None) => String::new(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Inbox {
    dir: PathBuf,
    owner: Option<InboxProject>,
}

#[derive(Debug, Clone)]
struct InboxProject {
    root: PathBuf,
    identity: Result<crate::workspace::ProjectIdentity, ToolError>,
}

impl InboxProject {
    fn new(root: &Path, identity: Result<crate::workspace::ProjectIdentity, ToolError>) -> Self {
        let root = identity
            .as_ref()
            .map_or_else(|_| crate::workspace::real_path(root).unwrap_or_else(|| crate::workspace::normalized(root)), |identity| identity.root().to_path_buf());
        Self { root, identity }
    }

    fn identity(&self) -> Result<&crate::workspace::ProjectIdentity, ToolError> {
        self.identity.as_ref().map_err(Clone::clone)
    }
}

pub(crate) enum SubmissionStatus {
    Delivered,
    Waiting,
    Withdrawn,
}

static COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn now_ms() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_millis() as u64).unwrap_or(0)
}

/// A number that never repeats within this process, for names that must stay unique even when
/// two are made in the same millisecond (or a name was just freed by deletion).
pub fn next_counter() -> u64 {
    COUNTER.fetch_add(1, Ordering::SeqCst)
}

/// Ids are `[0-9a-z-]` only, so they are always safe as file names.
fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

fn no_longer_waiting() -> ToolError {
    ToolError::new(ErrorCode::NotFound, "This question is no longer waiting.").with_remediation("Keep your reply and answer a new request from the builder.")
}

fn request_entry_exists(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ToolError::io(path.display(), error)),
    }
}

/// The caller holds the request lock. If the directory cannot unlink the request, its
/// writable handle can still leave an empty, synced tombstone that no submitter can parse.
fn withdraw_request(path: &Path, request: &std::fs::File) -> Result<(), ToolError> {
    let removal_error = match std::fs::remove_file(path) {
        Ok(()) => return Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound && !request_entry_exists(path)? => return Ok(()),
        Err(error) => error,
    };
    request.set_len(0).and_then(|()| request.sync_all()).map_err(|error| {
        let mut error = ToolError::io(path.display(), error);
        error.message = format!("This question could not be withdrawn: {}", error.message);
        error.with_remediation(format!(
            "Removing the request also failed: {removal_error}. It may still be waiting. Restore access to the inbox and withdraw it before submitting another reply."
        ))
    })
}

fn read_answer(path: &Path) -> Result<Option<Answer>, ToolError> {
    read_answer_using(path, |path| craft_anything_platform::fs::read_file_capped(path, MAX_ANSWER_BYTES))
}

fn read_answer_using(path: &Path, read: impl FnOnce(&Path) -> Result<Vec<u8>, ToolError>) -> Result<Option<Answer>, ToolError> {
    let unreadable = |mut error: ToolError| {
        // The entry exists even when its link target disappeared. NotFound is reserved for
        // withdrawal at the submission boundary, so callers must not swallow this failure.
        if error.code == ErrorCode::NotFound {
            error = ToolError::new(ErrorCode::FileError, error.message);
        }
        error.with_remediation("Make the saved answer readable before retrying. This submission has not changed it.")
    };
    let metadata = match std::fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(unreadable(ToolError::io(path.display(), error))),
    };
    // A directory contains no decoded answer; the existing atomic delivery will reject it.
    if metadata.is_dir() {
        return Ok(None);
    }
    let bytes = match read(path) {
        Ok(bytes) => bytes,
        // A waiter may remove an answer between its metadata check and this bounded read.
        // Only a vanished entry is absence; a dangling link or other read failure stays an
        // error. The caller can then recheck the receipt confirmed before consumption.
        Err(error) if error.code == ErrorCode::NotFound && !request_entry_exists(path)? => return Ok(None),
        Err(error) => return Err(unreadable(error)),
    };
    Ok(serde_json::from_slice(&bytes).ok())
}

/// Bound serialization as well as reading: successfully published answers must be readable,
/// and rejecting an oversized answer must not first allocate its entire encoded JSON.
fn encode_answer(answer: &Answer) -> Result<Vec<u8>, ToolError> {
    struct Bounded(Vec<u8>);
    impl std::io::Write for Bounded {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            if self.0.len().checked_add(bytes.len()).is_none_or(|length| length as u64 > MAX_ANSWER_BYTES) {
                return Err(std::io::Error::other("The answer exceeds its saved size limit."));
            }
            self.0.try_reserve(bytes.len()).map_err(std::io::Error::other)?;
            self.0.extend_from_slice(bytes);
            Ok(bytes.len())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut encoded = Bounded(Vec::new());
    serde_json::to_writer(&mut encoded, answer).map_err(|_| {
        ToolError::new(ErrorCode::OverLimit, "This answer is too large to save safely.")
            .with_remediation("Keep a copy and shorten the reply before sending it.")
    })?;
    Ok(encoded.0)
}

// A second submitter should report a busy request instead of waiting indefinitely for the
// first. The waiter itself must let an already accepted submission finish before withdrawing.
const ANSWER_LOCK_WAIT: Duration = Duration::from_secs(2);
const WAIT_READ_RETRY: Duration = Duration::from_secs(2);
const WAIT_FINALIZATION_RETRY: Duration = Duration::from_secs(2);
const LOCK_POLL: Duration = Duration::from_millis(5);
const MAX_REQUEST_BYTES: u64 = 1024 * 1024;
const MAX_ANSWER_BYTES: u64 = 64 * 1024 * 1024;

fn retry_wait_read(error: &ToolError, since: &mut Option<Instant>) -> bool {
    // The shared file readers retain an error code, not its OS ErrorKind. Access failures
    // may clear (including Windows sharing violations), but never get the whole ask budget.
    // Content, identity, format and size failures require repair instead of another read.
    matches!(error.code, ErrorCode::FileError | ErrorCode::NoPermission) && since.get_or_insert_with(Instant::now).elapsed() < WAIT_READ_RETRY
}

impl Inbox {
    pub fn new(dir: impl Into<PathBuf>) -> Inbox {
        let mut dir = crate::workspace::absolute(&dir.into());
        let owner = dir.parent().filter(|_| dir.file_name().is_some_and(|name| name == "inbox")).and_then(|root| {
            let identity = match std::fs::symlink_metadata(root.join(crate::workspace::MANIFEST)) {
                Ok(_) => Some(crate::workspace::Workspace::open(root).and_then(|ws| ws.identity().cloned())),
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => match std::fs::symlink_metadata(dir.join(crate::workspace::lifecycle::RECORD)) {
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
                    _ => Some(Err(crate::workspace::lifecycle::changed())),
                },
                Err(error) => Some(Err(ToolError::io(root.display(), error))),
            };
            identity.map(|identity| InboxProject::new(root, identity))
        });
        if let Some(owner) = &owner
            && let Ok(identity) = owner.identity()
        {
            dir = identity.root().join("inbox");
        }
        Inbox { dir, owner }
    }

    /// Bind even a nested inbox to the workspace that created the task, never a later project
    /// found at the same pathname. A display-only or out-of-root workspace cannot write.
    pub fn for_project(ws: &crate::workspace::Workspace, dir: impl Into<PathBuf>) -> Inbox {
        let dir = crate::workspace::normalized(&dir.into());
        let mut owner = ws.identity().cloned();
        let mapped = owner.as_ref().ok().and_then(|identity| {
            dir.strip_prefix(crate::workspace::normalized(&ws.root))
                .or_else(|_| dir.strip_prefix(identity.root()))
                .ok()
                .map(|relative| identity.root().join(relative))
        });
        if owner.is_ok() && mapped.is_none() {
            owner = Err(ToolError::invalid("The inbox is outside its project."));
        }
        let dir = mapped.unwrap_or(dir);
        Inbox { dir, owner: Some(InboxProject::new(&ws.root, owner)) }
    }

    fn reserve(&self) -> Result<Option<crate::workspace::ProjectGuard>, ToolError> {
        self.owner.as_ref().map(|owner| owner.identity().and_then(|identity| identity.reserve())).transpose()
    }

    fn reserve_waiting(&self, interrupted: &dyn Fn() -> Result<(), ToolError>) -> Result<Option<crate::workspace::ProjectGuard>, ToolError> {
        self.owner.as_ref().map(|owner| owner.identity().and_then(|identity| identity.reserve_waiting(interrupted))).transpose()
    }

    fn check_reservation(&self, guard: Option<&crate::workspace::ProjectGuard>) -> Result<(), ToolError> {
        if let Some(owner) = &self.owner {
            let identity = owner.identity()?;
            let guard = guard.ok_or_else(crate::workspace::lifecycle::changed)?;
            guard.check(identity)?;
            self.check_directory_components(identity)?;
        }
        Ok(())
    }

    fn check_directory_components(&self, identity: &crate::workspace::ProjectIdentity) -> Result<(), ToolError> {
        let relative = self.dir.strip_prefix(identity.root()).map_err(|_| ToolError::invalid("The inbox is outside its project."))?;
        let mut path = identity.root().to_path_buf();
        for component in relative.components() {
            path.push(component);
            match std::fs::symlink_metadata(&path) {
                Ok(metadata) if !crate::workspace::lifecycle::ordinary_directory(&metadata) => {
                    return Err(ToolError::invalid("The inbox path contains a linked or non-directory entry."));
                }
                Ok(_) => {}
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => break,
                Err(error) => return Err(ToolError::io(path.display(), error)),
            }
        }
        Ok(())
    }

    /// Current choices from the project this inbox was originally attached to. A stale
    /// inbox must not adopt the preferences or permissions of a replacement project.
    pub fn workspace(&self) -> Result<Option<crate::workspace::Workspace>, ToolError> {
        self.owner.as_ref().map(|owner| owner.identity().and_then(|identity| identity.workspace())).transpose()
    }

    /// The captured owner, without reopening the pathname or adopting a replacement project.
    pub fn project_identity(&self) -> Result<Option<&crate::workspace::ProjectIdentity>, ToolError> {
        self.owner.as_ref().map(InboxProject::identity).transpose()
    }

    /// The selected owner remains known even when its manifest could not supply an identity.
    pub fn project_root(&self) -> Option<&Path> {
        self.owner.as_ref().map(|owner| owner.root.as_path())
    }

    /// A short compound inbox operation, bound to the task's original project. The callback
    /// must not acquire another project reservation or wait for the person's answer.
    pub fn with_reservation<T>(&self, operation: impl FnOnce(&Path) -> Result<T, ToolError>) -> Result<T, ToolError> {
        let project = self.reserve()?;
        self.check_reservation(project.as_ref())?;
        operation(&self.dir)
    }

    /// Check a local builder's serialized expectation before attaching its MCP session. New
    /// creations always have a generation, so an old legacy command cannot adopt a new project.
    pub fn expect_generation(&self, expected: &str) -> Result<(), ToolError> {
        let identity = self.owner.as_ref().ok_or_else(crate::workspace::lifecycle::changed)?.identity()?;
        if identity.generation().unwrap_or("legacy") != expected {
            return Err(crate::workspace::lifecycle::changed());
        }
        self.with_reservation(|_| Ok(()))
    }

    pub fn clear_activity(&self) {
        let Ok(project) = self.reserve() else { return };
        if self.check_reservation(project.as_ref()).is_ok() {
            let _ = std::fs::remove_dir_all(self.dir.join(ACTIVITY));
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    fn path(&self, id: &str, suffix: &str) -> Result<PathBuf, ToolError> {
        if !valid_id(id) {
            return Err(ToolError::invalid(format!("{id:?} is not an inbox id")));
        }
        Ok(self.dir.join(format!("{id}.{suffix}.json")))
    }

    fn request_lock_path(&self, id: &str) -> Result<PathBuf, ToolError> {
        Ok(self.path(id, "request")?.with_extension("lock"))
    }

    fn open_request_lock(&self, id: &str) -> Result<std::fs::File, ToolError> {
        // Older pending requests have no sidecar yet. The caller has opened their existing
        // data file and must recheck it after locking; request IDs are never reused.
        craft_anything_platform::fs::open_lock_file(&self.request_lock_path(id)?, true)
    }

    fn open_request_files(&self, id: &str, path: &Path) -> Result<(std::fs::File, std::fs::File), ToolError> {
        let request = craft_anything_platform::fs::open_lock_file(path, false)?;
        let coordination = self.open_request_lock(id)?;
        Ok((request, coordination))
    }

    /// Only an absent entry or a synced empty tombstone proves withdrawal. A failed read
    /// (including a Windows data-file lock held by an older client) is not that proof.
    pub(crate) fn request_withdrawn(&self, id: &str) -> Result<bool, ToolError> {
        let path = self.path(id, "request")?;
        match std::fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.is_file() && !metadata.file_type().is_symlink() => Ok(metadata.len() == 0),
            Ok(_) => Err(ToolError::invalid("This question isn't a regular request file.")),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(true),
            Err(error) => Err(ToolError::io(path.display(), error)),
        }
    }

    /// Call only after the request is gone or tombstoned. A contender with the old handle,
    /// or a newly created sidecar, still has to observe that irreversible terminal state.
    fn clear_request_lock(&self, id: &str) {
        let Ok(path) = self.request_lock_path(id) else { return };
        if let Err(error) = std::fs::remove_file(&path)
            && error.kind() != std::io::ErrorKind::NotFound
        {
            log::warn!("Couldn't remove a finished question's lock: {}", ToolError::io(path.display(), error).message);
        }
    }

    fn answer_open_error(&self, id: &str, answer: &Answer, receipt: Option<&delivery::Receipt>, error: ToolError) -> Result<(), ToolError> {
        // Windows can report delete-pending as an open error while a prior handle remains.
        // Confirmed delivery still makes this exact retry successful, whatever that error was.
        if self.already_published(id, answer, receipt)? {
            return delivery::sync_directory(&self.dir);
        }
        if matches!(self.request_withdrawn(id), Ok(true)) {
            return Err(no_longer_waiting());
        }
        Err(error)
    }

    fn retire_failed_wait(&self, id: &str, path: &Path, request: &std::fs::File, mut error: ToolError) -> ToolError {
        let outcome = match withdraw_request(path, request) {
            Ok(()) => {
                self.clear_request_lock(id);
                "The waiting question was withdrawn. Its answer and delivery files were kept unchanged for recovery.".to_string()
            }
            Err(withdrawal) => format!("The question could not be withdrawn: {} Restore access to the inbox before answering it.", withdrawal.for_people()),
        };
        let guidance = error.remediation.take().map_or_else(|| outcome.clone(), |previous| format!("{previous} {outcome}"));
        error.with_remediation(guidance)
    }

    /// Post a request; returns its id.
    pub fn post(
        &self,
        kind: RequestKind,
        title: &str,
        detail: &str,
        choices: Vec<String>,
        allow_text: bool,
        action: Option<String>,
    ) -> Result<String, ToolError> {
        let project = self.reserve()?;
        self.check_reservation(project.as_ref())?;
        std::fs::create_dir_all(&self.dir).map_err(|e| ToolError::io(self.dir.display(), e))?;
        let n = next_counter();
        let id = format!("{}-{}-{n}", now_ms(), std::process::id());
        let req = Request { id: id.clone(), kind, title: title.to_string(), detail: detail.to_string(), choices, allow_text, action, created_ms: now_ms() };
        let bytes = serde_json::to_vec_pretty(&req).map_err(|e| ToolError::internal(e.to_string()))?;
        if bytes.len() as u64 > MAX_REQUEST_BYTES {
            return Err(ToolError::new(ErrorCode::OverLimit, "This question is too large to keep in the inbox.")
                .with_remediation("Shorten its question, context or choices before asking again."));
        }
        craft_anything_platform::fs::write_atomic_private(&self.path(&id, "request")?, &bytes)?;
        Ok(id)
    }

    fn check_read(&self) -> Result<(), ToolError> {
        if let Some(owner) = &self.owner {
            let identity = owner.identity()?;
            identity.check_read(identity.root())?;
            self.check_directory_components(identity)?;
        }
        Ok(())
    }

    /// The kind of a request still in the inbox, or `None` once it has ended (taken by the build,
    /// or withdrawn): answering it then says why. A request that can't be read is an error.
    pub fn request_kind(&self, id: &str) -> Result<Option<RequestKind>, ToolError> {
        self.check_read()?;
        let path = self.path(id, "request")?;
        if self.request_withdrawn(id)? {
            return Ok(None);
        }
        let bytes = match craft_anything_platform::fs::read_file_capped(&path, MAX_REQUEST_BYTES) {
            Ok(bytes) => bytes,
            // Ended between the two looks.
            Err(error) if error.code == ErrorCode::NotFound && matches!(self.request_withdrawn(id), Ok(true)) => return Ok(None),
            Err(error) => return Err(error),
        };
        self.check_read()?;
        // Withdrawn between the two looks: a withdrawal leaves the file empty.
        if bytes.is_empty() {
            return Ok(None);
        }
        let request: Request = serde_json::from_slice(&bytes).map_err(|_| ToolError::new(ErrorCode::GarbledOutput, "This question could not be read."))?;
        Ok(Some(request.kind))
    }

    /// Requests without an answer yet, oldest first. Unreadable files are skipped.
    pub fn pending(&self) -> Vec<Request> {
        if self.check_read().is_err() {
            return Vec::new();
        }
        let Ok(rd) = std::fs::read_dir(&self.dir) else { return Vec::new() };
        let mut out: Vec<Request> = rd
            .flatten()
            .filter_map(|e| e.file_name().to_str().and_then(|n| n.strip_suffix(".request.json")).map(str::to_string))
            .filter(|id| valid_id(id) && !matches!(self.published(id), Ok(Some(_))))
            .filter_map(|id| craft_anything_platform::fs::read_file_capped(&self.dir.join(format!("{id}.request.json")), MAX_REQUEST_BYTES).ok())
            .filter_map(|b| serde_json::from_slice::<Request>(&b).ok())
            .collect();
        out.sort_by_key(|r| r.created_ms);
        if self.check_read().is_err() {
            return Vec::new();
        }
        out
    }

    /// Return durable publication evidence, including a receipt retained after consumption.
    fn published(&self, id: &str) -> Result<Option<(String, Option<String>)>, ToolError> {
        self.published_using(id, read_answer)
    }

    fn published_using(
        &self,
        id: &str,
        mut read: impl FnMut(&Path) -> Result<Option<Answer>, ToolError>,
    ) -> Result<Option<(String, Option<String>)>, ToolError> {
        // A changed retry may replace a staged receipt before publishing its answer. This
        // reader takes no reservation, so pair an answer only with an unchanged identity.
        for _ in 0..3 {
            let receipt = delivery::read(&self.dir, id)?;
            if let Some(answer) = read(&self.path(id, "answer")?)? {
                let current = delivery::read(&self.dir, id)?;
                if receipt.as_ref().map(|receipt| (&receipt.submission, &receipt.answer_sha256))
                    != current.as_ref().map(|receipt| (&receipt.submission, &receipt.answer_sha256))
                {
                    continue;
                }
                let hash = delivery::answer_hash(&answer)?;
                if current.as_ref().is_some_and(|receipt| receipt.answer_sha256 != hash) {
                    return Err(ToolError::new(ErrorCode::GarbledOutput, "The saved answer doesn't match its delivery record.")
                        .with_remediation("Keep both files unchanged and restore the matching reply before retrying."));
                }
                return Ok(Some((hash, current.map(|receipt| receipt.submission))));
            }
            // The waiter confirms before removing the answer. Observe that receipt after the
            // absent answer, rather than projecting an earlier staged snapshot as undelivered.
            let receipt = delivery::read(&self.dir, id)?;
            return Ok(receipt.filter(|receipt| receipt.state == delivery::State::Delivered).map(|receipt| (receipt.answer_sha256, Some(receipt.submission))));
        }
        Err(ToolError::new(ErrorCode::FileChanged, "This question's delivery changed while it was being read.")
            .with_remediation("Wait for the current reply to finish saving, then retry reading its delivery status."))
    }

    /// Does publication evidence belong to this exact saved submission? Legacy rows have none.
    pub(crate) fn submission_delivered(&self, id: &str, submission: &str) -> Result<bool, ToolError> {
        self.check_read()?;
        let delivered = self.published(id)?.is_some_and(|(_, recorded)| recorded.as_deref() == Some(submission));
        self.check_read()?;
        Ok(delivered)
    }

    pub(crate) fn submission_status(&self, id: &str, submission: &str) -> Result<SubmissionStatus, ToolError> {
        if self.submission_delivered(id, submission)? {
            return Ok(SubmissionStatus::Delivered);
        }
        if !self.request_withdrawn(id)? {
            return Ok(SubmissionStatus::Waiting);
        }
        // A waiter confirms the receipt before removing the request. Once it is terminal,
        // reread that evidence rather than interpreting a concurrent delivery as withdrawal.
        Ok(if self.submission_delivered(id, submission)? { SubmissionStatus::Delivered } else { SubmissionStatus::Withdrawn })
    }

    /// Read the staged or delivered identity without acquiring the request lock. Feed saving
    /// already holds its own lock and must never invert the request → feed lock order.
    pub(crate) fn current_submission(&self, id: &str) -> Result<Option<String>, ToolError> {
        Ok(delivery::read(&self.dir, id)?.map(|receipt| receipt.submission))
    }

    fn already_published(&self, id: &str, answer: &Answer, receipt: Option<&delivery::Receipt>) -> Result<bool, ToolError> {
        let Some((hash, submission)) = self.published(id)? else { return Ok(false) };
        if hash == delivery::answer_hash(answer)? && receipt.is_none_or(|receipt| submission.as_deref() == Some(receipt.submission.as_str())) {
            return Ok(true);
        }
        Err(no_longer_waiting())
    }

    /// Write a non-recorded answer (for example, a temporary self-check). A pending recorded
    /// submission must use `answer_with`, so this path cannot bypass its persistence step.
    pub fn answer(&self, id: &str, answer: &Answer) -> Result<(), ToolError> {
        let bytes = encode_answer(answer)?;
        self.answer_inner(id, answer, &bytes, None, |_, _, _| Ok(()), |path| self.open_request_files(id, path))
    }

    /// Persist a project reply before publishing it to the waiting agent.
    pub fn answer_recorded(&self, ws: &crate::workspace::Workspace, id: &str, answer: &Answer, shown: &str) -> Result<String, ToolError> {
        Self::for_project(ws, &self.dir).answer_with(id, answer, shown, |request, submission, guard| {
            crate::feed::record_submission(ws, request, shown, submission, guard.ok_or_else(crate::workspace::lifecycle::changed)?)
        })
    }

    /// Reserve one request, stage its submission, persist its words, then publish its answer.
    /// The returned identity binds the request, full answer and shown words. An identical
    /// retry after publication succeeds without running `persist` again.
    pub fn answer_with(
        &self,
        id: &str,
        answer: &Answer,
        shown: &str,
        persist: impl FnOnce(&Request, &str, Option<&crate::workspace::ProjectGuard>) -> Result<(), ToolError>,
    ) -> Result<String, ToolError> {
        let bytes = encode_answer(answer)?;
        let receipt = delivery::Receipt::new(id, answer, shown)?;
        let submission = receipt.submission.clone();
        self.answer_inner(
            id,
            answer,
            &bytes,
            Some(&receipt),
            |request, _, guard| persist(request, &submission, guard),
            |path| self.open_request_files(id, path),
        )?;
        Ok(submission)
    }

    fn answer_inner(
        &self,
        id: &str,
        answer: &Answer,
        answer_bytes: &[u8],
        receipt: Option<&delivery::Receipt>,
        persist: impl FnOnce(&Request, Option<&delivery::Receipt>, Option<&crate::workspace::ProjectGuard>) -> Result<(), ToolError>,
        open_request: impl FnOnce(&Path) -> Result<(std::fs::File, std::fs::File), ToolError>,
    ) -> Result<(), ToolError> {
        let project = self.reserve()?;
        self.check_reservation(project.as_ref())?;
        if self.already_published(id, answer, receipt)? {
            return delivery::sync_directory(&self.dir);
        }
        let request_path = self.path(id, "request")?;
        let answer_path = self.path(id, "answer")?;
        let (mut request_file, coordination) = match open_request(&request_path) {
            Ok(files) => files,
            Err(error) => return self.answer_open_error(id, answer, receipt, error),
        };
        let started = Instant::now();
        loop {
            match coordination.try_lock() {
                Ok(()) => break,
                Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < ANSWER_LOCK_WAIT => std::thread::sleep(LOCK_POLL),
                Err(std::fs::TryLockError::WouldBlock) => {
                    return Err(ToolError::new(ErrorCode::TimedOut, "Another answer to this question is being saved.")
                        .with_remediation("Wait for that answer to finish, then retry if the question is still waiting."));
                }
                Err(std::fs::TryLockError::Error(error)) => {
                    drop(request_file);
                    return self.answer_open_error(id, answer, receipt, ToolError::io(request_path.display(), error));
                }
            }
        }
        // The request data stays readable while its separate coordination file is locked.
        // Check delivery first: a completed Windows deletion can still have open handles.
        if self.already_published(id, answer, receipt)? {
            drop(request_file);
            if matches!(self.request_withdrawn(id), Ok(true)) {
                self.clear_request_lock(id);
            }
            return delivery::sync_directory(&self.dir);
        }
        // A waiter may have ended this immutable request while this handle waited. Neither an
        // old lock handle nor a recreated sidecar can make that request live again.
        let withdrawn = match self.request_withdrawn(id) {
            Ok(withdrawn) => withdrawn,
            Err(error) => {
                // Our pre-opened data handle can itself keep a Windows deletion pending.
                drop(request_file);
                if matches!(self.request_withdrawn(id), Ok(true)) {
                    self.clear_request_lock(id);
                    return Err(no_longer_waiting());
                }
                return Err(error);
            }
        };
        if withdrawn || request_file.metadata().map_err(|error| ToolError::io(request_path.display(), error))?.len() == 0 {
            self.clear_request_lock(id);
            return Err(no_longer_waiting());
        }
        let metadata = request_file.metadata().map_err(|error| ToolError::io(request_path.display(), error))?;
        let request_bytes = craft_anything_platform::fs::read_open_file_capped(&mut request_file, &request_path, &metadata, MAX_REQUEST_BYTES)?;
        let request: Request =
            serde_json::from_slice(&request_bytes).map_err(|_| ToolError::new(ErrorCode::GarbledOutput, "This question could not be read."))?;
        if request.id != id {
            return Err(ToolError::invalid("The saved question doesn't match its inbox id."));
        }
        if let Some(receipt) = receipt {
            delivery::stage(&self.dir, receipt)?;
        } else if delivery::read(&self.dir, id)?.is_some() {
            return Err(ToolError::new(ErrorCode::FileError, "This question has a recorded reply awaiting delivery.")
                .with_remediation("Retry the saved reply through the project's conversation."));
        }
        persist(&request, receipt, project.as_ref())?;
        if !request_entry_exists(&request_path)? {
            return Err(no_longer_waiting());
        }
        craft_anything_platform::fs::write_atomic_private(&answer_path, answer_bytes)?;
        delivery::sync_directory(&self.dir)
    }

    fn finish_wait_using(
        &self,
        id: &str,
        request: &std::fs::File,
        answer: Answer,
        receipt: Option<delivery::Receipt>,
        mut sync: impl FnMut(&Path) -> Result<(), ToolError>,
        withdraw: impl FnOnce(&Path, &std::fs::File) -> Result<(), ToolError>,
    ) -> Result<Answer, ToolError> {
        // This confirms publication evidence, not acknowledgement by the caller. Confirmation
        // or sync errors retain the answer and request for the active waiter's bounded retry.
        receipt.map_or(Ok(()), |receipt| delivery::confirm(&self.dir, receipt))?;
        sync(&self.dir)?;
        // End the request before handing the answer to the caller. Even if answer cleanup
        // fails, a later wait must not hand it out again. Do not withdraw before confirming:
        // a failed confirmation would then leave no request for a successful wait retry.
        if let Err(mut error) = withdraw(&self.path(id, "request")?, request) {
            if matches!(self.request_withdrawn(id), Ok(true)) {
                // Truncation may end the request before its sync reports an error. A later
                // wait cannot recover this answer from a terminal request, so hand it out
                // once now. Only this fresh path observation proves that runtime state.
                log::warn!("The question ended, but completing its withdrawal failed: {}", error.for_people());
            } else {
                let guidance = "No answer was returned. Keep the saved answer and delivery record unchanged, restore access to the inbox, then retry waiting for this question.";
                let guidance = error.remediation.take().map_or_else(|| guidance.to_string(), |previous| format!("{previous} {guidance}"));
                return Err(error.with_remediation(guidance));
            }
        }
        self.clear_request_lock(id);
        let _ = std::fs::remove_file(self.path(id, "answer")?);
        Ok(answer)
    }

    /// Compatibility wrapper; callers that need to report a waiting failure use `try_wait`.
    pub fn wait(&self, id: &str, timeout: Duration, cancelled: &dyn Fn() -> bool) -> Option<Answer> {
        match self.try_wait(id, timeout, cancelled) {
            Ok(answer) => answer,
            Err(error) => {
                log::warn!("Couldn't wait for this question: {}", error.for_people());
                None
            }
        }
    }

    /// Withdrawal and acceptance share the request's sidecar OS lock. Once a save is accepted, it
    /// finishes first: a published answer wins cancellation; a failed save permits withdrawal.
    pub fn try_wait(&self, id: &str, timeout: Duration, cancelled: &dyn Fn() -> bool) -> Result<Option<Answer>, ToolError> {
        self.try_wait_using(id, timeout, cancelled, delivery::sync_directory)
    }

    fn try_wait_using(
        &self,
        id: &str,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
        sync: impl FnMut(&Path) -> Result<(), ToolError>,
    ) -> Result<Option<Answer>, ToolError> {
        self.try_wait_observing(id, timeout, cancelled, read_answer, sync, || {})
    }

    fn try_wait_observing(
        &self,
        id: &str,
        timeout: Duration,
        cancelled: &dyn Fn() -> bool,
        mut read: impl FnMut(&Path) -> Result<Option<Answer>, ToolError>,
        mut sync: impl FnMut(&Path) -> Result<(), ToolError>,
        mut blocked: impl FnMut(),
    ) -> Result<Option<Answer>, ToolError> {
        enum Observation {
            Withdrawn,
            Pending,
            Published(Answer, Option<delivery::Receipt>),
        }
        let (req, ans) = (self.path(id, "request")?, self.path(id, "answer")?);
        let start = Instant::now();
        let mut read_error_since = None;
        let mut finalization_error_since = None;
        let published_reply = std::cell::Cell::new(false);
        let published_wait_since = std::cell::Cell::new(None::<Instant>);
        loop {
            let interrupted = || {
                let code = if cancelled() {
                    Some(ErrorCode::Cancelled)
                } else if start.elapsed() >= timeout {
                    Some(ErrorCode::TimedOut)
                } else {
                    None
                };
                match code {
                    Some(code) => {
                        let identity = self.project_identity()?;
                        if let Some(identity) = identity {
                            identity.check_read(identity.root())?;
                        }
                        let published = !self.request_withdrawn(id)? && (published_reply.get() || read_answer(&ans)?.is_some());
                        if let Some(identity) = identity {
                            identity.check_read(identity.root())?;
                        }
                        published_reply.set(published);
                        if published {
                            let since = published_wait_since.get().unwrap_or_else(|| {
                                let since = Instant::now();
                                published_wait_since.set(Some(since));
                                since
                            });
                            if since.elapsed() >= WAIT_FINALIZATION_RETRY {
                                return Err(ToolError::new(code, "The reply is saved, but another operation still holds its project.")
                                    .with_remediation(format!("No answer was returned for inbox request {id}. Keep its saved answer and delivery record unchanged. After the project operation finishes, retry waiting on this same ID; asking the question or approval tool again creates a new request.")));
                            }
                            // This read only defers interruption. Consume the reply below,
                            // after reserving its original project and checking its receipt.
                            return Ok(());
                        }
                        Err(ToolError::new(code, "Waiting ended while another operation held this project.")
                            .with_remediation(format!("No answer was returned and request {id} could not be withdrawn. After the project operation finishes, inspect that pending request and keep any saved reply before asking another question.")))
                    }
                    None => Ok(()),
                }
            };
            let project = match self.reserve_waiting(&interrupted) {
                Ok(project) => project,
                Err(error) if error.code == ErrorCode::TimedOut => {
                    // A copy's short lock budget does not end the person's longer question.
                    // Recheck the real deadline before retrying, without any request lock held.
                    interrupted()?;
                    blocked();
                    continue;
                }
                Err(error) => return Err(error),
            };
            self.check_reservation(project.as_ref())?;
            let request = match craft_anything_platform::fs::open_lock_file(&req, false) {
                Ok(request) => request,
                Err(error) if error.code == ErrorCode::NotFound && !request_entry_exists(&req)? => return Ok(None),
                Err(error) => return Err(error),
            };
            let coordination = match self.open_request_lock(id) {
                Ok(file) => file,
                Err(error) => {
                    drop(request);
                    return if matches!(self.request_withdrawn(id), Ok(true)) { Ok(None) } else { Err(error) };
                }
            };
            let delay = match coordination.try_lock() {
                Ok(()) => {
                    let withdrawn = match self.request_withdrawn(id) {
                        Ok(withdrawn) => withdrawn,
                        Err(error) => {
                            drop(request);
                            if matches!(self.request_withdrawn(id), Ok(true)) {
                                self.clear_request_lock(id);
                                return Ok(None);
                            }
                            if !retry_wait_read(&error, &mut read_error_since) || cancelled() || start.elapsed() >= timeout {
                                let request = craft_anything_platform::fs::open_lock_file(&req, false).map_err(|withdrawal| {
                                    ToolError::new(error.code, error.message.clone()).with_remediation(format!(
                                        "The question could not be withdrawn: {} Restore access to the inbox before answering it.",
                                        withdrawal.for_people()
                                    ))
                                })?;
                                return Err(self.retire_failed_wait(id, &req, &request, error));
                            }
                            drop(coordination);
                            drop(project);
                            std::thread::sleep(Duration::from_millis(200));
                            continue;
                        }
                    };
                    if withdrawn {
                        self.clear_request_lock(id);
                        return Ok(None);
                    }
                    let observed = (|| {
                        if request.metadata().map_err(|error| ToolError::io(req.display(), error))?.len() == 0 {
                            return Ok(Observation::Withdrawn);
                        }
                        let Some(answer) = read(&ans)? else { return Ok(Observation::Pending) };
                        let receipt = delivery::read(&self.dir, id)?;
                        let hash = delivery::answer_hash(&answer)?;
                        if receipt.as_ref().is_some_and(|receipt| receipt.answer_sha256 != hash) {
                            return Err(ToolError::new(ErrorCode::GarbledOutput, "The answer doesn't match its saved delivery record."));
                        }
                        Ok(Observation::Published(answer, receipt))
                    })();
                    match observed {
                        Ok(Observation::Withdrawn) => {
                            self.clear_request_lock(id);
                            return Ok(None);
                        }
                        Ok(Observation::Published(answer, receipt)) => {
                            match self.finish_wait_using(id, &request, answer, receipt, &mut sync, withdraw_request) {
                                Ok(answer) => return Ok(Some(answer)),
                                Err(mut error) => {
                                    // The tool callers wait only once for this ID. Retry transient
                                    // finalization failures here, releasing the reservation below
                                    // and re-reading publication before another attempt. A healthy
                                    // Published read must not reset this separate, anchored budget.
                                    if !matches!(error.code, ErrorCode::FileError | ErrorCode::NoPermission)
                                        || finalization_error_since.get_or_insert_with(Instant::now).elapsed() >= WAIT_FINALIZATION_RETRY
                                        || cancelled()
                                        || start.elapsed() >= timeout
                                    {
                                        let guidance = format!(
                                            "No answer was returned for inbox request {id}. Keep its saved answer and delivery record unchanged and restore access to the inbox. Recovery requires an inbox caller to wait on this same ID; asking the question or approval tool again creates a new request."
                                        );
                                        let guidance = match error.remediation.take() {
                                            Some(previous) => format!("{previous} {guidance}"),
                                            None => guidance,
                                        };
                                        return Err(error.with_remediation(guidance));
                                    }
                                }
                            }
                        }
                        Ok(Observation::Pending) => {
                            read_error_since = None;
                            if cancelled() || start.elapsed() >= timeout {
                                withdraw_request(&req, &request)?;
                                self.clear_request_lock(id);
                                return Ok(None);
                            }
                        }
                        Err(error) => {
                            // Give potentially transient access failures only their own short
                            // budget. Permanent failures end now, even for a long-running ask.
                            if !retry_wait_read(&error, &mut read_error_since) || cancelled() || start.elapsed() >= timeout {
                                return Err(self.retire_failed_wait(id, &req, &request, error));
                            }
                        }
                    }
                    Duration::from_millis(200)
                }
                Err(std::fs::TryLockError::WouldBlock) => {
                    blocked();
                    LOCK_POLL
                }
                Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(req.display(), error)),
            };
            drop(request);
            drop(coordination);
            drop(project);
            std::thread::sleep(delay);
        }
    }
}

#[cfg(test)]
mod delivery_tests;

/// The folder in the inbox where tools say what they are waiting on.
const ACTIVITY: &str = "activity";

/// A line a tool working on a project says while it waits (a Ghidra decompile, #1714), for the
/// run that shows the project's feed. Our MCP server runs inside the coding agent, so a tool's own
/// progress reaches only the agent; this file reaches the app. Removed when the wait ends.
pub struct Activity {
    inbox: Inbox,
    file: PathBuf,
}

impl Activity {
    pub fn start(inbox: &Path) -> Activity {
        Self::for_inbox(&Inbox::new(inbox))
    }

    pub fn for_inbox(inbox: &Inbox) -> Activity {
        Activity { inbox: inbox.clone(), file: inbox.dir.join(ACTIVITY).join(format!("{}-{}.txt", std::process::id(), next_counter())) }
    }

    /// Keep one notice per approval kind until the next build clears the activity folder.
    pub(crate) fn approval_refused(inbox: &Inbox, kind: crate::workspace::ActionKind) {
        let path = inbox.dir.join(ACTIVITY).join(format!("approval-{}.txt", kind.name()));
        Self::write(
            inbox,
            &path,
            &format!(
                "The builder was refused permission for {}. To ask before trying again, use Approvals or type /approvals {} ask.",
                kind.what(),
                kind.name()
            ),
        );
    }

    /// Say `line`, in place of what this wait said before.
    pub fn say(&self, line: &str) {
        Self::write(&self.inbox, &self.file, line);
    }

    fn write(inbox: &Inbox, file: &Path, line: &str) {
        let written = (|| {
            let project = inbox.reserve()?;
            inbox.check_reservation(project.as_ref())?;
            if let Some(dir) = file.parent() {
                std::fs::create_dir_all(dir).map_err(|error| ToolError::io(dir.display(), error))?;
                write_atomic(file, line.as_bytes())?;
            }
            Ok::<_, ToolError>(())
        })();
        if let Err(e) = written {
            log::warn!("Couldn't tell the app {line:?}: {}", e.message);
        }
    }

    fn remove(inbox: &Inbox, file: &Path) -> Result<(), ToolError> {
        let project = inbox.reserve()?;
        inbox.check_reservation(project.as_ref())?;
        match std::fs::remove_file(file) {
            Ok(()) => Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(ToolError::io(file.display(), error)),
        }
    }
}

impl Drop for Activity {
    fn drop(&mut self) {
        if let Err(error) = Self::remove(&self.inbox, &self.file)
            && error.code == ErrorCode::TimedOut
        {
            // A long copy must not leave a completed tool looking active. This best-effort
            // worker lasts only in this process and keeps the original inbox identity.
            let (inbox, file) = (self.inbox.clone(), self.file.clone());
            if let Err(error) = std::thread::Builder::new().name("activity-cleanup".into()).spawn(move || {
                loop {
                    match Self::remove(&inbox, &file) {
                        Err(error) if error.code == ErrorCode::TimedOut => continue,
                        _ => return,
                    }
                }
            }) {
                log::warn!("Couldn't defer the finished tool's activity cleanup: {error}");
            }
        }
    }
}

/// What the tools working on the project are saying now: (which wait, its line), oldest first.
pub fn activity(inbox: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(inbox.join(ACTIVITY)) else { return Vec::new() };
    let mut lines: Vec<(String, String)> = entries
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_str()?.strip_suffix(".txt")?.to_string();
            let line = std::fs::read_to_string(e.path()).ok()?;
            Some((name, line.trim().to_string())).filter(|(_, l)| !l.is_empty())
        })
        .collect();
    lines.sort();
    lines
}

/// Forget what tools said in an earlier run: a tool that was stopped mid-wait left its line.
pub fn clear_activity(inbox: &Path) {
    Inbox::new(inbox).clear_activity();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tool_says_what_it_waits_on_until_it_stops() {
        let d = tempfile::tempdir().unwrap();
        assert!(activity(d.path()).is_empty(), "no folder, nothing said");
        let first = Activity::start(d.path());
        first.say("Ghidra is decompiling this function (1 min so far; it gives up at 15 min)");
        first.say("Ghidra is decompiling this function (2 min so far; it gives up at 15 min)");
        let second = Activity::start(d.path());
        second.say("Waiting for Ghidra to finish decompiling another function (1 min so far)");
        let now = activity(d.path());
        assert_eq!(now.len(), 2, "{now:?}");
        assert!(now.iter().any(|(_, l)| l.starts_with("Ghidra is decompiling this function (2 min")), "the latest line replaces the last");
        drop(first);
        let now = activity(d.path());
        assert_eq!(now.len(), 1);
        assert!(now[0].1.starts_with("Waiting for Ghidra"));
        std::mem::forget(second);
        clear_activity(d.path());
        assert!(activity(d.path()).is_empty(), "a wait cut off mid-line is forgotten by the next run");
    }

    #[test]
    fn a_finished_activity_waits_for_its_project_without_adopting_a_replacement() {
        use crate::workspace::{TargetRef, Workspace};
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Original", "Build it", TargetRef::None).unwrap();
        let inbox = Inbox::for_project(&ws, ws.inbox_dir());
        let status = Activity::for_inbox(&inbox);
        status.say("Waiting for a tool");
        let path = status.file.clone();
        let copy = ws.reserve_exclusive().unwrap();
        drop(status);
        assert!(path.is_file(), "cleanup waits without writing while the copy is reserved");
        drop(copy);
        let since = Instant::now();
        while path.exists() && since.elapsed() < Duration::from_secs(10) {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(!path.exists(), "the deferred cleanup finishes after the copy releases its reservation");

        ws.clone().delete().unwrap();
        let replacement = Workspace::create_at(&ws.root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
        std::fs::create_dir_all(replacement.inbox_dir().join(ACTIVITY)).unwrap();
        std::fs::write(&path, "A current tool").unwrap();
        assert!(Activity::remove(&inbox, &path).is_err(), "deferred cleanup keeps its captured owner");
        assert_eq!(std::fs::read_to_string(path).unwrap(), "A current tool");
    }

    #[test]
    fn question_round_trip_across_handles() {
        let dir = tempfile::tempdir().unwrap();
        let asker = Inbox::new(dir.path().join("inbox"));
        let app = Inbox::new(dir.path().join("inbox"));
        let id = asker.post(RequestKind::Question, "Which colour?", "", vec!["Blue".into(), "Red".into()], true, None).unwrap();
        let pending = app.pending();
        assert_eq!(pending.len(), 1);
        assert_eq!(pending[0].choices, vec!["Blue", "Red"]);
        app.answer(&id, &Answer { choice: Some("Red".into()), text: Some(" darker ".into()), ..Default::default() }).unwrap();
        assert!(app.pending().is_empty(), "answered requests are no longer pending");
        let a = asker.wait(&id, Duration::from_secs(2), &|| false).unwrap();
        assert_eq!(a.as_text(), "Red — darker");
        assert_eq!(std::fs::read_dir(dir.path().join("inbox")).unwrap().count(), 0, "both files are cleaned up");
    }

    #[cfg(unix)]
    #[test]
    fn a_project_inbox_does_not_read_requests_through_a_replaced_directory() {
        let directory = tempfile::tempdir().unwrap();
        let ws = crate::workspace::Workspace::create(directory.path(), "Project", "A website", crate::workspace::TargetRef::None).unwrap();
        let nested = ws.root.join("checks").join("review");
        let inbox = Inbox::for_project(&ws, &nested);
        let original = inbox.post(RequestKind::Question, "Keep this request?", "", vec![], true, None).unwrap();
        assert_eq!(inbox.pending()[0].id, original);
        assert_eq!(inbox.request_kind(&original).unwrap(), Some(RequestKind::Question));

        let elsewhere = Inbox::new(directory.path().join("elsewhere"));
        let other = elsewhere.post(RequestKind::Question, "Another project's request", "", vec![], true, None).unwrap();
        let saved = directory.path().join("saved-checks");
        std::fs::rename(ws.checks_dir(), &saved).unwrap();
        std::fs::create_dir(ws.checks_dir()).unwrap();
        std::os::unix::fs::symlink(elsewhere.dir(), &nested).unwrap();
        assert!(inbox.pending().is_empty(), "a linked inbox must not show another directory's request");
        assert!(inbox.request_kind(&other).is_err(), "an approval check must not read another directory's request");
        assert!(inbox.answer(&other, &Answer::default()).is_err());
        assert_eq!(elsewhere.pending()[0].id, other, "the other request is untouched");
        let standalone = Inbox::new(&nested);
        assert_eq!(standalone.pending()[0].id, other, "a genuinely standalone inbox keeps its existing link behavior");

        std::fs::remove_file(&nested).unwrap();
        std::fs::remove_dir(ws.checks_dir()).unwrap();
        std::os::unix::fs::symlink(&saved, ws.checks_dir()).unwrap();
        assert!(inbox.pending().is_empty(), "linked ancestors are refused as well as the inbox itself");
        assert!(inbox.request_kind(&original).is_err(), "an approval check must also refuse a linked ancestor");
        std::fs::remove_file(ws.checks_dir()).unwrap();
        std::fs::rename(&saved, ws.checks_dir()).unwrap();
        assert_eq!(inbox.pending()[0].id, original, "restoring the ordinary directory keeps its request readable");
        assert_eq!(inbox.request_kind(&original).unwrap(), Some(RequestKind::Question));
    }

    #[test]
    fn timeout_withdraws_and_bad_ids_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::new(dir.path());
        let id = inbox.post(RequestKind::Approval, "Run npm install", "", vec![], false, Some("bash".into())).unwrap();
        assert!(inbox.wait(&id, Duration::from_millis(50), &|| false).is_none());
        assert!(inbox.pending().is_empty());
        assert!(inbox.answer("../escape", &Answer::default()).is_err());
        assert!(inbox.answer("A", &Answer::default()).is_err());
    }

    /// A request can carry the person's own words and an answer can carry a typed reply or an
    /// approval; another local account must not be able to read either from the project folder.
    #[cfg(unix)]
    #[test]
    fn requests_and_answers_are_owner_only() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let inbox = Inbox::new(dir.path());
        let id = inbox.post(RequestKind::Question, "Which folder?", "the one on the desktop", vec![], true, None).unwrap();
        let request = dir.path().join(format!("{id}.request.json"));
        assert_eq!(std::fs::metadata(&request).unwrap().permissions().mode() & 0o777, 0o600, "the request is readable only by its owner");
        inbox.answer(&id, &Answer { text: Some("the blue one".into()), ..Default::default() }).unwrap();
        let answer = dir.path().join(format!("{id}.answer.json"));
        assert_eq!(std::fs::metadata(&answer).unwrap().permissions().mode() & 0o777, 0o600, "the answer is readable only by its owner");
    }
}
