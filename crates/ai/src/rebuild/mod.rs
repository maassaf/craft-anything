//! The rebuild workflow: study a target, have a coding agent build it in the workspace's `app/`
//! folder, check the build against the target, and refine — asking the person when needed.
//!
//! ```text
//! Study   website: web_site_open + web_site_capture → capture/   (screenshots, blueprint, HTML)
//!         local:   triage (+ app graph for JS apps)  → capture/README.md
//! Build   the coding agent (an agent CLI such as Claude Code) works in the workspace with our
//!         MCP server; edits outside app/ and unusual commands ask the person (core_action_approve),
//!         questions arrive as cards (core_person_ask). Both go through the workspace inbox.
//! Check   website: serve app/dist on loopback, capture it the same way, compare screenshots
//!         (layout similarity per width). Other stacks: the build must succeed.
//! Refine  measured differences go back to the agent, up to `max_rounds`.
//! ```
//!
//! Everything runs on one worker thread; the UI drains [`RunEvent`]s with [`RebuildRun::poll`].
//!
//! Modules: `kinds` (what is made: [`TargetKind`]s and [`Check`]s), `study`, `brief` (the builder's prompts), `check`,
//! `locate` (what to study in a local target) and `output` (what a build produced).

use crate::cli_agents::{Builder, CliSpec};
use crate::{AgentEvent, AiHub, BackendKind, Conversation, Role};
use craft_anything_engine::inbox::{Answer, Inbox, InboxDir, Request};
use craft_anything_engine::project::{Project, Purpose};
use craft_anything_engine::questions::AskedQuestion;
use craft_anything_engine::workspace::progress::{AppFingerprintCache, BuildProgress};
use craft_anything_engine::workspace::{CheckResult, ProjectUsage, Status, TargetRef, Workspace};
use craft_anything_engine::{CallOptions, Caller, CancelToken, Engine, ToolOutput};
use craft_anything_engines::game;
use craft_anything_evidence::{ErrorCode, ToolError};
pub use craft_anything_platform::serve::StaticServer;
use craft_anything_platform::serve::serve_dir;
use craft_anything_platform::sync::Mutex;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Arc, PoisonError};
use std::time::{Duration, Instant};

pub mod activity;
mod brief;
mod check;
pub mod feed;
mod kept_check;
pub mod kinds;
pub mod ledger;
pub mod limits;
mod locate;
mod long_step;
pub mod notes;
mod output;
pub mod project;
pub mod question;
mod queued_request;
pub mod runs;
pub mod self_check;
#[cfg(test)]
mod snapshot_tests;
mod spending;
pub mod stacks;
pub mod stand_in;
mod study;
#[cfg(test)]
mod tests;
pub mod tools;

use brief::*;
pub use kinds::{
    AppKind, BriefCx, BuildCheck, Check, CheckCx, CheckStop, DetectCx, GameKind, KindRegistry, KindWords, MechanicsCheck, TargetKind, WebVisualCheck,
    WebsiteKind,
};
pub use locate::game_folder;
use locate::*;
use output::*;
pub use output::{built_program, launch, site_dir};
pub use runs::{RunSet, Started, Stopped, keep_queue_moving};
pub use stand_in::StandIns;

pub use craft_anything_engine::workspace::Step;

/// What the UI shows, in order.
#[derive(Debug, Clone, PartialEq)]
pub enum RunEvent {
    /// A stage started (with a plain-words line on what's happening).
    Step { step: Step, text: String },
    /// Something from the coding agent (text, tool calls, errors).
    Agent(AgentEvent),
    /// The result of the usage save for the turn that follows: the attempt its tally belongs to,
    /// or none when that turn's save failed. Sent immediately before the turn's `TurnDone`.
    TurnUsage { attempt: Option<u64> },
    /// The run saved usage.json while no turn was ending (periodically or at the end); `attempt`
    /// is the saved latest-run tally's attempt. These saves never identify a turn.
    UsageSaved { attempt: Option<u64> },
    /// A note the person added while it worked, now read by the agent (as the feed shows it),
    /// with the pictures attached to it (their copies in the project).
    Note { shown: String, pictures: Vec<PathBuf> },
    /// A question or approval waiting for the person.
    Ask(Request),
    /// A check finished.
    Checked(CheckResult),
    /// The build can be previewed here.
    Preview(String),
    Finished {
        ok: bool,
        message: String,
        /// The person paused it: not a failure.
        paused: bool,
    },
}

/// Called after each event a run sends, so a window draws it at once instead of checking on a
/// timer.
#[derive(Clone, Default)]
pub struct Wake(Option<Arc<dyn Fn() + Send + Sync>>);

impl Wake {
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Wake {
        Wake(Some(Arc::new(f)))
    }

    fn call(&self) {
        if let Some(f) = &self.0 {
            f();
        }
    }
}

impl std::fmt::Debug for Wake {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() { "Wake(set)" } else { "Wake(none)" })
    }
}

/// Options for one run.
#[derive(Debug, Clone)]
pub struct RunOptions {
    /// The agent backend by name; `None` picks the Builder role, else the first agent app.
    pub backend: Option<String>,
    /// A follow-up request on an existing build (skips Study).
    pub message: Option<String>,
    /// How the person's message is shown in the project's feed (it can differ from `message`,
    /// which carries attachment paths). `None` adds nothing to the feed.
    pub shown: Option<String>,
    /// The pictures attached to `shown` (their copies in the project), so the feed keeps them
    /// with the message for Up to bring back.
    pub shown_pictures: Vec<PathBuf>,
    /// Waiting notes already included in `message`, with their saved identities. Other waiting
    /// notes must still be delivered, including after a queued request is restored.
    pub carried_notes: Vec<notes::Carried>,
    /// Pick up a build whose last run stopped part-way (paused, the app closed, the computer
    /// stopped): Study isn't repeated when it was done, and an agent with a saved session is
    /// told to carry on rather than given the brief again. A run with no message on a project
    /// whose builder has already worked does the same, so "Try again" never starts over.
    pub continuing: bool,
    /// Refinement rounds after the first build (each fixes what the last check found).
    pub max_rounds: u32,
    /// Stop refining once the build looks at least this alike (percent).
    pub good_enough: f64,
    pub beginner: bool,
    /// The kinds of thing this run can make (website, app, game, and any a fork registers).
    pub kinds: KindRegistry,
    /// How each coding agent is driven (Claude Code, Codex, Gemini CLI, and any a fork registers).
    pub adapters: crate::cli_agents::AgentAdapters,
    /// Told after each event (the app repaints).
    pub wake: Wake,
    /// The run's mode when the caller knows it and the session may be busy (a tool starts a run).
    /// A free session is read first; this is the fallback while it is held; the saved settings
    /// are the last fallback.
    pub clean_room: Option<bool>,
    /// When the person made the request: a stop of Ghidra after it holds even if the run starts
    /// later (it waited in the queue, or for a key store). Set when the options are made.
    pub asked: std::time::SystemTime,
}

impl Default for RunOptions {
    fn default() -> Self {
        RunOptions {
            backend: None,
            message: None,
            shown: None,
            shown_pictures: Vec::new(),
            carried_notes: Vec::new(),
            continuing: false,
            max_rounds: 6,
            good_enough: 90.0,
            beginner: true,
            kinds: KindRegistry::built_in(),
            adapters: Default::default(),
            wake: Wake::default(),
            clean_room: None,
            asked: std::time::SystemTime::now(),
        }
    }
}

/// Something the person added while a run works, until the agent reads it.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    /// Unique in this process, so the app can take a note back.
    pub id: u64,
    /// What the agent reads.
    pub text: String,
    /// How it appears in the project's feed.
    pub shown: String,
    /// The pictures attached to it (their copies in the project), for the feed's history.
    pub pictures: Vec<PathBuf>,
    /// The Just-ask answers the note's hand-over file carries (see [`RebuildRun::add_note`]), so
    /// they're marked told when the builder reads the note or when the after-turn path sends it.
    /// The raw note text stays in [`text`](Self::text), so a later run filters them by its mode.
    pub questions: Vec<AskedQuestion>,
    /// When the person added it: a note from before they stopped Ghidra doesn't start it again.
    pub added: std::time::SystemTime,
}

/// The note text with the latest Just-ask answers this mode may show. `skip` holds answers an
/// earlier waiting note already carries, so two notes don't repeat the same ones.
fn note_with_just_asked(text: String, ws: &Workspace, clean_room: bool, skip: &[AskedQuestion]) -> (String, Vec<AskedQuestion>) {
    let asked: Vec<AskedQuestion> =
        craft_anything_engine::questions::untold(ws, !clean_room).into_iter().filter(|q| !skip.iter().any(|s| same_question(s, q))).collect();
    if asked.is_empty() {
        return (text, asked);
    }
    (format!("{}{text}", just_asked(&asked)), asked)
}

/// A note is a new request, so Ghidra may be used again if the person stopped it before adding
/// the newest of `notes` (#948). A failed removal leaves it off, which the built-in engine
/// covers, so it's only logged.
fn resume_ghidra<'a>(ws: &Workspace, notes: impl IntoIterator<Item = &'a Note>) {
    let Some(asked) = notes.into_iter().filter(|n| !n.text.trim().is_empty()).map(|n| n.added).max() else { return };
    let_ghidra_run_again(&ws.root, asked);
}

/// A request made at `asked` (a message or a note): Ghidra may be used again for `project` if the
/// person stopped it before then (#948). Neither kind of request fails when that can't be done (the
/// stop's lock is busy, a file can't be removed): Ghidra stays off, the built-in engine covers it,
/// and it's logged.
fn let_ghidra_run_again(project: &std::path::Path, asked: std::time::SystemTime) {
    if let Err(e) = craft_anything_engine::tools::deep::resume_for(project, asked) {
        log::warn!("couldn't let Ghidra be used again for this project: {e}");
    }
}

fn same_question(a: &AskedQuestion, b: &AskedQuestion) -> bool {
    a.at_ms == b.at_ms && a.question == b.question
}

/// A conversation the project kept: in this run's mode, in the other mode, or both.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
struct KeptHistory {
    /// A conversation is kept for this run's mode.
    in_mode: bool,
    /// A conversation is kept for the other mode (a saved session or a transcript).
    elsewhere: bool,
}

/// Whether a run without a new request is carrying on work already under way in this mode.
/// `history_in_mode` says the project has a conversation kept for this mode (an API transcript or
/// a coding agent's session); one from the other mode isn't carried on, so the run studies again.
fn is_carrying_on(opts: &RunOptions, history_in_mode: bool) -> bool {
    history_in_mode && (opts.continuing || opts.message.is_none())
}

/// Whether the project's `capture/` was made in this run's mode. A capture with no recorded mode
/// (a failed study, or one copied in) isn't usable: the run studies again. A capture from before
/// the mode was kept was recorded as Deep by the version-5 migration, like a saved session.
pub(super) fn capture_in_mode(ws: &Workspace, deep: bool) -> bool {
    ws.capture_dir().exists() && ws.manifest.capture_deep == Some(deep)
}

/// The mode a run starts in: the session's when it can be read, else the run's own choice, else
/// the saved setting. Shared with the queue, so it and the run agree about the capture.
pub(super) fn run_deep_mode(hub: &AiHub, opts: &RunOptions) -> bool {
    !hub.engine
        .try_session()
        .map(|s| s.clean_room())
        .or(opts.clean_room)
        .unwrap_or_else(|| !craft_anything_engine::Settings::load_from(&hub.settings_path()).deep_mode)
}

/// Whether a run starts by studying: its capture isn't from this mode, or the project's kept
/// conversation is for the other mode. A capture from the other mode must not be handed to this
/// run's builder. A follow-up with no conversation at all studies when the capture isn't usable;
/// with a usable one it keeps the old no-study path.
fn starts_with_study(opts: &RunOptions, kept: KeptHistory, usable_capture: bool) -> bool {
    !usable_capture || (!kept.in_mode && (opts.message.is_none() || kept.elsewhere))
}

/// A running (or finished) rebuild.
pub struct RebuildRun {
    rx: Receiver<RunEvent>,
    stop: CancelToken,
    inbox: Inbox,
    running: Arc<AtomicBool>,
    preview: Arc<Mutex<Option<StaticServer>>>,
    /// What the person added while it works; the agent reads them at its next step.
    notes: Arc<Mutex<Vec<Note>>>,
    /// The mode this run started in, so a note carries only the Just-ask answers that mode may see.
    clean_room: bool,
    /// The project's conversation, kept in its folder.
    feed: Arc<Mutex<feed::FeedLog>>,
    pub root: PathBuf,
    started: Instant,
    activity: Arc<activity::Activity>,
}

/// The worker-capable part of a run used for saving and publishing replies. Cloning it does
/// not move the run's event receiver or perform filesystem I/O.
#[derive(Clone)]
pub struct AnswerSender {
    inbox: Inbox,
    feed: Arc<Mutex<feed::FeedLog>>,
    root: PathBuf,
}

impl AnswerSender {
    /// Save the shown words before publishing the complete answer, returning its identity.
    pub fn answer_as(&self, id: &str, answer: &Answer, shown: &str) -> Result<String, ToolError> {
        self.inbox.answer_with(id, answer, shown, |request, submission| {
            self.feed.lock().unwrap_or_else(PoisonError::into_inner).persist_submission(request, shown, submission)
        })
    }

    /// Project a clone on a worker. Release the in-memory mutex before reading receipt files.
    pub fn display_feed(&self) -> Vec<feed::FeedItem> {
        let mut items = self.feed.lock().unwrap_or_else(PoisonError::into_inner).items().to_vec();
        feed::project_deliveries(&self.root, &mut items);
        items
    }
}

/// A new attempt must not show the previous run's Try again line. Clear only a readable record
/// with one; a missing or unreadable usage.json is left alone. Both `RunSet::start` and a direct
/// `RebuildRun::start` call this before they can refuse the attempt. A reset that fails is
/// returned, so the attempt is refused instead of starting with the old line still saved.
fn clear_last_run(root: &Path) -> Result<(), ToolError> {
    let Some(previous) = ProjectUsage::read(root).known() else { return Ok(()) };
    if previous.last_run.is_none() {
        return Ok(());
    }
    ProjectUsage::update(root, |u| u.last_run = None).map(|_| ())
}

impl RebuildRun {
    /// Start a run on a worker thread. Fails fast (before any work) when no coding agent is set up.
    pub fn start(hub: &AiHub, ws: Workspace, mut opts: RunOptions) -> Result<RebuildRun, ToolError> {
        // The CLI and one-off callers come straight here, without a RunSet. Clear before any
        // refusal, so a start that can't begin doesn't show the last run's line.
        clear_last_run(&ws.root)?;
        // The project as it is now. A run that waited in the queue, or one started as the project's
        // last run was ending, holds a copy from before that run's last saves (its session), and
        // everything below, the worker's saves included, works from this copy.
        let ws = Workspace::open(&ws.root).unwrap_or(ws);
        let queued = queued_request::restore(&ws, &mut opts)?;
        let run = Self::start_prepared(hub, ws.clone(), opts)?;
        queued_request::finished(&ws, queued.as_ref());
        Ok(run)
    }

