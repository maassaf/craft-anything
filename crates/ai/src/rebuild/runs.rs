//! Several rebuilds at once. A [`RunSet`] keeps every project's run by folder: up to its limit
//! work at the same time, the rest wait in order and start as others finish. The app and the
//! rebuild tools both hold one; each run keeps its own project's feed, so nothing here depends on
//! which project is on screen.

use super::*;
use craft_anything_engine::workspace::ProjectIdentity;
use std::collections::{HashMap, VecDeque};

/// How a prepared run is started; the built-in worker unless a fork or a test swaps it.
/// `RunSet` has already restored its request and owns cleanup of the saved record.
pub type Starter = Box<dyn FnMut(&AiHub, Workspace, RunOptions) -> Result<RebuildRun, ToolError> + Send>;

/// What [`RunSet::start`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Started {
    Running,
    /// Waiting for a free place; 1 starts next.
    Queued {
        position: usize,
    },
}

/// What [`RunSet::stop`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Stopped {
    /// Asked to stop; its `Finished` event follows.
    Stopping,
    /// Paused before it started. Its request stays for the next manual start.
    Unqueued,
    Nothing,
}

/// An event with the project that produced it, including a queue entry that failed to start.
/// The captured owner distinguishes projects that have occupied the same folder.
pub struct ProjectEvent {
    pub root: PathBuf,
    pub project: Option<craft_anything_engine::workspace::ProjectIdentity>,
    /// The originating run, or the retained run whose display a queued failure belongs to.
    /// An absent prior run is a distinct context from any run started later.
    pub run_started: Option<Instant>,
    /// A queued start failed; this is not the retained run completing again.
    pub from_queue: bool,
    pub event: RunEvent,
}

pub struct RunSet {
    limit: usize,
    /// Running and finished runs (a finished one keeps its preview and unsent notes).
    runs: HashMap<PathBuf, RebuildRun>,
    /// Displaced owners keep their notes, previews and final events while a new generation
    /// uses the same path. A stopped worker still occupies its slot until it finishes.
    /// Keep the latest displaced snapshot at each path for reopening. Older drained, finished
    /// runs are released once no unacknowledged notes need their owner.
    retiring_runs: Vec<(PathBuf, RebuildRun)>,
    queue: VecDeque<(Workspace, RunOptions)>,
    deferred_events: Vec<ProjectEvent>,
    starter: Starter,
    /// A [`keep_queue_moving`] thread is looking after the queue.
    watched: bool,
}

impl std::fmt::Debug for RunSet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RunSet").field("limit", &self.limit).field("running", &self.active()).field("queued", &self.queue.len()).finish()
    }
}

impl RunSet {
    /// At most `limit` runs work at once (at least one).
    pub fn new(limit: usize) -> RunSet {
        RunSet {
            limit: limit.max(1),
            runs: HashMap::new(),
            retiring_runs: Vec::new(),
            queue: VecDeque::new(),
            deferred_events: Vec::new(),
            starter: Box::new(RebuildRun::start_prepared),
            watched: false,
        }
    }

    /// Start runs another way (a fork's runner, or a test's).
    pub fn with_starter(mut self, starter: Starter) -> RunSet {
        self.starter = starter;
        self
    }

    /// Change how many may work at once; runs already working go on.
    pub fn set_limit(&mut self, limit: usize) {
        self.limit = limit.max(1);
    }

    pub fn limit(&self) -> usize {
        self.limit
    }

    /// Start a run on `ws`, or queue it when `limit` are already working. A project that is
    /// working or queued is refused.
    pub fn start(&mut self, hub: &AiHub, ws: Workspace, opts: RunOptions) -> Result<Started, ToolError> {
        self.start_with_notes(hub, ws, opts, &[]).map(|(started, _)| started)
    }

    /// Restore the saved request before adding notes retained by a finished run. A genuinely
    /// new message still replaces that request; retained notes alone do not.
    pub fn start_with_notes(&mut self, hub: &AiHub, ws: Workspace, opts: RunOptions, pending: &[Note]) -> Result<(Started, Option<feed::UserItem>), ToolError> {
        self.start_with_notes_after_restore(hub, ws, opts, pending, || {})
    }

    fn start_with_notes_after_restore(
        &mut self,
        hub: &AiHub,
        mut ws: Workspace,
        mut opts: RunOptions,
        pending: &[Note],
        restored: impl FnOnce(),
    ) -> Result<(Started, Option<feed::UserItem>), ToolError> {
        // Validate the incoming owner before retiring anything at its path. Queueing also
        // needs its latest session and builder choices, not the caller's older manifest.
        ws.reload()?;
        let project = ws.identity()?.clone();
        let root = project.root().to_path_buf();
        let running = self
            .runs
            .values()
            .chain(self.retiring_runs.iter().map(|(_, run)| run))
            .any(|run| run.is_running() && run.project_identity().is_ok_and(|owner| owner == &project));
        if running || self.queue.iter().any(|(waiting, _)| waiting.identity().is_ok_and(|owner| owner == &project)) {
            return Err(
                ToolError::new(ErrorCode::BadInput, "This project is already building.").with_remediation("Add to it while it works, or stop it first.")
            );
        }
        // A new attempt must not show the previous run's Try again line, even when it is queued or
        // refused before a builder turn. The same reset is in a direct `RebuildRun::start`, and a
        // failed reset refuses the attempt instead of leaving the old line saved.
        clear_last_run(&project)?;
        self.retire_other_owners(&project)?;
        ws.root = root.clone();
        let explicit = opts.message.is_some();
        // Queueing saves its waiting status too. Keep the last run's final session and builder
        // choices, rather than writing them back from the caller's older project snapshot.
        ws.reload()?;
        let saved = queued_request::restore(&ws, &mut opts)?;
        restored();
        let mut displayed = Vec::new();
        if !pending.is_empty() {
            if let Some(run) = self.get_for_project(&project) {
                displayed = run.displayed_notes();
            }
            let _project = ws.reserve()?;
            displayed.extend(notes::displayed(&notes::notes_dir(&ws.inbox_dir()))?);
        }
        let adopted = include_pending_notes(&mut opts, pending, explicit, &displayed);
        if self.active() < self.limit && self.queue.is_empty() {
            let run = if explicit {
                queued_request::start_replacing(&ws, saved.as_ref(), || (self.starter)(hub, ws.clone(), opts))
            } else {
                queued_request::start_continued(&ws, saved.as_ref(), || (self.starter)(hub, ws.clone(), opts))
            }?;
            let pending = self.replace_run(root, run);
            self.deferred_events.extend(pending);
            return Ok((Started::Running, adopted));
        }
        // Fail now, not when its turn comes, when no coding agent is set up.
        let cfg = hub.config();
        builder_backend(&cfg, opts.backend.as_deref().or_else(|| super::project_builder(&cfg, &ws)))?;
        if explicit {
            queued_request::save(&ws, &opts)?;
        } else {
            queued_request::save_continued(&ws, &opts, saved.as_ref())?;
        }
        ws.set_status(Status::Stopped, "Waiting for a build slot.")?;
        self.queue.push_back((ws, opts));
        Ok((Started::Queued { position: self.queue.len() }, adopted))
    }

    /// A finished worker can still have usage and completion events in its receiver. Keep
    /// their original context before replacing it, including events delivered by the starter.
    fn replace_run(&mut self, root: PathBuf, run: RebuildRun) -> Vec<ProjectEvent> {
        let pending = if let Some(mut previous) = self.runs.remove(&root) {
            let project = previous.project_identity().ok().cloned();
            let run_started = Some(previous.started());
            previous
                .poll()
                .into_iter()
                .map(|event| ProjectEvent { root: root.clone(), project: project.clone(), run_started, from_queue: false, event })
                .collect()
        } else {
            Vec::new()
        };
        self.runs.insert(root, run);
        pending
    }

    fn retire_other_owners(&mut self, project: &ProjectIdentity) -> Result<(), ToolError> {
        // Reload may have raced with a restored directory. Verify the incoming owner at the
        // boundary that stops workers or discards queue entries, before changing either one.
        let _project = project.reserve()?;
        let root = project.root();
        if self.runs.get(root).is_some_and(|run| run.project_identity().ok() != Some(project))
            && let Some(run) = self.runs.remove(root)
        {
            run.stop();
            self.retiring_runs.push((root.to_path_buf(), run));
        }
        let mut position = 0;
        while position < self.queue.len() {
            let (waiting, _) = &self.queue[position];
            if waiting.root != root || waiting.identity().ok() == Some(project) {
                position += 1;
                continue;
            }
            let Some((mut waiting, _)) = self.queue.remove(position) else { break };
            let owner = waiting.identity().ok().cloned();
            let error = waiting.reload().err().unwrap_or_else(|| {
                ToolError::new(ErrorCode::FileChanged, "This queued project's path was replaced. Its saved request was kept without starting it.")
                    .with_remediation("Reopen the original project before continuing its request.")
            });
            // The original backup may now be in a renamed directory. Never consume it or
            // write status through this path, which belongs to the incoming owner.
            let run_started = owner.as_ref().and_then(|owner| self.get_for_project(owner)).map(RebuildRun::started);
            self.deferred_events.push(ProjectEvent {
                root: root.to_path_buf(),
                project: owner,
                run_started,
                from_queue: true,
                event: RunEvent::Finished { ok: false, message: error.for_people(), paused: false },
            });
        }
        Ok(())
    }

    /// Every run's new events, by project folder, then start queued runs in the places that came
    /// free. A queued run that can't start gives a `Finished { ok: false }` with the reason.
    pub fn poll(&mut self, hub: &AiHub) -> Vec<(PathBuf, RunEvent)> {
        self.poll_with_identity(hub).into_iter().map(|update| (update.root, update.event)).collect()
    }

    /// Like [`Self::poll`], retaining the original owner even when a failed queued start has
    /// already left the queue and another project now occupies its folder.
    pub fn poll_with_identity(&mut self, hub: &AiHub) -> Vec<ProjectEvent> {
        let mut out = std::mem::take(&mut self.deferred_events);
        for (root, run) in &mut self.runs {
            let project = run.project_identity().ok().cloned();
            let run_started = Some(run.started());
            out.extend(run.poll().into_iter().map(|event| ProjectEvent {
                root: root.clone(),
                project: project.clone(),
                run_started,
                from_queue: false,
                event,
            }));
        }
        let latest: HashMap<_, _> = self.retiring_runs.iter().enumerate().map(|(index, (root, _))| (root.clone(), index)).collect();
        let mut index = 0;
        self.retiring_runs.retain_mut(|(root, run)| {
            let project = run.project_identity().ok().cloned();
            let run_started = Some(run.started());
            // Observe completion before draining: the worker publishes its last events before
            // clearing running. Keep the run through the poll that returns those events so
            // callers can still inspect its feed and hand off its notes.
            let running = run.is_running();
            let events = run.poll();
            let latest_snapshot = latest.get(root) == Some(&index);
            index += 1;
            let keep = latest_snapshot || running || !events.is_empty() || !run.notes.lock().unwrap_or_else(PoisonError::into_inner).is_empty();
            out.extend(events.into_iter().map(|event| ProjectEvent { root: root.clone(), project: project.clone(), run_started, from_queue: false, event }));
            keep
        });
        while self.active() < self.limit {
            let Some((mut ws, opts)) = self.queue.pop_front() else { break };
            let project = ws.identity().ok().cloned();
            // The project as it is now (its Builder may have been changed while it waited), the copy
            // `RebuildRun::start` reads too.
            let refreshed = ws.reload();
            let root = ws.root.clone();
            let mut keep = ws.clone();
            let saved = queued_request::QueuedRequest::from_options(&opts);
            let started = refreshed.and_then(|()| queued_request::start(&keep, saved.as_ref(), || (self.starter)(hub, ws, opts)));
            match started {
                Ok(run) => {
                    out.extend(self.replace_run(root, run));
                }
                Err(e) => {
                    let message = e.for_people();
                    if !queued_request::is_replay(&e) {
                        let _ = keep.set_status(Status::NeedsYou, message.clone());
                    }
                    let run_started = project.as_ref().and_then(|owner| self.get_for_project(owner)).map(RebuildRun::started);
                    out.push(ProjectEvent { root, project, run_started, from_queue: true, event: RunEvent::Finished { ok: false, message, paused: false } });
                }
            }
        }
        out
    }

