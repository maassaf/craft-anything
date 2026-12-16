//! A project's conversation, as data: what the person asked, what the builder did and said, its
//! checklist, questions and checks. It's kept in the project folder (`feed.json`); a rebuild run
//! appends to it as it goes (`ai::rebuild::feed`), and every client reads the same file.

use crate::inbox::{Inbox, Request, SubmissionStatus};
use crate::workspace::{CheckResult, Status, Step, Workspace};
use craft_anything_evidence::{ErrorCode, ToolError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::io::Write as _;
use std::ops::{Deref, DerefMut};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Where the conversation is kept in the project folder.
pub const FEED_FILE: &str = "feed.json";
/// Stable coordination file in the already-owned inbox namespace. A root-level `feed.lock`
/// may be an older project's app file and must never become one of our records.
pub const FEED_LOCK: &str = "inbox/feed.lock";

/// The format written today (6 binds saved replies to delivery receipts; 5 marks open plan steps
/// stopped at a run's end; 4 saves a dismissed plan; 3 saved pictures); unversioned files are a bare
/// list. An older Craft Anything won't rewrite a file it can't read (`save` refuses a newer version).
pub const FEED_VERSION: u32 = 6;

/// What the person sent: as the feed shows it, and the pictures attached to it (their copies in
/// the project's `attachments/`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum UserItem {
    /// No pictures: saved as a plain string, as every earlier feed was.
    Text(String),
    WithPictures {
        text: String,
        pictures: Vec<PathBuf>,
    },
}

impl UserItem {
    pub fn new(text: String, pictures: Vec<PathBuf>) -> Self {
        if pictures.is_empty() { UserItem::Text(text) } else { UserItem::WithPictures { text, pictures } }
    }

    pub fn text(&self) -> &str {
        match self {
            UserItem::Text(text) | UserItem::WithPictures { text, .. } => text,
        }
    }

    /// The copies in the project's `attachments/`, in the order they were attached (pictures and,
    /// under the same saved name, videos).
    pub fn pictures(&self) -> &[PathBuf] {
        match self {
            UserItem::Text(_) => &[],
            UserItem::WithPictures { pictures, .. } => pictures,
        }
    }
}

impl From<String> for UserItem {
    fn from(text: String) -> Self {
        UserItem::Text(text)
    }
}

/// One step of the builder's own checklist (from its TodoWrite list).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PlanStep {
    pub text: String,
    /// What it says while doing this step ("Drawing the map").
    pub doing: String,
    pub status: PlanStatus,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PlanStatus {
    Todo,
    Doing,
    Done,
    /// A run ended with the step still open: stopped, not done (#504).
    Stopped,
}

/// One entry in a project's activity feed.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum FeedItem {
    /// The builder's checklist, kept up to date in place (shown pinned above the prompt box).
    Plan(Vec<PlanStep>),
    User(UserItem),
    Step {
        step: Step,
        text: String,
    },
    /// The agent's words (streamed).
    Agent {
        text: String,
        streaming: bool,
    },
    /// A run of tool calls, collapsed in Simple mode: (tool, finished ok?).
    Work {
        tools: Vec<(String, Option<bool>)>,
        notes: Vec<String>,
    },
    /// A question or approval; `answer` keeps the person's reply. For a receipt-bound row,
    /// display callers project delivery evidence before claiming that reply was delivered.
    Ask {
        request: Request,
        answer: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        submission: Option<String>,
    },
    Check(CheckResult),
    Error {
        message: String,
        remediation: Option<String>,
        /// A log with everything known about the failure, to open and inspect.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        log: Option<std::path::PathBuf>,
    },
    /// The person paused the run (not a failure); a message or Continue carries on.
    Paused,
    /// The person folded the plan card above the prompt box (#504). It marks the plan before it as
    /// hidden; the steps are kept, and a later run's checklist shows again.
    PlanDismissed,
}

/// The plan card to show: the checklist, unless the person folded it after it was last updated.
pub fn visible_plan(feed: &[FeedItem]) -> Option<&[PlanStep]> {
    let at = feed.iter().rposition(|i| matches!(i, FeedItem::Plan(_)))?;
    if feed[at + 1..].iter().any(|i| matches!(i, FeedItem::PlanDismissed)) {
        return None;
    }
    match &feed[at] {
        FeedItem::Plan(steps) => Some(steps.as_slice()),
        _ => None,
    }
}

/// Fold the plan card in a feed. Returns false when there's no plan to fold or it's folded already.
pub fn dismiss_plan(feed: &mut Vec<FeedItem>) -> bool {
    if visible_plan(feed).is_none() {
        return false;
    }
    feed.push(FeedItem::PlanDismissed);
    true
}

/// Fold the plan card in a project's saved conversation (the UI's write, while no run is going).
pub fn dismiss_plan_saved(ws: &Workspace) -> Result<bool, ToolError> {
    let mut feed = load_for_write(ws);
    let folded = dismiss_plan(&mut feed);
    if folded {
        save(&ws.root, &mut feed)?;
    }
    Ok(folded)
}

/// Mark a question or approval answered, with the words shown for the answer.
pub fn answered(feed: &mut [FeedItem], id: &str, shown: &str) {
    for item in feed {
        if let FeedItem::Ask { request, answer: a @ None, .. } = item
            && request.id == id
        {
            *a = Some(shown.to_string());
        }
    }
}

/// Bind a saved reply to its exact submission, including retries with changed words. Only
/// the inbox's persist-before-publish path should save this mutation.
pub fn submitted(feed: &mut [FeedItem], id: &str, shown: &str, submission: &str) {
    for item in feed {
        if let FeedItem::Ask { request, answer, submission: recorded } = item
            && request.id == id
        {
            *answer = Some(shown.into());
            *recorded = Some(submission.into());
        }
    }
}

/// The saved file: `{version, items}`. Earlier files were the bare list.
#[derive(Serialize, Deserialize)]
struct Saved {
    version: u32,
    items: Vec<FeedItem>,
}

/// A writer retains the result of its original read, so a fallback cannot overwrite a file
/// that becomes readable later. Read-only callers use `load`.
#[derive(Debug, Clone)]
pub struct LoadedFeed {
    items: Vec<FeedItem>,
    not_loaded: Option<ToolError>,
    damaged: Option<Vec<u8>>,
    identity: Option<crate::workspace::ProjectIdentity>,
}

impl LoadedFeed {
    pub fn identity(&self) -> Result<&crate::workspace::ProjectIdentity, ToolError> {
        self.identity.as_ref().ok_or_else(crate::workspace::lifecycle::changed)
    }
}

impl Deref for LoadedFeed {
    type Target = Vec<FeedItem>;

    fn deref(&self) -> &Self::Target {
        &self.items
    }
}

impl DerefMut for LoadedFeed {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.items
    }
}

const MAX_FEED_BYTES: u64 = 64 * 1024 * 1024;
const DAMAGED_NOTICE: &str = "This project's saved conversation is damaged. Showing the history kept in the project.";
const BACKUP_DIR: &str = "feed-recovery";
static BACKUP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Absence must be established separately: a dangling symlink is still an existing entry.
fn read_previous(path: &Path) -> Result<Option<Vec<u8>>, ToolError> {
    match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(ToolError::io(path.display(), e)),
        Ok(_) => {}
    }
    craft_anything_platform::fs::read_file_capped(path, MAX_FEED_BYTES).map(Some).map_err(|error| {
        if error.code == ErrorCode::OverLimit {
            error.with_remediation("The original is unchanged. Keep a copy before restoring a smaller conversation, then reopen the project.")
        } else {
            error
        }
    })
}