    /// Start the snapshot already prepared by `RunSet`, which owns its queued-request cleanup.
    /// Reading the saved request again here could retire a newer request than the one starting.
    fn start_prepared(hub: &AiHub, mut ws: Workspace, opts: RunOptions) -> Result<RebuildRun, ToolError> {
        let cfg = hub.config();
        let entry = builder_backend(&cfg, opts.backend.as_deref().or_else(|| project_builder(&cfg, &ws)))?;
        // The person's choice of mode is a session setting. A run that waited its turn uses the mode
        // now, not the one when it was queued; a tool holds the session while it starts a run, so it
        // passes the mode instead, and the saved settings are the last fallback.
        let run_deep = run_deep_mode(hub, &opts);
        let clean_room = !run_deep;
        // A study is only carried on in the mode it was made in. A session kept in the other mode
        // may have read inside the original, and its capture must not be handed to this run.
        let saved_in_mode = ws.builder_session_in(run_deep);
        let transcript_in_mode = crate::context::load(&ws.transcript_path(), run_deep).is_some();
        let kept_without_api = KeptHistory {
            in_mode: saved_in_mode || transcript_in_mode,
            elsewhere: (ws.manifest.agent_session.is_some() && !saved_in_mode) || (ws.transcript_path().is_file() && !transcript_in_mode),
        };
        // From the same read of the settings as the builder, so a change between two reads can't
        // pair one entry's name with another's settings.
        let extractor_entry = cfg.roles.get(crate::config::role_key(Role::Extractor)).and_then(|n| cfg.get(n)).filter(|b| b.config.enabled).cloned();
        // Every run works in an engine of its own, in the mode it starts in. The app's session points
        // at one project at a time, so a run working in it beside another would send its files,
        // journal and asset spending to the other's project.
        let run_hub = hub.for_a_run(run_deep);
        let hub = &run_hub;
        // An API backend builds with our own agent loop and the Build tools; its conversation is
        // kept in the project and continued by follow-ups (a fresh build starts a new one).
        // Our own loop on an API key holds each request to the project's spending limit (R5.3).
        let gate = spending::key_billed(&entry.config).then(|| ledger::SpendGate::new(&ws.root));
        let api = match entry.config.kind {
            BackendKind::AgentCli => None,
            _ => {
                // A run carrying on keeps its transcript, so `ApiConversation::resumed` can tell
                // the run which conversation it continues. Only a genuinely fresh build (no
                // continuation and no study kept in this mode) starts a new one.
                let continuing = opts.continuing || (opts.message.is_none() && kept_without_api.in_mode);
                // A new conversation the person asked for (#2436) starts without the transcript,
                // as a fresh build does; the run says so and briefs it from the project.
                if ws.manifest.fresh_conversation || (!continuing && !ws.capture_dir().exists()) {
                    let _ = std::fs::remove_file(ws.transcript_path());
                }
                Some(hub.start_builder(&entry, opts.beginner, Some(ws.transcript_path()), run_deep, Some(notes::notes_dir(&ws.inbox_dir())), gate.clone())?)
            }
        };
        // A chosen extractor (an API backend, e.g. Kimi K3) takes a game's files out after a fresh
        // study; the run only uses it in Deep mode on a game (see Worker::extract).
        let fresh = opts.message.is_none() || !capture_in_mode(&ws, run_deep);
        let extractor = match extractor_entry {
            Some(e) if fresh && e.config.kind != BackendKind::AgentCli && !clean_room => {
                let _ = std::fs::remove_file(ws.root.join(EXTRACT_TRANSCRIPT));
                // Held against the same limit, by the builder's gate or one of its own.
                let held = gate.clone().or_else(|| spending::key_billed(&e.config).then(|| ledger::SpendGate::new(&ws.root)));
                Some((e.config.name.clone(), hub.start_extractor(&e, opts.beginner, Some(ws.root.join(EXTRACT_TRANSCRIPT)), held.clone())?, held))
            }
            _ => None,
        };
        let (tx, rx) = std::sync::mpsc::channel();
        let stop = CancelToken::default();
        let running = Arc::new(AtomicBool::new(true));
        let preview: Arc<Mutex<Option<StaticServer>>> = Arc::default();
        let notes: Arc<Mutex<Vec<Note>>> = Arc::default();
        let inbox = Inbox::new(ws.inbox_dir());
        // Notes an earlier run never handed over (the app closed while they waited, #1620) wait for
        // this run's builder; their old files go before the app can add any to this one.
        let carried = if opts.message.as_ref().is_some_and(|message| !message.trim().is_empty()) { opts.carried_notes.as_slice() } else { &[] };
        let left = notes::take_uncarried(&notes::notes_dir(&ws.inbox_dir()), carried);
        craft_anything_engine::inbox::clear_activity(&ws.inbox_dir());
        if !left.is_empty() {
            left_notes_are_a_request(&mut ws);
        }
        let root = ws.root.clone();
        // The project's conversation: the run keeps it in the folder as it goes.
        let feed = Arc::new(Mutex::new(feed::FeedLog::open(&ws)));
        if let Some(shown) = opts.shown.clone() {
            feed.lock().unwrap_or_else(PoisonError::into_inner).push(feed::FeedItem::User(feed::UserItem::new(shown, opts.shown_pictures.clone())));
        }
        let ctx = Worker {
            wake: opts.wake.clone(),
            engine: hub.engine.clone(),
            tx,
            stop: stop.clone(),
            preview: preview.clone(),
            seen: HashSet::new(),
            inbox: inbox.clone(),
            editor: None,
            notes: notes.clone(),
            feed: feed.clone(),
            assets: false,
            usage: Some(UsageClock { root: root.clone(), since: Instant::now(), started: false, pending_turns: Vec::new() }),
            self_check: None,
            reset_progress_after_notes: false,
            taken_in_turn: Vec::new(),
            keys: hub.keys.clone(),
            kept_checks: Mutex::default(),
            long_step: Default::default(),
            spend: Default::default(),
            gate,
        };
        let r2 = running.clone();
        let key_store = hub.keys.clone();
        std::thread::Builder::new()
            .name("rebuild".into())
            .spawn(move || {
                let mut ctx = ctx;
                let mut ws = ws;
                // A clone can run for hours: keep the computer from sleeping until it ends.
                let awake = craft_anything_platform::keep_awake();
                let _here = self_check::BuildingHere::new(&ws.root);
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    ctx.load_asset_keys(&key_store);
                    ctx.run(&mut ws, entry, api, extractor, kept_without_api, &opts)
                }));
                let (ok, message, paused) = run_outcome(result, &mut ws);
                ctx.record_usage(None);
                // The CLI can exit as soon as it sees completion: release the helper while its
                // supervisor threads are still available to stop it.
                drop(awake);
                ctx.emit(RunEvent::Finished { ok, message, paused });
                r2.store(false, Ordering::SeqCst);
            })
            .map_err(|e| ToolError::internal(e.to_string()))?;
        let activity = feed.lock().unwrap_or_else(PoisonError::into_inner).activity();
        let run = RebuildRun { rx, stop, inbox, running, preview, notes, clean_room, feed, root, started: Instant::now(), activity };
        run.restore_left(left);
        Ok(run)
    }

    /// Notes an earlier run left, waiting again with files of their own: the builder takes them at
    /// its next step or after its turn, and a run that ends first hands them to the next one, as
    /// with any note. Each keeps the time it was added, so one from before a stop doesn't undo it.
    fn restore_left(&self, left: Vec<notes::Left>) {
        for n in left {
            let added = n.added.unwrap_or_else(std::time::SystemTime::now);
            self.add_note_at(n.text, n.shown, n.pictures, added);
        }
    }

    /// Add something while it works; the agent reads it at its next step, and only then does it
    /// join the feed (as `shown`, with `pictures`). Returns its id, to take it back with `unsend`
    /// until then.
    ///
    /// The hand-over file also carries the latest Just-ask answers this mode may show, so a
    /// hand-over that bypasses the next message (Claude Code's tool hook) still has the context.
    /// The in-memory text stays raw, and the answers are marked told only when the note is read or
    /// sent.
    pub fn add_note(&self, text: String, shown: String, pictures: Vec<PathBuf>) -> u64 {
        self.add_note_at(text, shown, pictures, std::time::SystemTime::now())
    }

    /// [`Self::add_note`] for a note the person added at `added` (one an earlier run left).
    fn add_note_at(&self, text: String, shown: String, pictures: Vec<PathBuf>, added: std::time::SystemTime) -> u64 {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let id = NEXT.fetch_add(1, Ordering::Relaxed);
        let mut file_text = text.clone();
        let mut questions = Vec::new();
        if !text.trim().is_empty() {
            // A note already waiting carries what it carries; this one adds only what's new.
            let waiting: Vec<AskedQuestion> = {
                let notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
                notes.iter().flat_map(|n| n.questions.iter().cloned()).collect()
            };
            if let Ok(ws) = Workspace::open(&self.root) {
                (file_text, questions) = note_with_just_asked(file_text, &ws, self.clean_room, &waiting);
            }
        }
        // Also left for an agent that takes notes at its next step; without it, after the turn.
        // The in-memory note keeps the raw text: if a later run takes it, that run filters the
        // answers by its own mode instead of inheriting this run's.
        let left = notes::Left { text: text.clone(), shown: shown.clone(), pictures: pictures.clone(), added: Some(added) };
        if let Err(e) = notes::hand_over(&notes::notes_dir(self.inbox.dir()), id, &file_text, Some(&left)) {
            log::warn!("A note waits for the builder's turn to end: {}", e.message);
        }
        self.notes.lock().unwrap_or_else(PoisonError::into_inner).push(Note { id, text, shown, pictures, questions, added });
        id
    }

    /// The notes still waiting for the agent, oldest first.
    pub fn waiting(&self) -> Vec<Note> {
        self.notes.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Take back a note the agent hasn't read yet; `None` once it has.
    pub fn unsend(&self, id: u64) -> Option<Note> {
        let mut notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
        let i = notes.iter().position(|n| n.id == id)?;
        let dir = notes::notes_dir(self.inbox.dir());
        // Taking its file back first means the agent can't claim it after this.
        if !notes::take_back(&dir, id) && notes::was_read(&dir, id) {
            return None;
        }
        Some(notes.remove(i))
    }

    /// How many notes are still waiting for the agent.
    pub fn queued(&self) -> usize {
        self.notes.lock().unwrap_or_else(PoisonError::into_inner).len()
    }

    /// Notes the agent never got to (the run ended first), to send as the next message. Their
    /// raw text leaves the Just-ask answers to the next run's own mode and message.
    pub fn take_notes(&self) -> Vec<Note> {
        std::mem::take(&mut *self.notes.lock().unwrap_or_else(PoisonError::into_inner))
    }

    pub fn poll(&mut self) -> Vec<RunEvent> {
        self.rx.try_iter().collect()
    }

    /// The project's conversation as the run has it now, for showing a project that is already
    /// building. Events not yet polled are in it, so they're dropped from the queue.
    pub fn feed_now(&mut self) -> Vec<feed::FeedItem> {
        let feed = self.feed.lock().unwrap_or_else(PoisonError::into_inner);
        while self.rx.try_recv().is_ok() {}
        feed.items().to_vec()
    }

    /// A UI snapshot that never waits for a writer holding the in-memory feed during a save.
    /// Retry on a later frame when busy; no events are drained until the snapshot is obtained.
    /// The returned events already appear in the items: apply their nonvisual bookkeeping
    /// exactly once, without replaying them into the displayed conversation.
    pub fn try_snapshot(&mut self) -> Option<(Vec<feed::FeedItem>, Vec<RunEvent>)> {
        let feed = match self.feed.try_lock() {
            Ok(feed) => feed,
            Err(std::sync::TryLockError::Poisoned(error)) => error.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        let items = feed.items().to_vec();
        let events = self.rx.try_iter().collect();
        Some((items, events))
    }

    /// Answer a question or approval card.
    pub fn answer(&self, id: &str, answer: &Answer) -> Result<(), ToolError> {
        self.answer_as(id, answer, &answer.as_text()).map(|_| ())
    }

    /// Answer a card; `shown` is how the answer appears in the project's feed.
    pub fn answer_as(&self, id: &str, answer: &Answer, shown: &str) -> Result<String, ToolError> {
        self.answer_sender().answer_as(id, answer, shown)
    }

    pub fn answer_sender(&self) -> AnswerSender {
        AnswerSender { inbox: self.inbox.clone(), feed: self.feed.clone(), root: self.root.clone() }
    }

    pub fn stop(&self) {
        self.stop.cancel();
    }

    pub fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst)
    }

    /// When it began working (a queued run begins when its turn comes).
    pub fn started(&self) -> Instant {
        self.started
    }

    /// How long since the run last had anything to say. Cheap: safe to read while drawing.
    pub fn quiet_for(&self) -> Duration {
        self.activity.quiet_for()
    }

    /// What it's on now. Cheap: safe to read while drawing.
    pub fn activity_now(&self) -> activity::ActivityNow {
        self.activity.now()
    }

    /// How many lines of its activity are at hand for [`RebuildRun::activity_lines`].
    pub fn activity_len(&self) -> usize {
        self.activity.len()
    }

    /// Some of its latest activity. Cheap: safe to read while drawing.
    pub fn activity_lines(&self, range: std::ops::Range<usize>) -> Vec<activity::ActivityLine> {
        self.activity.lines_in(range)
    }

    /// The file with all of it.
    pub fn activity_log(&self) -> PathBuf {
        self.root.join(craft_anything_engine::workspace::ACTIVITY_LOG)
    }

    pub fn preview_url(&self) -> Option<String> {
        self.preview.lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(StaticServer::url)
    }
}