    /// The project's run, working or finished.
    pub fn get(&self, root: &Path) -> Option<&RebuildRun> {
        self.runs.get(root).or_else(|| self.runs.get(&run_key(root)))
    }

    pub fn get_mut(&mut self, root: &Path) -> Option<&mut RebuildRun> {
        let key = if self.runs.contains_key(root) { root.to_path_buf() } else { run_key(root) };
        self.runs.get_mut(&key)
    }

    /// The current registry slot for this captured owner. This lookup performs no filesystem
    /// I/O and excludes displaced runs kept only for their final events and conversation.
    pub fn current_for_project(&self, project: &ProjectIdentity) -> Option<&RebuildRun> {
        self.runs.get(project.root()).filter(|run| run.project_identity().ok() == Some(project))
    }

    /// Read the captured owner's run, including its retained state after another generation
    /// took the same path. This never reopens the path to choose a different owner.
    pub fn get_for_project(&self, project: &ProjectIdentity) -> Option<&RebuildRun> {
        self.current_for_project(project)
            .or_else(|| self.retiring_runs.iter().rev().map(|(_, run)| run).find(|run| run.project_identity().ok() == Some(project)))
    }

    /// Find the exact source of retained events or notes, even after its owner starts again.
    /// An ordinary same-owner replacement may already have released that instance.
    pub fn get_instance_for_project(&self, project: &ProjectIdentity, started: Instant) -> Option<&RebuildRun> {
        self.runs
            .get(project.root())
            .into_iter()
            .chain(self.retiring_runs.iter().rev().map(|(_, run)| run))
            .find(|run| run.started() == started && run.project_identity().ok() == Some(project))
    }

    pub fn get_mut_for_project(&mut self, project: &ProjectIdentity) -> Option<&mut RebuildRun> {
        if self.runs.get(project.root()).is_some_and(|run| run.project_identity().ok() == Some(project)) {
            return self.runs.get_mut(project.root());
        }
        self.retiring_runs.iter_mut().rev().map(|(_, run)| run).find(|run| run.project_identity().ok() == Some(project))
    }

    /// The project's run is working.
    pub fn is_running(&self, root: &Path) -> bool {
        self.get(root).is_some_and(RebuildRun::is_running)
    }

    /// Its place in the queue (1 starts next).
    pub fn position(&self, root: &Path) -> Option<usize> {
        self.queue
            .iter()
            .position(|(ws, _)| ws.root == root)
            .or_else(|| {
                let key = run_key(root);
                self.queue.iter().position(|(ws, _)| ws.root == key)
            })
            .map(|i| i + 1)
    }

    /// The queued project's captured workspace, without reopening its path.
    pub fn queued_workspace(&self, root: &Path) -> Option<&Workspace> {
        self.queue.get(self.position(root)? - 1).map(|(ws, _)| ws)
    }

    /// The waiting request has not reached its run's feed yet. Display its exact words and
    /// pictures without treating an equal message from an earlier run as the same request.
    pub fn queued_user(&self, root: &Path) -> Option<feed::UserItem> {
        let (_, opts) = self.queue.get(self.position(root)? - 1)?;
        opts.feed_user()
    }

    /// How many are waiting.
    pub fn waiting(&self) -> usize {
        self.queue.len()
    }

    /// Working or waiting.
    pub fn is_busy(&self, root: &Path) -> bool {
        self.is_running(root) || self.position(root).is_some()
    }

    /// How many are working.
    pub fn active(&self) -> usize {
        self.runs.values().chain(self.retiring_runs.iter().map(|(_, run)| run)).filter(|r| r.is_running()).count()
    }

    /// Any project is working or waiting.
    pub fn any_busy(&self) -> bool {
        self.active() > 0 || !self.queue.is_empty()
    }

    /// The current projects working or waiting. Displaced owners still occupy slots until
    /// they finish, but no longer identify the project currently at their old path.
    pub fn busy(&self) -> Vec<PathBuf> {
        let mut v: Vec<PathBuf> = self.runs.iter().filter(|(_, r)| r.is_running()).map(|(p, _)| p.clone()).collect();
        v.extend(self.queue.iter().map(|(ws, _)| ws.root.clone()));
        v
    }

    /// Stop the project's run, or take it out of the queue.
    pub fn stop(&mut self, root: &Path) -> Stopped {
        if let Some(position) = self.position(root) {
            self.queue.remove(position - 1);
            return Stopped::Unqueued;
        }
        match self.get(root).filter(|r| r.is_running()) {
            Some(r) => {
                r.stop();
                Stopped::Stopping
            }
            None => Stopped::Nothing,
        }
    }

    /// Stop only the owner already selected by the caller. A replacement reached through
    /// the same path or an alias cannot stop a run belonging to an earlier generation.
    pub fn stop_for_project(&mut self, project: &ProjectIdentity) -> Stopped {
        if let Some(position) = self.queue.iter().position(|(ws, _)| ws.identity().ok() == Some(project)) {
            self.queue.remove(position);
            return Stopped::Unqueued;
        }
        match self.get_for_project(project).filter(|run| run.is_running()) {
            Some(run) => {
                run.stop();
                Stopped::Stopping
            }
            None => Stopped::Nothing,
        }
    }

    /// Empty the queue and stop every run (closing the app).
    pub fn stop_all(&mut self) {
        self.queue.clear();
        for r in self.runs.values().chain(self.retiring_runs.iter().map(|(_, run)| run)) {
            r.stop();
        }
    }
}

fn run_key(root: &Path) -> PathBuf {
    // Keep a deleted project's canonical key addressable without inventing a new identity.
    std::fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf())
}

fn include_pending_notes(opts: &mut RunOptions, pending: &[Note], explicit: bool, displayed: &[notes::Carried]) -> Option<feed::UserItem> {
    use queued_request::{PartKind, RequestPart};

    let mut pending: Vec<_> = pending.iter().filter(|note| !opts.carried_notes.contains(&notes::Carried::from(*note))).collect();
    if pending.is_empty() {
        return None;
    }
    pending.sort_by_key(|note| note.added);
    let mut incoming: VecDeque<_> = pending
        .iter()
        .map(|note| {
            let visible = !displayed.contains(&notes::Carried::from(*note));
            RequestPart {
                kind: PartKind::Note,
                asked: note.added,
                message: Some(note.text.clone()),
                shown: Some(note.shown.clone()),
                shown_pictures: note.pictures.clone(),
                feed_display: Some(RequestDisplay {
                    shown: visible.then(|| note.shown.clone()),
                    pictures: if visible { note.pictures.clone() } else { Vec::new() },
                }),
            }
        })
        .collect();
    let existing = if !explicit && !opts.request_parts.is_empty() {
        opts.request_parts.clone()
    } else if opts.message.is_some() || opts.shown.is_some() || !opts.shown_pictures.is_empty() || opts.feed_display.is_some() {
        vec![RequestPart::from_options(opts)]
    } else {
        Vec::new()
    };
    let mut parts = Vec::with_capacity(existing.len() + incoming.len());
    if explicit {
        // A new explicit request wins over every retained note, even if clocks disagree.
        parts.extend(incoming);
        parts.extend(existing);
    } else {
        let mut boundary = None;
        for part in existing {
            // Retain earlier explicit precedence instead of sorting a saved request back
            // before notes it overrode. Each piece still keeps its actual original time.
            let at = boundary.map_or(part.asked, |previous: std::time::SystemTime| previous.max(part.asked));
            boundary = Some(at);
            while incoming.front().is_some_and(|note| note.asked < at || (note.asked == at && part.kind != PartKind::Note)) {
                if let Some(note) = incoming.pop_front() {
                    parts.push(note);
                }
            }
            parts.push(part);
        }
        parts.extend(incoming);
    }
    let combined = RequestPart::combined(&parts)?;
    if !explicit {
        opts.asked = combined.asked;
    }
    opts.message = combined.message;
    opts.shown = combined.shown;
    opts.shown_pictures = combined.shown_pictures;
    opts.feed_display = combined.feed_display;
    opts.request_parts = parts;
    opts.carried_notes.extend(pending.into_iter().map(notes::Carried::from));
    opts.feed_user()
}

