//! One record for each HTTP call to an API backend. Recording never fails the call.

use crate::model::{Stop, Usage};
use craft_anything_engine::ai_requests::{self, AiRequest, RequestResult, RequestType};
use craft_anything_engine::journal;
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::Mutex;
use std::collections::{BTreeMap, VecDeque};
use std::path::PathBuf;
use std::sync::PoisonError;
use std::time::{Duration, Instant};

const RATE_WINDOW: Duration = Duration::from_secs(60);
/// The tests share one table, so there it holds enough that theirs don't push each other out.
const KEPT: usize = if cfg!(test) { 10_000 } else { 50 };

/// One table for the whole process, so every chat, build and worker on a backend counts together.
static TABLE: Mutex<Table> = Mutex::new(Table { starts: BTreeMap::new(), newest: None, finished: VecDeque::new(), open: BTreeMap::new(), next: 0 });

#[derive(Debug)]
struct Table {
    starts: BTreeMap<String, VecDeque<Instant>>,
    newest: Option<String>,
    finished: VecDeque<AiRequest>,
    open: BTreeMap<u64, Open>,
    next: u64,
}

#[derive(Debug)]
struct Open {
    request: InProgress,
    stop: Option<Stop>,
}

impl Table {
    fn show(&mut self, backend: &str, progress: Progress, since: Instant, stop: Option<Stop>) -> Shown {
        self.next = self.next.wrapping_add(1);
        self.open.insert(self.next, Open { request: InProgress { backend: backend.to_string(), progress, since }, stop });
        Shown(self.next)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Progress {
    Held,
    NoReply,
    Receiving,
    /// It failed, and Craft Anything sends it again at this time. `refused`: with HTTP 429.
    Retry {
        at: Instant,
        refused: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InProgress {
    pub backend: String,
    pub progress: Progress,
    pub since: Instant,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Delay {
    pub backend: String,
    pub progress: Progress,
    /// The time left before a retry, otherwise the time the delay has lasted.
    pub seconds: u64,
}

/// An entry among the requests in progress, there until this is dropped.
#[derive(Debug)]
pub struct Shown(u64);

impl Shown {
    fn set(&self, progress: Progress) {
        if let Some(entry) = table().open.get_mut(&self.0) {
            entry.request.progress = progress;
        }
    }
}

impl Drop for Shown {
    fn drop(&mut self) {
        table().open.remove(&self.0);
    }
}

pub(crate) fn held(backend: &str) -> Shown {
    table().show(backend, Progress::Held, Instant::now(), None)
}

pub(crate) fn retry_at(backend: &str, at: Instant, refused: bool) -> Shown {
    table().show(backend, Progress::Retry { at, refused }, Instant::now(), None)
}

fn table() -> craft_anything_platform::sync::MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The requests of this process to API backends. Other apps and processes aren't in it.
#[derive(Debug, Clone, PartialEq)]
pub struct Live {
    pub newest: Option<String>,
    /// For each backend that sent a request: how many started in the 60 seconds before.
    pub rates: BTreeMap<String, usize>,
    pub finished: Vec<AiRequest>,
    pub in_progress: Vec<InProgress>,
}

impl Live {
    /// The delay to show: a coming retry after HTTP 429 first, then the one that began first.
    pub fn delay(&self, now: Instant) -> Option<Delay> {
        let refused = |r: &InProgress| matches!(r.progress, Progress::Retry { refused: true, .. });
        let first = self.in_progress.iter().filter(|r| r.progress != Progress::Receiving).min_by_key(|r| (!refused(r), r.since))?;
        let seconds = match first.progress {
            Progress::Retry { at, .. } => at.saturating_duration_since(now).as_millis().div_ceil(1000),
            _ => now.saturating_duration_since(first.since).as_millis() / 1000,
        };
        Some(Delay { backend: first.backend.clone(), progress: first.progress, seconds: u64::try_from(seconds).unwrap_or(u64::MAX) })
    }
}

pub fn live(now: Instant) -> Live {
    let table = table();
    let within = |at: &&Instant| **at <= now && now.duration_since(**at) < RATE_WINDOW;
    Live {
        newest: table.newest.clone(),
        rates: table.starts.iter().map(|(backend, at)| (backend.clone(), at.iter().filter(within).count())).collect(),
        finished: table.finished.iter().cloned().collect(),
        // A stopped request can still wait for its server, but nobody waits for it.
        in_progress: table.open.values().filter(|open| !open.stop.as_ref().is_some_and(Stop::is_stopped)).map(|open| open.request.clone()).collect(),
    }
}

#[derive(Debug, Clone, Default)]
pub struct Tag {
    pub request_type: RequestType,
    pub retry: bool,
    pub held: Duration,
    pub project: Option<PathBuf>,
    /// The captured build owner, kept until recording finishes. A path alone cannot authorize
    /// writing into a project that was deleted or replaced while its request was in flight.
    pub project_identity: Option<craft_anything_engine::workspace::ProjectIdentity>,
}

impl Tag {
    pub fn of(request_type: RequestType) -> Tag {
        Tag { request_type, ..Tag::default() }
    }

    pub fn new_request(&self, request_type: RequestType) -> Tag {
        Tag { request_type, retry: false, held: Duration::ZERO, ..self.clone() }
    }

    pub fn again(&self) -> Tag {
        Tag { retry: true, held: Duration::ZERO, ..self.clone() }
    }

    pub fn held_for(&self, more: Duration) -> Tag {
        Tag { held: self.held.saturating_add(more), ..self.clone() }
    }
}

/// The send functions take `Option<Count>`: `None` is a call that isn't counted.
#[derive(Debug, Clone, Copy)]
pub struct Count<'a> {
    pub backend: &'a str,
    pub model: &'a str,
    pub tag: &'a Tag,
    pub stop: Option<&'a Stop>,
}

impl<'a> Count<'a> {
    /// `None` for a client with no backend name.
    pub(crate) fn of(backend: &'a Option<String>, model: &'a str, tag: &'a Tag) -> Option<Count<'a>> {
        backend.as_deref().map(|backend| Count { backend, model, tag, stop: None })
    }
}

/// Which token counts the service sent.
#[derive(Debug, Clone, Copy, Default)]
pub struct Said {
    pub input: bool,
    pub output: bool,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Reported {
    pub input: Option<u64>,
    pub output: Option<u64>,
}

impl Reported {
    /// `Usage::input_tokens` leaves out the cached ones, so they are added back.
    pub(crate) fn from_usage(usage: Usage, said: Said) -> Reported {
        let input = usage.input_tokens.saturating_add(usage.cache_read_tokens).saturating_add(usage.cache_write_tokens);
        Reported { input: said.input.then_some(input), output: said.output.then_some(usage.output_tokens) }
    }
}

/// Records itself once: when finished, or as failed if dropped first.
#[derive(Debug)]
pub struct Call {
    open: Option<Box<Sent>>,
}

#[derive(Debug)]
struct Sent {
    record: AiRequest,
    project: Option<PathBuf>,
    project_identity: Option<craft_anything_engine::workspace::ProjectIdentity>,
    sent: Instant,
    shown: Shown,
    stop: Option<Stop>,
}

impl Call {
    pub(crate) fn start(count: Option<Count<'_>>) -> Call {
        let open = count.map(|c| {
            let (_, date, time) = journal::now_utc();
            let record = AiRequest {
                started: format!("{date}T{time}Z"),
                backend: c.backend.to_string(),
                model: c.model.to_string(),
                request_type: c.tag.request_type,
                retry: c.tag.retry,
                held_ms: millis(c.tag.held),
                first_data_ms: None,
                first_text_ms: None,
                total_ms: 0,
                result: RequestResult::Failed,
                status: None,
                retry_after_secs: None,
                input_tokens: None,
                output_tokens: None,
            };
            let mut table = table();
            // Taken under the lock, so each backend's starts stay in time order.
            let sent = Instant::now();
            let starts = table.starts.entry(record.backend.clone()).or_default();
            while starts.front().is_some_and(|at| sent.saturating_duration_since(*at) >= RATE_WINDOW) {
                starts.pop_front();
            }
            starts.push_back(sent);
            table.newest = Some(record.backend.clone());
            let stop = c.stop.cloned();
            let shown = table.show(&record.backend, Progress::NoReply, sent, stop.clone());
            Box::new(Sent { record, project: c.tag.project.clone(), project_identity: c.tag.project_identity.clone(), sent, shown, stop })
        });
        Call { open }
    }

    pub(crate) fn retried(&mut self) {
        if let Some(open) = &mut self.open {
            open.record.retry = true;
        }
    }

    pub(crate) fn answered(&mut self, status: u16) {
        if let Some(open) = &mut self.open {
            open.record.status = Some(status);
        }
    }

    pub(crate) fn first_data(&mut self) {
        if let Some(open) = &mut self.open
            && open.record.first_data_ms.is_none()
        {
            open.record.first_data_ms = Some(millis(open.sent.elapsed()));
            open.shown.set(Progress::Receiving);
        }
    }

    pub(crate) fn first_text(&mut self) {
        if let Some(open) = &mut self.open {
            open.record.first_text_ms.get_or_insert(millis(open.sent.elapsed()));
        }
    }

    pub(crate) fn retry_after(&mut self, secs: u64) {
        if let Some(open) = &mut self.open {
            open.record.retry_after_secs = Some(secs);
        }
    }

    pub(crate) fn tokens(&mut self, reported: Reported) {
        if let Some(open) = &mut self.open {
            open.record.input_tokens = reported.input;
            open.record.output_tokens = reported.output;
        }
    }

    pub(crate) fn finish<T>(mut self, result: &Result<T, ToolError>) {
        let status = self.open.as_ref().and_then(|open| open.record.status);
        let refused = status == Some(429);
        // After a stop, a send or a read can fail in its own way. A refusal stays one.
        let stopped =
            self.open.as_ref().is_some_and(|open| open.stop.as_ref().is_some_and(Stop::is_stopped)) && status.is_none_or(|status| (200..300).contains(&status));
        let how = match result {
            Ok(_) => RequestResult::Success,
            Err(e) if e.code == ErrorCode::Cancelled || stopped => RequestResult::Stopped,
            Err(e) if refused => {
                // Some services give the time only in their message.
                if let Some(open) = &mut self.open
                    && open.record.retry_after_secs.is_none()
                {
                    open.record.retry_after_secs = crate::failure::retry_after(&e.message);
                }
                RequestResult::RateLimited
            }
            Err(_) => RequestResult::Failed,
        };
        self.close(how);
    }

    fn close(&mut self, result: RequestResult) {
        let Some(open) = self.open.take() else { return };
        let Sent { mut record, project, project_identity, sent, shown, .. } = *open;
        drop(shown);
        record.result = result;
        record.total_ms = millis(sent.elapsed());
        // Listed first: the journal write can wait for another writer of the day file.
        let mut table = table();
        table.finished.push_front(record.clone());
        table.finished.truncate(KEPT);
        drop(table);
        if let Some(identity) = project_identity {
            // Reserve only for the final write, never while waiting for the backend. An old
            // build still appears in the live table but cannot recreate or adopt another project.
            keep_project_request(identity, record);
        } else if let Some(root) = project {
            ai_requests::record(&root, &record);
        }
    }
}

/// A copy can briefly own the project after the request has finished. Retain that final record
/// in this process until the same owner is writable; a gone owner never falls back to its path.
fn keep_project_request(identity: craft_anything_engine::workspace::ProjectIdentity, record: AiRequest) {
    let save = move || {
        let _project = identity.reserve()?;
        ai_requests::record(identity.root(), &record);
        Ok::<(), ToolError>(())
    };
    match save() {
        Ok(()) => {}
        Err(error) if error.code == ErrorCode::TimedOut => {
            let worker = std::thread::Builder::new().name("request-journal".into()).spawn(move || {
                loop {
                    match save() {
                        Ok(()) => break,
                        Err(error) if error.code == ErrorCode::TimedOut => continue,
                        Err(error) => {
                            log::warn!("couldn't keep a deferred project request: {}", error.message);
                            break;
                        }
                    }
                }
            });
            if let Err(error) = worker {
                log::warn!("couldn't retain the pending request journal entry: {error}");
            }
        }
        Err(error) => log::warn!("couldn't keep a project request: {}", error.message),
    }
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

impl Drop for Call {
    fn drop(&mut self) {
        self.close(RequestResult::Failed);
    }
}