impl Drop for RebuildRun {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

/// Serve a workspace's built site for previewing (without running the workflow).
pub fn preview(ws: &Workspace) -> Result<StaticServer, ToolError> {
    let site = site_dir(&ws.app_dir()).ok_or_else(|| {
        ToolError::new(ErrorCode::NotFound, "There's no built website to show yet.").with_remediation("Ask for a rebuild, or open the project folder.")
    })?;
    serve_dir(&site).map_err(|e| ToolError::io(site.display(), e))
}

/// Deep mode on a program requires decompiling, so a build turn that ends without the builder
/// ever having decompiled in this project gets [`DECOMPILE_FIRST`] (once per run). A decompile in
/// an earlier run counts: each request from the person starts a new run.
fn needs_decompile_reminder(deep: bool, manifest: &craft_anything_engine::workspace::Manifest) -> bool {
    deep && matches!(manifest.target, TargetRef::Local { .. }) && !manifest.decompiled
}

struct Worker {
    /// Told after each event.
    wake: Wake,
    engine: Arc<Engine>,
    tx: Sender<RunEvent>,
    stop: CancelToken,
    preview: Arc<Mutex<Option<StaticServer>>>,
    seen: HashSet<String>,
    inbox: Inbox,
    /// The game engine's editor for this run (Unity, Unreal or Godot stacks).
    editor: Option<PathBuf>,
    notes: Arc<Mutex<Vec<Note>>>,
    feed: Arc<Mutex<feed::FeedLog>>,
    /// An asset provider's key is set up (or a ComfyUI server, which needs none), so the builder can
    /// generate pictures and 3D models if the project allows it.
    assets: bool,
    /// Where this run adds its working time, tokens and cost (`None` in tests that don't build).
    usage: Option<UsageClock>,
    /// The kind and bar the builder's own checks (`rebuild_check`) are judged by, once known.
    self_check: Option<(Arc<dyn kinds::TargetKind>, f64)>,
    /// A hook consumed a new request; persist its reset only after the builder finishes.
    reset_progress_after_notes: bool,
    /// Notes the builder's hook took during the turn under way. If that turn ends with its
    /// conversation lost or too long, they go to the new one (review of #2043).
    taken_in_turn: Vec<Note>,
    /// The backends' stored keys, for an agent CLI that asks the host to authenticate (Devin).
    keys: crate::keys::KeyStore,
    /// The last check round in which everything worked, kept while nothing it looks at changes.
    kept_checks: Mutex<kept_check::KeptChecks>,
    /// When a builder step that is still running is named in the feed (#2429).
    long_step: long_step::LongStepLimits,
    /// What the spending limit needs to know beside usage.json (#399).
    spend: spending::SpendWatch,
    /// The hold on the spending limit our own API loops take request by request (R5.3), for a
    /// builder billed to an API key; `None` for any other.
    gate: Option<Arc<ledger::SpendGate>>,
}

/// The project a run records its usage in, and when it last did.
struct UsageClock {
    root: PathBuf,
    since: Instant,
    /// This run has recorded a builder turn, so later turns add to its tally. Until then, the
    /// first turn replaces any tally a failed reset left behind.
    started: bool,
    /// Builder turns whose save failed. Their tokens were lost with that save; their reported
    /// prices and whether each was an estimate are kept for the next save that works. One entry
    /// per failed turn, so recovery adds exactly the turns that were lost.
    pending_turns: Vec<FailedTurn>,
}

/// What a failed builder turn reported about its price, kept until a save works.
struct FailedTurn {
    /// The reported cost, or `None` when the turn reported no price. `Some(0.0)` is a reported
    /// zero, not an unknown price.
    cost_usd: Option<f64>,
    /// The cost was the coding agent's estimate at API prices, not a key's charge.
    estimate: bool,
}

impl UsageClock {
    fn pending(&self) -> bool {
        !self.pending_turns.is_empty()
    }
}

/// How often a long agent turn saves the time worked so far, so a crash loses little of it.
const USAGE_FLUSH: Duration = Duration::from_secs(60);

/// How long a turn that ends early waits for the session to show what its finished tools wrote.
const LEAVING_REFRESH_WAIT: Duration = Duration::from_secs(2);

/// Said when a coding agent on an API key that takes no cap of its own starts a build (R5.3).
/// Said when a coding agent runs over SSH on a project with a spending limit (R5.3).
const REMOTE_UNHELD: &str = "This builder runs on another computer over SSH, where Craft Anything doesn't check whether it uses an API key, so this project's spending limit doesn't hold it.";

const BETWEEN_TURNS: &str = "This builder uses an API key, so what it reports spending counts against this project's spending limit. It is checked between the builder's turns, so one turn may go over the limit.";

/// How long a card about the spending limit waits for the person before the build stops.
const SPENDING_WAIT: Duration = Duration::from_secs(30 * 60);
/// Cards about the spending limit one builder turn may show before the build stops.
const SPENDING_CARDS: usize = 2;
/// How long a card about the project's build limits waits for the person before the build stops,
/// and how many times it is shown again after Change before the build stops without starting.
const LIMITS_WAIT: Duration = Duration::from_secs(30 * 60);
const LIMITS_CARDS: usize = 3;

/// How often one turn is tried again at a rate limit before the build stops (#2379). Each try of a
/// coding agent can cost tokens, so it ends even when the service never says the limit can't lift.
const RATE_LIMIT_TRIES: u64 = 15;
const TRANSIENT_RETRIES: u64 = 3;
/// Tries at a rate limit that wait only as long as the service asks; later ones wait at least as
/// long as without its advice, so a service asking for a second doesn't use the tries up at once.
const RATE_LIMIT_ADVISED: u64 = 3;
/// The longest wait, in seconds, between tries at a rate limit unless the service asks for more.
const RATE_LIMIT_WAIT: u64 = 5 * 60;

/// Record `e` in the feed, send it and wake the window, under one lock.
fn emit_event(feed: &Mutex<feed::FeedLog>, tx: &Sender<RunEvent>, wake: &Wake, e: RunEvent) {
    let mut feed = feed.lock().unwrap_or_else(PoisonError::into_inner);
    feed.record_and_send(e, tx);
    drop(feed);
    wake.call();
}

/// The sessions saved Claude Code `--resume`/`-r` arguments name, in order.
fn configured_resumes(args: &[String]) -> Vec<&str> {
    let mut out = Vec::new();
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--resume" || arg == "-r" {
            if let Some(id) = rest.next() {
                out.push(id.as_str());
            }
        } else if let Some(id) = arg.strip_prefix("--resume=") {
            out.push(id);
        }
    }
    out
}

/// Whether saved Claude Code arguments ask for the most recent conversation (`-c`/`--continue`).
fn configured_continues(args: &[String]) -> bool {
    args.iter().any(|a| a == "--continue" || a == "-c")
}

/// Refuse saved Claude Code arguments that would continue the project's Deep session in Clean
/// room: a `--resume` of its id or a `--continue`/`-c` of the latest conversation bypasses the
/// mode filter and carries what that session read.
fn refuse_deep_session_reuse_in_clean_room(ws: &Workspace, model: &str, args: &[String], deep: bool) -> Result<(), ToolError> {
    if deep || !crate::cli_agents::adapter_for(model).ids().contains(&"claude-code") {
        return Ok(());
    }
    let Some(saved) = ws.manifest.agent_session_for(model).filter(|_| ws.manifest.agent_session_deep.unwrap_or(true)) else {
        return Ok(());
    };
    if configured_resumes(args).contains(&saved) {
        return Err(ToolError::new(
            ErrorCode::BadSettings,
            format!("The saved Claude Code arguments resume session {saved}, which was saved in Deep mode, so this Clean room run is refused: that session may have read inside the original."),
        )
        .with_remediation(format!("Remove `--resume {saved}` from the Claude Code backend's extra arguments (config.toml), or run this in Deep mode.")));
    }
    if configured_continues(args) {
        return Err(ToolError::new(
            ErrorCode::BadSettings,
            "The saved Claude Code arguments continue the most recent conversation, which may be this project's Deep session, so this Clean room run is refused: that session may have read inside the original.",
        )
        .with_remediation("Remove `--continue`/`-c` from the Claude Code backend's extra arguments (config.toml), or run this in Deep mode."));
    }
    Ok(())
}

impl Worker {
    /// Add the time worked since the last record (and an agent turn's tokens and reported cost)
    /// to the project's usage.json. A question can add its own cost at the same time; a failure is
    /// logged and the build carries on. A run that keeps no record (as in tests) returns without
    /// writing.
    ///
    /// Each save adds its own turn to the file, so what a key was billed for a turn whose save
    /// failed is kept in [`spending::SpendWatch::unsaved_billed_usd`] for the spending limit, and
    /// the turn's report (its price and whether it was an estimate) is kept in
    /// [`UsageClock::pending_turns`]. A later save that works adds every failed turn once; their
    /// tokens were lost, so the counts are marked incomplete. A reported `$0.00` stays distinct
    /// from a turn that reported no price.
    fn record_usage(&mut self, turn: Option<&AgentEvent>) {
        let Some(clock) = self.usage.as_mut() else { return };
        let pending = clock.pending();
        let is_turn = matches!(turn, Some(AgentEvent::TurnDone { .. }));
        let first_turn = is_turn && !clock.started && !pending;
        let clear_unstarted = turn.is_none() && !clock.started && !pending;
        let ms = u64::try_from(clock.since.elapsed().as_millis()).unwrap_or(u64::MAX);
        clock.since = Instant::now();
        let unsaved = self.spend.unsaved_billed_usd;
        let root = clock.root.clone();
        let save = || {
            ProjectUsage::update(&root, |u| {
                u.work_ms = u.work_ms.saturating_add(ms);
                if pending {
                    // Recover every failed turn before a current turn, so a current TurnDone
                    // appends instead of replacing them. Their tokens were lost with the failed
                    // saves, so the tally says the counts are incomplete. If no turn of this run
                    // was saved yet, this is its first recovery: drop an older run's line.
                    if !clock.started {
                        u.last_run = None;
                    }
                    for failed in &clock.pending_turns {
                        u.run_tally().add_turn(0, 0, true, failed.cost_usd, failed.estimate);
                        u.add_turn(0, 0, failed.cost_usd, failed.estimate);
                    }
                    u.tokens_incomplete = true;
                }
                if let Some(AgentEvent::TurnDone { input_tokens, output_tokens, tokens_unknown, cost_usd, cost_is_estimate, .. }) = turn {
                    u.add_run_turn(*input_tokens, *output_tokens, *tokens_unknown, *cost_usd, *cost_is_estimate, first_turn);
                } else if clear_unstarted {
                    // A reset that failed before the run must not leave an old line under this run
                    // when it ends without a builder turn.
                    u.last_run = None;
                }
                if unsaved > 0.0 && !pending {
                    // A bill with no failed turn recorded (an older path) still belongs only in
                    // the project totals: it is not a builder turn of this run.
                    u.add_turn(0, 0, Some(unsaved), false);
                    u.tokens_incomplete = true;
                }
            })
        };
        // A finished turn's cost replaces the reservations its requests left in the ledger (R5.3),
        // when its saved report carries one.
        let saved = match (&self.gate, turn) {
            (Some(gate), Some(t)) => gate.recorded_with(spending::reported_cost(t).is_some(), save),
            _ => save(),
        };
        match saved {
            Ok(attempt) => {
                self.spend.unsaved_billed_usd = 0.0;
                let recovered = clock.pending();
                clock.pending_turns.clear();
                if first_turn || recovered {
                    clock.started = true;
                }
                if is_turn {
                    self.emit(RunEvent::TurnUsage { attempt });
                } else {
                    self.emit(RunEvent::UsageSaved { attempt });
                }
            }
            Err(e) => {
                log::warn!("Couldn't save the project's usage in {}: {}", clock.root.display(), e.message);
                if is_turn {
                    if let Some(AgentEvent::TurnDone { cost_usd, cost_is_estimate, .. }) = turn {
                        clock.pending_turns.push(FailedTurn { cost_usd: *cost_usd, estimate: *cost_is_estimate });
                    }
                    self.emit(RunEvent::TurnUsage { attempt: None });
                }
                self.spend.unsaved_billed_usd += turn.map_or(0.0, spending::billed_in);
            }
        }
    }

    /// Recorded and sent under one lock, so [`RebuildRun::feed_now`] sees each event once.
    fn emit(&self, e: RunEvent) {
        emit_event(&self.feed, &self.tx, &self.wake, e);
    }

    fn step(&self, ws: &mut Workspace, step: Step, status: Status, text: &str) -> Result<(), ToolError> {
        self.stop.check()?;
        ws.set_status(status, text)?;
        self.emit(RunEvent::Step { step, text: text.to_string() });
        Ok(())
    }

    fn call(&self, tool: &str, params: Value) -> Result<ToolOutput, ToolError> {
        self.stop.check()?;
        // The person started this run for this target, which is the consent for opening it.
        let opts = CallOptions::new(Caller::Ui).with_consent(craft_anything_engine::Consent::Granted).with_cancel(self.stop.clone());
        // Said as it happens, so a long step shows what it's doing and the feed counts it.
        let call_id = format!("run-{tool}");
        self.emit(RunEvent::Agent(AgentEvent::ToolStarted { call_id: call_id.clone(), tool: tool.to_string(), input: Value::Null }));
        let result = self.engine.call(tool, params, opts);
        self.emit(RunEvent::Agent(AgentEvent::ToolFinished { call_id, tool: tool.to_string(), ok: result.is_ok(), summary: String::new(), evidence_id: None }));
        result
    }

    /// An API backend's builder runs its tools in this session, not in a tool server that loads the
    /// keys itself (#923). Read on the worker because the keychain can block, and for each run so a
    /// key saved outside the app since the last one counts. They're shared with the app's engine
    /// and the runs beside it, so a key saved or removed in any of them updates all
    /// ([`Engine::load_asset_keys`]), and keys read before a change can't land after it. What the
    /// brief says about assets comes from the same read, so the two agree.
    fn load_asset_keys(&mut self, store: &crate::KeyStore) {
        let mut session = self.engine.session();
        session.label("Load the asset keys");
        let providers = session.ext.get::<craft_anything_engines::assets::AssetProviders>().map(|p| p.as_ref().clone()).unwrap_or_default();
        let keys = self.engine.load_asset_keys(&mut session, || crate::keys::asset_keys(store, &providers));
        // The brief offers the built-in models and the person's configured ComfyUI server.
        self.assets = session.settings.assets.comfyui_ready()
            || craft_anything_engines::assets::AssetProviders::built_in().ids().into_iter().any(|id| keys.get(id).is_some());
    }

    /// The engine whose session the app shows: the app's, beside a run with an engine of its own.
    fn shown(&self) -> Arc<Engine> {
        self.engine.app().unwrap_or_else(|| self.engine.clone())
    }

    /// Point the engine at this workspace: its investigation project and inbox. A run with an
    /// engine of its own opens the project in the app's session too, for what the app shows, as
    /// a run in that session does. Not its inbox: none of this run's tools ask there, and a run
    /// working in the app's session beside it would post its questions to this project (#943).
    fn attach(&self, ws: &Workspace) -> Result<(), ToolError> {
        let dir = ws.investigation_dir();
        let project = Project::open(&dir).or_else(|_| Project::create(&dir, &ws.manifest.name, Purpose::default()))?;
        if let Some(app) = self.engine.app() {
            app.session().open_project(project.clone())?;
        }
        let mut s = self.engine.session();
        s.open_project(project)?;
        s.ext.insert(Arc::new(InboxDir(ws.inbox_dir())));
        Ok(())
    }

    /// The prompt for notes the person added while the agent worked, if there are any, and the
    /// Just-ask answers it carries so they're marked told once the turn finishes.
    fn added(&self, ws: &mut Workspace, deep: bool, sees_pictures: bool) -> Result<Option<(String, Vec<AskedQuestion>)>, ToolError> {
        let mut notes = std::mem::take(&mut *self.notes.lock().unwrap_or_else(PoisonError::into_inner));
        if notes.is_empty() {
            return Ok(None);
        }
        if let Some((kind, _)) = &self.self_check {
            let requests: Vec<&str> = notes.iter().filter(|n| !n.text.trim().is_empty()).map(|n| n.shown.as_str()).collect();
            if let Err(error) = kind.record_requests(ws, &requests) {
                let mut waiting = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
                notes.append(&mut *waiting);
                *waiting = notes;
                return Err(error);
            }
        }
        // They go in this message, so no hook hands them over again.
        let dir = notes::notes_dir(&ws.inbox_dir());
        for n in &notes {
            notes::forget(&dir, n.id);
        }
        notes.retain(|n| !n.text.trim().is_empty());
        if notes.is_empty() {
            return Ok(None);
        }
        resume_ghidra(ws, &notes);
        for n in &notes {
            self.emit(RunEvent::Note { shown: n.shown.clone(), pictures: n.pictures.clone() });
        }
        // A cancelled step can't be reported, but the notes go in either way.
        let _ = self.step(ws, Step::Build, Status::Building, "Reading what you added…");
        let attached: Vec<AskedQuestion> = notes.iter().flat_map(|n| n.questions.iter().cloned()).collect();
        // A note taken before the person asked something carries no answer for it; put the
        // remaining ones before the notes so the builder has both in this turn.
        let extra: Vec<AskedQuestion> =
            craft_anything_engine::questions::untold(ws, deep).into_iter().filter(|q| !attached.iter().any(|a| same_question(a, q))).collect();
        let mut questions = attached;
        questions.extend(extra);
        let context = just_asked(&questions);
        let texts: Vec<String> = notes.into_iter().map(|n| n.text).collect();
        Ok(Some((context + &added_prompt(&texts) + &pictures_reminder(ws, sees_pictures), questions)))
    }

    /// Decides an ACP builder's permission requests with the same policy Claude Code's approval
    /// tool uses: allowed, refused, or asked of the person through this project's inbox.
    fn approver(&self, ws: &Workspace) -> crate::cli_agents::acp::Approver {
        let inbox = ws.inbox_dir();
        let (auto_mode, clean_room) = {
            let s = self.engine.session();
            (s.settings.auto_mode, s.clean_room())
        };
        let stop = self.stop.clone();
        Arc::new(move |tool: &str, input: &Value| {
            let r = craft_anything_engine::tools::interaction_tools::approve_with(
                Some(Inbox::new(inbox.clone())),
                auto_mode,
                clean_room,
                tool,
                input,
                &|| stop.is_cancelled(),
                &mut || {},
            );
            matches!(r, Ok(Ok(())))
        })
    }