/// Parse the bytes once. Inspect the version before converting the already parsed value into
/// items, including when a future version's items are no longer readable by this build.
fn decode(bytes: &[u8]) -> Result<Option<Vec<FeedItem>>, ToolError> {
    let Ok(mut value) = serde_json::from_slice::<Value>(bytes) else { return Ok(None) };
    if value.is_array() {
        return Ok(serde_json::from_value(value).ok());
    }
    let Some(version) = value.get("version").and_then(Value::as_u64) else { return Ok(None) };
    if version > u64::from(FEED_VERSION) {
        return Err(ToolError::unsupported("This project's conversation was saved by a newer Craft Anything, so it isn't changed.")
            .with_remediation("Update Craft Anything and reopen the project to keep its conversation up to date."));
    }
    Ok(serde_json::from_value(value["items"].take()).ok())
}

/// The feed for a project: what was saved, else rebuilt from its manifest. Questions still
/// waiting in its inbox are always there.
pub fn load(ws: &Workspace) -> Vec<FeedItem> {
    load_for_write(ws).items
}

/// Read a conversation for display on a worker. Saved staged replies stay in writer data,
/// but only matching publication evidence lets a card say the answer was delivered.
pub fn for_display(ws: &Workspace) -> Vec<FeedItem> {
    for_display_with(ws, |notice| notice.english())
}

/// Read the same delivery projection with client-specific display wording. CLI and MCP use
/// the English default; the UI translates these notices without changing stored feed data.
pub fn for_display_with(ws: &Workspace, notice: impl FnMut(DeliveryNotice<'_>) -> String) -> Vec<FeedItem> {
    if let Err(error) = ws.identity().and_then(|identity| identity.check_read(&ws.root)) {
        return blocked_read(ws, error).items;
    }
    let mut items = load(ws);
    match project_deliveries_for(ws, &mut items, notice).and_then(|()| ws.identity().and_then(|identity| identity.check_read(&ws.root))) {
        Ok(()) => items,
        Err(error) => blocked_read(ws, error).items,
    }
}

/// Transient delivery wording, kept separate from the person's question and reply so clients
/// can translate a stable template before inserting those literal values.
pub enum DeliveryNotice<'a> {
    Unconfirmed { question: &'a str, reply: &'a str },
    Retry,
    ReadFailed { reason: &'a str },
}

impl DeliveryNotice<'_> {
    fn english(self) -> String {
        match self {
            Self::Unconfirmed { question, reply } => format!("Your reply to ‘{question}’ is saved, but its delivery isn't confirmed: {reply}"),
            Self::Retry => "Retry these words while the question is still waiting. If it has ended, keep them for your next message.".into(),
            Self::ReadFailed { reason } => format!("Delivery status couldn't be confirmed: {reason}"),
        }
    }
}

/// Project delivery evidence onto a fresh clone of writer data. This performs filesystem I/O;
/// live UI callers run it on a worker, never while drawing or holding their feed mutex.
pub fn project_deliveries(root: &Path, items: &mut Vec<FeedItem>) {
    project_deliveries_with(root, items, |notice| notice.english());
}