/// Poll `set` every `every` on a background thread while runs wait, so queued runs start as
/// soon as a place comes free: for holders that poll only when called (the rebuild tools, which
/// an MCP client may not call again for a while). `settings_path` is the session's config file,
/// read when the session is busy. One thread per set at a time; it ends when the queue is empty
/// or the engine is gone, and never waits on a busy session.
pub fn keep_queue_moving(set: &Arc<Mutex<RunSet>>, engine: &Arc<Engine>, settings_path: PathBuf, every: Duration) {
    {
        let mut s = set.lock().unwrap_or_else(PoisonError::into_inner);
        if s.watched || s.queue.is_empty() {
            return;
        }
        s.watched = true;
    }
    let (set_ref, engine_ref) = (Arc::downgrade(set), Arc::downgrade(engine));
    let spawned = std::thread::Builder::new().name("rebuild-queue".into()).spawn(move || {
        loop {
            std::thread::sleep(every);
            let Some(set) = set_ref.upgrade() else { return };
            let mut s = set.lock().unwrap_or_else(PoisonError::into_inner);
            let Some(engine) = engine_ref.upgrade() else {
                s.watched = false;
                return;
            };
            if let Some(session) = engine.try_session() {
                s.set_limit(session.settings.build.parallel);
            }
            // Each run keeps its own project's feed, so the events aren't needed here.
            let hub = AiHub::with_stores(engine, settings_path.clone(), crate::KeyStore::system());
            let _ = s.poll(&hub);
            if s.queue.is_empty() {
                s.watched = false;
                return;
            }
        }
    });
    if spawned.is_err() {
        set.lock().unwrap_or_else(PoisonError::into_inner).watched = false;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::rebuild::StandIns;
    use craft_anything_engine::workspace::RunUsage;

    /// A hub whose Builder is an agent app, so queued runs pass the up-front check.
    fn hub() -> AiHub {
        let mut s = craft_anything_engine::testing::session();
        s.settings.ai = toml::from_str("[[backends]]\nname = \"Agent\"\nkind = \"agent_cli\"\nmodel = \"claude-code\"\n").unwrap();
        assert!(builder_backend(&crate::AiConfig::from_settings(&s.settings), None).is_ok());
        AiHub::new(Arc::new(Engine::new(s)))
    }

    type SeenRequest = (Option<String>, Option<String>, Vec<PathBuf>);

    fn remembering_requests(seen: Arc<Mutex<Vec<SeenRequest>>>) -> Starter {
        let mut start = StandIns::new().starter();
        Box::new(move |hub, ws, opts| {
            seen.lock().unwrap().push((opts.message.clone(), opts.shown.clone(), opts.shown_pictures.clone()));
            start(hub, ws, opts)
        })
    }

    fn retained_note(id: u64, seconds: u64, text: &str) -> Note {
        Note {
            id,
            text: text.into(),
            shown: text.into(),
            pictures: vec![PathBuf::from(format!("attachments/note-{id}.png"))],
            questions: Vec::new(),
            added: std::time::UNIX_EPOCH + Duration::from_secs(seconds),
        }
    }

    fn recorded_language(opts: &RunOptions) -> Option<craft_anything_engine::workspace::WebsiteLanguage> {
        let directory = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(directory.path(), "Site", "Build this website", TargetRef::None).unwrap();
        opts.kinds.get("website").unwrap().record_requests(&mut ws, &[opts.shown.as_deref().unwrap()]).unwrap();
        Workspace::open(&ws.root).unwrap().manifest.website_language
    }

    #[test]
    fn a_hidden_explicit_request_keeps_its_settings_when_retained_notes_are_added() {
        use craft_anything_engine::workspace::WebsiteLanguage;

        for already_displayed in [false, true] {
            let note = retained_note(7, 10, "Keep the header blue");
            let displayed = if already_displayed { vec![notes::Carried::from(&note)] } else { Vec::new() };
            let mut opts = RunOptions {
                message: Some("Translate the site into German".into()),
                shown_pictures: vec![PathBuf::from("attachments/hidden-request.png")],
                ..Default::default()
            };
            let visible = include_pending_notes(&mut opts, std::slice::from_ref(&note), true, &displayed);
            assert_eq!(recorded_language(&opts), Some(WebsiteLanguage::Requested { tag: "de".into() }));
            assert!(opts.message.as_deref().unwrap().contains("Translate the site into German"));
            if already_displayed {
                assert!(visible.is_none(), "an already displayed note cannot reveal a deliberately hidden request");
            } else {
                let visible = visible.unwrap();
                assert_eq!(visible.text(), note.shown);
                assert_eq!(visible.pictures(), note.pictures, "the hidden request's attachments stay out of the feed too");
            }
        }
    }

    #[test]
    fn continuing_a_saved_request_applies_the_latest_instruction() {
        use craft_anything_engine::workspace::WebsiteLanguage;

        let notes = [retained_note(7, 10, "Translate the site into Italian"), retained_note(8, 30, "Translate the site into German")];
        // A saved request can be older than the retained note, or newer because another window
        // saved it later. Both prompt and settings follow the original request times.
        for (seconds, expected, order) in [(20, "de", [7, 9, 8]), (40, "fr", [7, 8, 9])] {
            let asked = std::time::UNIX_EPOCH + Duration::from_secs(seconds);
            let mut opts = RunOptions {
                message: Some("Rebuild this website in French".into()),
                shown: Some("Rebuild this website in French".into()),
                shown_pictures: vec![PathBuf::from("attachments/note-9.png")],
                asked,
                ..Default::default()
            };
            let visible = include_pending_notes(&mut opts, &notes, false, &[]).unwrap();
            assert_eq!(recorded_language(&opts), Some(WebsiteLanguage::Requested { tag: expected.into() }));
            assert_eq!(opts.message.as_deref(), opts.shown.as_deref(), "the builder receives the same instruction order as the settings handler");
            let pictures: Vec<_> = order.map(|id| PathBuf::from(format!("attachments/note-{id}.png"))).into();
            assert_eq!(visible.pictures(), pictures);
            assert_eq!(opts.shown_pictures, pictures);
            assert_eq!(visible.text(), opts.shown.as_deref().unwrap());
            assert_eq!(opts.asked, asked.max(notes[1].added), "resuming cannot turn old instructions into a newly dated request");
        }
    }

    #[test]
    fn repeated_queue_merges_keep_each_original_instruction_time_and_display() {
        use craft_anything_engine::workspace::WebsiteLanguage;

        for hidden in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create(directory.path(), "Queued", "Build this website", TargetRef::None).unwrap();
            let original = "Rebuild this website in French";
            let layout = retained_note(7, 30, "Keep the header blue");
            let german = retained_note(8, 20, "Translate the site into German");
            let displayed = if hidden { vec![notes::Carried::from(&layout)] } else { Vec::new() };
            let mut first = RunOptions {
                message: Some(original.into()),
                shown: (!hidden).then(|| original.into()),
                shown_pictures: vec![PathBuf::from("attachments/note-9.png")],
                asked: std::time::UNIX_EPOCH + Duration::from_secs(10),
                ..Default::default()
            };
            let first_visible = include_pending_notes(&mut first, std::slice::from_ref(&layout), false, &displayed);
            assert_eq!(first_visible.is_none(), hidden);
            queued_request::save(&ws, &first).unwrap();

            let reopened = Workspace::open(&ws.root).unwrap();
            let mut continued = RunOptions::default();
            queued_request::restore(&reopened, &mut continued).unwrap();
            let visible = include_pending_notes(&mut continued, &[layout.clone(), german.clone()], false, &displayed).unwrap();
            let ordered = format!("{original}\n\n{}\n\n{}", german.text, layout.text);
            assert_eq!(continued.message.as_deref(), Some(ordered.as_str()), "a later note cannot move the earlier French request after German");
            assert_eq!(continued.shown, continued.message, "settings retain hidden instructions as well as visible ones");
            assert_eq!(recorded_language(&continued), Some(WebsiteLanguage::Requested { tag: "de".into() }));
            let pictures = [9, 8, 7].map(|id| PathBuf::from(format!("attachments/note-{id}.png")));
            assert_eq!(continued.shown_pictures, pictures);
            if hidden {
                assert_eq!(visible.text(), german.shown);
                assert_eq!(visible.pictures(), german.pictures, "neither the hidden request nor the displayed layout note reappears");
            } else {
                assert_eq!(visible.text(), ordered);
                assert_eq!(visible.pictures(), pictures);
            }
            assert_eq!(continued.asked, layout.added, "merging again does not redate any instruction");
            assert_eq!(continued.carried_notes.len(), 2, "the layout note was already included before restart");
            assert_eq!(
                continued.request_parts.iter().map(|part| part.asked).collect::<Vec<_>>(),
                [10, 20, 30].map(|seconds| std::time::UNIX_EPOCH + Duration::from_secs(seconds))
            );
            queued_request::save(&reopened, &continued).unwrap();
            let mut restored = RunOptions::default();
            queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut restored).unwrap();
            assert_eq!(restored.message, continued.message);
            assert_eq!(restored.shown, continued.shown);
            assert_eq!(restored.shown_pictures, continued.shown_pictures);
            assert_eq!(restored.feed_display, continued.feed_display);
            assert_eq!(restored.carried_notes, continued.carried_notes);
            assert_eq!(restored.request_parts, continued.request_parts);

            let later = retained_note(10, 40, "Make the search box wider");
            include_pending_notes(&mut restored, &[layout, german, later.clone()], false, &displayed);
            assert_eq!(restored.message.as_deref(), Some(format!("{ordered}\n\n{}", later.text).as_str()));
            assert_eq!(recorded_language(&restored), Some(WebsiteLanguage::Requested { tag: "de".into() }));
            assert_eq!(restored.carried_notes.len(), 3);
        }
    }

    #[test]
    fn an_explicit_request_keeps_its_precedence_after_another_queue_merge() {
        use craft_anything_engine::workspace::WebsiteLanguage;

        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Queued", "Build this website", TargetRef::None).unwrap();
        queued_request::save(&ws, &RunOptions { message: Some("Old request in French".into()), ..Default::default() }).unwrap();
        let german = retained_note(7, 20, "Translate the site into German");
        let layout = retained_note(8, 30, "Keep the header blue");
        let original = "Translate the site into Italian";
        let asked = std::time::UNIX_EPOCH + Duration::from_secs(5);
        let mut fresh = RunOptions { message: Some(original.into()), shown: Some(original.into()), asked, ..Default::default() };
        queued_request::restore(&ws, &mut fresh).unwrap();
        include_pending_notes(&mut fresh, &[german.clone(), layout.clone()], true, &[]);
        assert_eq!(fresh.asked, asked, "a new explicit request keeps its own original time even when clocks disagree");
        assert_eq!(recorded_language(&fresh), Some(WebsiteLanguage::Requested { tag: "it".into() }));
        queued_request::save(&ws, &fresh).unwrap();

        let mut continued = RunOptions::default();
        queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut continued).unwrap();
        let between = retained_note(9, 25, "Make the search box wider");
        include_pending_notes(&mut continued, std::slice::from_ref(&between), false, &[]);
        assert_eq!(continued.message.as_deref(), Some(format!("{}\n\n{}\n\n{}\n\n{original}", german.text, between.text, layout.text).as_str()));
        assert_eq!(recorded_language(&continued), Some(WebsiteLanguage::Requested { tag: "it".into() }), "requeueing must not undo explicit precedence");
        assert!(!continued.message.as_deref().unwrap().contains("Old request"));
        queued_request::save(&ws, &continued).unwrap();

        let mut latest = RunOptions::default();
        queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut latest).unwrap();
        let french = retained_note(10, 40, "Translate the site into French");
        include_pending_notes(&mut latest, std::slice::from_ref(&french), false, &[]);
        assert!(latest.message.as_deref().unwrap().ends_with(&french.text));
        assert_eq!(recorded_language(&latest), Some(WebsiteLanguage::Requested { tag: "fr".into() }), "a genuinely later instruction still takes effect");
    }

    #[test]
    fn a_new_explicit_request_still_follows_all_retained_notes() {
        use craft_anything_engine::workspace::WebsiteLanguage;

        let notes = [retained_note(7, 10, "Translate the site into Italian"), retained_note(8, 30, "Translate the site into German")];
        let mut opts =
            RunOptions { message: Some("Rebuild this website in French".into()), shown: Some("Rebuild this website in French".into()), ..Default::default() };
        include_pending_notes(&mut opts, &notes, true, &[]);
        assert_eq!(recorded_language(&opts), Some(WebsiteLanguage::Requested { tag: "fr".into() }));
        assert!(opts.message.as_deref().unwrap().ends_with("Rebuild this website in French"));
    }

    #[test]
    fn a_queued_request_survives_shutdown_and_an_abruptly_lost_queue() {
        for stopped in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
            let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
            let picture = b.root.join("pictures/reference.png");
            let opts = RunOptions {
                message: Some("Keep the exact request\nwith its attachment path".into()),
                shown: Some("Keep the exact request".into()),
                shown_pictures: vec![picture.clone()],
                ..RunOptions::default()
            };
            let hub = hub();
            let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
            set.start(&hub, a, RunOptions::default()).unwrap();
            assert_eq!(set.start(&hub, b.clone(), opts).unwrap(), Started::Queued { position: 1 });
            assert_eq!(Workspace::open(&b.root).unwrap().manifest.status, Status::Stopped, "a reopened project offers Continue");
            if stopped {
                set.stop_all();
            }
            drop(set);

            let seen = Arc::new(Mutex::new(Vec::new()));
            let mut reopened = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
            assert_eq!(reopened.start(&hub, Workspace::open(&b.root).unwrap(), RunOptions::default()).unwrap(), Started::Running);
            assert_eq!(
                *seen.lock().unwrap(),
                [(Some("Keep the exact request\nwith its attachment path".into()), Some("Keep the exact request".into()), vec![picture])],
                "the next run receives the request, its display text and its pictures after the queue is gone"
            );
        }
    }

    /// A failed reset of the previous Try again line refuses the start before the starter runs.
    #[test]
    fn a_failed_last_run_reset_refuses_the_start() {
        use craft_anything_engine::workspace::{RunUsage, USAGE_FILE, USAGE_VERSION};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let future = ProjectUsage { version: USAGE_VERSION + 1, last_run: Some(RunUsage::default()), ..ProjectUsage::default() };
        std::fs::write(ws.root.join(USAGE_FILE), serde_json::to_vec(&future).unwrap()).unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(Box::new(|_, _, _| panic!("the starter must not run")));
        let error = set.start(&hub, ws.clone(), RunOptions::default()).unwrap_err();
        assert!(error.message.contains("newer Craft Anything"), "{error:?}");
        assert_eq!((set.active(), set.position(&ws.root)), (0, None), "nothing started or queued");
        let direct = RebuildRun::start(&hub, ws, RunOptions::default());
        assert!(matches!(direct, Err(e) if e.message.contains("newer Craft Anything")), "a direct start is refused too");
    }

    #[test]
    fn a_queued_request_is_not_accepted_when_it_cannot_be_saved() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        std::fs::remove_dir_all(b.inbox_dir()).unwrap();
        std::fs::write(b.inbox_dir(), b"not a folder").unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, a, RunOptions::default()).unwrap();
        let result = set.start(&hub, b.clone(), RunOptions { message: Some("Keep this request".into()), ..RunOptions::default() });
        assert!(result.is_err(), "an accepted request must outlive the in-memory queue");
        assert_eq!(set.position(&b.root), None, "a failed save must not enqueue the request");
    }

    #[test]
    fn a_queued_request_survives_a_failure_to_start() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let b_root = b.identity().unwrap().root().to_path_buf();
        let hub = hub();
        let fake = StandIns::new().failing("B");
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        set.start(&hub, b.clone(), RunOptions { message: Some("Retry this request".into()), ..RunOptions::default() }).unwrap();
        fake.finish(&a.root);
        assert!(set.poll(&hub).iter().any(|(root, e)| root == &b_root && matches!(e, RunEvent::Finished { ok: false, .. })));
        drop(set);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reopened = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
        reopened.start(&hub, b, RunOptions::default()).unwrap();
        assert_eq!(seen.lock().unwrap()[0].0.as_deref(), Some("Retry this request"));
    }

    #[test]
    fn a_changed_unreadable_request_stops_its_queued_start_and_leaves_the_next_project_free() {
        for case in ["malformed", "newer", "unreadable"] {
            let d = tempfile::tempdir().unwrap();
            let blocker = Workspace::create(d.path(), "Blocker", "A game", TargetRef::None).unwrap();
            let queued = Workspace::create(d.path(), "Queued", "A game", TargetRef::None).unwrap();
            let next = Workspace::create(d.path(), "Next", "A game", TargetRef::None).unwrap();
            let blocker_root = blocker.identity().unwrap().root().to_path_buf();
            let queued_root = queued.identity().unwrap().root().to_path_buf();
            let next_root = next.identity().unwrap().root().to_path_buf();
            let hub = hub();
            let fake = StandIns::new();
            let mut set = RunSet::new(1).with_starter(fake.starter());
            set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
            let opts = RunOptions { message: Some("The queued request".into()), ..Default::default() };
            assert_eq!(set.start(&hub, queued.clone(), opts).unwrap(), Started::Queued { position: 1 });
            assert_eq!(set.start(&hub, next.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 2 });
            let record = queued.inbox_dir().join("queued-request.json");
            let contents = match case {
                "malformed" => Some(b"{broken".to_vec()),
                "newer" => {
                    let mut doc: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
                    doc["version"] = serde_json::Value::from(doc["version"].as_u64().unwrap() + 1);
                    Some(serde_json::to_vec(&doc).unwrap())
                }
                _ => None,
            };
            if let Some(contents) = &contents {
                std::fs::write(&record, contents).unwrap();
            } else {
                std::fs::remove_file(&record).unwrap();
                std::fs::create_dir(&record).unwrap();
                std::fs::write(record.join("keep"), b"leave unchanged").unwrap();
            }
            if case == "newer" {
                assert!(
                    queued_request::validate(&queued).unwrap_err().message.contains("newer Craft Anything"),
                    "the complete record must fail its version guard"
                );
            }
            fake.finish(&blocker.root);
            let events = set.poll(&hub);
            assert!(
                events.iter().any(|(root, event)| {
                    root == &queued_root && matches!(event, RunEvent::Finished { ok: false, message, paused: false } if message.contains("queued request"))
                }),
                "{case}: the existing failed-start path must report the record error"
            );
            assert_eq!(fake.started(), [blocker_root, next_root], "{case}: the unreadable request must not reach the starter");
            assert!(set.get(&queued.root).is_none() && set.position(&queued.root).is_none());
            assert_eq!(Workspace::open(&queued.root).unwrap().manifest.status, Status::NeedsYou);
            if let Some(contents) = contents {
                assert_eq!(std::fs::read(&record).unwrap(), contents, "{case}: the saved bytes remain unchanged");
            } else {
                assert_eq!(std::fs::read(record.join("keep")).unwrap(), b"leave unchanged");
            }
        }
    }

    #[test]
    fn a_successfully_started_request_is_not_replayed() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let hub = hub();
        let fake = StandIns::new();
        let mut start = fake.starter();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let requests = seen.clone();
        let mut set = RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
            requests.lock().unwrap().push(opts.message.clone());
            start(hub, ws, opts)
        }));
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        set.start(&hub, b.clone(), RunOptions { message: Some("Send once".into()), ..RunOptions::default() }).unwrap();
        fake.finish(&a.root);
        set.poll(&hub);
        assert_eq!(*seen.lock().unwrap(), [None, Some("Send once".into())]);
        drop(set);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reopened = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
        reopened.start(&hub, b, RunOptions::default()).unwrap();
        assert_eq!(seen.lock().unwrap()[0].0, None);
    }

    #[test]
    fn an_immediate_continue_rejects_a_changed_snapshot_before_starting() {
        for saved_request in [false, true] {
            for retained in [false, true] {
                let directory = tempfile::tempdir().unwrap();
                let ws = Workspace::create(directory.path(), "Immediate", "Continue this request", TargetRef::None).unwrap();
                let hub = hub();
                let fake = StandIns::new();
                let mut set = RunSet::new(1).with_starter(fake.starter());
                if saved_request {
                    let original =
                        RunOptions { message: Some("Original request".into()), asked: std::time::UNIX_EPOCH + Duration::from_secs(10), ..Default::default() };
                    queued_request::save(&ws, &original).unwrap();
                }
                let note = retained_note(7, 20, "Keep the header blue");
                let pending: &[Note] = if retained { std::slice::from_ref(&note) } else { &[] };
                let record = ws.inbox_dir().join("queued-request.json");
                let mut expected_bytes = Vec::new();
                let mut expected_manifest = Vec::new();
                let error = set
                    .start_with_notes_after_restore(&hub, ws.clone(), RunOptions::default(), pending, || {
                        let later = RunOptions {
                            message: Some("Another window's request".into()),
                            asked: std::time::UNIX_EPOCH + Duration::from_secs(30),
                            ..Default::default()
                        };
                        queued_request::save(&ws, &later).unwrap();
                        expected_bytes = std::fs::read(&record).unwrap();
                        expected_manifest = std::fs::read(ws.root.join("craft.json")).unwrap();
                    })
                    .expect_err("a free build slot cannot bypass the Continue snapshot check");
                assert_eq!(error.code, ErrorCode::FileChanged, "saved request: {saved_request}, retained note: {retained}");
                assert_eq!(std::fs::read(&record).unwrap(), expected_bytes, "the other window keeps its exact saved request");
                assert_eq!(std::fs::read(ws.root.join("craft.json")).unwrap(), expected_manifest, "a rejected Continue cannot change project status");
                assert!(set.get(&ws.root).is_none() && set.position(&ws.root).is_none());
                assert!(fake.started().is_empty(), "the stale request must not reach the starter");
                let receipts = ws.inbox_dir().join("queued-request-starts");
                if receipts.exists() {
                    assert_eq!(std::fs::read_dir(receipts).unwrap().count(), 0, "a rejected snapshot must not acquire a start receipt");
                }
                let mut reopened = RunOptions::default();
                queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut reopened).unwrap();
                assert_eq!(reopened.message.as_deref(), Some("Another window's request"));
                assert_eq!(reopened.asked, std::time::UNIX_EPOCH + Duration::from_secs(30));
            }
        }
    }

    #[test]
    fn an_unchanged_immediate_continue_can_start_with_or_without_retained_notes() {
        for saved_request in [false, true] {
            for retained in [false, true] {
                let directory = tempfile::tempdir().unwrap();
                let ws = Workspace::create(directory.path(), "Immediate", "Continue this request", TargetRef::None).unwrap();
                let hub = hub();
                if saved_request {
                    let original =
                        RunOptions { message: Some("Original request".into()), asked: std::time::UNIX_EPOCH + Duration::from_secs(10), ..Default::default() };
                    queued_request::save(&ws, &original).unwrap();
                }
                let note = retained_note(7, 20, "Keep the header blue");
                let pending: &[Note] = if retained { std::slice::from_ref(&note) } else { &[] };
                let seen = Arc::new(Mutex::new(Vec::new()));
                let mut set = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
                let (started, _) = set.start_with_notes_after_restore(&hub, ws.clone(), RunOptions::default(), pending, || {}).unwrap();
                assert_eq!(started, Started::Running);
                let expected = match (saved_request, retained) {
                    (true, true) => Some(format!("Original request\n\n{}", note.text)),
                    (true, false) => Some("Original request".into()),
                    (false, true) => Some(note.text.clone()),
                    (false, false) => None,
                };
                let observed = seen.lock().unwrap();
                assert_eq!(observed.len(), 1);
                assert_eq!(observed[0].0, expected);
                assert!(!ws.inbox_dir().join("queued-request.json").exists(), "successful Continue consumes only its matching backup");
                set.stop_all();
            }
        }
    }

    #[test]
    fn an_immediate_explicit_request_can_start_after_the_backup_changes() {
        for saved_request in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create(directory.path(), "Immediate", "Start a new request", TargetRef::None).unwrap();
            let hub = hub();
            if saved_request {
                queued_request::save(&ws, &RunOptions { message: Some("Original request".into()), ..Default::default() }).unwrap();
            }
            let seen = Arc::new(Mutex::new(Vec::new()));
            let mut set = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
            let explicit = RunOptions { message: Some("The person's new explicit request".into()), ..Default::default() };
            let record = ws.inbox_dir().join("queued-request.json");
            let mut expected_bytes = Vec::new();
            let (started, _) = set
                .start_with_notes_after_restore(&hub, ws.clone(), explicit, &[], || {
                    queued_request::save(&ws, &RunOptions { message: Some("A concurrent backup".into()), ..Default::default() }).unwrap();
                    expected_bytes = std::fs::read(&record).unwrap();
                })
                .unwrap();
            assert_eq!(started, Started::Running);
            let observed = seen.lock().unwrap();
            assert_eq!(observed.len(), 1);
            assert_eq!(observed[0].0.as_deref(), Some("The person's new explicit request"));
            assert_eq!(std::fs::read(&record).unwrap(), expected_bytes, "starting an explicit request must not clean up a later backup");
            set.stop_all();
        }
    }

    #[test]
    fn an_explicit_request_can_start_after_another_window_consumes_its_old_backup() {
        for fails in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create(directory.path(), "Immediate", "Start a new request", TargetRef::None).unwrap();
            let old = RunOptions { message: Some("Original request A".into()), ..Default::default() };
            queued_request::save(&ws, &old).unwrap();
            let saved = queued_request::restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let called = seen.clone();
            let mut fake = StandIns::new().starter();
            let mut set = RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
                called.lock().unwrap().push(opts.message.clone());
                if fails { Err(ToolError::new(ErrorCode::ProgramFailed, "B's starter refused the new request.")) } else { fake(hub, ws, opts) }
            }));
            let explicit = RunOptions { message: Some("New explicit request B".into()), ..Default::default() };
            let result = set.start_with_notes_after_restore(&hub(), ws.clone(), explicit, &[], || {
                queued_request::start(&ws, Some(&saved), || Ok(())).unwrap();
                queued_request::save(&ws, &RunOptions { message: Some("A later backup C".into()), ..Default::default() }).unwrap();
            });
            assert_eq!(*seen.lock().unwrap(), [Some("New explicit request B".to_string())], "A's receipt cannot suppress B's starter");
            if fails {
                assert_eq!(result.unwrap_err().code, ErrorCode::ProgramFailed);
            } else {
                assert_eq!(result.unwrap().0, Started::Running);
            }
            let mut later = RunOptions::default();
            queued_request::restore(&ws, &mut later).unwrap();
            assert_eq!(later.message.as_deref(), Some("A later backup C"), "neither B's success nor its failure owns the later backup");
            let replay = queued_request::start::<()>(&ws, Some(&saved), || panic!("A's receipt must survive B's result")).unwrap_err();
            assert_eq!(replay.code, ErrorCode::FileChanged, "B cannot roll back another window's durable claim");
            set.stop_all();
        }
    }

    #[test]
    fn a_direct_explicit_start_survives_another_windows_claim_of_its_old_backup() {
        for explicit in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let ws = Workspace::create(directory.path(), "Direct", "Keep a new explicit request independent", TargetRef::None).unwrap();
            queued_request::save(&ws, &RunOptions { message: Some("Original request A".into()), ..Default::default() }).unwrap();
            let saved = queued_request::restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let opts = RunOptions {
                message: explicit.then(|| "New explicit request B".into()),
                backend: Some("missing direct-start backend".into()),
                ..Default::default()
            };
            let error = RebuildRun::start_after_restore(&hub(), ws.clone(), opts, || {
                queued_request::start(&ws, Some(&saved), || Ok(())).unwrap();
                queued_request::save(&ws, &RunOptions { message: Some("Later request C".into()), ..Default::default() }).unwrap();
            })
            .err()
            .unwrap();
            if explicit {
                assert_eq!(error.code, ErrorCode::BadInput, "the new request must reach its own backend validation");
                assert!(error.message.contains("missing direct-start backend"), "{}", error.message);
            } else {
                assert!(queued_request::is_replay(&error), "Continue cannot replay A: {}", error.message);
            }
            let mut later = RunOptions::default();
            queued_request::restore(&ws, &mut later).unwrap();
            assert_eq!(later.message.as_deref(), Some("Later request C"));
            let replay = queued_request::start::<()>(&ws, Some(&saved), || panic!("A still belongs to the other window")).unwrap_err();
            assert!(queued_request::is_replay(&replay), "neither direct-start path can roll back A's receipt");
        }
    }

    #[test]
    fn continuing_rejects_a_request_changed_between_restore_and_queue() {
        for change in ["different words", "same words with a new date", "created after an absent backup", "already started", "created after an empty Continue"]
        {
            let directory = tempfile::tempdir().unwrap();
            let blocker = Workspace::create(directory.path(), "Blocker", "A game", TargetRef::None).unwrap();
            let blocker_root = blocker.identity().unwrap().root().to_path_buf();
            let ws = Workspace::create(directory.path(), "Queued", "A game", TargetRef::None).unwrap();
            let hub = hub();
            let fake = StandIns::new();
            let mut set = RunSet::new(1).with_starter(fake.starter());
            set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
            let original =
                RunOptions { message: Some("Original request".into()), asked: std::time::UNIX_EPOCH + Duration::from_secs(10), ..Default::default() };
            if !matches!(change, "created after an absent backup" | "created after an empty Continue") {
                queued_request::save(&ws, &original).unwrap();
            }
            let note = retained_note(7, 20, "Keep the header blue");
            let pending: &[Note] = if change == "created after an empty Continue" { &[] } else { std::slice::from_ref(&note) };
            let record = ws.root.join("inbox/queued-request.json");
            let mut expected_bytes = None;
            let mut expected_manifest = Vec::new();
            let error = set
                .start_with_notes_after_restore(&hub, ws.clone(), RunOptions::default(), pending, || {
                    if change == "already started" {
                        let snapshot = queued_request::QueuedRequest::from_options(&original).unwrap();
                        queued_request::start(&ws, Some(&snapshot), || Ok(())).unwrap();
                    } else {
                        let later = RunOptions {
                            message: Some(if change == "same words with a new date" { "Original request" } else { "Later request" }.into()),
                            asked: std::time::UNIX_EPOCH + Duration::from_secs(30),
                            ..Default::default()
                        };
                        queued_request::save(&ws, &later).unwrap();
                    }
                    expected_bytes = std::fs::read(&record).ok();
                    expected_manifest = std::fs::read(ws.root.join("craft.json")).unwrap();
                })
                .expect_err("Continue must reject a different committed snapshot");
            assert_eq!(error.code, craft_anything_evidence::ErrorCode::FileChanged, "{change}");
            assert_eq!(std::fs::read(&record).ok(), expected_bytes, "{change}: preserve the other window's exact bytes or successful cleanup");
            assert_eq!(std::fs::read(ws.root.join("craft.json")).unwrap(), expected_manifest, "{change}: a rejected request must not update status");
            assert!(set.position(&ws.root).is_none() && set.get(&ws.root).is_none(), "{change}: do not enqueue or start the stale request");
            assert_eq!(fake.started(), [blocker_root]);
            let mut reopened = RunOptions::default();
            let saved = queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut reopened).unwrap();
            if change == "already started" {
                assert!(saved.is_none() && reopened.message.is_none(), "a started request stays consumed");
            } else {
                assert!(saved.is_some());
                assert_eq!(reopened.asked, std::time::UNIX_EPOCH + Duration::from_secs(30));
                assert_eq!(reopened.message.as_deref(), Some(if change == "same words with a new date" { "Original request" } else { "Later request" }));
            }
        }
    }

    #[test]
    fn an_explicit_request_can_replace_a_backup_saved_after_restore() {
        let directory = tempfile::tempdir().unwrap();
        let blocker = Workspace::create(directory.path(), "Blocker", "A game", TargetRef::None).unwrap();
        let ws = Workspace::create(directory.path(), "Queued", "A game", TargetRef::None).unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, blocker, RunOptions::default()).unwrap();
        queued_request::save(&ws, &RunOptions { message: Some("Original request".into()), ..Default::default() }).unwrap();
        let explicit = RunOptions { message: Some("The person's new explicit request".into()), ..Default::default() };
        let (started, _) = set
            .start_with_notes_after_restore(&hub, ws.clone(), explicit, &[], || {
                queued_request::save(&ws, &RunOptions { message: Some("A concurrent backup".into()), ..Default::default() }).unwrap();
            })
            .unwrap();
        assert_eq!(started, Started::Queued { position: 1 });
        let mut reopened = RunOptions::default();
        queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut reopened).unwrap();
        assert_eq!(reopened.message.as_deref(), Some("The person's new explicit request"));
    }

    #[test]
    fn continuing_can_add_retained_notes_to_its_unchanged_backup() {
        let directory = tempfile::tempdir().unwrap();
        let blocker = Workspace::create(directory.path(), "Blocker", "A game", TargetRef::None).unwrap();
        let ws = Workspace::create(directory.path(), "Queued", "A game", TargetRef::None).unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, blocker, RunOptions::default()).unwrap();
        let original = RunOptions { message: Some("Original request".into()), asked: std::time::UNIX_EPOCH + Duration::from_secs(10), ..Default::default() };
        queued_request::save(&ws, &original).unwrap();
        let note = retained_note(7, 20, "Keep the header blue");
        assert_eq!(set.start_with_notes(&hub, ws.clone(), RunOptions::default(), std::slice::from_ref(&note)).unwrap().0, Started::Queued { position: 1 });
        let mut reopened = RunOptions::default();
        queued_request::restore(&Workspace::open(&ws.root).unwrap(), &mut reopened).unwrap();
        assert_eq!(reopened.message.as_deref(), Some("Original request\n\nKeep the header blue"));
        assert_eq!(reopened.carried_notes, [notes::Carried::from(&note)]);
        assert_eq!(reopened.request_parts.len(), 2);
        assert_eq!(reopened.request_parts[0].asked, original.asked);
        assert_eq!(reopened.request_parts[1].asked, note.added);
    }

    #[test]
    fn the_default_starter_keeps_a_request_saved_after_queueing() {
        let d = tempfile::tempdir().unwrap();
        let blocker = Workspace::create(d.path(), "Blocker", "A game", TargetRef::None).unwrap();
        let ws = Workspace::create(d.path(), "Queued", "A game", TargetRef::None).unwrap();
        let hub = AiHub::with_stores(hub().engine.clone(), d.path().join("settings.toml"), crate::KeyStore::file_only(d.path().join("keys.toml")));
        let fake = StandIns::new();
        let mut set = RunSet::new(1);
        // Only the occupied slot is a stand-in. Poll must use the real default starter for A.
        set.runs.insert(blocker.root.clone(), fake.starter()(&hub, blocker.clone(), RunOptions::default()).unwrap());
        let opts = RunOptions { message: Some("Queued request A".into()), shown: Some("Queued request A".into()), ..Default::default() };
        assert_eq!(set.start(&hub, ws.clone(), opts).unwrap(), Started::Queued { position: 1 });
        queued_request::save(&ws, &RunOptions { message: Some("Later request B".into()), ..Default::default() }).unwrap();
        fake.finish(&blocker.root);
        set.poll(&hub);
        let run = set.get_mut(&ws.root).expect("the queued run started");
        assert!(run.feed_now().iter().any(|item| matches!(item, feed::FeedItem::User(user) if user.text() == "Queued request A")));
        run.stop();
        let deadline = Instant::now() + Duration::from_secs(30);
        while run.is_running() {
            assert!(Instant::now() < deadline, "the run did not stop");
            let _ = run.rx.recv_timeout(Duration::from_millis(50));
        }
        let mut next = RunOptions::default();
        queued_request::restore(&ws, &mut next).unwrap();
        assert_eq!(next.message.as_deref(), Some("Later request B"), "starting A must not retire B's backup");
    }

    #[test]
    fn queueing_keeps_the_last_runs_saved_session() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let mut current = Workspace::open(&b.root).unwrap();
        current.manifest.agent_session = Some("the-last-runs-session".into());
        current.save().unwrap();
        current.set_person(|m| m.builder = Some("Agent".into())).unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, a, RunOptions::default()).unwrap();
        assert_eq!(
            set.start(&hub, b.clone(), RunOptions { message: Some("Keep going".into()), ..Default::default() }).unwrap(),
            Started::Queued { position: 1 }
        );
        let saved = Workspace::open(&b.root).unwrap();
        assert_eq!(saved.manifest.agent_session.as_deref(), Some("the-last-runs-session"));
        assert_eq!(saved.manifest.builder.as_deref(), Some("Agent"));
        assert_eq!(saved.manifest.status, Status::Stopped);
    }

    /// A refused start and an accepted one both clear the previous run's Try again line.
    #[test]
    fn a_new_attempt_clears_the_previous_runs_usage_line() {
        let d = tempfile::tempdir().unwrap();
        let refused = Workspace::create(d.path(), "Refused", "A game", TargetRef::None).unwrap();
        let accepted = Workspace::create(d.path(), "Accepted", "A game", TargetRef::None).unwrap();
        let previous = || {
            let mut run = RunUsage::default();
            run.add_turn(10, 5, false, Some(0.4), false);
            run
        };
        ProjectUsage::update(&refused.root, |u| u.last_run = Some(previous())).unwrap();
        ProjectUsage::update(&accepted.root, |u| u.last_run = Some(previous())).unwrap();

        let hub = hub();
        let mut no_builder = RunSet::new(1).with_starter(Box::new(|_, _, _| Err(ToolError::invalid("no builder"))));
        assert!(no_builder.start(&hub, refused.clone(), RunOptions::default()).is_err());
        assert!(ProjectUsage::read(&refused.root).known().unwrap().last_run.is_none(), "a refused attempt doesn't show the last run's line");

        let fake = StandIns::new();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, accepted.clone(), RunOptions::default()).unwrap();
        assert!(ProjectUsage::read(&accepted.root).known().unwrap().last_run.is_none(), "an accepted run starts its own tally");
        set.stop_all();

        let unreadable = Workspace::create(d.path(), "Unreadable", "A game", TargetRef::None).unwrap();
        std::fs::write(unreadable.root.join(craft_anything_engine::workspace::USAGE_FILE), b"not json").unwrap();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, unreadable.clone(), RunOptions::default()).unwrap();
        assert_eq!(
            std::fs::read(unreadable.root.join(craft_anything_engine::workspace::USAGE_FILE)).unwrap(),
            b"not json",
            "an unreadable record is left alone"
        );
        set.stop_all();
    }

    #[test]
    fn pausing_a_queued_request_keeps_it_for_manual_continue() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, a, RunOptions::default()).unwrap();
        set.start(&hub, b.clone(), RunOptions { message: Some("Resume my change".into()), ..Default::default() }).unwrap();
        assert_eq!(set.stop(&b.root), Stopped::Unqueued);
        assert_eq!(set.position(&b.root), None);
        // Continuing while the other build still works must keep the restored words when it is
        // queued a second time, and survive another restart before a slot comes free.
        assert_eq!(set.start(&hub, b.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        drop(set);
        let seen = Arc::new(Mutex::new(Vec::new()));
        let mut reopened = RunSet::new(1).with_starter(remembering_requests(seen.clone()));
        reopened.start(&hub, b, RunOptions::default()).unwrap();
        assert_eq!(seen.lock().unwrap()[0].0.as_deref(), Some("Resume my change"));
    }

    #[test]
    fn a_large_unchanged_legacy_request_can_wait_for_a_build_slot() {
        let directory = tempfile::tempdir().unwrap();
        let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
        let ws = Workspace::create(directory.path(), "Legacy", "Keep the saved request", TargetRef::None).unwrap();
        let owner = ws.identity().unwrap().clone();
        let message = "x".repeat(9 * 1024 * 1024);
        let asked = std::time::UNIX_EPOCH + Duration::from_secs(17);
        let bytes = serde_json::to_vec(&serde_json::json!({ "version": 4, "message": &message, "asked": asked })).unwrap();
        let record = ws.inbox_dir().join("queued-request.json");
        std::fs::write(&record, &bytes).unwrap();
        let fake = StandIns::new();
        let mut starter = fake.starter();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let capture = seen.clone();
        let mut set = RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
            capture.lock().unwrap().push((opts.message.clone(), opts.asked));
            starter(hub, ws, opts)
        }));
        let hub = hub();
        assert_eq!(set.start(&hub, blocker.clone(), RunOptions::default()).unwrap(), Started::Running);
        assert_eq!(set.start(&hub, ws.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        assert_eq!(std::fs::read(&record).unwrap(), bytes, "waiting must retain the already valid legacy backup byte for byte");
        assert_eq!(set.position(&ws.root), Some(1));
        assert_eq!(seen.lock().unwrap().len(), 1, "the waiting request has not reached a starter");

        assert!(fake.finish(&blocker.root));
        set.poll_with_identity(&hub);
        let seen = seen.lock().unwrap();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].0.as_deref() == Some(message.as_str()), "the queued starter receives the entire original request");
        assert_eq!(seen[1].1, asked, "queueing does not invent a new request time");
        assert!(set.get_for_project(&owner).unwrap().is_running());
        assert!(!record.exists(), "the original backup is retired only after a successful start");
        set.stop_all();
    }

    #[test]
    fn runs_past_the_limit_wait_and_start_in_order() {
        let d = tempfile::tempdir().unwrap();
        let ws = |n: &str| Workspace::create(d.path(), n, "A game", TargetRef::None).unwrap();
        let (a, b, c) = (ws("A"), ws("B"), ws("C"));
        let a_root = a.identity().unwrap().root().to_path_buf();
        let b_root = b.identity().unwrap().root().to_path_buf();
        let c_root = c.identity().unwrap().root().to_path_buf();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(2).with_starter(fake.starter());
        assert_eq!(set.start(&hub, a.clone(), RunOptions::default()).unwrap(), Started::Running);
        assert_eq!(set.start(&hub, b.clone(), RunOptions::default()).unwrap(), Started::Running);
        assert_eq!(set.start(&hub, c.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        assert!(set.start(&hub, c.clone(), RunOptions::default()).is_err(), "a queued project isn't queued twice");
        assert!(set.start(&hub, a.clone(), RunOptions::default()).is_err(), "nor a working one started twice");
        assert_eq!((set.active(), set.position(&c.root), set.busy().len()), (2, Some(1), 3));

        // A finishes: its event is reported under its folder, and C takes its place.
        fake.finish(&a.root);
        let events = set.poll(&hub);
        assert_eq!(events, [(a_root.clone(), RunEvent::Finished { ok: true, message: "Done.".into(), paused: false })]);
        assert_eq!(fake.started(), [a_root, b_root, c_root]);
        assert!(set.is_running(&c.root) && !set.is_running(&a.root) && set.get(&a.root).is_some(), "a finished run is kept");
        // A can build again, and waits behind the two working.
        assert_eq!(set.start(&hub, a.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        assert_eq!(set.stop(&a.root), Stopped::Unqueued);
        assert_eq!(set.stop(&b.root), Stopped::Stopping);
        assert_eq!(set.stop(&a.root), Stopped::Nothing);
        set.stop_all();
        assert!(set.position(&a.root).is_none());
    }

    #[test]
    fn stand_in_events_through_another_path_keep_canonical_run_keys() {
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Project", "Make it", TargetRef::None).unwrap();
        let next = Workspace::create(directory.path(), "Next", "Another project", TargetRef::None).unwrap();
        let root = ws.identity().unwrap().root().to_path_buf();
        let next_root = next.identity().unwrap().root().to_path_buf();
        let bridge = directory.path().join("bridge");
        std::fs::create_dir(&bridge).unwrap();
        let alias = bridge.join("..").join(ws.root.strip_prefix(directory.path()).unwrap());
        assert_ne!(alias, root, "the test must use a distinct path spelling on every platform");
        assert_eq!(std::fs::canonicalize(&alias).unwrap(), root);
        let aliased = Workspace::open(&alias).unwrap();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        assert_eq!(set.start(&hub, aliased, RunOptions::default()).unwrap(), Started::Running);
        assert_eq!(set.start(&hub, next.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        assert_eq!(fake.started().as_slice(), std::slice::from_ref(&root));

        let update = RunEvent::Step { step: Step::Build, text: "An update through the displayed path".into() };
        assert!(fake.send(&alias, update.clone()), "the alias must address the stand-in's canonical key");
        assert_eq!(set.poll(&hub), [(root.clone(), update)]);
        assert!(fake.finish(&alias));
        assert_eq!(set.poll(&hub), [(root.clone(), RunEvent::Finished { ok: true, message: "Done.".into(), paused: false })]);
        assert_eq!(fake.started(), [root, next_root.clone()], "the queued project starts after the aliased run finishes");
        assert!(set.is_running(&next.root));

        assert!(fake.finish(&next_root), "the direct canonical lookup still works");
        assert_eq!(set.poll(&hub), [(next_root, RunEvent::Finished { ok: true, message: "Done.".into(), paused: false })]);
        assert!(!set.any_busy());
    }

    /// #943 review: a place that came free before the queue moved goes to the run waiting first.
    #[test]
    fn a_new_run_waits_behind_one_already_queued() {
        let d = tempfile::tempdir().unwrap();
        let ws = |n: &str| Workspace::create(d.path(), n, "A game", TargetRef::None).unwrap();
        let (a, c, e) = (ws("A"), ws("C"), ws("E"));
        let a_root = a.identity().unwrap().root().to_path_buf();
        let c_root = c.identity().unwrap().root().to_path_buf();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        assert_eq!(set.start(&hub, c.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        fake.finish(&a.root);
        assert_eq!(set.active(), 0, "A's place is free before anyone polls");
        assert_eq!(set.start(&hub, e.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 2 });
        set.poll(&hub);
        assert_eq!(fake.started(), [a_root, c_root], "C goes first");
        set.stop_all();
    }

    #[test]
    fn a_queued_run_that_cannot_start_says_why() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let b_root = b.identity().unwrap().root().to_path_buf();
        let fake = StandIns::new().failing("B");
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        assert_eq!(set.start(&hub, b.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        fake.finish(&a.root);
        let events = set.poll(&hub);
        assert!(events.contains(&(b_root, RunEvent::Finished { ok: false, message: "No coding agent.".into(), paused: false })), "{events:?}");
        assert!(!set.any_busy());
        assert_eq!(Workspace::open(&b.root).unwrap().manifest.status, Status::NeedsYou);
    }

    #[test]
    fn a_consumed_queue_entry_cannot_overwrite_the_winning_runs_status() {
        for backup in ["absent", "malformed", "newer", "directory"] {
            let directory = tempfile::tempdir().unwrap();
            let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
            let mut ws = Workspace::create(directory.path(), "Queued", "Start once across windows", TargetRef::None).unwrap();
            let owner = ws.identity().unwrap().clone();
            let fake = StandIns::new();
            let hub = hub();
            let mut set = RunSet::new(1).with_starter(fake.starter());
            set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
            let opts = RunOptions { message: Some("Shared queued request".into()), ..Default::default() };
            assert_eq!(set.start(&hub, ws.clone(), opts).unwrap(), Started::Queued { position: 1 });
            let saved = queued_request::restore(&ws, &mut RunOptions::default()).unwrap().unwrap();
            let claimed = ws.clone();
            queued_request::start(&claimed, Some(&saved), || ws.set_status(Status::Building, "The winning window is building.")).unwrap();
            let record = ws.inbox_dir().join("queued-request.json");
            let later = match backup {
                "malformed" => Some(b"{broken".to_vec()),
                "newer" => {
                    queued_request::save(&ws, &RunOptions { message: Some("A later independent request".into()), ..Default::default() }).unwrap();
                    let mut value: serde_json::Value = serde_json::from_slice(&std::fs::read(&record).unwrap()).unwrap();
                    value["version"] = serde_json::Value::from(value["version"].as_u64().unwrap() + 1);
                    Some(serde_json::to_vec(&value).unwrap())
                }
                _ => None,
            };
            if let Some(bytes) = &later {
                std::fs::write(&record, bytes).unwrap();
            } else if backup == "directory" {
                std::fs::create_dir(&record).unwrap();
                std::fs::write(record.join("keep"), b"unrelated backup").unwrap();
            }
            let manifest = std::fs::read(ws.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
            assert!(fake.finish(&blocker.root));
            let events = set.poll_with_identity(&hub);
            assert!(
                events.iter().any(|update| {
                    update.project.as_ref() == Some(&owner)
                        && update.from_queue
                        && matches!(&update.event, RunEvent::Finished { ok: false, message, .. } if message.contains("already started"))
                }),
                "the losing queue entry still explains why it did not start"
            );
            assert_eq!(fake.started(), [blocker.identity().unwrap().root().to_path_buf()]);
            assert_eq!(set.waiting(), 0);
            assert_eq!(
                std::fs::read(ws.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(),
                manifest,
                "a replay rejection cannot change the winner's Building status"
            );
            if let Some(bytes) = later {
                assert_eq!(std::fs::read(&record).unwrap(), bytes, "{backup}: a replay must leave the later backup unchanged");
            } else if backup == "directory" {
                assert_eq!(std::fs::read(record.join("keep")).unwrap(), b"unrelated backup");
            } else {
                assert!(!record.exists());
            }
        }
    }

    #[test]
    fn a_queued_old_request_cannot_start_in_a_recreated_project() {
        let directory = tempfile::tempdir().unwrap();
        let running = Workspace::create(directory.path(), "Running", "Hold the slot", TargetRef::None).unwrap();
        let queued = Workspace::create(directory.path(), "Queued", "Original project", TargetRef::None).unwrap();
        let running_root = running.identity().unwrap().root().to_path_buf();
        let queued_root = queued.identity().unwrap().root().to_path_buf();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, running.clone(), RunOptions::default()).unwrap();
        assert_eq!(
            set.start(&hub, queued.clone(), RunOptions { message: Some("Old follow-up".into()), ..Default::default() }).unwrap(),
            Started::Queued { position: 1 }
        );
        queued.clone().delete().unwrap();
        let replacement = Workspace::create_at(&queued.root, "Replacement", "New project", TargetRef::None, None).unwrap();
        let manifest = std::fs::read(replacement.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
        fake.finish(&running.root);
        let events = set.poll(&hub);
        assert_eq!(fake.started(), [running_root], "the old queued task must not reach a starter with a replacement's identity");
        assert!(events.iter().any(
            |(root, event)| root == &queued_root && matches!(event, RunEvent::Finished { ok: false, message, .. } if message.contains("deleted, replaced"))
        ));
        assert_eq!(set.position(&queued.root), None);
        assert_eq!(std::fs::read(replacement.root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest);
    }

    fn generation_starters(limit: usize, older: &StandIns, newer: &StandIns) -> RunSet {
        let mut old = older.starter();
        let mut new = newer.starter();
        RunSet::new(limit).with_starter(Box::new(move |hub, ws, opts| if ws.manifest.name == "Alpha" { old(hub, ws, opts) } else { new(hub, ws, opts) }))
    }

    #[test]
    fn a_stale_replacement_cannot_retire_a_restored_run_or_queue_entry() {
        for queued in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("project");
            let parked_a = directory.path().join("parked-alpha");
            let parked_b = directory.path().join("parked-beta");
            let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
            let owner = a.identity().unwrap().clone();
            let fake = StandIns::new();
            let hub = hub();
            let mut set = RunSet::new(1).with_starter(fake.starter());
            if queued {
                let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
                set.start(&hub, blocker, RunOptions::default()).unwrap();
            }
            let opts = RunOptions { message: Some("Keep Alpha's request".into()), shown: Some("Keep Alpha's request".into()), ..Default::default() };
            set.start(&hub, a, opts).unwrap();
            std::fs::rename(&root, &parked_a).unwrap();
            let mut b = Workspace::create_at(&root, "Beta", "Replacement project", TargetRef::None, None).unwrap();
            b.reload().unwrap();
            // Restore A after B's initial reload, exactly before the retirement boundary.
            std::fs::rename(&root, &parked_b).unwrap();
            std::fs::rename(&parked_a, &root).unwrap();
            let manifest = std::fs::read(root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
            let error = set.retire_other_owners(b.identity().unwrap()).unwrap_err();
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(set.retiring_runs.is_empty() && set.deferred_events.is_empty(), "a stale incoming owner cannot retire any state");
            assert_eq!(set.active(), 1);
            if queued {
                assert_eq!(set.waiting(), 1);
                assert_eq!(set.queued_workspace(&root).unwrap().identity().unwrap(), &owner);
                assert_eq!(set.queued_user(&root).unwrap().text(), "Keep Alpha's request");
            } else {
                let run = set.get_for_project(&owner).unwrap();
                assert!(run.is_running() && !run.stop.is_cancelled(), "the restored original worker is not stopped");
            }
            assert_eq!(std::fs::read(root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest);
            set.stop_all();
        }
    }

    #[test]
    fn a_replacement_generation_waits_for_the_retiring_owners_slot_and_keeps_its_events() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
        let a_owner = a.identity().unwrap().clone();
        let older = StandIns::new();
        let newer = StandIns::new();
        let hub = hub();
        let mut set = generation_starters(1, &older, &newer);
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        let note = set.get_for_project(&a_owner).unwrap().add_note("Alpha's waiting note".into(), "Alpha's waiting note".into(), Vec::new());
        let began = set.get_for_project(&a_owner).unwrap().started();
        std::fs::rename(&root, directory.path().join("parked-alpha")).unwrap();
        let b = Workspace::create_at(&root, "Beta", "Replacement project", TargetRef::None, None).unwrap();
        let b_owner = b.identity().unwrap().clone();
        let opts = RunOptions { message: Some("Continue Beta".into()), shown: Some("Continue Beta".into()), ..Default::default() };
        assert_eq!(set.start(&hub, b.clone(), opts).unwrap(), Started::Queued { position: 1 });
        let retired = set.get_for_project(&a_owner).unwrap();
        assert_eq!(retired.started(), began, "retiring retains the actual run, including its feed and preview");
        assert!(retired.stop.is_cancelled() && retired.is_running(), "requesting stop is not proof the old worker has released its slot");
        assert_eq!(retired.waiting()[0].id, note);
        assert_eq!(set.active(), 1);
        assert!(set.any_busy());
        assert!(set.get_for_project(&b_owner).is_none());
        assert_eq!(set.queued_workspace(&root).unwrap().identity().unwrap(), &b_owner);
        assert_eq!(set.start(&hub, b.clone(), RunOptions::default()).unwrap_err().code, ErrorCode::BadInput);

        assert!(older.send(&root, RunEvent::Step { step: Step::Build, text: "Alpha's last update".into() }));
        assert!(older.finish(&root));
        let events = set.poll_with_identity(&hub);
        assert!(events.iter().any(|update| {
            update.project.as_ref() == Some(&a_owner) && matches!(&update.event, RunEvent::Step { text, .. } if text == "Alpha's last update")
        }));
        assert!(events.iter().any(|update| update.project.as_ref() == Some(&a_owner) && matches!(update.event, RunEvent::Finished { .. })));
        assert_eq!(newer.started().as_slice(), std::slice::from_ref(&b_owner.root().to_path_buf()));
        assert!(set.get_for_project(&b_owner).unwrap().is_running());
        assert_eq!(set.active(), 1);
        assert_eq!(set.position(&root), None);
        let retired = set.get_mut_for_project(&a_owner).unwrap();
        assert!(!retired.is_running());
        assert_eq!(retired.waiting()[0].text, "Alpha's waiting note", "a late completion never transfers or drops the old owner's notes");
        assert!(retired.feed_now().iter().any(|item| matches!(item, feed::FeedItem::Step { text, .. } if text == "Alpha's last update")));
        assert!(newer.finish(&root));
        set.poll_with_identity(&hub);
        assert!(!set.any_busy());
    }

    #[test]
    fn a_replacement_generation_can_use_a_free_slot_without_overwriting_the_old_run() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let parked_a = directory.path().join("parked-alpha");
        let parked_b = directory.path().join("parked-beta");
        let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
        let a_owner = a.identity().unwrap().clone();
        let older = StandIns::new();
        let newer = StandIns::new();
        let hub = hub();
        let mut set = generation_starters(2, &older, &newer);
        set.start(&hub, a, RunOptions::default()).unwrap();
        std::fs::rename(&root, &parked_a).unwrap();
        let b = Workspace::create_at(&root, "Beta", "Replacement project", TargetRef::None, None).unwrap();
        let b_owner = b.identity().unwrap().clone();
        assert_eq!(set.start(&hub, b, RunOptions::default()).unwrap(), Started::Running);
        assert_eq!(set.active(), 2, "the stopped old worker still occupies its own slot until it finishes");
        assert_eq!(set.get(&root).unwrap().project_identity().unwrap(), &b_owner);
        assert!(set.get_for_project(&a_owner).unwrap().is_running());

        // Restoring the original directory cannot start the same still-retiring owner twice.
        std::fs::rename(&root, &parked_b).unwrap();
        std::fs::rename(&parked_a, &root).unwrap();
        assert_eq!(set.start(&hub, Workspace::open(&root).unwrap(), RunOptions::default()).unwrap_err().code, ErrorCode::BadInput);
        assert!(!set.get_for_project(&b_owner).unwrap().stop.is_cancelled(), "a rejected duplicate must not retire the current entry");
        std::fs::rename(&root, &parked_a).unwrap();
        std::fs::rename(&parked_b, &root).unwrap();

        assert!(older.send(&root, RunEvent::Step { step: Step::Build, text: "Alpha is winding down".into() }));
        assert!(newer.send(&root, RunEvent::Step { step: Step::Build, text: "Beta is working".into() }));
        let events = set.poll_with_identity(&hub);
        for (owner, text) in [(&a_owner, "Alpha is winding down"), (&b_owner, "Beta is working")] {
            assert!(
                events
                    .iter()
                    .any(|update| update.project.as_ref() == Some(owner) && matches!(&update.event, RunEvent::Step { text: actual, .. } if actual == text))
            );
        }
        set.stop_all();
        assert!(set.get_for_project(&a_owner).unwrap().stop.is_cancelled());
        assert!(set.get_for_project(&b_owner).unwrap().stop.is_cancelled());
        assert!(older.finish(&root) && newer.finish(&root));
        let events = set.poll_with_identity(&hub);
        for owner in [&a_owner, &b_owner] {
            assert!(events.iter().any(|update| update.project.as_ref() == Some(owner) && matches!(update.event, RunEvent::Finished { .. })));
        }
        assert_eq!(set.active(), 0);
        assert!(set.get_for_project(&a_owner).is_some() && set.get_for_project(&b_owner).is_some());
    }

    #[test]
    fn older_retired_runs_release_their_state_after_their_events_and_notes_are_consumed() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let hub = hub();
        let mut set = RunSet::new(1);
        let mut current = Workspace::create_at(&root, "First", "Original project", TargetRef::None, None).unwrap();
        let mut fake = StandIns::new();
        set.starter = fake.starter();
        set.start(&hub, current.clone(), RunOptions::default()).unwrap();
        let mut old_states = Vec::new();
        let mut retained_note = None;

        for generation in 0..4 {
            let owner = current.identity().unwrap().clone();
            let previous = set.get_for_project(&owner).unwrap();
            let state = Arc::downgrade(&previous.notes);
            if generation == 0 {
                let note = previous.add_note("Keep this note".into(), "Keep this note".into(), Vec::new());
                retained_note = Some((owner.clone(), note));
            }
            std::fs::rename(&root, directory.path().join(format!("parked-{generation}"))).unwrap();
            current = Workspace::create_at(&root, "Next", "Replacement project", TargetRef::None, None).unwrap();
            let next = StandIns::new();
            set.starter = next.starter();
            assert_eq!(set.start(&hub, current.clone(), RunOptions::default()).unwrap(), Started::Queued { position: 1 });
            assert!(set.poll_with_identity(&hub).is_empty());
            assert!(state.upgrade().is_some(), "a stopping worker still owns its state and slot");
            assert!(next.started().is_empty());

            assert!(fake.finish(&root));
            let events = set.poll_with_identity(&hub);
            assert!(events.iter().any(|event| event.project.as_ref() == Some(&owner) && matches!(event.event, RunEvent::Finished { .. })));
            assert!(state.upgrade().is_some(), "completion consumers can inspect the original run during this poll");
            assert!(set.get_for_project(current.identity().unwrap()).unwrap().is_running());
            if generation == 1 {
                let (note_owner, note) = retained_note.as_ref().unwrap();
                for _ in 0..3 {
                    assert!(set.poll_with_identity(&hub).is_empty());
                    assert_eq!(set.get_for_project(note_owner).unwrap().waiting()[0].id, *note, "an older snapshot keeps its unacknowledged note");
                }
                set.get_for_project(note_owner).unwrap().acknowledge_notes(&[*note]);
            }
            assert!(set.poll_with_identity(&hub).is_empty(), "the old completion is not replayed");
            for state in &old_states {
                assert!(std::sync::Weak::upgrade(state).is_none(), "older drained runs release their retained state");
            }
            old_states.push(state);
            assert!(set.get_for_project(&owner).is_some(), "the latest retired snapshot stays available for reopening");
            assert_eq!(set.retiring_runs.len(), 1, "repeated replacements retain only the latest snapshot once notes are acknowledged");
            fake = next;
        }
        assert!(fake.finish(&root));
        set.poll_with_identity(&hub);
        assert!(set.get_for_project(current.identity().unwrap()).is_some(), "the current generation keeps its finished display");
    }

    #[test]
    fn a_retired_runs_late_events_keep_their_context_after_the_same_owner_restarts() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let parked_a = directory.path().join("parked-alpha");
        let parked_b = directory.path().join("parked-beta");
        let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
        let owner = a.identity().unwrap().clone();
        let older = StandIns::new();
        let newer = StandIns::new();
        let hub = hub();
        let mut set = generation_starters(2, &older, &newer);
        set.start(&hub, a, RunOptions::default()).unwrap();
        let first = set.get_for_project(&owner).unwrap();
        let first_started = first.started();
        let old_note = first.add_note("The old turn's waiting note".into(), "The old turn's waiting note".into(), Vec::new());
        std::fs::rename(&root, &parked_a).unwrap();
        let b = Workspace::create_at(&root, "Beta", "Replacement project", TargetRef::None, None).unwrap();
        set.start(&hub, b, RunOptions::default()).unwrap();
        assert!(older.send(
            &root,
            RunEvent::Agent(crate::AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 17,
                output_tokens: 9,
                tokens_unknown: false,
                cost_usd: Some(0.25),
                cost_is_estimate: false,
            }),
        ));
        assert!(older.finish(&root));

        // Its worker ended, but neither its usage event nor Finished has been polled.
        std::fs::rename(&root, &parked_b).unwrap();
        std::fs::rename(&parked_a, &root).unwrap();
        assert_eq!(set.start(&hub, Workspace::open(&root).unwrap(), RunOptions::default()).unwrap(), Started::Running);
        let current = set.get_for_project(&owner).unwrap();
        let current_started = current.started();
        assert_ne!(current_started, first_started);
        let new_note = current.add_note("The new turn's own note".into(), "The new turn's own note".into(), Vec::new());
        let events = set.poll_with_identity(&hub);
        let old_events: Vec<_> = events.iter().filter(|update| update.project.as_ref() == Some(&owner)).collect();
        assert_eq!(old_events.len(), 2, "both old bookkeeping events survive the restart");
        assert!(old_events.iter().all(|update| update.run_started == Some(first_started) && !update.from_queue));
        assert!(old_events.iter().any(|update| matches!(update.event, RunEvent::Agent(crate::AgentEvent::TurnDone { input_tokens: 17, .. }))));
        assert!(old_events.iter().any(|update| matches!(update.event, RunEvent::Finished { .. })));
        assert!(old_events.iter().all(|update| update.run_started != Some(current_started)), "an exact context comparison cannot mistake them for the new run");
        let current = set.get_for_project(&owner).unwrap();
        assert!(current.is_running());
        assert_eq!(current.waiting()[0].id, new_note);
        let first = set.retiring_runs.iter().map(|(_, run)| run).find(|run| run.started() == first_started).unwrap();
        assert_eq!(first.waiting()[0].id, old_note, "the original run and its unreceived note stay retained");
        let first = set.get_instance_for_project(&owner, first_started).unwrap();
        assert_eq!(first.started(), first_started);
        assert_eq!(first.waiting()[0].id, old_note, "an exact lookup still selects the retained source after its owner restarts");
        assert_eq!(set.get_instance_for_project(&owner, current_started).unwrap().waiting()[0].id, new_note);
        set.stop_all();
    }

    #[test]
    fn a_same_owner_restart_preserves_unpolled_usage_and_completion() {
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Alpha", "Build this project", TargetRef::None).unwrap();
        let owner = ws.identity().unwrap().clone();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, ws.clone(), RunOptions::default()).unwrap();
        let first_started = set.get_for_project(&owner).unwrap().started();
        assert_eq!(set.start(&hub, ws.clone(), RunOptions::default()).unwrap_err().code, ErrorCode::BadInput);
        assert_eq!(fake.started().len(), 1, "a running owner still cannot start twice");
        assert!(fake.send(
            &ws.root,
            RunEvent::Agent(crate::AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 17,
                output_tokens: 9,
                tokens_unknown: false,
                cost_usd: Some(0.25),
                cost_is_estimate: false,
            }),
        ));
        assert!(fake.finish(&ws.root));

        assert_eq!(set.start(&hub, ws, RunOptions::default()).unwrap(), Started::Running);
        let current_started = set.get_for_project(&owner).unwrap().started();
        assert_ne!(current_started, first_started);
        let events = set.poll_with_identity(&hub);
        assert_eq!(events.len(), 2, "the replaced receiver's usage and completion must both reach its consumer");
        assert!(events.iter().all(|update| {
            update.project.as_ref() == Some(&owner) && update.root == owner.root() && update.run_started == Some(first_started) && !update.from_queue
        }));
        assert!(matches!(events[0].event, RunEvent::Agent(crate::AgentEvent::TurnDone { input_tokens: 17, output_tokens: 9, .. })));
        assert!(matches!(events[1].event, RunEvent::Finished { ok: true, .. }));
        assert!(set.get_for_project(&owner).unwrap().is_running(), "the old completion cannot be attributed to the new run");
        assert!(set.poll_with_identity(&hub).is_empty(), "the old events are delivered once");
        set.stop_all();
    }

    #[test]
    fn a_queued_restart_keeps_late_usage_from_the_replaced_receiver() {
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Alpha", "Build this project", TargetRef::None).unwrap();
        let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
        let owner = ws.identity().unwrap().clone();
        let root = owner.root().to_path_buf();
        let older = StandIns::new();
        let newer = StandIns::new();
        let mut old_start = older.starter();
        let mut new_start = newer.starter();
        let delayed = older.clone();
        let mut first = true;
        let mut set = RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
            if ws.root == root {
                if first {
                    first = false;
                    return old_start(hub, ws, opts);
                }
                // Model an older transport delivering its buffered usage as the queued
                // starter runs, after poll's first pass but before its receiver is replaced.
                assert!(delayed.send(
                    &root,
                    RunEvent::Agent(crate::AgentEvent::TurnDone {
                        backend: "stand-in".into(),
                        input_tokens: 23,
                        output_tokens: 11,
                        tokens_unknown: false,
                        cost_usd: Some(0.5),
                        cost_is_estimate: false,
                    }),
                ));
            }
            new_start(hub, ws, opts)
        }));
        let hub = hub();
        set.start(&hub, ws.clone(), RunOptions::default()).unwrap();
        let first_started = set.get_for_project(&owner).unwrap().started();
        assert!(older.finish(&ws.root));
        set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
        assert_eq!(
            set.start(&hub, ws.clone(), RunOptions { message: Some("Continue this project".into()), ..Default::default() }).unwrap(),
            Started::Queued { position: 1 }
        );
        assert_eq!(set.start(&hub, ws.clone(), RunOptions::default()).unwrap_err().code, ErrorCode::BadInput);
        assert!(newer.finish(&blocker.root));

        let events = set.poll_with_identity(&hub);
        let old_events: Vec<_> = events.iter().filter(|update| update.project.as_ref() == Some(&owner)).collect();
        assert_eq!(old_events.len(), 2, "the initial completion and late usage must survive the queued replacement");
        assert!(old_events.iter().all(|update| update.run_started == Some(first_started) && !update.from_queue));
        assert!(old_events.iter().any(|update| matches!(update.event, RunEvent::Finished { ok: true, .. })));
        assert!(old_events.iter().any(|update| matches!(update.event, RunEvent::Agent(crate::AgentEvent::TurnDone { input_tokens: 23, .. }))));
        let current = set.get_for_project(&owner).unwrap();
        assert_ne!(current.started(), first_started);
        assert!(current.is_running());
        assert!(set.poll_with_identity(&hub).is_empty(), "late usage is reported once with the old context");
        set.stop_all();
    }

    #[test]
    fn a_queued_failure_keeps_the_prior_runs_display_context_without_completing_it_again() {
        let directory = tempfile::tempdir().unwrap();
        let a = Workspace::create(directory.path(), "Alpha", "Original project", TargetRef::None).unwrap();
        let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
        let owner = a.identity().unwrap().clone();
        let fake = StandIns::new();
        let hub = hub();
        let mut set = RunSet::new(1).with_starter(fake.starter());
        set.start(&hub, a.clone(), RunOptions::default()).unwrap();
        let prior = set.get_for_project(&owner).unwrap();
        let started = prior.started();
        let note = prior.add_note("Keep the retained note".into(), "Keep the retained note".into(), Vec::new());
        assert!(fake.finish(&a.root));
        set.poll_with_identity(&hub);
        set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
        assert_eq!(
            set.start(&hub, a.clone(), RunOptions { message: Some("A new queued attempt".into()), ..Default::default() }).unwrap(),
            Started::Queued { position: 1 }
        );
        let record = a.inbox_dir().join("queued-request.json");
        std::fs::write(&record, b"{incomplete").unwrap();
        assert!(fake.finish(&blocker.root));
        let events = set.poll_with_identity(&hub);
        let failure = events.iter().find(|update| update.project.as_ref() == Some(&owner)).unwrap();
        assert!(matches!(failure.event, RunEvent::Finished { ok: false, .. }));
        assert_eq!(failure.run_started, Some(started), "the failed attempt explains the retained conversation it belonged to");
        assert!(failure.from_queue, "this cannot trigger the prior run's completed-note handoff a second time");
        assert_eq!(set.get_for_project(&owner).unwrap().waiting()[0].id, note);
        assert_eq!(std::fs::read(record).unwrap(), b"{incomplete");
    }

    #[test]
    fn a_replacement_generation_retires_only_the_old_queue_entry_and_preserves_its_backup() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let parked_a = directory.path().join("parked-alpha");
        let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
        let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
        let a_owner = a.identity().unwrap().clone();
        let older = StandIns::new();
        let newer = StandIns::new();
        let hub = hub();
        let mut set = generation_starters(1, &older, &newer);
        set.start(&hub, blocker.clone(), RunOptions::default()).unwrap();
        assert_eq!(
            set.start(&hub, a, RunOptions { message: Some("Alpha's saved request".into()), ..Default::default() }).unwrap(),
            Started::Queued { position: 1 }
        );
        let before = std::fs::read(root.join("inbox/queued-request.json")).unwrap();
        std::fs::rename(&root, &parked_a).unwrap();
        let b = Workspace::create_at(&root, "Beta", "Replacement project", TargetRef::None, None).unwrap();
        let b_owner = b.identity().unwrap().clone();
        let opts = RunOptions { message: Some("Beta's saved request".into()), shown: Some("Beta's saved request".into()), ..Default::default() };
        assert_eq!(set.start(&hub, b.clone(), opts).unwrap(), Started::Queued { position: 1 });
        assert_eq!(set.waiting(), 1);
        assert_eq!(set.queued_workspace(&root).unwrap().identity().unwrap(), &b_owner);
        assert_eq!(set.queued_user(&root).unwrap().text(), "Beta's saved request");
        let manifest = std::fs::read(root.join(craft_anything_engine::workspace::MANIFEST)).unwrap();
        let b_backup = std::fs::read(root.join("inbox/queued-request.json")).unwrap();
        let events = set.poll_with_identity(&hub);
        assert!(events.iter().any(|update| {
            update.project.as_ref() == Some(&a_owner)
                && update.run_started.is_none()
                && update.from_queue
                && matches!(&update.event, RunEvent::Finished { ok: false, message, paused: false } if message.contains("deleted, replaced"))
        }));
        assert!(older.started().is_empty(), "the displaced queue entry cannot reach a starter");
        assert_eq!(std::fs::read(parked_a.join("inbox/queued-request.json")).unwrap(), before);
        assert_eq!(std::fs::read(root.join(craft_anything_engine::workspace::MANIFEST)).unwrap(), manifest, "Alpha's failure cannot change Beta's status");
        assert_eq!(set.stop(&root), Stopped::Unqueued, "path-based cancellation must now select only Beta");
        assert_eq!(set.waiting(), 0);
        assert_eq!(std::fs::read(root.join("inbox/queued-request.json")).unwrap(), b_backup);
        assert_eq!(set.start(&hub, b, RunOptions::default()).unwrap(), Started::Queued { position: 1 });
        assert!(newer.finish(&blocker.root));
        set.poll_with_identity(&hub);
        assert!(set.get_for_project(&b_owner).unwrap().is_running());
        assert_eq!(set.position(&root), None);
        assert_eq!(std::fs::read(parked_a.join("inbox/queued-request.json")).unwrap(), before);
        assert!(older.started().is_empty());
        set.stop_all();
    }

    #[test]
    fn a_replacements_stop_cannot_cancel_the_prior_owners_run_or_queue() {
        for queued in [false, true] {
            let directory = tempfile::tempdir().unwrap();
            let root = directory.path().join("project");
            let a = Workspace::create_at(&root, "Alpha", "Original project", TargetRef::None, None).unwrap();
            let owner = a.identity().unwrap().clone();
            let fake = StandIns::new();
            let hub = hub();
            let mut set = RunSet::new(1).with_starter(fake.starter());
            if queued {
                let blocker = Workspace::create(directory.path(), "Blocker", "Hold the slot", TargetRef::None).unwrap();
                set.start(&hub, blocker, RunOptions::default()).unwrap();
            }
            set.start(&hub, a.clone(), RunOptions::default()).unwrap();
            std::fs::rename(&root, directory.path().join("parked-alpha")).unwrap();
            let b = Workspace::create_at(&root, "Beta", "Replacement", TargetRef::None, None).unwrap();
            #[cfg(unix)]
            let b = {
                let alias = directory.path().join("replacement-alias");
                std::os::unix::fs::symlink(&root, &alias).unwrap();
                let opened = Workspace::open(&alias).unwrap();
                assert_eq!(opened.identity().unwrap(), b.identity().unwrap());
                opened
            };
            assert_eq!(set.stop_for_project(b.identity().unwrap()), Stopped::Nothing);
            if queued {
                assert_eq!(set.waiting(), 1, "the replacement does not own the earlier queued request");
            } else {
                assert!(!set.get_for_project(&owner).unwrap().stop.is_cancelled(), "the replacement cannot cancel the earlier active worker");
            }
            assert_eq!(set.stop_for_project(&owner), if queued { Stopped::Unqueued } else { Stopped::Stopping });
            assert!(set.current_for_project(b.identity().unwrap()).is_none(), "the current slot still names its captured original owner");
            set.stop_all();
        }
    }

    #[test]
    fn a_queued_run_starts_without_anyone_polling() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let a_root = a.identity().unwrap().root().to_path_buf();
        let b_root = b.identity().unwrap().root().to_path_buf();
        let fake = StandIns::new();
        let hub = hub();
        let settings_path = hub.engine.session().config_dir().join("config.toml");
        let set = Arc::new(Mutex::new(RunSet::new(1).with_starter(fake.starter())));
        set.lock().unwrap().start(&hub, a.clone(), RunOptions::default()).unwrap();
        // Nothing waits yet, so no thread is started.
        keep_queue_moving(&set, &hub.engine, settings_path.clone(), Duration::from_millis(5));
        assert!(!set.lock().unwrap().watched);
        set.lock().unwrap().start(&hub, b.clone(), RunOptions::default()).unwrap();
        keep_queue_moving(&set, &hub.engine, settings_path.clone(), Duration::from_millis(5));
        keep_queue_moving(&set, &hub.engine, settings_path, Duration::from_millis(5));
        assert!(set.lock().unwrap().watched);
        fake.finish(&a.root);
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while set.lock().unwrap().watched && std::time::Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(fake.started(), [a_root, b_root], "one thread started B once");
        let s = set.lock().unwrap();
        assert!(s.is_running(&b.root) && s.waiting() == 0 && !s.watched);
    }

    #[test]
    fn nothing_is_queued_without_a_coding_agent() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "A", "A game", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "B", "A game", TargetRef::None).unwrap();
        let hub = AiHub::new(Arc::new(Engine::new(craft_anything_engine::testing::session())));
        let mut set = RunSet::new(1).with_starter(StandIns::new().starter());
        set.start(&hub, a, RunOptions::default()).unwrap();
        let root = b.root.clone();
        assert!(set.start(&hub, b, RunOptions::default()).is_err());
        assert_eq!(set.position(&root), None);
    }
}