    /// The editor for a game-engine stack. An engine that isn't ready stops the run before any
    /// work, with the way to get it.
    fn find_editor(&self, stack: &str) -> Result<Option<PathBuf>, ToolError> {
        let Some(b) = game::Builder::from_stack(stack).filter(|b| *b != game::Builder::Rust) else { return Ok(None) };
        let store = self.engine.session().settings.engine_store_dir();
        let inv = game::inventory(&game::Places::here(store));
        match inv.best(b) {
            Some(i) if inv.ready(b) => Ok(Some(i.program.clone())),
            _ => Err(ToolError::new(ErrorCode::BadSettings, format!("{} isn't ready on this computer yet.", b.name())).with_remediation(
                "Get it (Settings → Engines in the app), or pick another engine (\"Build with\" in the app, --build-with in the CLI) and start again.",
            )),
        }
    }

    /// How the builder's agent runs. Reads the session once: a lock taken twice in one statement
    /// is held by the first until the statement ends, and the second then waits forever. A saved
    /// Claude `--resume` that would continue the project's Deep session in Clean room is refused.
    fn agent_spec(&self, ws: &Workspace, entry: &crate::BackendEntry, opts: &RunOptions) -> Result<CliSpec, ToolError> {
        let (deep, config_dir, targets, command_limit) = {
            let session = self.engine.session();
            (!session.clean_room(), session.config_dir(), session.shared_targets(), session.settings.build.command_limit_for(&ws.manifest))
        };
        refuse_deep_session_reuse_in_clean_room(ws, &entry.config.model, &entry.options.args, deep)?;
        Ok(CliSpec {
            builder: Some(Builder { investigation: Some(ws.investigation_dir()), inbox: ws.inbox_dir() }),
            deep,
            targets,
            logs: Some(crate::failure_log::dir_in(&config_dir)),
            key: crate::cli_agents::acp::key_for(&self.keys, &entry.config.model, &entry.config.name, entry.config.kind),
            cost_totals: Some(crate::cli_agents::claude_cost::path_in(&config_dir)),
            // The person asked for a new conversation (#2436): the saved one isn't continued.
            resume: ws.manifest.agent_session_for_mode(&entry.config.model, deep).filter(|_| !ws.manifest.fresh_conversation).map(str::to_string),
            preamble: Some(
                "You work inside Craft Anything for a person who doesn't code. The message below is your task.

"
                .into(),
            ),
            adapters: opts.adapters.clone(),
            command_limit,
            spending_cap: self.spend.cap.clone(),
            ..CliSpec::new(entry.config.clone(), entry.options.clone(), opts.beginner, Some(ws.root.clone()))
        })
    }

    /// The whole run: checks the builder can start, studies a new project, then builds and checks
    /// in rounds until it's good enough or the rounds run out. A coding agent's saved session is
    /// put back from the project first when this computer doesn't have it, and the project keeps
    /// a copy after every turn; when it can't be resumed, a new one starts from the brief and what
    /// the project kept. Returns the summary shown when it's ready.
    fn run(
        &mut self,
        ws: &mut Workspace,
        entry: crate::BackendEntry,
        api: Option<crate::agent::ApiConversation>,
        extractor: Option<(String, crate::agent::ApiConversation, Option<Arc<ledger::SpendGate>>)>,
        kept_without_api: KeptHistory,
        opts: &RunOptions,
    ) -> Result<String, ToolError> {
        let mut progress = BuildProgress::load(&ws.root)?;
        *self.kept_checks.lock().unwrap_or_else(PoisonError::into_inner) = kept_check::KeptChecks::from_saved(&progress, ws);
        let mut progress_available = true;
        let mut fingerprints = AppFingerprintCache::default();
        // Try again has no message. Only an explicit new request starts another attempt on
        // unchanged files; restarting the app or resuming a paused run keeps the saved count.
        if opts.message.as_deref().is_some_and(|m| !m.trim().is_empty()) {
            progress.reset();
            progress.save(&ws.root)?;
            // Ghidra, if the person stopped it for this project, may be used again (#948).
            let_ghidra_run_again(&ws.root, opts.asked);
        }
        // Fail before any work when the agent's tools are missing or it can't sign in.
        let remote_host = entry.config.ssh_host.as_deref().map(str::trim).filter(|h| !h.is_empty());
        let remote = remote_host.is_some();
        // What the agent's own sign-in check says it is billed to, when it says (R5.3).
        let mut agent_billing = None;
        if api.is_none() {
            let adapter = opts.adapters.for_backend(&entry.config.model, &entry.options);
            if let Some(host) = remote_host {
                adapter.check_remote_tool_server(host, &self.stop)?;
                // The settings check may be slow (one ssh read), so it follows the run's stop.
                let stop = crate::model::Stop::for_tool(self.stop.clone());
                adapter.check_remote_options(&entry.options, host, &stop)?;
            } else {
                crate::cli_agents::check_builder_tools(adapter.as_ref(), &entry.config.model, &entry.options, &ws.root, &self.stop)?;
                let program = crate::cli_agents::program_of(&entry.config, &entry.options)?;
                // A saved path that's gone (an update moved it) or would start the wrong app runs another program: say which (#721).
                if let Some(saved) = crate::cli_agents::replaced_program(&entry.options, &program) {
                    self.emit(RunEvent::Agent(AgentEvent::Status {
                        text: format!("Settings → AI names {saved}, but {program} runs instead. To use a different one, choose it in Settings → AI."),
                    }));
                }
                let status = adapter.sign_in(&program);
                if status.as_ref().map(|s| s.signed_in) == Some(false) {
                    return Err(ToolError::new(ErrorCode::BadSettings, not_signed_in(&entry.config.model, adapter.signed_in_before()))
                        .with_remediation(adapter.sign_in_fix().unwrap_or_default()));
                }
                agent_billing = status.and_then(|s| s.billing);
            }
        }
        self.attach(ws)?;
        let run_deep = !self.engine.session().clean_room();
        std::fs::create_dir_all(ws.app_dir()).map_err(|e| ToolError::io(ws.app_dir().display(), e))?;
        let no_kind = || {
            ToolError::new(ErrorCode::BadSettings, "No kind of project matches this request.")
                .with_remediation("Describe what to make: a website, an app or a game.")
        };
        if ws.manifest.stack.is_empty() {
            ws.manifest.stack = project::first_stack(&opts.kinds, ws, run_deep).ok_or_else(no_kind)?.to_string();
            ws.save()?;
        }
        let kind = opts.kinds.detect(&ws.manifest.request, &ws.manifest.target, &ws.manifest.stack).ok_or_else(no_kind)?;
        self.self_check = Some((kind.clone(), opts.good_enough));
        let kind = kind.as_ref();
        // Attachment paths added to the builder's message are not instructions from the person.
        let request = opts.message.as_deref().map(|message| opts.shown.as_deref().unwrap_or(message));
        kind.record_requests(ws, &request.into_iter().collect::<Vec<_>>())?;
        self.editor = self.find_editor(&ws.manifest.stack)?;
        // A new build whose stack's program is missing would learn so only at its first check,
        // after a whole turn (#1837). A project already in app/ isn't stopped: the person may
        // have moved it to another stack, which the recorded one doesn't show. An API builder over
        // SSH builds here, so only a coding agent on the other computer skips it.
        if !study::tools_run_remotely(remote, api.is_some()) && stacks::toolchain_in(&ws.app_dir()).is_none() {
            missing_program_stop(&ws.manifest.stack, |p| craft_anything_platform::which(p).is_some(), craft_anything_platform::in_flatpak())?;
        }
        self.spend.key_billed = spending::key_billed(&entry.config);
        // A coding agent that says it uses an API key is held to the limit between turns, and
        // given what is left of it as a cap when it takes one (R5.3).
        self.spend.agent_on_key = api.is_none() && agent_billing == Some(crate::Billing::ApiKey);
        if self.spend.agent_on_key {
            self.spend.key_billed = true;
            if opts.adapters.for_backend(&entry.config.model, &entry.options).budget_args(1.0).is_some() {
                self.spend.cap = Some(Arc::new(AtomicU64::new(crate::cli_agents::NO_SPENDING_CAP)));
                // The cap it is given is held in the project's spending ledger for its turn.
                self.gate.get_or_insert_with(|| ledger::SpendGate::new(&ws.root));
            } else {
                self.emit(RunEvent::Agent(AgentEvent::Status { text: BETWEEN_TURNS.into() }));
            }
        }
        // An agent on another computer isn't asked what it is billed to: said, not promised.
        if api.is_none() && remote && ws.manifest.build_budget().is_some() {
            self.emit(RunEvent::Agent(AgentEvent::Status { text: REMOTE_UNHELD.into() }));
        }
        self.tell_limits(ws, &entry.config)?;
        let api_resumed = api.as_ref().is_some_and(crate::agent::ApiConversation::resumed);
        let kept = KeptHistory { in_mode: kept_without_api.in_mode || api_resumed, elsewhere: kept_without_api.elsewhere };
        let carrying_on = is_carrying_on(opts, kept.in_mode);
        let first = starts_with_study(opts, kept, capture_in_mode(ws, run_deep));
        // The extractor's own gate (when only it is billed to a key) is kept for the run: what its
        // requests may have cost without saying stays held until the run ends.
        let mut _extractor_gate = None;
        if first {
            self.study(ws, kind, run_deep)?;
            if let Some((name, ex, held)) = extractor {
                _extractor_gate.clone_from(&held);
                self.extract(ws, kind, &name, ex, held)?;
            }
        } else {
            // An API builder over SSH still calls tools in this process, so only a coding agent
            // on the other computer has a tool server this one can't hand the program to.
            self.reopen_target(ws, kind, study::tools_run_remotely(remote, api.is_some()), run_deep)?;
        }
        // A coding agent resumes its own session; our loop resumes its kept transcript.
        let resumable = api.as_ref().is_none_or(crate::agent::ApiConversation::resumed);
        let api_loop = api.is_some();
        // Agent apps open pictures with their Read tool; the API loop sends text only, so its
        // builder is told what to use instead (R5.4: models that can see get pictures later).
        let sees_pictures = !api_loop;
        // A session another coding agent saved can't be continued by this one (#469).
        if !api_loop && ws.manifest.agent_session_by.as_deref() != Some(entry.config.model.as_str()) {
            ws.manifest.agent_session = ws.manifest.agent_session_for(&entry.config.model).map(str::to_string);
            ws.manifest.agent_session_by = Some(entry.config.model.clone());
            if ws.manifest.agent_session.is_none() {
                ws.manifest.agent_session_deep = None;
            }
            ws.save()?;
        }
        // The run's mode comes from the same read as the resume decision: a settings change while
        // the run starts can't make the brief, the tool server and the recorded session disagree.
        let spec = self.agent_spec(ws, &entry, opts)?;
        let deep = spec.deep;
        // A session from the other mode is not resumed (it may have read the original there),
        // so the builder needs the brief as if it had none.
        let resumed = spec.resume.is_some();
        // A coding agent on this computer whose session the project keeps a copy of (#451).
        let keeper = (!api_loop && !remote).then(|| opts.adapters.for_backend(&entry.config.model, &entry.options));
        if resumed && let Some(a) = &keeper {
            self.restore_session(ws, a.as_ref());
        }
        // The person asked for a new conversation (#2436). A brand-new build gets the brief anyway.
        let mut fresh_asked = ws.manifest.fresh_conversation;
        let start_fresh = fresh_asked && !first;
        self.step(ws, Step::Build, Status::Building, if start_fresh { FRESH_CONVERSATION_STEP } else { "Getting the builder ready…" })?;
        // A coding agent that never saved a session starts over, so it needs the brief.
        let has_history = resumable && (api_loop || resumed);
        let mut agent: Box<dyn Conversation> = match api {
            Some(a) => Box::new(a),
            None => crate::cli_agents::builder_conversation(spec, self.approver(ws)),
        };
        // The builder's tool server is started in this run's mode (`--deep` or `--clean-room`).
        let s = self.engine.session();
        let ghidra = s.settings.ghidra_launcher().is_some();
        let image_model = s.settings.assets.image_model.clone();
        drop(s);
        let cx = BriefCx {
            ws,
            deep,
            ghidra,
            editor: self.editor.as_deref(),
            assets: self.assets,
            image_model: image_model.as_deref(),
            sees_pictures,
            sandboxed: craft_anything_platform::in_flatpak() && !study::tools_run_remotely(remote, api_loop),
        };
        // The project's settings as they are now, for an agent that carries on its session.
        let now = || kind.follow_up_sections(&cx).iter().map(|s| format!("\n\n{s}")).collect::<String>() + &pictures_reminder(ws, sees_pictures);
        let mut prompt = match &opts.message {
            // A new conversation the person asked for: the brief, then what the project kept.
            _ if start_fresh => {
                let handoff = keeper.as_ref().and_then(|a| a.handoff(&kept_session(ws)?, HANDOFF_CHARS));
                let s = started_fresh(&brief(kind, &cx, opts.message.as_deref()), &ws.manifest.last_reply, handoff.as_deref());
                if api_loop { format!("{API_BUILDER}{}\n\n{s}", if sees_pictures { "" } else { BLIND_BUILDER }) } else { s }
            }
            // An agent with a saved session gets the follow-up; one without (an API loop) starts
            // from the brief with the request added.
            Some(m) if !first && has_history => follow_up(m, kind, api_loop) + &now(),
            // Carrying on after a stop: the same, told to finish what it was doing.
            None if carrying_on && !first && has_history => continue_prompt(kind, api_loop) + &now(),
            _ => {
                let b = brief(kind, &cx, opts.message.as_deref());
                if api_loop { format!("{API_BUILDER}{}\n\n{b}", if sees_pictures { "" } else { BLIND_BUILDER }) } else { b }
            }
        };
        // The extraction step left the original's files in app/Original/: the builder starts from them.
        if first && ws.app_dir().join(ORIGINALS_MANIFEST).is_file() {
            prompt.push_str(ORIGINALS_READY);
        }
        // A saved session may not be on this computer (the project was copied here): then a new
        // one starts from the brief and what the project already has.
        let mut fresh = (!api_loop && resumed).then(|| {
            let handoff = keeper.as_ref().and_then(|a| a.handoff(&kept_session(ws)?, HANDOFF_CHARS));
            resumed_elsewhere(&brief(kind, &cx, opts.message.as_deref()), &ws.manifest.last_reply, handoff.as_deref())
        });
        // "Just ask" runs apart from the builder's session, and the person's message may follow on from it (#857).
        let new_request = opts.message.as_deref().is_some_and(|m| !m.trim().is_empty());
        let mut asked = if new_request { craft_anything_engine::questions::untold(ws, deep) } else { Vec::new() };
        let just_asked = just_asked(&asked);
        prompt.insert_str(0, &just_asked);
        fresh = fresh.map(|f| format!("{just_asked}{f}"));
        let mut round = ws.manifest.checks.iter().map(|c| c.round).max().unwrap_or(0);
        // A new request starts the count of checks that found no working build again. "Try again" on
        // a build that already reached the limit stops before another builder turn is paid for (#736).
        if opts.message.is_some() {
            if ws.manifest.not_working_checks != 0 {
                ws.manifest.not_working_checks = 0;
                ws.save()?;
            }
        } else if ws.manifest.not_working_checks >= NOT_WORKING_CHECK_LIMIT {
            return Err(not_working(ws));
        }
        let mut refinements = 0;
        let mut reminded = false;
        // The builder finished and only the check didn't: the build is there to check.
        let mut only_check = carrying_on && !first && opts.message.is_none() && ws.manifest.awaiting_check;
        loop {
            if !std::mem::take(&mut only_check) {
                progress = BuildProgress::load(&ws.root)?;
                if let Some(fingerprint) = self.progress_fingerprint(ws, &mut progress, &mut progress_available, &mut fingerprints)? {
                    progress.before_turn(fingerprint);
                    if progress.stalled() {
                        return Err(no_build_progress(ws));
                    }
                    progress.save(&ws.root)?;
                }
                self.hold_spending_limit(ws)?;
                self.refresh_agent_cap(ws)?;
                let doing = match (round, carrying_on) {
                    (0, false) => "Building the first version…",
                    (0, true) => "Carrying on with the build…",
                    _ => "Improving the build…",
                };
                self.step(ws, Step::Build, Status::Building, doing)?;
                ws.manifest.awaiting_check = false;
                let language_files = stacks::language_files(&ws.app_dir());
                let reply = self.builder_turn(ws, agent.as_mut(), &prompt, deep, fresh.take(), &mut fingerprints);
                // The new conversation the person asked for has had its turn, or has started (a
                // paused or failed turn whose agent saved its new session): later runs continue
                // it. A turn that failed before anything started leaves the request for the next.
                if (reply.is_ok() || agent.session_id().is_some()) && std::mem::take(&mut fresh_asked) {
                    self.fresh_conversation_started(ws, agent.as_ref());
                }
                // Kept even when the turn failed: the conversation is still worth carrying.
                if let Some(a) = &keeper {
                    self.keep_session(ws, a.as_ref());
                }
                let reply = match reply {
                    Ok(reply) => reply,
                    Err(error) => {
                        // Consumed instructions start a fresh attempt even if this turn fails
                        // or is cancelled. The provider retry loop has ended; stop any remaining
                        // work before touching the record, and retain the original failure.
                        agent.stop();
                        drop(agent);
                        if self.reset_progress_after_notes
                            && let Err(reset_error) = self.progress_after_notes(ws)
                        {
                            self.emit(RunEvent::Agent(AgentEvent::Status {
                                text: format!("The new request couldn't reset the unchanged-turn count ({}).", reset_error.message),
                            }));
                        }
                        return Err(error);
                    }
                };
                // Only a finished turn counts: telling the builder twice costs little, and a turn that
                // failed may not have told it at all.
                let told = std::mem::take(&mut asked);
                if !told.is_empty()
                    && let Err(e) = craft_anything_engine::questions::mark_told(ws, &told)
                {
                    log::warn!("couldn't record which questions the builder was told: {}", e.message);
                }
                if !reply.trim().is_empty() {
                    ws.manifest.last_reply = reply.trim().to_string();
                }
                // The stack is recorded as the one the build uses, once it shows: left to the builder,
                // another than the default because the request asked for it, or the Rust game
                // default's library. A game engine stays (it says the project is a game, and its
                // editor is found for it), unless a follow-up asked for a stack in another language
                // and the build moved to it (#1837), or it is the Rust default and the build wrote
                // another Rust library instead (#1398).
                let moved = opts.message.as_deref().and_then(|m| opts.kinds.named(m, &ws.manifest.target));
                if let Some((s, tool)) = moved.and_then(|s| stacks::moved_to(&ws.manifest.stack, s, &ws.app_dir(), &language_files)) {
                    ws.manifest.stack = s.to_string();
                    ws.manifest.toolchain = Some(tool.to_string());
                } else if let Some(s) = stacks::recorded_after_build(&ws.manifest.stack, &ws.app_dir()) {
                    ws.manifest.stack = s.name.clone();
                    ws.manifest.toolchain = None;
                }
                ws.manifest.awaiting_check = true;
                ws.save()?;
                // Keep the finished turn before scanning: a cancellation during the scan
                // must not make Try again repeat work that only needs its checks.
                // A consumed note starts another attempt, but its record I/O must not
                // interrupt a live builder or enter the provider retry path.
                progress = self.progress_after_notes(ws)?;
                if let Some(fingerprint) = self.progress_fingerprint(ws, &mut progress, &mut progress_available, &mut fingerprints)? {
                    progress.after_turn(fingerprint);
                    progress.save(&ws.root)?;
                }
                // What the person added while the agent worked goes in before anything else.
                if let Some((p, more)) = self.added(ws, deep, sees_pictures)? {
                    asked.extend(more);
                    progress.reset();
                    progress.save(&ws.root)?;
                    ws.manifest.not_working_checks = 0;
                    prompt = p;
                    continue;
                }
                if !reminded && needs_decompile_reminder(deep, &ws.manifest) {
                    reminded = true;
                    prompt = DECOMPILE_FIRST.to_string();
                    continue;
                }
            }
            round += 1;
            let checking = if ws.manifest.target == TargetRef::None { "Checking the build…" } else { "Checking the build against the original…" };
            self.step(ws, Step::Check, Status::Checking, checking)?;
            let checks = self.checks_with_a_retry(ws, kind, round)?;
            // A pause the last check didn't notice, or took for a failure: the round doesn't count,
            // and the build still awaits its check (#2430).
            self.stop.check()?;
            // Each result is numbered by its place among the build's checks, carrying on from the
            // checks earlier runs recorded, so every card in the feed has its own title (#2814).
            let first = ws.manifest.checks.len();
            ws.manifest.checks.extend(checks);
            ws.manifest.number_checks();
            let checks: Vec<CheckResult> = ws.manifest.checks.get(first..).unwrap_or_default().to_vec();
            ws.manifest.awaiting_check = false;
            // A round in which every check works (built and served) ends the streak; any other
            // round adds to it, across runs, until the limit stops the build.
            ws.manifest.not_working_checks = if checks.iter().all(|c| c.passed) { 0 } else { ws.manifest.not_working_checks.saturating_add(1) };
            ws.save()?;
            // Kept for the next prompt when every check worked; saved after craft.json has the round.
            progress.checked = self.kept_checks.lock().unwrap_or_else(PoisonError::into_inner).saved_for(round);
            progress.save(&ws.root)?;
            for c in &checks {
                self.emit(RunEvent::Checked(c.clone()));
            }
            if let Some((p, more)) = self.added(ws, deep, sees_pictures)? {
                asked.extend(more);
                progress.reset();
                progress.save(&ws.root)?;
                ws.manifest.not_working_checks = 0;
                prompt = p;
                continue;
            }
            let kind_checks = kind.checks(ws);
            let not_good = checks.iter().find(|c| !c.good(opts.good_enough) && kinds::can_refine(&kind_checks, c));
            if not_good.is_some() && progress_available && progress.stalled() {
                // A check-only resume skipped the builder's before-turn scan. A real edit
                // while the project was closed (or during this check) still starts an attempt.
                if let Some(fingerprint) = self.progress_fingerprint(ws, &mut progress, &mut progress_available, &mut fingerprints)? {
                    progress.before_turn(fingerprint);
                    progress.save(&ws.root)?;
                    if progress.stalled() {
                        return Err(no_build_progress(ws));
                    }
                }
            }
            let Some(check) = not_good else { break };
            if ws.manifest.not_working_checks >= NOT_WORKING_CHECK_LIMIT {
                return Err(not_working(ws));
            }
            if refinements >= opts.max_rounds {
                break;
            }
            refinements += 1;
            // Nothing written yet: a fix for a build that doesn't exist sends the builder looking for one.
            // It is asked to write the project and to show its build output (#736).
            let refined = if app_is_empty(ws) { NO_PROJECT_PROMPT.to_string() } else { kind.refine(check, sees_pictures) };
            prompt = refined + &pictures_reminder(ws, sees_pictures);
            if !api_loop {
                prompt.push_str(CHECK_BEFORE_REPLYING);
            }
        }
        if let Some(url) = self.preview.lock().unwrap_or_else(PoisonError::into_inner).as_ref().map(StaticServer::url) {
            self.emit(RunEvent::Preview(url));
        }
        let last = ws.manifest.checks.last().cloned();
        // A site that builds but isn't close enough is still usable; no working build is not.
        let usable = last.as_ref().is_some_and(|c| c.passed);
        if !usable {
            let why = last.map(|c| c.note).unwrap_or_default();
            return Err(ToolError::new(ErrorCode::ProgramFailed, format!("The build isn't working yet. {why}").trim().to_string())
                .with_remediation("Ask for a fix in the box below, or press Try again."));
        }
        let last = ws.manifest.checks.last().cloned();
        // The last round's checks, all of them: the last one alone (say a mechanics sheet) isn't the verdict.
        let last_round: Vec<CheckResult> = last.map(|l| ws.manifest.checks.iter().filter(|c| c.round == l.round).cloned().collect()).unwrap_or_default();
        let mut summary = if last_round.is_empty() { "Ready.".to_string() } else { format!("Ready: {}.", self_check::summary(&last_round, opts.good_enough)) };
        // What the builder couldn't find out is said, not hidden.
        match self_check::open_questions(ws).len() {
            0 => {}
            1 => summary.push_str(" 1 question about the original is still open."),
            n => summary.push_str(&format!(" {n} questions about the original are still open.")),
        }
        ws.set_status(Status::Ready, summary.clone())?;
        self.emit(RunEvent::Step { step: Step::Done, text: summary.clone() });
        if matches!(ws.manifest.target, TargetRef::Website { .. }) {
            let list = match kinds::carry_over::pages(ws) {
                Ok(pages) => kinds::carry_over::carry_over(&pages),
                Err(e) => Some(e.for_people()),
            };
            if let Some(list) = list {
                self.emit(RunEvent::Step { step: Step::Done, text: list });
            }
        }
        Ok(summary)
    }