/// Delivery projection with translated display-only notices, using the same publication
/// evidence and waiting-request decisions as the English default.
pub fn project_deliveries_with(root: &Path, items: &mut Vec<FeedItem>, notice: impl FnMut(DeliveryNotice<'_>) -> String) {
    let inbox = Inbox::new(root.join("inbox"));
    project_deliveries_from_inbox(&inbox, items, notice);
}

/// Project a live conversation using the workspace captured when its run began. A display
/// alias may disappear or point elsewhere without rebinding this read to another project.
/// If the captured project changes during the read, leave the caller's items unchanged.
/// Like the path-based projection, this filesystem work belongs on a worker.
pub fn project_deliveries_for(ws: &Workspace, items: &mut Vec<FeedItem>, notice: impl FnMut(DeliveryNotice<'_>) -> String) -> Result<(), ToolError> {
    let project = ws.identity()?.workspace()?;
    let identity = project.identity()?;
    identity.check_read(&project.root)?;
    let inbox = Inbox::for_project(&project, project.inbox_dir());
    let mut projected = items.clone();
    project_deliveries_from_inbox(&inbox, &mut projected, notice);
    identity.check_read(&project.root)?;
    *items = projected;
    Ok(())
}

fn project_deliveries_from_inbox(inbox: &Inbox, items: &mut Vec<FeedItem>, mut notice: impl FnMut(DeliveryNotice<'_>) -> String) {
    let mut notices = Vec::new();
    let mut withdrawn_rows = Vec::new();
    for (index, item) in items.iter_mut().enumerate() {
        let FeedItem::Ask { request, answer, submission: Some(submission) } = item else { continue };
        let Some(shown) = answer.as_ref() else { continue };
        let status = inbox.submission_status(&request.id, submission);
        if matches!(status, Ok(SubmissionStatus::Delivered)) {
            continue;
        }
        let withdrawn = matches!(status, Ok(SubmissionStatus::Withdrawn));
        let guidance = match status {
            Err(error) => notice(DeliveryNotice::ReadFailed { reason: &error.for_people() }),
            _ => notice(DeliveryNotice::Retry),
        };
        notices.push(FeedItem::Error {
            message: notice(DeliveryNotice::Unconfirmed { question: &request.title, reply: shown }),
            remediation: Some(guidance),
            log: None,
        });
        *answer = None;
        if withdrawn {
            withdrawn_rows.push(index);
        }
    }
    let pending = inbox.pending();
    // A withdrawn question keeps its saved words in the notice, not an answerable old card.
    // Absence from a best-effort pending read is not evidence that the request ended.
    for index in withdrawn_rows.into_iter().rev() {
        items.remove(index);
    }
    // A historical or failed submission must not hide a request that is still waiting.
    for request in pending {
        if !items.iter().any(|item| matches!(item, FeedItem::Ask { request: shown, answer: None, .. } if shown.id == request.id)) {
            items.push(FeedItem::Ask { request, answer: None, submission: None });
        }
    }
    // Keep the most recent run event last. A display-only delivery notice must not look like
    // the error that explains a later Finished event when live events are folded into this copy.
    if !notices.is_empty() {
        notices.append(items);
        *items = notices;
    }
}

/// Load a conversation for later edits. A read failure stays read-only until the project is
/// loaded again. Readable damaged bytes are retained for the required backup before saving.
pub fn load_for_write(ws: &Workspace) -> LoadedFeed {
    if let Err(error) = ws.identity().and_then(|identity| identity.check_read(&ws.root)) {
        return blocked_read(ws, error);
    }
    let loaded = read_feed(ws);
    match ws.identity().and_then(|identity| identity.check_read(&ws.root)) {
        Ok(()) => loaded,
        Err(error) => blocked_read(ws, error),
    }
}

fn blocked_read(ws: &Workspace, error: ToolError) -> LoadedFeed {
    LoadedFeed {
        items: vec![
            FeedItem::User(UserItem::new(ws.manifest.request.clone(), Vec::new())),
            FeedItem::Error { message: error.message.clone(), remediation: error.remediation.clone(), log: None },
        ],
        not_loaded: Some(error),
        damaged: None,
        identity: ws.identity().ok().cloned(),
    }
}

/// Load while an answer or another compound operation already owns the lifecycle reservation.
pub fn load_for_write_reserved(ws: &Workspace, guard: &crate::workspace::ProjectGuard) -> LoadedFeed {
    match ws.identity().and_then(|identity| guard.check(identity)) {
        Ok(()) => read_feed(ws),
        Err(error) => blocked_read(ws, error),
    }
}

fn read_feed(ws: &Workspace) -> LoadedFeed {
    let identity = ws.identity().ok().cloned();
    let loaded = read_previous(&ws.root.join(FEED_FILE)).and_then(|previous| match previous {
        None => Ok((history(ws), None)),
        Some(bytes) => match decode(&bytes)? {
            Some(items) => Ok((items, None)),
            None => {
                let mut items = history(ws);
                items.insert(
                    0,
                    FeedItem::Error {
                        message: DAMAGED_NOTICE.into(),
                        remediation: Some("The original is unchanged. A complete copy will be kept before saving a new conversation.".into()),
                        log: None,
                    },
                );
                Ok((items, Some(bytes)))
            }
        },
    });
    let (mut feed, damaged) = match loaded {
        Ok(loaded) => loaded,
        Err(error) => {
            let mut items = history(ws);
            items.insert(
                0,
                FeedItem::Error {
                    message: format!("This project's conversation couldn't be loaded: {}", error.message),
                    remediation: Some(
                        error
                            .remediation
                            .clone()
                            .unwrap_or_else(|| "The original is unchanged. Make it readable, then reopen the project before saving.".into()),
                    ),
                    log: None,
                },
            );
            return LoadedFeed { items, not_loaded: Some(error), damaged: None, identity };
        }
    };
    // Nothing is streaming any more after a restart.
    for item in &mut feed {
        if let FeedItem::Agent { streaming, .. } = item {
            *streaming = false;
        }
    }
    number_saved_checks(&mut feed, &ws.manifest.checks);
    let shown: HashSet<String> = feed.iter().filter_map(|i| if let FeedItem::Ask { request, .. } = i { Some(request.id.clone()) } else { None }).collect();
    feed.extend(Inbox::new(ws.inbox_dir()).pending().into_iter().filter(|r| !shown.contains(&r.id)).map(|request| FeedItem::Ask {
        request,
        answer: None,
        submission: None,
    }));
    LoadedFeed { items: feed, not_loaded: None, damaged, identity }
}

/// Check cards saved before checks were numbered take their number from the manifest's record of
/// the same check (same round, check and time), so two checks of one round get their own titles.
fn number_saved_checks(feed: &mut [FeedItem], recorded: &[CheckResult]) {
    for item in feed {
        if let FeedItem::Check(c) = item
            && c.number == 0
            && let Some(r) = recorded.iter().find(|r| r.round == c.round && r.check == c.check && r.at_ms == c.at_ms)
        {
            c.number = r.number;
        }
    }
}

/// A feed rebuilt from what a project saved: the request, the checks, the agent's last words,
/// and anything still waiting for an answer.
pub fn history(ws: &Workspace) -> Vec<FeedItem> {
    let m = &ws.manifest;
    let mut feed = vec![FeedItem::User(UserItem::new(m.request.clone(), Vec::new()))];
    feed.extend(m.checks.iter().cloned().map(FeedItem::Check));
    if !m.last_reply.is_empty() {
        feed.push(FeedItem::Agent { text: m.last_reply.clone(), streaming: false });
    }
    if matches!(m.status, Status::NeedsYou) && !m.note.is_empty() {
        feed.push(FeedItem::Error { message: m.note.clone(), remediation: None, log: None });
    }
    feed.extend(Inbox::new(ws.inbox_dir()).pending().into_iter().map(|request| FeedItem::Ask { request, answer: None, submission: None }));
    feed
}

/// Write the feed into the project folder (only one that exists; never creates one). A feed
/// saved by a newer Craft Anything is never written over (docs/file-formats.md).
pub fn save(root: &Path, feed: &mut LoadedFeed) -> Result<(), ToolError> {
    save_with_limit(root, feed, MAX_FEED_BYTES)
}

/// Append one item to the project's conversation, reading the latest feed while holding its lock
/// so an event another writer saved just before it is kept. A notice from outside the run's live
/// feed uses this; [`save`] starts from the caller's snapshot. When no feed file exists yet, it
/// starts from the conversation rebuilt from the project, so the manifest history is kept.
pub fn append(ws: &Workspace, item: FeedItem) -> Result<(), ToolError> {
    let project = ws.reserve()?;
    // The rebuilt history is only the fallback for a project with no feed file yet. Under the
    // lock an existing feed always wins, so a save that landed meanwhile is never overwritten.
    let fallback = load_for_write_reserved(ws, &project);
    if let Some(error) = fallback.not_loaded {
        return Err(error);
    }
    let _guard = lock_feed(&ws.root)?;
    let path = ws.root.join(FEED_FILE);
    let mut items = match read_previous(&path)? {
        Some(bytes) => match decode(&bytes)? {
            Some(items) => items,
            None => {
                return Err(ToolError::new(ErrorCode::FileError, "This project's saved conversation is damaged, so the notice wasn't saved.")
                    .with_remediation("Reopen the project to read the current conversation. Nothing was written."));
            }
        },
        None => fallback.items,
    };
    items.push(item);
    let saved = Saved { version: FEED_VERSION, items };
    let json = serde_json::to_vec(&saved).map_err(|e| ToolError::internal(e.to_string()))?;
    if json.len() as u64 > MAX_FEED_BYTES {
        return Err(ToolError::new(ErrorCode::OverLimit, "The conversation is too large to save the notice safely. Its saved file is unchanged."));
    }
    crate::project::write_atomic(&path, &json)?;
    #[cfg(unix)]
    std::fs::File::open(&ws.root).and_then(|file| file.sync_all()).map_err(|error| ToolError::io(ws.root.display(), error))?;
    Ok(())
}

/// Report in the project's conversation that an approval was allowed once but "always for this
/// project" couldn't be saved. Best effort: the one-time approval stands, and the person sees why
/// it will be asked again. The notice is appended under the feed lock, so it keeps whatever the
/// run saved just before it and is not overwritten by the next live save (which keeps errors).
/// A run already showing its conversation doesn't reload the feed: the notice appears when the
/// conversation is next read. Live refresh belongs in a separate UI change.
pub fn note_approval_not_saved(ws: &Workspace, error: &ToolError) {
    let guidance = error.remediation.clone().unwrap_or_else(|| error.message.clone());
    let item = FeedItem::Error {
        message: "The action was allowed this time, but \"always for this project\" couldn't be saved.".into(),
        remediation: Some(format!("It will be asked again next time. {guidance}")),
        log: None,
    };
    if let Err(save_error) = append(ws, item) {
        log::warn!("Couldn't report an unsaved approval in {}'s conversation: {}", ws.root.display(), save_error.message);
    }
}

/// Save under the feed lock, keeping receipt-bound answers and error notices another writer
/// appended to the previous file.
fn save_with_limit(root: &Path, feed: &mut LoadedFeed, max_bytes: u64) -> Result<(), ToolError> {
    if let Some(error) = &feed.not_loaded {
        return Err(error.clone());
    }
    feed.identity()?.check_directory(root)?;
    let guard = feed.identity()?.reserve()?;
    save_reserved_with_limit(root, feed, max_bytes, &guard)
}

/// Persist under the caller's lifecycle reservation without acquiring it again.
pub fn save_reserved(root: &Path, feed: &mut LoadedFeed, guard: &crate::workspace::ProjectGuard) -> Result<(), ToolError> {
    save_reserved_with_limit(root, feed, MAX_FEED_BYTES, guard)
}

fn save_reserved_with_limit(root: &Path, feed: &mut LoadedFeed, max_bytes: u64, project: &crate::workspace::ProjectGuard) -> Result<(), ToolError> {
    if let Some(error) = &feed.not_loaded {
        return Err(error.clone());
    }
    feed.identity()?.check_directory(root)?;
    project.check(feed.identity()?)?;
    // This stable file is never removed by saving. A submitter already owns its request lock;
    // nothing inside this guard may acquire a request lock (request → feed, never the reverse).
    let _guard = lock_feed(root)?;
    let path = root.join(FEED_FILE);
    let previous = read_previous(&path)?;
    if let Some(original) = &feed.damaged
        && previous.as_deref() != Some(original.as_slice())
    {
        return Err(ToolError::new(ErrorCode::FileChanged, "The damaged conversation changed before it could be saved.")
            .with_remediation("Reopen the project to read the current conversation. Nothing was written."));
    }
    let mut items = feed.items.clone();
    let (mut file_items, damaged) = match previous {
        Some(bytes) => match decode(&bytes)? {
            Some(saved) => {
                // A notice another writer appended while this snapshot was in memory (a failed
                // "always" save) isn't in it; keep it in the file, or the live run's next save
                // erases it. The live snapshot is not refreshed here: the notice appears when the
                // conversation is next read (a known limitation; live refresh is a separate UI
                // change). Nothing removes an Error item on purpose today: runs only add them,
                // plan updates drop Plan rows, and delivery projection drops withdrawn Ask rows.
                // This merge relies on that; a future writer that clears a failure row must
                // record the removal here, or the previous file's copy returns on every save.
                let kept_errors: Vec<FeedItem> = saved.iter().filter(|item| matches!(item, FeedItem::Error { .. })).cloned().collect();
                merge_submissions(root, &mut items, saved)?;
                let mut file_items = items.clone();
                // Keep the latest run event at the tail: TextDelta folds only into a streaming
                // Agent that is last, and a failed Finished adds its message unless an Error is
                // last. A notice goes just before the latest event, not after it.
                let at = file_items.len().saturating_sub(1);
                let missing: Vec<FeedItem> = kept_errors.into_iter().filter(|error| !file_items.contains(error)).collect();
                file_items.splice(at..at, missing);
                (file_items, None)
            }
            None => (items.clone(), Some(bytes)),
        },
        None => (items.clone(), None),
    };
    let backup = damaged.as_ref().map(|_| unused_backup_path(root)).transpose()?;
    if let Some(backup) = &backup {
        let notice =
            FeedItem::Error { message: DAMAGED_NOTICE.into(), remediation: Some(format!("The complete original is kept at {}.", backup.display())), log: None };
        for target in [&mut items, &mut file_items] {
            if let Some(item) = target.iter_mut().find(|item| matches!(item, FeedItem::Error { message, .. } if message == DAMAGED_NOTICE)) {
                *item = notice.clone();
            } else {
                target.insert(0, notice.clone());
            }
        }
    }
    let saved = Saved { version: FEED_VERSION, items: file_items };
    let json = serde_json::to_vec(&saved).map_err(|e| ToolError::internal(e.to_string()))?;
    if json.len() as u64 > max_bytes {
        return Err(ToolError::new(ErrorCode::OverLimit, "The conversation is too large to save safely. Its saved file is unchanged."));
    }
    if let Some((backup, bytes)) = backup.as_ref().zip(damaged.as_ref()) {
        keep_damaged(root, backup, bytes)?;
    }
    crate::project::write_atomic(&path, &json)?;
    feed.items = items;
    feed.damaged = None;
    #[cfg(unix)]
    std::fs::File::open(root).and_then(|file| file.sync_all()).map_err(|error| ToolError::io(root.display(), error))?;
    Ok(())
}

/// Choose a name without writing anything, so the final notice fits the save limit before a
/// recovery copy is made. The writer still uses `create_new` if another process takes the name.
fn unused_backup_path(root: &Path) -> Result<PathBuf, ToolError> {
    let dir = root.join(BACKUP_DIR);
    for _ in 0..64 {
        let id = BACKUP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = dir.join(format!("feed-{}-{id}.json", std::process::id()));
        match std::fs::symlink_metadata(&path) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(path),
            Ok(_) => continue,
            Err(error) => return Err(ToolError::io(path.display(), error)),
        }
    }
    Err(ToolError::new(ErrorCode::FileError, "Couldn't reserve a new conversation recovery copy. The original is unchanged."))
}

/// Keep one new, private copy. These are personal recovery files: never overwrite or delete an
/// existing entry, including a partial copy left by a failed write.
fn keep_damaged(root: &Path, path: &Path, bytes: &[u8]) -> Result<(), ToolError> {
    let dir = root.join(BACKUP_DIR);
    match std::fs::create_dir(&dir) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            if !std::fs::symlink_metadata(&dir).map_err(|e| ToolError::io(dir.display(), e))?.is_dir() {
                return Err(ToolError::invalid(format!("{} is not a recovery folder", dir.display())));
            }
        }
        Err(error) => return Err(ToolError::io(dir.display(), error)),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    let mut file = options.open(path).map_err(|error| ToolError::io(path.display(), error))?;
    file.write_all(bytes).and_then(|()| file.sync_all()).map_err(|e| {
        ToolError::io(path.display(), e).with_remediation("The original conversation is unchanged. The incomplete copy is kept at the reported path.")
    })?;
    #[cfg(unix)]
    for parent in [&dir, root] {
        std::fs::File::open(parent).and_then(|file| file.sync_all()).map_err(|e| ToolError::io(parent.display(), e))?;
    }
    Ok(())
}

/// Record an answer given while no run is going (straight into the saved feed). `request` is the
/// question, taken before it was answered: one the saved conversation doesn't have yet (posted
/// from outside a run) is added with its answer, rather than lost once it stops waiting (#176).
pub fn record_answer(ws: &Workspace, request: &Request, shown: &str) -> Result<(), ToolError> {
    let guard = ws.reserve()?;
    let mut feed = load_for_write_reserved(ws, &guard);
    if !feed.iter().any(|i| matches!(i, FeedItem::Ask { request: r, .. } if r.id == request.id)) {
        feed.push(FeedItem::Ask { request: request.clone(), answer: None, submission: None });
    }
    answered(&mut feed, &request.id, shown);
    save_reserved(&ws.root, &mut feed, &guard)
}

/// Persist the exact reply while the inbox owns its request lock. Failure is returned before
/// answer publication, so the waiting agent cannot consume words that were never saved.
pub(crate) fn record_submission(
    ws: &Workspace,
    request: &Request,
    shown: &str,
    submission: &str,
    guard: &crate::workspace::ProjectGuard,
) -> Result<(), ToolError> {
    let mut feed = load_for_write_reserved(ws, guard);
    if !feed.iter().any(|item| matches!(item, FeedItem::Ask { request: current, .. } if current.id == request.id)) {
        feed.push(FeedItem::Ask { request: request.clone(), answer: None, submission: None });
    }
    submitted(&mut feed, &request.id, shown, submission);
    save_reserved(&ws.root, &mut feed, guard)
}

/// Take the project's feed lock, creating the reserved inbox first. The returned file holds the
/// lock; dropping it releases it.
fn lock_feed(root: &Path) -> Result<std::fs::File, ToolError> {
    crate::inbox::ensure_dir(root)?;
    let path = root.join(FEED_LOCK);
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < std::time::Duration::from_secs(2) => {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another writer is saving this project's conversation.")
                    .with_remediation("Keep your reply and retry after that save finishes."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
}

/// Merge only receipt-bound answers, under the feed lock. Independent requests may have
/// loaded the same old feed; each save must retain the other one's already persisted words.
fn merge_submissions(root: &Path, items: &mut Vec<FeedItem>, saved: Vec<FeedItem>) -> Result<(), ToolError> {
    let inbox = Inbox::new(root.join("inbox"));
    for item in saved {
        let FeedItem::Ask { request, submission: Some(saved_id), .. } = &item else { continue };
        let Some(local) = items.iter_mut().find(|item| matches!(item, FeedItem::Ask { request: local, .. } if local.id == request.id)) else {
            items.push(item);
            continue;
        };
        let FeedItem::Ask { submission: local_id, .. } = local else { continue };
        if local_id.as_ref().is_none_or(|local_id| local_id == saved_id) {
            *local = item;
            continue;
        }
        let current = inbox.current_submission(&request.id)?;
        if current == *local_id {
            continue;
        }
        // A different staged receipt can belong to a retry whose feed save failed. It does
        // not supersede the reply already on disk. Keep that reply while retaining this
        // writer's other events, rather than making every later save fail on its stale row.
        *local = item;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inbox::RequestKind;
    use crate::workspace::TargetRef;

    // Existing format fixtures seed a writable value directly. Production writers retain load state.
    fn save(root: &Path, items: &[FeedItem]) -> Result<(), ToolError> {
        super::save(
            root,
            &mut LoadedFeed { items: items.to_vec(), not_loaded: None, damaged: None, identity: Some(Workspace::open(root)?.identity()?.clone()) },
        )
    }

    /// A notice appended while a live run's feed snapshot is open in memory is kept in the file
    /// when that snapshot saves, without refreshing the live snapshot; it appears on the next read.
    #[test]
    fn a_saved_notice_stays_in_the_file_until_the_next_read() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the conversation", TargetRef::None).unwrap();
        let mut live = load_for_write(&ws);
        live.push(FeedItem::Step { step: Step::Build, text: "building".into() });
        super::save(&ws.root, &mut live).unwrap();
        let mut snapshot = load_for_write(&ws);
        note_approval_not_saved(&ws, &ToolError::new(ErrorCode::TimedOut, "busy"));
        snapshot.push(FeedItem::Step { step: Step::Check, text: "checking".into() });
        super::save(&ws.root, &mut snapshot).unwrap();
        let saved = load(&ws);
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Step { text, .. } if text == "checking")), "{saved:?}");
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{saved:?}");
        assert!(matches!(saved.last(), Some(FeedItem::Step { text, .. }) if text == "checking"), "the latest run event stays at the tail: {saved:?}");
        assert!(
            !snapshot.items.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "the live snapshot isn't refreshed: {:?}",
            snapshot.items
        );
        let reopened = load_for_write(&ws);
        assert!(
            reopened.items.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))),
            "{:?}",
            reopened.items
        );
        assert!(matches!(reopened.items.last(), Some(FeedItem::Step { text, .. }) if text == "checking"), "{:?}", reopened.items);
    }

    /// The append reads the latest feed under its lock, so an event saved just before it stays.
    #[test]
    fn an_appended_notice_keeps_a_concurrent_event() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the conversation", TargetRef::None).unwrap();
        let mut concurrent = load_for_write(&ws);
        concurrent.push(FeedItem::Step { step: Step::Build, text: "building".into() });
        super::save(&ws.root, &mut concurrent).unwrap();
        note_approval_not_saved(&ws, &ToolError::new(ErrorCode::TimedOut, "busy"));
        let saved = load(&ws);
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Step { text, .. } if text == "building")), "{saved:?}");
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{saved:?}");
    }

    /// With no feed file yet, the append starts from the conversation rebuilt from the project,
    /// so the manifest history is not replaced by the notice alone.
    #[test]
    fn an_appended_notice_keeps_the_manifest_history() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the history", TargetRef::None).unwrap();
        assert!(!ws.root.join(FEED_FILE).exists(), "no feed saved yet");
        note_approval_not_saved(&ws, &ToolError::invalid("busy"));
        let saved = load(&ws);
        assert!(saved.iter().any(|item| matches!(item, FeedItem::User(UserItem::Text(text)) if text == "Keep the history")), "{saved:?}");
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("always for this project"))), "{saved:?}");
    }

    #[test]
    fn a_late_approval_notice_does_not_revive_a_deleted_project() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Old", "Keep the conversation", TargetRef::None).unwrap();
        ws.clone().delete().unwrap();
        note_approval_not_saved(&ws, &ToolError::new(ErrorCode::TimedOut, "busy"));
        assert!(!ws.root.join(FEED_FILE).exists());
        assert!(!ws.root.join(FEED_LOCK).exists());
        let replacement = Workspace::create_at(&ws.root, "New", "A different conversation", TargetRef::None, None).unwrap();
        note_approval_not_saved(&replacement, &ToolError::new(ErrorCode::TimedOut, "busy"));
        let saved = std::fs::read(replacement.root.join(FEED_FILE)).unwrap();
        note_approval_not_saved(&ws, &ToolError::new(ErrorCode::TimedOut, "old notice"));
        assert_eq!(std::fs::read(replacement.root.join(FEED_FILE)).unwrap(), saved);
    }

    #[test]
    fn a_failed_new_retry_does_not_block_a_stale_runs_later_events() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the conversation", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
        let answer = |text: &str| crate::inbox::Answer { text: Some(text.into()), ..Default::default() };
        let stage_saved = |text: &str| {
            inbox.answer_with(&id, &answer(text), text, |request, submission, guard| {
                record_submission(&ws, request, text, submission, guard.unwrap())?;
                Err(ToolError::invalid("Publication was interrupted."))
            })
        };
        assert!(stage_saved("Blue").is_err());
        let mut live = load_for_write(&ws);
        assert!(stage_saved("Green").is_err());
        let saved_reply = load(&ws).into_iter().find(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)).unwrap();
        assert!(matches!(&saved_reply, FeedItem::Ask { answer: Some(shown), .. } if shown == "Green"));
        assert!(inbox.answer_with(&id, &answer("Red"), "Red", |_, _, _| Err(ToolError::invalid("The new reply could not be saved."))).is_err());

        let event = FeedItem::Agent { text: "The run continued while the retry was pending.".into(), streaming: false };
        live.push(event.clone());
        super::save(&ws.root, &mut live).expect("a failed newer retry must not block later run events");
        for items in [&live.items, &load(&ws)] {
            assert!(items.contains(&saved_reply), "the already saved reply survives the stale writer");
            assert!(items.contains(&event), "unsaved run events are reconciled with the saved reply");
        }
        let mut displayed = live.items.clone();
        project_deliveries(&ws.root, &mut displayed);
        assert!(displayed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
        assert!(displayed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Green"))));

        inbox.answer_recorded(&ws, &id, &answer("Red"), "Red").unwrap();
        let saved = load(&ws);
        assert!(saved.contains(&event));
        assert!(saved.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: Some(shown), .. } if request.id == id && shown == "Red")));
    }

    #[test]
    fn delivery_notices_translate_templates_without_changing_saved_words() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the words", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Question {reply}", "", Vec::new(), true, None).unwrap();
        let shown = "Reply {question}";
        let answer = crate::inbox::Answer { text: Some(shown.into()), ..Default::default() };
        assert!(
            inbox
                .answer_with(&id, &answer, shown, |request, submission, guard| {
                    record_submission(&ws, request, shown, submission, guard.unwrap())?;
                    Err(ToolError::invalid("Publication was interrupted."))
                })
                .is_err()
        );
        let saved = std::fs::read(ws.root.join(FEED_FILE)).unwrap();
        for unreadable in [false, true] {
            if unreadable {
                std::fs::write(ws.inbox_dir().join(format!("{id}.delivery.json")), b"malformed receipt").unwrap();
            }
            let translated = for_display_with(&ws, |notice| match notice {
                DeliveryNotice::Unconfirmed { question, reply } => {
                    craft_anything_platform::text::fill("Saved reply: {reply}; question: {question}", &[("reply", reply), ("question", question)])
                }
                DeliveryNotice::Retry => "Translated retry guidance".into(),
                DeliveryNotice::ReadFailed { reason } => format!("Translated failure: {reason}"),
            });
            let (message, guidance) = translated
                .iter()
                .find_map(|item| match item {
                    FeedItem::Error { message, remediation, .. } if message.starts_with("Saved reply:") => Some((message, remediation.as_deref().unwrap())),
                    _ => None,
                })
                .expect("the projected notice uses the client's wording");
            assert_eq!(message, "Saved reply: Reply {question}; question: Question {reply}", "inserted user text remains literal");
            assert!(if unreadable { guidance.starts_with("Translated failure:") } else { guidance == "Translated retry guidance" });
            assert_eq!(std::fs::read(ws.root.join(FEED_FILE)).unwrap(), saved, "translation never changes the saved reply or receipt identity");
            if unreadable {
                assert_eq!(std::fs::read(ws.inbox_dir().join(format!("{id}.delivery.json"))).unwrap(), b"malformed receipt");
            }
            assert!(translated.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
        }
    }

    #[test]
    fn a_live_delivery_projection_never_reads_a_replacement_project() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the original conversation", TargetRef::None).unwrap();
        let mut items = load(&ws);
        let before = items.clone();
        Workspace::open(&ws.root).unwrap().delete().unwrap();
        let replacement = Workspace::create(d.path(), "x", "Replacement conversation", TargetRef::None).unwrap();
        Inbox::for_project(&replacement, replacement.inbox_dir()).post(RequestKind::Question, "Replacement question", "", Vec::new(), true, None).unwrap();

        assert!(project_deliveries_for(&ws, &mut items, |notice| notice.english()).is_err());
        assert_eq!(items, before, "an old live feed must not acquire the replacement's questions");
    }

    #[test]
    fn a_project_replaced_during_delivery_projection_keeps_the_original_items() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep the original reply", TargetRef::None).unwrap();
        let inbox = Inbox::for_project(&ws, ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Original question", "", Vec::new(), true, None).unwrap();
        let answer = crate::inbox::Answer { text: Some("Original reply".into()), ..Default::default() };
        assert!(
            inbox
                .answer_with(&id, &answer, "Original reply", |request, submission, guard| {
                    record_submission(&ws, request, "Original reply", submission, guard.unwrap())?;
                    Err(ToolError::invalid("Publication was interrupted."))
                })
                .is_err()
        );
        let mut items = load(&ws);
        let before = items.clone();
        let mut replaced = false;
        let projected = project_deliveries_for(&ws, &mut items, |notice| {
            if !replaced {
                replaced = true;
                Workspace::open(&ws.root).unwrap().delete().unwrap();
                let replacement = Workspace::create(d.path(), "x", "Replacement conversation", TargetRef::None).unwrap();
                Inbox::for_project(&replacement, replacement.inbox_dir())
                    .post(RequestKind::Question, "Replacement question", "", Vec::new(), true, None)
                    .unwrap();
            }
            notice.english()
        });
        assert!(replaced, "the project changed after reading the original staged reply");
        assert!(projected.is_err());
        assert_eq!(items, before, "a failed projection must not partly rewrite the live feed");
    }

    #[cfg(unix)]
    #[test]
    fn live_delivery_projection_follows_its_owner_after_an_alias_changes_or_disappears() {
        let d = tempfile::tempdir().unwrap();
        let original = Workspace::create(d.path(), "original", "Original conversation", TargetRef::None).unwrap();
        let replacement = Workspace::create(d.path(), "replacement", "Replacement conversation", TargetRef::None).unwrap();
        let original_question =
            Inbox::for_project(&original, original.inbox_dir()).post(RequestKind::Question, "Original question", "", Vec::new(), true, None).unwrap();
        Inbox::for_project(&replacement, replacement.inbox_dir()).post(RequestKind::Question, "Replacement question", "", Vec::new(), true, None).unwrap();
        let alias = d.path().join("selected");
        std::os::unix::fs::symlink(&original.root, &alias).unwrap();
        let selected = Workspace::open(&alias).unwrap();
        std::fs::remove_file(&alias).unwrap();

        for retargeted in [false, true] {
            if retargeted {
                std::os::unix::fs::symlink(&replacement.root, &alias).unwrap();
            }
            let mut items = Vec::new();
            project_deliveries_for(&selected, &mut items, |notice| notice.english()).unwrap();
            assert!(items.iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == original_question)));
            assert!(!items.iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.title == "Replacement question")));
        }
    }

    #[test]
    fn an_unusable_inbox_does_not_redirect_the_feed_lock_or_replace_history() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Keep my conversation", TargetRef::None).unwrap();
        let original = br#"{"version":5,"items":[{"User":"Keep this conversation"}]}"#;
        let path = ws.root.join(FEED_FILE);
        std::fs::write(&path, original).unwrap();
        let mut loaded = load_for_write(&ws);
        loaded.push(FeedItem::Paused);
        let before = loaded.items.clone();
        std::fs::remove_dir_all(ws.inbox_dir()).unwrap();
        std::fs::write(ws.inbox_dir(), b"An unexpected record").unwrap();
        assert!(super::save(&ws.root, &mut loaded).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(std::fs::read(ws.inbox_dir()).unwrap(), b"An unexpected record");
        assert_eq!(loaded.items, before);

        #[cfg(unix)]
        {
            std::fs::remove_file(ws.inbox_dir()).unwrap();
            let outside = d.path().join("outside");
            std::fs::create_dir(&outside).unwrap();
            std::os::unix::fs::symlink(&outside, ws.inbox_dir()).unwrap();
            assert!(super::save(&ws.root, &mut loaded).is_err());
            assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0, "a linked inbox cannot receive our lock");
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(loaded.items, before);
        }
    }

    #[test]
    fn an_unreadable_feed_stays_read_only_after_it_is_repaired() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        std::fs::create_dir(&path).unwrap();
        let mut loaded = load_for_write(&ws);
        std::fs::remove_dir(&path).unwrap();
        let repaired = br#"{"version":5,"items":[{"User":"Keep this conversation"}]}"#;
        std::fs::write(&path, repaired).unwrap();
        loaded.push(FeedItem::Paused);
        assert!(super::save(&ws.root, &mut loaded).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), repaired);
    }

    #[test]
    fn damaged_bytes_are_kept_and_the_copy_is_reported_before_replacement() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        let original = b"{\"version\":5,\"items\":[\xff\x00";
        std::fs::write(&path, original).unwrap();
        let dir = ws.root.join(BACKUP_DIR);
        std::fs::create_dir(&dir).unwrap();
        let personal = dir.join("personal-notes.txt");
        std::fs::write(&personal, "Keep my notes").unwrap();
        let mut loaded = load_for_write(&ws);
        loaded.push(FeedItem::Paused);
        super::save(&ws.root, &mut loaded).unwrap();
        let backup = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).find(|p| p != &personal).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), original);
        assert_eq!(std::fs::read_to_string(&personal).unwrap(), "Keep my notes");
        assert!(
            load(&ws).iter().any(|item| matches!(item, FeedItem::Error { remediation: Some(message), .. } if message.contains(&backup.display().to_string())))
        );
        super::save(&ws.root, &mut loaded).unwrap();
        assert_eq!(std::fs::read_dir(dir).unwrap().count(), 2, "ordinary saves do not make more backups");
    }

    #[test]
    fn a_failed_backup_does_not_replace_the_source_or_claim_success() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        let original = b"broken bytes";
        std::fs::write(&path, original).unwrap();
        let blocked = ws.root.join(BACKUP_DIR);
        std::fs::write(&blocked, "An existing personal file").unwrap();
        let mut loaded = load_for_write(&ws);
        let before = loaded.items.clone();
        assert!(super::save(&ws.root, &mut loaded).is_err());
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert_eq!(loaded.items, before);
        assert_eq!(std::fs::read_to_string(&blocked).unwrap(), "An existing personal file");
        std::fs::remove_file(blocked).unwrap();
        super::save(&ws.root, &mut loaded).unwrap();
        assert_ne!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn oversized_save_retries_leave_damaged_bytes_without_recovery_copies() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        let mut loaded = load_for_write(&ws);
        let original = b"broken conversation";
        std::fs::write(&path, original).unwrap();
        let before = loaded.items.clone();
        let without_path = serde_json::to_vec(&Saved { version: FEED_VERSION, items: before.clone() }).unwrap().len() as u64;
        let dir = ws.root.join(BACKUP_DIR);

        // The original items fit; adding the complete recovery path is what exceeds the limit.
        // Use a small limit to exercise the real save path without a 64 MiB fixture.
        for _ in 0..2 {
            assert_eq!(save_with_limit(&ws.root, &mut loaded, without_path).unwrap_err().code, ErrorCode::OverLimit);
            assert!(!dir.exists(), "a rejected save must not create a recovery folder or copy");
            assert_eq!(std::fs::read(&path).unwrap(), original);
            assert_eq!(loaded.items, before);
        }

        std::fs::create_dir(&dir).unwrap();
        let personal = dir.join("personal-notes.txt");
        std::fs::write(&personal, "Keep my notes").unwrap();
        assert_eq!(save_with_limit(&ws.root, &mut loaded, without_path).unwrap_err().code, ErrorCode::OverLimit);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        assert_eq!(std::fs::read_to_string(&personal).unwrap(), "Keep my notes");

        super::save(&ws.root, &mut loaded).unwrap();
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 2, "a later valid save keeps exactly one complete copy");
        let backup = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).find(|p| p != &personal).unwrap();
        assert_eq!(std::fs::read(backup).unwrap(), original);
        assert_ne!(std::fs::read(path).unwrap(), original);
    }

    #[test]
    fn a_damaged_feed_replaced_elsewhere_must_be_loaded_again() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        std::fs::write(&path, "damaged").unwrap();
        let mut loaded = load_for_write(&ws);
        let repaired = br#"[{"User":"Recovered elsewhere"}]"#;
        std::fs::write(&path, repaired).unwrap();
        assert_eq!(super::save(&ws.root, &mut loaded).unwrap_err().code, ErrorCode::FileChanged);
        assert_eq!(std::fs::read(path).unwrap(), repaired);
        assert!(!ws.root.join(BACKUP_DIR).exists());
    }

    #[test]
    fn oversized_and_newer_feeds_cannot_be_replaced_by_fallback_history() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Fallback", TargetRef::None).unwrap();
        let path = ws.root.join(FEED_FILE);
        std::fs::File::create(&path).unwrap().set_len(MAX_FEED_BYTES + 1).unwrap();
        let mut loaded = load_for_write(&ws);
        assert_eq!(super::save(&ws.root, &mut loaded).unwrap_err().code, ErrorCode::OverLimit);
        assert_eq!(std::fs::metadata(&path).unwrap().len(), MAX_FEED_BYTES + 1);
        let future = br#"{"version":999,"items":{"future":"shape"}}"#;
        std::fs::write(&path, future).unwrap();
        let mut loaded = load_for_write(&ws);
        assert_eq!(super::save(&ws.root, &mut loaded).unwrap_err().code, ErrorCode::NotSupported);
        assert_eq!(std::fs::read(path).unwrap(), future);
        assert!(!ws.root.join(BACKUP_DIR).exists());
    }

    #[test]
    fn file_formats_doc_lists_current_manifest_and_feed_versions() {
        let doc = include_str!("../../../docs/file-formats.md");
        let manifest = format!("`MANIFEST_VERSION` = {} ", crate::workspace::MANIFEST_VERSION);
        let feed = format!("`FEED_VERSION` = {} ", FEED_VERSION);
        assert!(doc.contains(&manifest), "docs/file-formats.md must list {manifest}");
        assert!(doc.contains(&feed), "docs/file-formats.md must list {feed}");
    }

    #[test]
    fn history_rebuilds_from_the_manifest() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "x", "Clone it", TargetRef::None).unwrap();
        ws.manifest.checks.push(CheckResult { similarity: Some(70.0), ..CheckResult::new(CheckResult::WEB_VISUAL, 1, true, "") });
        ws.manifest.last_reply = "Built a page.".into();
        ws.save().unwrap();
        Inbox::new(ws.inbox_dir()).post(RequestKind::Question, "Blue or red?", "", vec![], true, None).unwrap();
        let f = history(&ws);
        assert!(matches!(&f[0], FeedItem::User(r) if r.text() == "Clone it"));
        assert!(matches!(f.last(), Some(FeedItem::Ask { answer: None, .. })), "pending questions come back");
        assert_eq!(f.len(), 4);
    }

    /// #2814: a project saved before checks were numbered (two checks of round 1, both without a
    /// number in craft.json and feed.json) opens with each card numbered by its place.
    #[test]
    fn checks_saved_before_they_were_numbered_get_their_places() {
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "x", "Clone it", TargetRef::None).unwrap();
        let round = [CheckResult::new(CheckResult::BUILD, 1, true, "Build succeeded."), CheckResult::new("mechanics", 1, true, "All there.")];
        ws.manifest.checks.extend(round.iter().cloned());
        ws.save().unwrap();
        assert!(!std::fs::read_to_string(ws.root.join(crate::workspace::MANIFEST)).unwrap().contains("\"number\""), "saved as an older build would");
        save(&ws.root, &round.iter().cloned().map(FeedItem::Check).collect::<Vec<_>>()).unwrap();
        let ws = Workspace::open(&ws.root).unwrap();
        assert_eq!(ws.manifest.checks.iter().map(|c| c.number).collect::<Vec<_>>(), [1, 2]);
        let numbers = |feed: &[FeedItem]| feed.iter().filter_map(|i| if let FeedItem::Check(c) = i { Some(c.number) } else { None }).collect::<Vec<_>>();
        assert_eq!(numbers(&load(&ws)), [1, 2], "the saved feed's cards");
        assert_eq!(numbers(&history(&ws)), [1, 2], "a feed rebuilt from craft.json");
    }

    #[test]
    fn a_prompt_keeps_its_pictures_with_it() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Clone it", TargetRef::None).unwrap();
        let pictures = vec![ws.root.join("attachments/picture-1.png"), ws.root.join("attachments/picture-2.webp")];
        save(&ws.root, &[FeedItem::User(UserItem::new("Make it blue".into(), pictures.clone()))]).unwrap();
        let loaded = load(&ws);
        assert!(matches!(&loaded[0], FeedItem::User(u) if u.text() == "Make it blue" && u.pictures() == pictures.as_slice()));
        // A prompt with no pictures is still saved as the plain string older feeds hold.
        save(&ws.root, &[FeedItem::User(UserItem::new("Add tags".into(), Vec::new()))]).unwrap();
        let raw: Value = serde_json::from_slice(&std::fs::read(ws.root.join(FEED_FILE)).unwrap()).unwrap();
        assert_eq!(raw["items"][0]["User"], "Add tags");
        assert!(raw["items"][0]["User"].is_string());
    }

    /// #504: a plan card can be folded, the steps stay in the conversation, and a folded plan stays
    /// folded after a restart. A file from before folding (version 3) still shows its plan.
    #[test]
    fn a_folded_plan_stays_folded_and_its_steps_are_kept() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "A game", TargetRef::None).unwrap();
        let steps = vec![PlanStep { text: "Lay out the arena".into(), doing: "Laying out the arena".into(), status: PlanStatus::Doing }];
        save(&ws.root, &[FeedItem::User(UserItem::Text("A game".into())), FeedItem::Plan(steps.clone())]).unwrap();
        assert!(visible_plan(&load(&ws)).is_some(), "the plan shows before it's folded");
        assert!(dismiss_plan_saved(&ws).unwrap(), "the plan folds");
        let folded = load(&ws);
        assert!(visible_plan(&folded).is_none(), "folded after a restart too");
        assert!(folded.iter().any(|i| matches!(i, FeedItem::Plan(p) if p == &steps)), "the steps are kept");
        assert!(!dismiss_plan_saved(&ws).unwrap(), "folding again changes nothing");
        save(&ws.root, &[FeedItem::User(UserItem::Text("Hi".into()))]).unwrap();
        assert!(!dismiss_plan_saved(&ws).unwrap(), "a conversation with no plan has nothing to fold");
        std::fs::write(ws.root.join(FEED_FILE), br#"{"version":3,"items":[{"Plan":[{"text":"Lay out","doing":"Laying out","status":"Doing"}]}]}"#).unwrap();
        assert!(visible_plan(&load(&ws)).is_some(), "a version 3 plan still shows");
    }

    /// #504: a step marked stopped when a run ended stays in the saved conversation (it's part of
    /// the plan card's data, not a display flourish).
    #[test]
    fn a_stopped_step_is_kept_across_saves() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "A game", TargetRef::None).unwrap();
        let steps = vec![
            PlanStep { text: "Lay out the arena".into(), doing: "Laying out the arena".into(), status: PlanStatus::Done },
            PlanStep { text: "Add the snake".into(), doing: "Adding the snake".into(), status: PlanStatus::Stopped },
            PlanStep { text: "Keep score".into(), doing: "Keeping score".into(), status: PlanStatus::Todo },
        ];
        save(&ws.root, &[FeedItem::User(UserItem::Text("A game".into())), FeedItem::Plan(steps)]).unwrap();
        let loaded = load(&ws);
        assert!(matches!(visible_plan(&loaded), Some(p) if p.iter().any(|s| s.status == PlanStatus::Stopped)));
    }

    #[test]
    fn older_files_load_answers_are_kept_and_newer_files_are_left_alone() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "x", "Clone it", TargetRef::None).unwrap();
        save(&ws.root, &[FeedItem::User(UserItem::Text("Clone it".into())), FeedItem::Agent { text: "Done.".into(), streaming: true }]).unwrap();
        assert!(matches!(load(&ws).as_slice(), [FeedItem::User(_), FeedItem::Agent { streaming: false, .. }]), "nothing streams after a restart");
        let raw: Value = serde_json::from_slice(&std::fs::read(ws.root.join(FEED_FILE)).unwrap()).unwrap();
        assert_eq!(raw["version"], FEED_VERSION);
        // A feed saved before versioning (the bare list) still loads.
        std::fs::write(ws.root.join(FEED_FILE), br#"[{"User":"Old request"}]"#).unwrap();
        assert!(matches!(load(&ws).as_slice(), [FeedItem::User(r)] if r.text() == "Old request"));
        // Answers given with no run going are saved too.
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Blue or red?", "", vec![], true, None).unwrap();
        let question = inbox.pending().into_iter().find(|r| r.id == id).unwrap();
        inbox.answer(&id, &crate::inbox::Answer { choice: Some("Blue".into()), ..Default::default() }).unwrap();
        record_answer(&ws, &question, "Blue").unwrap();
        assert!(std::fs::read_to_string(ws.root.join(FEED_FILE)).unwrap().contains("\"Blue\""));
        // #176: one the saved conversation never had (posted from outside a run, answered before
        // anything saved it) is kept with its answer, once, and still after the inbox forgets it.
        save(&ws.root, &[FeedItem::User(UserItem::Text("Clone it".into()))]).unwrap();
        let id = inbox.post(RequestKind::Question, "Which scope?", "", vec![], true, None).unwrap();
        let question = inbox.pending().into_iter().find(|r| r.id == id).unwrap();
        inbox.answer(&id, &crate::inbox::Answer { choice: Some("Minimal".into()), ..Default::default() }).unwrap();
        let _ = std::fs::remove_file(inbox.dir().join(format!("{id}.request.json")));
        let _ = std::fs::remove_file(inbox.dir().join(format!("{id}.answer.json")));
        record_answer(&ws, &question, "Minimal").unwrap();
        let asks =
            |f: &[FeedItem]| f.iter().filter(|i| matches!(i, FeedItem::Ask { request, answer: Some(a), .. } if request.id == id && a == "Minimal")).count();
        assert_eq!(asks(&load(&ws)), 1, "kept with its answer");
        record_answer(&ws, &question, "Minimal").unwrap();
        assert_eq!(asks(&load(&ws)), 1, "not twice");
        // One from a newer Craft Anything is shown as far as we can, never written over.
        let newer = br#"{"version":99,"items":[{"User":"From the future"}],"extra":1}"#;
        std::fs::write(ws.root.join(FEED_FILE), newer).unwrap();
        assert!(save(&ws.root, &[FeedItem::User(UserItem::Text("x".into()))]).is_err());
        assert_eq!(std::fs::read(ws.root.join(FEED_FILE)).unwrap(), newer);
    }
}