    /// Read progress after the turn has ended. A consumed request resets the allowance on
    /// success, failure or cancellation; a failed save never acknowledges the pending reset.
    fn progress_after_notes(&mut self, ws: &Workspace) -> Result<BuildProgress, ToolError> {
        let mut progress = BuildProgress::load(&ws.root)?;
        if self.reset_progress_after_notes {
            progress.reset();
            progress.save(&ws.root)?;
            self.reset_progress_after_notes = false;
        }
        Ok(progress)
    }

    /// File scanning is an optional guard, not a prerequisite for building or checking. Once
    /// it is unavailable, skip it for this run and start a new comparison on the next run.
    fn progress_fingerprint(
        &self,
        ws: &Workspace,
        progress: &mut BuildProgress,
        available: &mut bool,
        fingerprints: &mut AppFingerprintCache,
    ) -> Result<Option<String>, ToolError> {
        self.stop.check()?;
        if !*available {
            return Ok(None);
        }
        match fingerprints.scan(ws, &self.stop) {
            Ok(fingerprint) => Ok(Some(fingerprint)),
            Err(e) if e.code == ErrorCode::Cancelled => Err(e),
            Err(e) => {
                *available = false;
                progress.invalidate();
                // Record errors remain errors: never overwrite a broken or newer record.
                progress.save(&ws.root)?;
                self.emit(RunEvent::Agent(AgentEvent::Status {
                    text: format!("Build progress couldn't be checked ({}). Continuing without the unchanged-turn limit for this run.", e.message),
                }));
                Ok(None)
            }
        }
    }

    /// One builder turn. Its session is kept even when the turn fails, so nothing is lost; a turn
    /// cut short (a time limit, a crash, a dropped connection) is picked up where it stopped, up to
    /// three times. Problems only the person can fix (sign-in, credit, a missing app) end the run.
    /// Deep mode on a game: the chosen extractor takes the game's own files out into app/Original/
    /// before the build (the person owns the game and chose this; nothing is decrypted).
    fn extract(
        &mut self,
        ws: &mut Workspace,
        kind: &dyn kinds::TargetKind,
        name: &str,
        mut ex: crate::agent::ApiConversation,
        gate: Option<Arc<ledger::SpendGate>>,
    ) -> Result<(), ToolError> {
        let TargetRef::Local { path } = ws.manifest.target.clone() else { return Ok(()) };
        if kind.id() != kinds::GameKind::ID || self.engine.session().clean_room() {
            return Ok(());
        }
        let folder = locate::game_folder(&path).unwrap_or(path);
        self.step(ws, Step::Study, Status::Inspecting, &format!("{name} is taking the game's own files out…"))?;
        std::fs::create_dir_all(ws.app_dir().join("Original")).map_err(|e| ToolError::io(ws.app_dir().display(), e))?;
        // A failed extraction doesn't stop the build: it says why, and the builder uses what's there.
        // Its turns' saved costs replace the reservations of its own gate, which may not be the
        // builder's (R5.3): the run's gate is swapped for it while it works.
        let builder_gate = std::mem::replace(&mut self.gate, gate.clone());
        let result = self.converse(ws, &mut ex, &extract_brief(&folder));
        self.gate = builder_gate;
        // A request the spending limit held back ends the extraction, not the build (R5.3). Its gate
        // is the builder's, or its own when only the extractor is billed to a key.
        let held = gate.as_ref().and_then(|g| g.take_refused());
        match result {
            Err(e) if e.code == ErrorCode::Cancelled => Err(e),
            _ if let Some(spend) = held => {
                let why = spend.stopped(&ws.root).message;
                self.step(ws, Step::Study, Status::Inspecting, &format!("{name} stopped taking the files out. {why} Building with what's there."))
            }
            Err(e) => {
                let why = e.message.chars().take(200).collect::<String>();
                self.step(ws, Step::Study, Status::Inspecting, &format!("{name} couldn't finish taking the files out ({why}). Building with what's there."))
            }
            Ok(_) => Ok(()),
        }
    }

    /// The round's checks. A check that fails says what's wrong with the build; one that returns
    /// an error couldn't look at all (a browser that went away), which says nothing about the
    /// build, so it gets a second go before the run stops, and the run says what is really wrong.
    fn checks_with_a_retry(&self, ws: &Workspace, kind: &dyn kinds::TargetKind, round: u32) -> Result<Vec<CheckResult>, ToolError> {
        self.checks_unless_unchanged(ws, kind, round, |current| self.checks_with_a_retry_now(current, kind, round))
    }

    fn checks_with_a_retry_now(&self, ws: &Workspace, kind: &dyn kinds::TargetKind, round: u32) -> Result<Vec<CheckResult>, ToolError> {
        let e = match self.run_checks(ws, kind, round) {
            Err(e) if e.code == ErrorCode::Cancelled => return Err(e),
            Err(e) if check::is_unavailable_tool_error(&e) => return Err(unchecked_build_error(e)),
            Err(e) => e,
            done => return done,
        };
        self.emit(RunEvent::Agent(AgentEvent::Status { text: format!("The check couldn't finish ({}). Trying it once more…", e.message) }));
        self.run_checks(ws, kind, round).map_err(|e| {
            if e.code == ErrorCode::Cancelled {
                return e;
            }
            unchecked_build_error(e)
        })
    }

    /// A copy of the builder's session in the project, so the conversation travels with the
    /// folder (#451). A copy that can't be made doesn't stop the build, but it's said.
    fn keep_session(&self, ws: &Workspace, adapter: &dyn crate::cli_agents::AgentAdapter) {
        let Some(from) = ws.manifest.agent_session.as_deref().and_then(|id| adapter.session_file(id)) else { return };
        let kept = match std::fs::metadata(&from) {
            Ok(m) if m.len() > MAX_KEPT_SESSION => Err(format!("it's over {} MB", MAX_KEPT_SESSION / 1_000_000)),
            Ok(_) => std::fs::read(&from)
                .map_err(|e| e.to_string())
                .and_then(|b| craft_anything_platform::fs::write_atomic_private(&ws.agent_session_path(), &b).map_err(|e| e.message)),
            Err(e) => Err(e.to_string()),
        };
        if let Err(why) = kept {
            let text =
                format!("Couldn't keep a copy of the builder's conversation in the project ({why}), so it won't go with the folder to another computer.");
            self.emit(RunEvent::Agent(AgentEvent::Status { text }));
        }
    }

    /// The project came from another computer with its builder's session kept in it: put it back
    /// where the agent looks, so the same conversation carries on (#451). If that fails, a new one
    /// starts from what the project has when the turn finds the session missing.
    fn restore_session(&self, ws: &Workspace, adapter: &dyn crate::cli_agents::AgentAdapter) {
        let (Some(id), Some(saved)) = (ws.manifest.agent_session.as_deref(), kept_session_bytes(ws)) else { return };
        let text = match adapter.restore_session(id, &saved, &ws.root) {
            Ok(false) => return,
            Ok(true) => "Brought the builder's earlier conversation over from the project folder.".to_string(),
            Err(e) => format!("Couldn't bring the builder's earlier conversation over from the project folder ({}).", e.message),
        };
        self.emit(RunEvent::Agent(AgentEvent::Status { text }));
    }

    /// `fresh`: what to send instead when the agent's saved session turns out not to be on this
    /// computer.
    fn turn(&mut self, ws: &mut Workspace, agent: &mut dyn Conversation, prompt: &str, deep: bool, fresh: Option<String>) -> Result<String, ToolError> {
        self.turn_with_wait(ws, agent, prompt, deep, fresh, |stop, seconds| {
            for _ in 0..seconds {
                stop.check()?;
                std::thread::sleep(Duration::from_secs(1));
            }
            stop.check()
        })
    }

    /// One builder turn, sent once more when it did nothing (#2431): the agent ended it cleanly
    /// with its own count of zero tokens both ways, no text, no tool call, and app/ is as it was.
    /// What it was sent never reached it, so the same message goes again, once; a second empty
    /// turn ends the run with a problem that says so, rather than checking a build nobody touched
    /// as if the request had been carried out. A turn that did anything, was stopped or failed is
    /// left to [`Self::turn`]; when app/ can't be read, an empty turn isn't sent again.
    fn builder_turn(
        &mut self,
        ws: &mut Workspace,
        agent: &mut dyn Conversation,
        prompt: &str,
        deep: bool,
        fresh: Option<String>,
        fingerprints: &mut AppFingerprintCache,
    ) -> Result<String, ToolError> {
        for attempt in 0..EMPTY_TURN_TRIES {
            let before = fingerprints.scan(ws, &self.stop).ok();
            // The empty turn never reached the agent, so the retry carries the same fresh context.
            // Every report of this turn counts, its automatic retries included: a later priced one
            // doesn't make an earlier unknown one known.
            self.spend.last_turn_unaccounted = false;
            let reply = self.turn(ws, agent, prompt, deep, fresh.clone())?;
            self.spend.unaccounted |= self.spend.key_billed && self.spend.last_turn_unaccounted;
            if !agent.last_turn_empty() || before.is_none() || fingerprints.scan(ws, &self.stop).ok() != before {
                return Ok(reply);
            }
            if attempt + 1 < EMPTY_TURN_TRIES {
                self.emit(RunEvent::Agent(AgentEvent::Status { text: EMPTY_TURN_AGAIN.into() }));
            }
        }
        Err(ToolError::new(ErrorCode::ProgramFailed, EMPTY_TURN).with_remediation(EMPTY_TURN_FIX))
    }

    /// The turn of a new conversation the person asked for (#2436) is done: clear the request, and
    /// the old session when the agent reported none of its own, so no later run continues it. The
    /// project keeps one session with the mode it ran in, so clearing both forgets it in either
    /// mode, and a mode left over without a session can't outlive the request.
    fn fresh_conversation_started(&self, ws: &mut Workspace, agent: &dyn Conversation) {
        if agent.session_id().is_none() {
            ws.manifest.agent_session = None;
            ws.manifest.agent_session_deep = None;
        }
        if let Err(e) = ws.set_person(|m| m.fresh_conversation = false) {
            let text = format!("Couldn't record that the new builder conversation has started ({}), so the next build starts another one.", e.message);
            self.emit(RunEvent::Agent(AgentEvent::Status { text }));
        }
    }

    /// The spending limit on builds billed to an API key, before a builder turn (#399). A build at
    /// its limit, or whose spending isn't known, stops and says why under Auto mode; otherwise a
    /// card asks the person to let it go on (raising a limit that was reached) or stop.
    fn hold_spending_limit(&mut self, ws: &mut Workspace) -> Result<(), ToolError> {
        if let Some(gate) = &self.gate {
            gate.new_turn();
        }
        // After an allowed raise, or a card answered after the person changed the limit, the
        // check runs again on what is saved then (other spending, a question's, may have gone on
        // while the card waited). At most two cards are shown; a build still held after them stops
        // with what holds it then.
        for pass in 0..=SPENDING_CARDS {
            // The person may have changed the limit since the run started. A record that can't
            // be read now isn't replaced by the run's copy, which may be from before.
            let limit = Workspace::open(&ws.root).map_or(spending::LimitRead::Unreadable, |now| spending::LimitRead::Known(now.manifest.build_budget()));
            let spend = spending::before_turn(limit, ProjectUsage::read(&ws.root), &self.spend);
            if spend == spending::Spend::Go {
                return Ok(());
            }
            let auto_mode = self.engine.session().settings.auto_mode;
            if pass == SPENDING_CARDS || auto_mode || !self.allowed_to_keep_spending(&spend)? {
                return Err(spend.stopped(&ws.root));
            }
            match spend.raise() {
                // At the most the tool takes, the person allowed one more turn with the limit as it is.
                Some((_, None)) => return Ok(()),
                Some((limit, Some(to))) => Self::raise_limit(ws, limit, to)?,
                None => {
                    if matches!(spend, spending::Spend::UnknownTurn { .. }) {
                        self.spend.unaccounted = false;
                        // The same AI's requests can't be priced this turn either: allowed with it.
                        if let Some(gate) = &self.gate {
                            gate.allow_unpriced();
                        }
                    }
                    return Ok(());
                }
            }
        }
        Err(ToolError::internal("the spending limit was checked without a decision"))
    }

    /// Before a coding agent on a key is started (a turn, or a retry of one): give it what is left
    /// of the limit as its cap, and with less than a cent left, don't start it (R5.3). That is asked
    /// about, or stopped at, as a limit reached. A raise gives it room; carrying on at a limit that
    /// can't be raised further lets it go without a cap.
    fn refresh_agent_cap(&mut self, ws: &mut Workspace) -> Result<(), ToolError> {
        self.spend.set_cap(&ws.root, self.gate.as_ref());
        for _ in 0..SPENDING_CARDS {
            let Some(spend) = self.spend.used_up(&ws.root) else { return Ok(()) };
            self.answer_held_back(ws, &spend)?;
            if spend.raise().and_then(|(_, to)| to).is_none() {
                self.spend.lift_cap();
                return Ok(());
            }
            self.spend.set_cap(&ws.root, self.gate.as_ref());
        }
        match self.spend.used_up(&ws.root) {
            Some(spend) => Err(spend.stopped(&ws.root)),
            None => Ok(()),
        }
    }

    /// A request held back mid-turn, or a coding agent's turn that ended at its cap, was asked about
    /// and allowed: the turn carries on. At a limit that can't be raised further, that allowance is
    /// the one card: the agent goes on without a cap rather than being asked again.
    fn carry_on_after_hold(&mut self, ws: &mut Workspace, spend: &spending::Spend) -> Result<(), ToolError> {
        self.answer_held_back(ws, spend)?;
        if matches!(spend.raise(), Some((_, None))) {
            self.spend.lift_cap();
            return Ok(());
        }
        self.refresh_agent_cap(ws)
    }

    /// Before a coding agent on a key is tried again after a failure: when the failed try reported
    /// no cost, what is left isn't known, so the check before a turn asks (or stops under Auto
    /// mode) as it does after a turn with no cost. A try that reported its cost, nothing included,
    /// is tried again unasked.
    fn check_unknown_try(&mut self, ws: &mut Workspace) -> Result<(), ToolError> {
        if !(self.spend.agent_on_key && self.spend.last_try_cost_unknown) {
            return Ok(());
        }
        self.spend.unaccounted = true;
        self.hold_spending_limit(ws)?;
        // Asked about and allowed: the turn's end doesn't ask about it again.
        self.spend.last_turn_unaccounted = false;
        self.spend.last_try_cost_unknown = false;
        Ok(())
    }

    /// Raise the spending limit from `limit` to `to`, as the person allowed on the card; a limit they
    /// changed while the card waited is theirs, and is kept (the caller checks again).
    fn raise_limit(ws: &mut Workspace, limit: f64, to: f64) -> Result<(), ToolError> {
        let mut changed = false;
        ws.try_set_person(|m| {
            changed = !spending::raise_still_applies(limit, m.build_budget());
            if changed {
                return Err(ToolError::invalid("the limit changed while the card waited"));
            }
            m.build_budget_usd = Some(to);
            Ok(())
        })
        .or_else(|e| if changed { Ok(()) } else { Err(e) })
    }

    /// A request our own loop held back mid-turn, because it could pass the spending limit or what
    /// it would be held against isn't known (R5.3): asked about as before a turn. Allowed, the turn
    /// carries on from that request; otherwise (or under Auto mode) the build stops and says why.
    fn answer_held_back(&mut self, ws: &mut Workspace, spend: &spending::Spend) -> Result<(), ToolError> {
        let auto_mode = self.engine.session().settings.auto_mode;
        if auto_mode || !self.allowed_to_keep_spending(spend)? {
            return Err(spend.stopped(&ws.root));
        }
        match (spend.raise(), &self.gate) {
            (Some((limit, Some(to))), _) => Self::raise_limit(ws, limit, to),
            (_, Some(gate)) if matches!(spend, spending::Spend::UnknownPrice { .. }) => {
                gate.allow_unpriced();
                Ok(())
            }
            // No raise left, or what it would be held against can't be read: the person allowed
            // this turn to go on as it is.
            (_, Some(gate)) => {
                gate.allow_unheld();
                Ok(())
            }
            (_, None) => Ok(()),
        }
    }

    /// Ask the person, on an approval card, whether the build may go on spending. Only the person
    /// answers an approval (an agent is refused). The card has no kind to remember, so "always" isn't
    /// offered; an answer that says it anyway allows this once, as the card says.
    fn allowed_to_keep_spending(&mut self, spend: &spending::Spend) -> Result<bool, ToolError> {
        let (title, detail) = spend.card();
        self.emit(RunEvent::Agent(AgentEvent::Status { text: "Waiting for your OK to keep spending…".into() }));
        let id = self.inbox.post(craft_anything_engine::inbox::RequestKind::Approval, &title, &detail, Vec::new(), false, None)?;
        self.relay_inbox();
        let stop = self.stop.clone();
        let answer = self.inbox.try_wait(&id, SPENDING_WAIT, &|| stop.is_cancelled())?;
        self.stop.check()?;
        Ok(answer.is_some_and(|a| a.allow == Some(true)))
    }

    /// R5.3: what the project still has to be told about its build limits, before the build does
    /// anything else ([`limits`]): a card that waits for the person, or a line in the feed. A card
    /// nobody answers in time, or never answered with what it asks for, stops the build without
    /// starting it, and the project still owes it. So does a project file that can't be read when
    /// the answer is saved: the run's own copy may be older than a limit the person set meanwhile.
    fn tell_limits(&mut self, ws: &mut Workspace, config: &crate::BackendConfig) -> Result<(), ToolError> {
        /// The card shown next.
        enum Asking {
            /// The card `limits::telling` gives.
            First,
            /// After Change: set them on the project's page, then Start.
            AfterChange,
            /// How much, after "Another amount"; with what was typed before when it wasn't an amount.
            Amount(Option<String>),
        }
        // As saved now: a card answered in another run, or by the person meanwhile, isn't asked again.
        let owed = Workspace::open(&ws.root).map_or(ws.manifest.limits_to_tell, |now| now.manifest.limits_to_tell);
        let Some(owed) = owed else { return Ok(()) };
        let commands_by_us = crate::cli_agents::grants::shell_limit(config).by_us();
        let told = |ws: &mut Workspace| {
            ws.try_set_person(|m| {
                m.limits_to_tell = None;
                Ok(())
            })
        };
        let mut asking = Asking::First;
        for _ in 0..LIMITS_CARDS {
            let (facts, auto_mode, ask_new) = self.limit_facts(ws, commands_by_us);
            let card = match &asking {
                Asking::First => match limits::telling(owed, &facts, auto_mode, ask_new) {
                    limits::Telling::Line(text) => {
                        self.emit(RunEvent::Agent(AgentEvent::Status { text }));
                        return told(ws);
                    }
                    limits::Telling::Card(card) => card,
                },
                Asking::AfterChange => limits::after_change_card(),
                Asking::Amount(refused) => limits::amount_card(refused.as_deref()),
            };
            self.emit(RunEvent::Agent(AgentEvent::Status { text: "Waiting for your answer about this project's build limits…".into() }));
            let Some(answer) = self.ask_card(&card)? else { return Err(limits::not_started(owed, true)) };
            let reply = match &asking {
                Asking::First => limits::reply(owed, &facts, &answer),
                Asking::AfterChange => limits::reply_after_change(&answer),
                Asking::Amount(_) => limits::reply_amount(&answer),
            };
            match reply {
                limits::Reply::Start { every } => {
                    if every {
                        self.stop_asking_new_projects();
                    }
                    told(ws)?;
                    // What starts is always shown: the limits as saved now, after any change.
                    let (facts, ..) = self.limit_facts(ws, commands_by_us);
                    self.emit(RunEvent::Agent(AgentEvent::Status { text: limits::starting_line(&facts) }));
                    return Ok(());
                }
                limits::Reply::Change => {
                    self.emit(RunEvent::Agent(AgentEvent::Status { text: limits::CHANGE_LINE.into() }));
                    asking = Asking::AfterChange;
                }
                limits::Reply::Told => return told(ws),
                limits::Reply::Spending(limit) => return self.set_offered_spending(ws, limit),
                // Only "No limit" leaves none: anything that isn't an amount is asked about again.
                limits::Reply::AskAmount => {
                    let typed = answer.choice.or(answer.text).filter(|_| matches!(asking, Asking::Amount(_)));
                    asking = Asking::Amount(typed);
                }
            }
        }
        Err(limits::not_started(owed, false))
    }

    /// What the limits cards say, as saved now, and whether Auto mode is on and a new project's
    /// card is shown. Reads the session once (see [`Worker::agent_spec`]).
    fn limit_facts(&self, ws: &Workspace, commands_by_us: bool) -> (limits::Facts, bool, bool) {
        let now = Workspace::open(&ws.root).map_or_else(|_| ws.manifest.clone(), |w| w.manifest);
        let s = self.engine.session();
        let build = &s.settings.build;
        let facts = limits::Facts {
            key_billed: self.spend.key_billed,
            between_turns: self.spend.agent_on_key && self.spend.cap.is_none(),
            commands_by_us,
            spending: now.build_budget(),
            offer: build.spending_limit().unwrap_or(craft_anything_engine::workspace::BUILD_BUDGET_USD),
            command_minutes: build.command_limit_for(&now).as_secs() / 60,
            command_from_settings: now.command_limit_minutes.is_none(),
        };
        (facts, s.settings.auto_mode, build.limits_before_first_build)
    }

    /// Post `card` as a question in the project's inbox and wait for its answer; none when nobody
    /// answered in time.
    fn ask_card(&mut self, card: &limits::Card) -> Result<Option<Answer>, ToolError> {
        let kind = craft_anything_engine::inbox::RequestKind::Question;
        let id = self.inbox.post(kind, &card.title, &card.detail, card.choices.clone(), card.allow_text, None)?;
        self.relay_inbox();
        let stop = self.stop.clone();
        let answer = self.inbox.try_wait(&id, LIMITS_WAIT, &|| stop.is_cancelled())?;
        self.stop.check()?;
        Ok(answer)
    }

    /// "Start, and use these for every new project": new projects' first builds don't show the
    /// card any more. Saved into config.toml as it is on disk now, not from this run's copy of the
    /// settings, which may be older than a change made since. A save that fails is said, and the
    /// build goes on.
    fn stop_asking_new_projects(&self) {
        let path = {
            let mut s = self.engine.session();
            s.settings.build.limits_before_first_build = false;
            s.config_dir().join("config.toml")
        };
        let mut saved = craft_anything_engine::Settings::load_from(&path);
        saved.build.limits_before_first_build = false;
        if let Err(e) = saved.save_to(&path) {
            self.emit(RunEvent::Agent(AgentEvent::Status {
                text: format!(
                    "Couldn't save that new projects start without this card ({}). Turn off \"Show the limits before a new project's first build\" in Settings › Builds instead.",
                    e.message
                ),
            }));
        }
    }

    /// The spending limit picked on the changed-limits card, which is offered only to a project
    /// with none. One the person set while the card waited is theirs, and stays; a project file
    /// that can't be read now stops the build with nothing written.
    fn set_offered_spending(&mut self, ws: &mut Workspace, limit: Option<f64>) -> Result<(), ToolError> {
        ws.try_set_person(|m| {
            if m.build_budget_usd.is_none() {
                m.build_budget_usd = limit;
            }
            m.limits_to_tell = None;
            Ok(())
        })?;
        let text = match ws.manifest.build_budget() {
            Some(limit) => format!("This project's spending limit is {}.", spending::usd(limit)),
            None => "This project has no spending limit.".to_string(),
        };
        self.emit(RunEvent::Agent(AgentEvent::Status { text }));
        Ok(())
    }

    /// Keep the session the agent reported, with the mode it ran in; a lost one leaves neither.
    fn remember_session(ws: &mut Workspace, session: Option<String>, deep: bool) -> Result<(), ToolError> {
        ws.manifest.agent_session_deep = session.is_some().then_some(deep);
        ws.manifest.agent_session = session;
        ws.save()
    }

    /// Run one turn, retrying what the adapter calls retryable, and keep the session it reports
    /// with the mode this run started in.
    fn turn_with_wait(
        &mut self,
        ws: &mut Workspace,
        agent: &mut dyn Conversation,
        prompt: &str,
        deep: bool,
        mut fresh: Option<String>,
        mut wait_for: impl FnMut(&CancelToken, u64) -> Result<(), ToolError>,
    ) -> Result<String, ToolError> {
        let mut prompt = prompt.to_string();
        let (mut tries, mut limited) = (0u64, 0u64);
        let mut retry = false;
        // Kept across retries and the fresh start: whichever conversation is lost, every note
        // taken in this turn so far is one the feed already shows as delivered.
        self.taken_in_turn.clear();
        loop {
            let result = self.converse_turn(ws, agent, &prompt, retry, tries >= TRANSIENT_RETRIES);
            // Kept first, so a card about spending that nobody answers doesn't lose it.
            let lost = result.is_err() && agent.session_lost();
            if lost {
                // The id is for a session this computer doesn't have: never ask for it again.
                Self::remember_session(ws, None, deep).map_err(|e| self.give_back_taken(ws, e))?;
            } else if let Some(id) = agent.session_id() {
                Self::remember_session(ws, Some(id), deep)?;
            }
            // Our own loop held a request back at the spending limit: it was never sent, and the
            // turn carries on from it once the person allows (R5.3).
            // A coding agent that ended its turn at its cap is asked about the same way.
            if let Some(spend) = self.gate.as_ref().and_then(|g| g.take_refused()).or_else(|| self.spend.capped.take()) {
                self.carry_on_after_hold(ws, &spend)?;
                retry = true;
                continue;
            }
            match result {
                Err(_) if lost && let Some(f) = fresh.take() => {
                    self.step(
                        ws,
                        Step::Build,
                        Status::Building,
                        "The builder's earlier conversation isn't on this computer, or has grown too long to continue. Starting a new one from what the project already has…",
                    )
                    .map_err(|e| self.give_back_taken(ws, e))?;
                    prompt = f + &taken_prompt(&self.taken_in_turn);
                    self.refresh_agent_cap(ws)?;
                    retry = false;
                }
                // Nothing to start a new conversation from: the run ends, and the next one sends them.
                Err(e) if lost => return Err(self.give_back_taken(ws, e)),
                // A missing session can only start fresh above, never resume. Only backend
                // Error events become ProgramFailed here; a simultaneous backend failure must
                // not make an inbox or workspace write failure retryable.
                // A rate limit usually lifts by itself, so it gets more tries than other retryable
                // failures' three (#2379).
                Err(e)
                    if !lost
                        && e.code == ErrorCode::ProgramFailed
                        && let Some(failure) = agent.last_failure().filter(|f| f.retryable())
                        && (tries < TRANSIENT_RETRIES || failure.kind == crate::FailureKind::RateLimited) =>
                {
                    let rate_limited = failure.kind == crate::FailureKind::RateLimited;
                    if rate_limited && limited >= RATE_LIMIT_TRIES {
                        let m = format!("The AI's rate limit hadn't lifted after {RATE_LIMIT_TRIES} more tries, so the build stopped. {}", e.message);
                        return Err(ToolError::new(e.code, m)
                            .with_remediation("Check the limits of this AI's account or plan, or choose another AI, then press Try again."));
                    }
                    let count = if rate_limited { &mut limited } else { &mut tries };
                    *count += 1;
                    let n = *count;
                    // Typed status decides whether to retry. A display-only wait remains a
                    // compatibility hint, and never overrides a structured provider delay.
                    let delay = failure.retry_after_secs.or_else(|| crate::failure::retry_after(&e.message));
                    let seconds = match delay {
                        _ if rate_limited => {
                            let own = (30 * n).min(RATE_LIMIT_WAIT);
                            let secs = match delay.map(|secs| secs.saturating_add(1).min(crate::failure::MAX_RETRY_WAIT)) {
                                Some(asked) if n <= RATE_LIMIT_ADVISED => asked,
                                asked => asked.unwrap_or(0).max(own),
                            };
                            let why = e.message.chars().take(160).collect::<String>();
                            let note = format!(
                                "The AI's rate limit was reached. Trying again in {secs} s (try {n} of {RATE_LIMIT_TRIES}; the build stops if the limit hasn't lifted by the last one). It said: {why}"
                            );
                            self.step(ws, Step::Build, Status::Building, &note)?;
                            secs
                        }
                        delay => {
                            let seconds = delay.map_or(30 * n, |secs| secs.saturating_add(1).min(crate::failure::MAX_RETRY_WAIT));
                            let note = format!("Waiting {seconds} seconds before retrying the builder (retry {n} of {TRANSIENT_RETRIES}).");
                            self.step(ws, Step::Build, Status::Building, &note)?;
                            seconds
                        }
                    };
                    let began = Instant::now();
                    let shown = agent.waiting_to_retry(std::time::Duration::from_secs(seconds), rate_limited);
                    wait_for(&self.stop, seconds)?;
                    drop(shown);
                    self.stop.check()?;
                    agent.waited_to_retry(began.elapsed());
                    // A coding agent on a key whose failed try reported no cost isn't tried again
                    // unasked: that try may have been billed (R5.3). What it was billed is off
                    // the next one's cap.
                    self.check_unknown_try(ws)?;
                    self.refresh_agent_cap(ws)?;
                    retry = true;
                }
                r => return r,
            }
        }
    }

    /// Send one message and pump the agent until its turn ends, relaying events and inbox
    /// requests. Returns the agent's reply text.
    fn converse(&mut self, ws: &mut Workspace, agent: &mut dyn Conversation, text: &str) -> Result<String, ToolError> {
        self.converse_turn(ws, agent, text, false, false)
    }

    fn converse_turn(
        &mut self,
        ws: &mut Workspace,
        agent: &mut dyn Conversation,
        text: &str,
        retry: bool,
        transient_retries_exhausted: bool,
    ) -> Result<String, ToolError> {
        // Until its report says what it cost, a try's cost isn't known.
        self.spend.last_try_cost_unknown = true;
        if retry {
            agent.retry(text);
        } else {
            agent.send(text);
        }
        let mut reply = String::new();
        let mut failed = None;
        // What the finished turn billed a key, as the limit counts it.
        let mut turn_billed = 0.0;
        let mut said = HashMap::new();
        // An API builder's next tool (a decompile waiting on Ghidra, #1714) may already hold the
        // session when its last one finishes: the refresh waits for a free moment, so the loop
        // keeps reading what that tool says meanwhile.
        let mut refresh = false;
        // Steps that run unusually long are named in the feed (#2429), never stopped.
        let mut long = long_step::LongSteps::new(self.long_step);
        let roots = [ws.app_dir(), ws.root.clone()];
        loop {
            if self.stop.is_cancelled() {
                agent.stop();
                long.clear();
            }
            for mut e in agent.poll() {
                // Report the final retry failure on the error card that offers Try again.
                if transient_retries_exhausted
                    && let AgentEvent::Error { remediation, .. } = &mut e
                    && !agent.session_lost()
                    && agent.last_failure().is_some_and(|f| f.kind == crate::FailureKind::Transient)
                {
                    let mut guidance =
                        format!("The build stopped after {TRANSIENT_RETRIES} retries. Your progress is saved. Try again to continue this project.");
                    if let Some(previous) = remediation.as_deref().map(str::trim).filter(|text| !text.is_empty()) {
                        guidance.push(' ');
                        guidance.push_str(previous);
                    }
                    *remediation = Some(guidance);
                }
                long.observe(&e, Instant::now(), &roots);
                refresh |= matches!(e, AgentEvent::ToolFinished { .. });
                if matches!(e, AgentEvent::TurnDone { .. }) {
                    refresh_investigation(&mut self.shown().session(), ws);
                    refresh = false;
                }
                match &e {
                    AgentEvent::TextDelta { text } => reply.push_str(text),
                    // Our own loop asks before tools that need consent. The Build tools are the
                    // builder's job (they apply the approval policy themselves); nothing else runs.
                    AgentEvent::ConsentNeeded { call_id, tool, .. } => {
                        if self.engine.registry().get(tool).is_some_and(|s| s.toolset == craft_anything_engine::Toolset::Build) {
                            agent.answer_consent(call_id, true);
                        } else {
                            // Nobody was asked: say so, or the model invents a reason (#1938).
                            agent.refuse_consent(call_id, &format!("{tool}: {BUILD_REFUSES_CONSENT}."));
                        }
                    }
                    // Decided on the tool's own id (its CLI and `mcp__…__` names included).
                    AgentEvent::ToolStarted { tool, .. }
                        if self.engine.registry().canonical(tool) == Some(craft_anything_engine::tools::native_function::PSEUDOCODE_TOOL) =>
                    {
                        ws.manifest.decompiled = true
                    }
                    AgentEvent::Error { message, remediation, .. } => failed = Some((message.clone(), remediation.clone())),
                    _ => {}
                }
                let done = matches!(e, AgentEvent::TurnDone { .. });
                let mut shown = None;
                if done {
                    let counted = self.spend.as_billed(&e);
                    // The cap held for a coding agent's turn becomes what the turn reports.
                    self.spend.turn_reported(&counted);
                    self.record_usage(Some(&counted));
                    // A request the limit held back was never sent: its turn's empty report isn't
                    // spending whose cost is unknown.
                    let withheld = self.gate.as_ref().is_some_and(|g| g.has_refused())
                        && matches!(counted, AgentEvent::TurnDone { input_tokens: 0, output_tokens: 0, .. });
                    self.spend.last_turn_unaccounted |= spending::turn_unaccounted(&counted) && !withheld;
                    turn_billed = spending::billed_in(&counted);
                    shown = Some(counted);
                }
                // The UI and feed classify a turn's cost as the saved tally does: a coding agent
                // on a key reports an estimate, which is what the key was billed; a subscription
                // turn keeps its estimate.
                let shown = shown.unwrap_or(e);
                // A saved session that isn't on this computer isn't the build failing: the turn
                // starts a new one (or, with nothing to start it from, the run's error says why).
                if !(matches!(&shown, AgentEvent::Error { .. }) && agent.session_lost()) {
                    self.emit(RunEvent::Agent(shown));
                }
                if done {
                    self.relay_read_notes(ws)?;
                    for line in newly_said(&ws.inbox_dir(), &mut said) {
                        self.emit(RunEvent::Step { step: Step::Build, text: line });
                    }
                    self.stop.check()?;
                    // A coding agent on a key that stopped at the cap it was given hasn't failed:
                    // it reached the spending limit, which the run asks about (R5.3).
                    if let Some((m, _)) = &failed
                        && let Some(spend) = self.spend.ended_at_cap(&ws.root, turn_billed, m)
                    {
                        self.spend.capped = Some(spend);
                        return Ok(reply);
                    }
                    // An agent-level error (sign-in, crash, limits) ends the run: checking a
                    // build that never happened would only mislead.
                    if let Some((m, r)) = failed {
                        return Err(ToolError::new(ErrorCode::ProgramFailed, m).with_remediation(r.unwrap_or_default()));
                    }
                    return Ok(reply);
                }
            }
            if refresh && let Some(mut session) = self.shown().try_session() {
                refresh_investigation(&mut session, ws);
                refresh = false;
            }
            if !self.stop.is_cancelled() {
                for text in long.due(Instant::now()) {
                    self.emit(RunEvent::Agent(AgentEvent::Status { text }));
                }
            }
            self.relay_inbox();
            self.relay_read_notes(ws)?;
            for line in newly_said(&ws.inbox_dir(), &mut said) {
                self.emit(RunEvent::Step { step: Step::Build, text: line });
            }
            if let Err(error) = self.answer_self_checks(ws) {
                // Leaving before `TurnDone`: what the finished tools wrote still reaches the view,
                // but a stop never waits long on a tool that holds the session (#1746 review).
                if refresh {
                    let until = Instant::now() + LEAVING_REFRESH_WAIT;
                    loop {
                        if let Some(mut session) = self.shown().try_session() {
                            refresh_investigation(&mut session, ws);
                            break;
                        }
                        if Instant::now() >= until {
                            log::warn!("Left without refreshing the investigation: another tool still holds the session.");
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(20));
                    }
                }
                return Err(error);
            }
            if self.usage.as_ref().is_some_and(|c| c.since.elapsed() >= USAGE_FLUSH) {
                self.record_usage(None);
            }
            std::thread::sleep(Duration::from_millis(120));
        }
    }

    /// A turn whose conversation was lost ends with `e`: the notes it took wait for the next run.
    /// That run is sent their text alone, so the Just-ask answers they carried are untold again.
    fn give_back_taken(&mut self, ws: &Workspace, e: ToolError) -> ToolError {
        let taken = std::mem::take(&mut self.taken_in_turn);
        let questions: Vec<AskedQuestion> = taken.iter().flat_map(|n| n.questions.iter().cloned()).collect();
        if !questions.is_empty()
            && let Err(e) = craft_anything_engine::questions::mark_untold(ws, &questions)
        {
            log::warn!("couldn't record that the builder's lost conversation was told questions: {}", e.message);
        }
        self.notes.lock().unwrap_or_else(PoisonError::into_inner).splice(0..0, taken);
        e
    }

    /// Notes the builder took at a step of this turn (its hook claimed them): they join the feed
    /// now and aren't sent again after the turn.
    fn relay_read_notes(&mut self, ws: &mut Workspace) -> Result<(), ToolError> {
        let dir = notes::notes_dir(&ws.inbox_dir());
        let mut read: Vec<Note> = {
            let mut notes = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
            let (read, waiting) = std::mem::take(&mut *notes).into_iter().partition(|n| notes::was_read(&dir, n.id));
            *notes = waiting;
            read
        };
        // The hook already delivered these notes, even if their language choice cannot be saved.
        self.reset_progress_after_notes |= read.iter().any(|n| !n.text.trim().is_empty());
        if let Some((kind, _)) = &self.self_check {
            let requests: Vec<&str> = read.iter().map(|n| n.shown.as_str()).collect();
            if !requests.is_empty()
                && let Err(error) = kind.record_requests(ws, &requests)
            {
                let mut waiting = self.notes.lock().unwrap_or_else(PoisonError::into_inner);
                read.append(&mut *waiting);
                *waiting = read;
                return Err(error);
            }
        }
        resume_ghidra(ws, &read);
        self.taken_in_turn.extend(read.iter().cloned());
        for n in read {
            // The agent's hook took the note, so the Just-ask answers in its text were told.
            if !n.questions.is_empty()
                && let Err(e) = craft_anything_engine::questions::mark_told(ws, &n.questions)
            {
                log::warn!("couldn't record which questions the builder was told: {}", e.message);
            }
            notes::forget(&dir, n.id);
            self.emit(RunEvent::Note { shown: n.shown, pictures: n.pictures });
        }
        Ok(())
    }

    fn relay_inbox(&mut self) {
        for r in self.inbox.pending() {
            if self.seen.insert(r.id.clone()) {
                self.emit(RunEvent::Ask(r));
            }
        }
    }
}

/// What a new conversation is sent, after its start, for the notes the lost one took; nothing
/// when they asked for nothing.
fn taken_prompt(taken: &[Note]) -> String {
    let texts: Vec<String> = taken.iter().map(|n| n.text.clone()).filter(|t| !t.trim().is_empty()).collect();
    if texts.is_empty() {
        return String::new();
    }
    let questions: Vec<AskedQuestion> = taken.iter().flat_map(|n| n.questions.iter().cloned()).collect();
    format!("\n\n{}{}", just_asked(&questions), added_prompt(&texts))
}

/// Notes an earlier run left are a request the person made, as a message is: they start the counts
/// of unchanged turns and of checks that found no working build again, or a run carrying on from a
/// build that reached either limit would stop before its builder reads them. Their files are gone
/// by now, so a count that can't be saved is logged and the run starts anyway. The count is saved
/// on the project as it is on disk: a run that waited in the queue holds a copy from before the
/// run ahead of it finished, and saving that would undo what that run recorded (its session).
fn left_notes_are_a_request(ws: &mut Workspace) {
    let progress = BuildProgress::load(&ws.root).and_then(|mut p| {
        p.reset();
        p.save(&ws.root)
    });
    ws.manifest.not_working_checks = 0;
    let checks = Workspace::open(&ws.root).and_then(|mut now| {
        if now.manifest.not_working_checks == 0 {
            return Ok(());
        }
        now.manifest.not_working_checks = 0;
        now.save()
    });
    if let Err(e) = progress.and(checks) {
        log::warn!("Couldn't start the build's counts again for the notes left waiting: {}", e.message);
    }
}

/// Read the investigation again after the builder's tools changed it; a view refresh, so a failure
/// is only logged.
fn refresh_investigation(session: &mut craft_anything_engine::Session, ws: &Workspace) {
    let project = session.project.clone().filter(|project| project.root == ws.investigation_dir());
    if let Some(project) = project
        && let Err(error) = session.open_project(project)
    {
        log::warn!("Couldn't refresh the investigation: {}", error.message);
    }
}

/// What the tools working for the builder say that the feed hasn't shown yet (a decompile waiting
/// on Ghidra, #1714): each wait's line once per change, as the one-time analysis is shown.
fn newly_said(inbox: &Path, said: &mut HashMap<String, String>) -> Vec<String> {
    let mut lines = Vec::new();
    for (wait, line) in craft_anything_engine::inbox::activity(inbox) {
        if said.get(&wait) != Some(&line) {
            said.insert(wait, line.clone());
            lines.push(line);
        }
    }
    lines
}

/// What the run says, and the status it leaves on the project, when it ends: paused, failed, or
/// a caught bug. A caught bug must not leave the saved status as it last was ("Checking" while
/// nothing runs), or the project looks stuck rather than stopped.
fn run_outcome(result: Result<Result<String, ToolError>, Box<dyn std::any::Any + Send>>, ws: &mut Workspace) -> (bool, String, bool) {
    match result {
        Ok(Ok(m)) => (true, m, false),
        Ok(Err(e)) if e.code == ErrorCode::Cancelled => {
            let _ = ws.set_status(Status::Stopped, "Paused. Send a message to continue.");
            (false, "Paused.".to_string(), true)
        }
        Ok(Err(e)) => {
            let msg = e.for_people();
            let _ = ws.set_status(Status::NeedsYou, msg.clone());
            (false, msg, false)
        }
        Err(_) => {
            let msg = "The workflow hit a bug and stopped safely. Your files are untouched.".to_string();
            let _ = ws.set_status(Status::NeedsYou, msg.clone());
            (false, msg, false)
        }
    }
}

/// What a builder on an API model is told when it calls a tool that needs consent outside the
/// Build tools: the build refuses those itself, without asking the person (#1938).
pub const BUILD_REFUSES_CONSENT: &str = "Nobody was asked: a build doesn't run tools that need the person's consent, so this one didn't run. \
For a plugin's tool, the plugin's `consent` setting in the person's config.toml decides whether it needs consent";

/// Checks in a row that may find the build not working before the run stops and asks for a new
/// request. Each "Try again" used to start another `max_rounds` of checks, with nothing counting
/// across runs, so a build that never came up was checked 40 and 49 times (#736).
pub const NOT_WORKING_CHECK_LIMIT: u32 = 10;

/// How many times a builder turn that did nothing is sent (see [`Worker::builder_turn`]).
const EMPTY_TURN_TRIES: u32 = 2;
/// Said when a builder turn did nothing and its message goes once more.
const EMPTY_TURN_AGAIN: &str =
    "The builder's turn ended at once without doing anything (no tokens, no reply, no tool calls, no file changes). Sending the same message again…";
/// The run's error when the builder did nothing twice in a row.
const EMPTY_TURN: &str =
    "The builder's turn ended twice without doing anything (no tokens, no reply, no tool calls, no file changes), so what it was sent didn't reach it.";
const EMPTY_TURN_FIX: &str = "Send your message again. If it keeps happening, check that the coding agent answers when run on its own.";

/// Wrap a check error that prevented verifying the finished build, preserving its recovery
/// guidance. Unavailable tools keep setup instructions alongside "Try again" (#2178).
fn unchecked_build_error(e: ToolError) -> ToolError {
    const TRY_AGAIN: &str = "Press Try again to check it again. Nothing needs building again.";
    let remediation = match e.remediation.as_deref() {
        Some(fix) if !check::is_unavailable_tool_error(&e) => fix.to_string(),
        Some(fix) if !fix.trim().is_empty() => {
            let fix = fix.trim();
            if fix.ends_with(['.', '!', '?', ':']) { format!("{fix} {TRY_AGAIN}") } else { format!("{fix}. {TRY_AGAIN}") }
        }
        _ => TRY_AGAIN.to_string(),
    };
    let mut out = ToolError::new(e.code, format!("The build is finished, but it couldn't be checked: {}", e.message)).with_remediation(remediation);
    if let Some(details) = e.details {
        out = out.with_details(details);
    }
    out
}

fn not_working(ws: &Workspace) -> ToolError {
    ToolError::new(ErrorCode::OverLimit, format!("The build still isn't working after {} checks in a row, so it stopped.", ws.manifest.not_working_checks))
        .with_remediation("Send a new request with a concrete correction to start again. The last check's note in the feed says what it found.")
}

/// The builder's next request when app/ holds no files: write the project first, then say what the
/// build printed. The reporter's agent claimed `npm run build` had passed while app/ was empty (#736).
const NO_PROJECT_PROMPT: &str = "The check found no project: app/ has no files, so nothing has been written yet and nothing can be built. Create the project's files in app/ now (for a website, a package.json and an index.html or the source files), then build it. Reply with the exact command you ran and the last lines of its output. Say something is built only when that output says so.";

fn no_build_progress(ws: &Workspace) -> ToolError {
    let stop = format!("The build stopped after two builder turns changed no files in {}.", ws.app_place());
    // #736: an empty app/ means the builder never wrote the project, whatever its replies said.
    if app_is_empty(ws) {
        ToolError::new(ErrorCode::OverLimit, format!("{stop} {}", no_files_yet(ws)))
            .with_remediation("Send a new request that asks for the project's files in app/ (such as package.json and index.html), or try another builder.")
    } else {
        ToolError::new(ErrorCode::OverLimit, stop)
            .with_remediation("Send a new request with a concrete correction, or edit the app's files before trying again.")
    }
}

/// Whether the builder has written nothing into app/ (#736). A project folder always holds the
/// workspace's own files, so only app/ can be empty.
fn app_is_empty(ws: &Workspace) -> bool {
    !ws.manifest.app_in_root && folder_is_empty(&ws.app_dir())
}

/// Whether a folder holds nothing: no files or folders, or no folder at all.
fn folder_is_empty(dir: &Path) -> bool {
    std::fs::read_dir(dir).map(|mut entries| entries.next().is_none()).unwrap_or(true)
}

/// Said when app/ is empty, so a builder that claims it built the project can't hide that nothing
/// was written (#736).
fn no_files_yet(ws: &Workspace) -> String {
    format!("{} has no files yet, so the builder hasn't written the project.", ws.app_place())
}

/// Why a coding agent can't build: never signed in, or signed in `before` with a sign-in that no
/// longer works (expired, or signed out), which the person may not expect.
fn not_signed_in(agent: &str, before: bool) -> String {
    let who = crate::cli_agents::display_for(agent);
    if before { format!("{who}'s sign-in on this computer has expired or was signed out.") } else { format!("{who} isn't signed in on this computer.") }
}

/// Largest builder session the project keeps a copy of.
const MAX_KEPT_SESSION: u64 = 64_000_000;
/// How much of a kept session a new one is handed when the old one isn't on this computer.
const HANDOFF_CHARS: usize = 16_000;

/// The builder's session as the project kept it, if it did.
fn kept_session_bytes(ws: &Workspace) -> Option<Vec<u8>> {
    let path = ws.agent_session_path();
    if std::fs::metadata(&path).ok()?.len() > MAX_KEPT_SESSION {
        return None;
    }
    std::fs::read(path).ok()
}

/// The kept session as text, for a handoff (a broken byte doesn't lose the rest).
fn kept_session(ws: &Workspace) -> Option<String> {
    kept_session_bytes(ws).map(|b| String::from_utf8_lossy(&b).into_owned())
}

/// The feed's line when a build starts the new conversation the person asked for (#2436).
const FRESH_CONVERSATION_STEP: &str =
    "Starting a new conversation with the builder, as you asked. It gets the brief and what the project kept of the earlier one…";

/// What an API-backend builder is told first: its tools differ from an agent app's.
const API_BUILDER: &str = "Your tools: build_files_list, build_files_search, build_file_read, build_file_write and build_file_edit for the project's files (paths relative to the project folder, e.g. app/src/main.rs), and build_command_run for commands, which run in app/ (never start dev servers or watchers). Where the steps below mention Read, Write, Edit or Bash, use these. For the checklist step use build_checklist (the same shape as TodoWrite: todos with content, activeForm and status) and call it again as you go. Ask the person with core_person_ask only when a choice really changes the result. Other Craft Anything tools are available too; enable a toolset with enable_toolset when you need it. rebuild_check isn't available in this loop: Craft Anything checks your build after each turn instead.";

/// Added to the API loop's note for a builder that can't look at pictures.
const BLIND_BUILDER: &str = " You can't look at pictures: use capture/README.md, capture/capture.json and the evidence instead.";

/// Added to a refinement for a builder that can check its own work.
const CHECK_BEFORE_REPLYING: &str = " Before you reply, check your build again with rebuild_check. Fix the results it says another builder turn can resolve, and state any remaining unverified comparisons.";

/// The backend the person chose for this project, while it's still set up and on (else the
/// default builds it).
pub fn project_builder<'a>(cfg: &crate::AiConfig, ws: &'a Workspace) -> Option<&'a str> {
    ws.manifest.builder.as_deref().filter(|n| cfg.get(n).is_some_and(|b| b.config.enabled))
}

/// A project's saved builder that is no longer usable, and the AI that builds in its place.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct BuilderReplacement {
    /// The AI the project saved, which is off or gone.
    pub saved: String,
    /// The AI that builds in its place.
    pub used: String,
}

/// When a project's saved builder is off or gone, who builds instead. An explicitly named backend
/// is not a replacement: it is refused if unusable, and nothing falls back.
pub fn builder_replacement(cfg: &crate::AiConfig, ws: &Workspace, explicit: Option<&str>) -> Option<BuilderReplacement> {
    if explicit.is_some() {
        return None;
    }
    let saved = ws.manifest.builder.as_deref().map(str::trim).filter(|s| !s.is_empty())?;
    if project_builder(cfg, ws).is_some() {
        return None;
    }
    let used = builder_backend(cfg, None).ok()?.config.name;
    (used != saved).then(|| BuilderReplacement { saved: saved.to_string(), used })
}

/// The words for a saved builder that was turned off or removed and the one building instead.
/// English for headless callers; the UI formats its own catalog entry from the literal names.
pub fn replaced_builder_notice(saved: &str, used: &str) -> String {
    format!("The AI chosen for this project ({saved}) is turned off or no longer set up. {used} builds instead.")
}

/// The backend that builds: the one named while it is set up and on, else the Builder role's,
/// else an agent app, else any enabled AI backend (which builds with our own agent loop and the
/// Build tools).
pub fn builder_backend(cfg: &crate::AiConfig, named: Option<&str>) -> Result<crate::BackendEntry, ToolError> {
    if let Some(n) = named {
        let Some(entry) = cfg.get(n) else {
            return Err(
                ToolError::invalid(format!("No AI backend named {n:?}")).with_remediation("See `craft-anything-cli ai list`, or add one in Settings → AI.")
            );
        };
        if !entry.config.enabled {
            return Err(ToolError::new(ErrorCode::BadSettings, format!("{} is turned off.", entry.config.name))
                .with_remediation("Turn it on in Settings → AI, or choose another backend for this build."));
        }
        return Ok(entry.clone());
    }
    cfg.backend_for(Role::Builder)
        .or_else(|| cfg.enabled().find(|b| b.config.kind == BackendKind::AgentCli))
        .or_else(|| cfg.enabled().next())
        .cloned()
        .ok_or_else(|| {
            ToolError::new(ErrorCode::BadSettings, "Building needs a coding agent (such as Claude Code) or an AI backend with an API key.")
                .with_remediation("Install a coding agent or add an API key in Settings → AI, then try again.")
        })
}

/// Stops a build whose stack needs a program (`cargo`) this computer doesn't have, with how to get it.
fn missing_program_stop(stack: &str, have: impl Fn(&str) -> bool, flatpak: bool) -> Result<(), ToolError> {
    let Some((program, from)) = stacks::missing_program(stack, have) else { return Ok(()) };
    const OTHER_STACK: &str = "start the project again with another stack (\"Build with\" in the app, --build-with in the CLI)";
    // Installing it on the computer doesn't help: the Flatpak's sandbox can't run it (#2783).
    let remediation = if flatpak {
        format!(
            "This app is running as a Flatpak, and its sandbox can't use {program} from your computer. To build with {stack}, run the AppImage, .deb, .rpm or tarball version instead; or {OTHER_STACK}."
        )
    } else {
        format!("{from}, then try again; or {OTHER_STACK}.")
    };
    Err(ToolError::new(ErrorCode::BadSettings, format!("{stack} is built with {program}, which isn't on this computer.")).with_remediation(remediation))
}
