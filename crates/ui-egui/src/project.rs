//! The Project screen: one thing being made. Left: what it is, the four steps, checks and
//! actions (preview, folder, details). Right: a plain-words activity feed with question and
//! approval cards, and a box to ask for changes. Technical detail (each tool the agent used)
//! stays folded away in Simple mode.

use crate::i18n::{tr, trf};
use crate::make::{self, resolve_target};
use crate::state::{FeedItem, MakeDraft, Modal, PlanStatus, PlanStep, Screen, UserItem};
use crate::theme::{self, Tokens};
use crate::{CraftApp, Done, chat, icons, prompt_box, widgets};
use craft_anything_ai::AgentEvent;
use craft_anything_ai::rebuild::activity::{Action, ActivityNow};
use craft_anything_ai::rebuild::feed::{self, apply};
use craft_anything_ai::rebuild::{self, AppKind, KindRegistry, KindWords, Note, RebuildRun, RunEvent, RunOptions, Started, Step, Stopped, TargetKind};
use craft_anything_engine::inbox::{Answer, Inbox, Request, RequestKind};
use craft_anything_engine::outputs::CargoEnv;
use craft_anything_engine::tools::project_tools::{BUILD_BUDGET_TOOL, COMMAND_LIMIT_TOOL, USAGE_RESET_TOOL};
use craft_anything_engine::workspace::{CheckResult, Status, TargetRef, Workspace, suggest_name};
use egui::{Color32, RichText, Ui, Vec2};
use std::path::{Path, PathBuf};

#[derive(Default)]
pub(crate) struct ConversationJobs {
    reading: Option<ConversationRead>,
    answers: std::collections::BTreeMap<(PathBuf, String), u64>,
    /// A queued request is not in the run's feed until a new run adopts it. Keep its display
    /// across reads and a failed queued start, whose saved request remains available to retry.
    queued: std::collections::BTreeMap<PathBuf, QueuedUser>,
    language: Option<String>,
    /// A finished run's saved feed already includes these, but usage and completion still
    /// belong to the next poll. Synthetic queued-start failures never enter this list.
    bookkeeping: Vec<(PathBuf, RunEvent)>,
}

struct QueuedUser {
    before: Option<std::time::Instant>,
    user: UserItem,
}

struct ConversationRead {
    job: Option<u64>,
    root: PathBuf,
    /// Distinguish a newly started run from a finished one retained by RunSet.
    run: Option<std::time::Instant>,
    from_run: bool,
    /// Existing projected history stays visible during a refresh. Only later local additions
    /// belong after the replacement snapshot.
    retained_items: usize,
    retried: bool,
    /// Events after the live snapshot belong after it, even if its receipt read is slow.
    events: Vec<RunEvent>,
}

fn delivery_notice(notice: feed::DeliveryNotice<'_>) -> String {
    match notice {
        feed::DeliveryNotice::Unconfirmed { question, reply } => {
            trf("Your reply to ‘{question}’ is saved, but its delivery isn't confirmed: {reply}", &[("question", question), ("reply", reply)])
        }
        feed::DeliveryNotice::Retry => tr("Retry these words while the question is still waiting. If it has ended, keep them for your next message."),
        feed::DeliveryNotice::ReadFailed { reason } => trf("Delivery status couldn't be confirmed: {reason}", &[("reason", reason)]),
    }
}

// ---- controller -------------------------------------------------------------------------------

impl CraftApp {
    /// Read the project list from disk. A write this app started to the open project is waited
    /// out first, so the list can't show the file from before it.
    pub fn refresh_projects(&mut self) {
        let locations = self.settings.project_locations();
        let active = self.workspace.clone().map(Box::new);
        self.projects_read = self.projects_read.wrapping_add(1);
        if !self.workspace_writes.is_empty() {
            // A tool is writing the open project's files. A read now could see the file from
            // before that write, so it starts when the last write finishes (in `handle_done`).
            return;
        }
        let read = self.projects_read;
        self.jobs.spawn("Read projects", false, move |_| Ok(Done::Projects { projects: Workspace::list_in(&locations), active, read }));
    }

    /// The open project is building or waiting its turn.
    fn running(&self) -> bool {
        self.workspace.as_ref().is_some_and(|ws| self.runs.is_busy(&ws.root))
    }

    /// The open project's run, working or finished.
    fn open_run(&self) -> Option<&RebuildRun> {
        self.workspace.as_ref().and_then(|ws| self.runs.get(&ws.root))
    }

    /// Fold the open project's plan card (#504). Only between runs: the saved conversation keeps
    /// the steps, and a later run's checklist shows again.
    fn fold_plan(&mut self) {
        let Some(ws) = &self.workspace else { return };
        match craft_anything_engine::feed::dismiss_plan_saved(ws) {
            Ok(_) => {
                craft_anything_engine::feed::dismiss_plan(&mut self.state.feed);
            }
            Err(e) => self.toast(e.message, true),
        }
    }

    /// The open project's place in the queue (1 starts next).
    pub fn queue_position(&self) -> Option<usize> {
        self.workspace.as_ref().and_then(|ws| self.runs.position(&ws.root))
    }

    /// Start a new project from the Home prompt.
    pub fn start_make(&mut self) {
        self.start_draft(self.state.make.clone());
    }

    /// Start a new project from `draft` (Make's, or one that waited for Ghidra).
    pub(crate) fn start_draft(&mut self, draft: MakeDraft) {
        let request = draft.request.trim().to_string();
        if request.is_empty() {
            return;
        }
        // A study started now would open the site signed out, or find its sign-in busy.
        if self.signing_in.is_some() {
            return self.toast(tr("Finish signing in to the site first."), true);
        }
        // Who builds and who extracts are read when the build starts: a choice still being
        // saved goes first, and the build starts once it is (not if it fails).
        if self.roles_saving() {
            self.start_after_roles = Some(draft);
            return;
        }
        let Some(backend) = self.builder_backend(draft.ai.as_deref()) else { return self.need_builder(true) };
        // Make's pictures are still being checked: start once they are in.
        if self.pending_make_checks > 0 {
            // Retain this draft. Editing Make while the checks run cancels the deferred Start (the
            // draft no longer matches); navigating away does not.
            self.start_after_pictures = Some(draft);
            return;
        }
        // Games are built with an engine, unless the request names another way to build; one that
        // isn't here yet is got first, then this starts.
        let game = make::is_game(&self.kinds, &draft);
        let engine = if game { crate::engine_ui::chosen(&self.kinds, &draft) } else { None };
        if let Some(b) = engine
            && !self.game_engines.as_ref().is_some_and(|i| i.ready(b))
        {
            self.engine_flow.start_after = true;
            self.state.modal = Some(Modal::Engine(b));
            return;
        }
        let target = resolve_target(&draft);
        // Deep mode reads a program's code with Ghidra: got first when it isn't here (asked once).
        if matches!(target, TargetRef::Local { .. }) && !draft.skip_ghidra && self.ghidra_missing() {
            self.ghidra.start_after = Some(Box::new(draft));
            self.state.modal = Some(Modal::Ghidra);
            return;
        }
        if self.creating.is_some() {
            return;
        }
        // The person's own project keeps its folder's name; anything else is named for what's made.
        let own = draft.folder.as_deref().and_then(Path::file_name).filter(|_| draft.mine);
        let name = own.map_or_else(|| suggest_name(&request, &target), |n| n.to_string_lossy().into_owned());
        let (projects_dir, budget, generate) = (self.settings.projects_dir(), self.settings.assets.budget(), game && draft.generate_assets);
        let build_budget = self.settings.build.spending_limit();
        // The folder, its records and copies of the pictures are written on a worker (a slow or
        // network drive must not freeze the window); `created` starts the build.
        self.creating = Some(self.jobs.spawn(tr("Create the project"), false, move |_| {
            let attached = draft.folder.as_deref().is_some_and(rebuild::project::has_project);
            // A new project starts with the stack, asset budget, build spending limit and builder
            // from Make, in its first save; a folder that already held one keeps what the person
            // set there.
            let fields = rebuild::project::NewProjectFields {
                stack: engine.map(|b| b.stack()),
                budget,
                build_budget,
                generate_assets: generate,
                builder: draft.ai.as_deref(),
            };
            let fill = |m: &mut craft_anything_engine::workspace::Manifest| fields.fill(m);
            let created = match &draft.folder {
                Some(folder) if attached => Workspace::open(folder),
                Some(folder) => Workspace::create_at_with(folder, &name, &request, target, draft.existing, fill),
                None => Workspace::create_with(&projects_dir, &name, &request, target, fill),
            };
            let ws = created.map_err(|e| e.for_people())?;
            let pictures = ws.add_references(&draft.pictures).err().map(|e| e.message);
            let feed = if attached { feed::for_display_with(&ws, delivery_notice) } else { Vec::new() };
            Ok(Done::Created { ws: Box::new(ws), request, backend, pictures, attached, feed })
        }));
    }

    /// A project from [`Self::start_make`] was made: its build starts.
    pub(crate) fn created(&mut self, ws: Workspace, request: String, backend: String, pictures: Option<String>, attached: bool, saved_feed: Vec<FeedItem>) {
        self.conversation_jobs.reading = None;
        if let Some(e) = pictures {
            self.toast(format!("{} {}", tr("Couldn't add the pictures:"), e), true);
        }
        // A project in a folder of its own stays in the list.
        self.remember_project(&ws.root);
        self.projects.retain(|p| p.root != ws.root);
        self.projects.insert(0, ws.clone());
        let root = ws.root.clone();
        let message = rebuild::project::attached_request(attached, &request);
        // A project already building keeps its live conversation; the request stays in Make for
        // the person to send later, because a second start can't run beside it.
        if self.runs.is_running(&root) || self.runs.position(&root).is_some() {
            self.read_conversation(&ws);
            self.start_run(ws, Some(backend), message, None, Vec::new());
            return;
        }
        // An attached project uses the builder it saved; a new one uses the one Make was started with.
        let backend = if attached {
            let Some(saved) = self.builder_backend(ws.manifest.builder.as_deref()) else { return self.need_builder(false) };
            saved
        } else {
            backend
        };
        if attached {
            // The project already has a conversation: keep it, and append the request. The run
            // records the request in the feed when it starts; the app only reads the feed.
            self.state.feed = saved_feed;
            self.workspace = Some(ws.clone());
            self.read_conversation(&ws);
            self.state.feed.push(FeedItem::User(UserItem::Text(request.clone())));
        } else {
            self.state.feed = vec![FeedItem::User(UserItem::Text(request.clone()))];
        }
        self.start_run(ws, Some(backend), message.clone(), message, Vec::new());
        // Keep an edited draft; clear it only once this request is running or queued.
        if self.state.make.request.trim() == request && (self.runs.is_running(&root) || self.runs.position(&root).is_some()) {
            self.state.make = MakeDraft::default();
        }
    }

    fn run_options(&self, backend: Option<String>, message: Option<String>, shown: Option<String>, pictures: Vec<PathBuf>) -> RunOptions {
        let build = &self.settings.build;
        // Each event repaints the window, so a build needs no timer to show its progress.
        let wake = self.jobs.repaint_ctx().cloned().map_or_else(Default::default, |ctx| rebuild::Wake::new(move || ctx.request_repaint()));
        RunOptions {
            wake,
            backend,
            message,
            shown,
            shown_pictures: pictures,
            beginner: self.beginner(),
            kinds: self.kinds.clone(),
            max_rounds: build.max_rounds,
            good_enough: build.good_enough,
            clean_room: Some(!self.settings.deep_mode),
            ..RunOptions::default()
        }
    }

    /// Whether an update is installing. It closes the app, so no build starts meanwhile: each one
    /// waits in the queue (`RunSet::set_held`), and starts if the update fails.
    pub(crate) fn installing_update(&self) -> bool {
        #[cfg(not(target_arch = "wasm32"))]
        return self.updates.installing();
        #[cfg(target_arch = "wasm32")]
        false
    }

    /// Start a run, or queue it when as many as Settings allows are already building.
    fn launch(&mut self, ws: Workspace, opts: RunOptions) -> Result<Started, craft_anything_engine::evidence::ToolError> {
        self.runs.set_limit(self.settings.build.parallel);
        self.runs.set_held(self.installing_update());
        // Cleared even when the start fails, so an error card never shows an earlier run's use,
        // but not for a second start of a project already building, which is turned down.
        if !self.runs.is_running(&ws.root) && self.runs.position(&ws.root).is_none() {
            self.clear_last_run(&ws.root);
        }
        self.runs.start(&self.hub, ws, opts)
    }

    /// Forget the last run's line here too, not only in usage.json, so a refused start cannot
    /// show it before the next usage read.
    fn clear_last_run(&mut self, root: &Path) {
        self.last_run.remove(root);
        self.usage_attempt.remove(root);
        if let Some(clock) = self.usage.get_mut(root) {
            clock.saved.last_run = None;
        }
    }

    /// `shown`: the person's message as the feed shows it (already in the app's feed), and the
    /// pictures attached to it (their copies in the project).
    fn start_run(&mut self, ws: Workspace, backend: Option<String>, message: Option<String>, shown: Option<String>, pictures: Vec<PathBuf>) {
        let opts = self.run_options(backend, message, shown, pictures);
        self.start_run_with(ws, opts);
    }

    fn start_run_with(&mut self, ws: Workspace, opts: RunOptions) {
        self.preview = None;
        self.state.screen = Screen::Project;
        let started = self.launch(ws.clone(), opts);
        let began = matches!(started, Ok(Started::Running | Started::Queued { .. }));
        match started {
            Ok(Started::Running) => {
                self.start_refused.remove(&ws.root);
                self.conversation_jobs.queued.remove(&ws.root);
            }
            Ok(Started::Queued { .. }) => {
                self.start_refused.remove(&ws.root);
                self.remember_queued_user(&ws.root);
                if self.installing_update() {
                    self.toast(tr("An update is installing, so this build waits until it's done."), false);
                } else {
                    self.toast(tr("Another build is working, so this one waits its turn."), false);
                }
            }
            Err(e) => {
                self.start_refused.insert(ws.root.clone());
                self.state.feed.push(FeedItem::Error { message: e.message, remediation: e.remediation, log: None });
            }
        }
        self.workspace = Some(ws);
        if self.conversation_jobs.reading.is_some()
            && began
            && let Some(ws) = self.workspace.clone()
        {
            // The accepted run or queue now owns the local message. Its next snapshot or
            // queued overlay supplies that row, so retire the previous unsaved boundary.
            self.conversation_jobs.reading = None;
            self.read_conversation(&ws);
        }
        self.refresh_projects();
    }

    /// Show a project: a building one's conversation comes from its run, any other's from what
    /// was saved. Other projects keep building meanwhile.
    pub fn open_workspace(&mut self, ws: Workspace) {
        self.open_workspace_mode(ws, true);
    }

    /// Open a workspace, optionally remembering its folder in `settings.project_folders`.
    /// Startup restoration passes `remember = false` so `last_project` never silently re-adds an
    /// unlisted folder (#2340).
    pub(crate) fn open_workspace_mode(&mut self, ws: Workspace, remember: bool) {
        let root = ws.root.clone();
        let same = self.workspace.as_ref().is_some_and(|w| w.root == ws.root);
        // Events so far go to the project they belong to before the screen changes. Do this
        // before dropping a finished run's live tally below, so a pending bookkeeping TurnDone
        // is counted in session usage and in the complete run tally first.
        self.poll_run();
        if !same {
            // Its conversation is read from disk, so a local start refusal shown before (which
            // isn't saved in the feed) is no longer the card on screen.
            self.start_refused.remove(&ws.root);
            // What was typed here stays with this project; the next one's comes back.
            let typed = (std::mem::take(&mut self.state.project_input), std::mem::take(&mut self.state.project_attachments));
            if let Some(old) = &self.workspace
                && (!typed.0.trim().is_empty() || !typed.1.is_empty())
            {
                self.state.unsent.insert(old.root.clone(), typed);
            }
            (self.state.project_input, self.state.project_attachments) = self.state.unsent.remove(&ws.root).unwrap_or_default();
            self.preview = None;
            self.read_conversation(&ws);
            self.load_asked(&ws);
        }
        // Keep what the early poll refreshed for this project; a different project takes the
        // sidebar's workspace.
        let ws = if same { self.workspace.clone().unwrap_or(ws) } else { ws };
        self.workspace = Some(ws.clone());
        // A stopped run's remaining events can be queued by the first poll or the conversation
        // read above. Drain them before deciding the live tally is finished, then recheck whether
        // a run still owns this project.
        while !self.conversation_jobs.bookkeeping.is_empty() {
            self.poll_run();
        }
        // Reopening reads the usage saved since this app last showed the project. A run this app
        // owns keeps its live clock and tally; an older saved read must not replace them.
        let owned = self.runs.is_running(&root) || self.runs.position(&root).is_some();
        let clock = self.usage.entry(root.clone()).or_insert_with(|| crate::usage::ProjectClock::load(&root));
        if !owned {
            // Read the saved record first, then keep a live tally only when it belongs to that
            // same saved attempt and has at least its turns. A delayed event from an older
            // attempt carries its old attempt id, so a newer external save wins; an unsaved turn
            // from the same attempt keeps the live tally.
            clock.since = None;
            clock.read(&root);
            let saved_attempt = clock.saved.last_run_attempt();
            let saved_turns = clock.saved.last_run.as_ref().map_or(0, |run| run.turns);
            let keep_live = match (self.last_run.get(&root), saved_attempt) {
                (Some(live), Some(saved)) => live.attempt() == Some(saved) && live.turns() >= saved_turns,
                _ => false,
            };
            if !keep_live {
                self.last_run.remove(&root);
            }
        }
        if remember {
            if !self.projects.iter().any(|p| p.root == ws.root) {
                self.projects.insert(0, ws);
            }
            self.remember_project(&root);
        } else if self.settings.lists_project(&root) && !self.projects.iter().any(|p| p.root == ws.root) {
            self.projects.insert(0, ws);
        }
        self.refresh_side_panel();
        self.state.screen = Screen::Project;
        // A Send pressed before its picture checks finished, on a project they left: send now.
        if !self.pending_attach_checks.contains_key(&root) && self.send_after_checks.remove(&root) {
            self.send_message();
        }
    }

    /// Ask for a change (or continue after a pause or error).
    pub fn follow_up(&mut self, text: Option<String>) {
        if self.running() {
            return;
        }
        if let Some(t) = &text {
            self.state.feed.push(FeedItem::User(UserItem::Text(t.clone())));
        }
        let shown = text.clone();
        self.resume(text, shown, Vec::new());
    }

    /// Carry on where the open project's last run stopped (paused, or the app or the computer
    /// closed): the builder picks up its own session instead of starting over.
    pub fn continue_build(&mut self) {
        if self.running() {
            return;
        }
        let Some(ws) = self.workspace.clone() else { return };
        let Some(backend) = self.builder_backend(ws.manifest.builder.as_deref()) else { return self.need_builder(false) };
        let ws = Workspace::open(&ws.root).unwrap_or(ws);
        let opts = RunOptions { continuing: true, ..self.run_options(Some(backend), None, None, Vec::new()) };
        self.start_run_with(ws, opts);
    }

    pub fn pause(&mut self) {
        let Some(root) = self.workspace.as_ref().map(|w| w.root.clone()) else { return };
        match self.runs.stop(&root) {
            Stopped::Unqueued => {
                self.conversation_jobs.queued.remove(&root);
                apply(&mut self.state.feed, &RunEvent::Finished { ok: false, message: "Paused.".into(), paused: true });
            }
            Stopped::Stopping => {
                self.pausing.insert(root);
            }
            Stopped::Nothing => {}
        }
    }

    /// Answer a question or approval card. `shown` is what the feed says was answered.
    pub fn answer_request(&mut self, id: &str, answer: Answer, shown: String) {
        let Some(ws) = self.workspace.clone() else { return };
        let key = (ws.root.clone(), id.to_string());
        if self.conversation_jobs.answers.contains_key(&key) {
            return;
        }
        let every_new_project = answer.choice.as_deref() == Some(rebuild::limits::START_EVERY);
        let sender = self.open_run().filter(|run| run.is_running()).map(RebuildRun::answer_sender);
        let id = id.to_string();
        let job = self.jobs.spawn(tr("Send the answer"), false, move |_| {
            let result = match sender {
                Some(sender) => sender.answer_as(&id, &answer, &shown),
                None => Inbox::new(ws.inbox_dir()).answer_recorded(&ws, &id, &answer, &shown),
            };
            Ok(Done::ProjectAnswer { root: ws.root, id, shown, result, every_new_project })
        });
        self.conversation_jobs.answers.insert(key, job);
    }

    /// Receipt reads run on a worker. A live snapshot is attempted during polling so its
    /// events still reach usage, attention and completion handling on the same frame.
    pub(crate) fn read_conversation(&mut self, ws: &Workspace) {
        self.conversation_jobs.language = Some(crate::i18n::language());
        self.remember_queued_user(&ws.root);
        let run = self.runs.get_mut(&ws.root);
        let from_run = run.as_ref().is_some_and(|run| run.is_running());
        let started = run.as_ref().map(|run| run.started());
        if let Some(run) = run
            && !from_run
        {
            self.conversation_jobs.bookkeeping.extend(run.poll().into_iter().map(|event| (ws.root.clone(), event)));
        }
        if !self.workspace.as_ref().is_some_and(|open| open.root == ws.root) {
            self.state.feed.clear();
            if let Some(queued) = self.conversation_jobs.queued.get(&ws.root) {
                self.state.feed.push(FeedItem::User(queued.user.clone()));
            }
        }
        // A replacement read (for example, after a language change) still owes the local
        // rows added after the original snapshot began. A different run owns its own feed.
        let previous = self.conversation_jobs.reading.take().filter(|read| read.root == ws.root && read.run == started);
        let retained_items = previous.as_ref().map_or(self.state.feed.len(), |read| read.retained_items.min(self.state.feed.len()));
        // Disk reads cannot include synthetic events from a failed queued start. A fresh
        // live snapshot does include its writer's events and must not replay them again.
        let events = previous.filter(|read| !read.from_run && !from_run).map_or_else(Vec::new, |read| read.events);
        self.conversation_jobs.reading =
            Some(ConversationRead { job: None, root: ws.root.clone(), run: started, from_run, retained_items, retried: false, events });
        if !from_run {
            self.read_conversation_from(ws.clone(), None);
        }
    }

    fn remember_queued_user(&mut self, root: &Path) {
        let before = self.runs.get(root).map(RebuildRun::started);
        if let Some(user) = self.runs.queued_user(root) {
            self.conversation_jobs.queued.insert(root.to_path_buf(), QueuedUser { before, user });
        } else if self.conversation_jobs.queued.get(root).is_some_and(|queued| queued.before != before) {
            self.conversation_jobs.queued.remove(root);
        }
    }

    fn read_conversation_from(&mut self, ws: Workspace, live: Option<Vec<FeedItem>>) {
        let from_run = live.is_some();
        let job = self.jobs.spawn(tr("Read the conversation"), false, move |_| {
            let items = match live {
                Some(mut items) => {
                    feed::project_deliveries_with(&ws.root, &mut items, delivery_notice);
                    items
                }
                None => feed::for_display_with(&ws, delivery_notice),
            };
            Ok(Done::ProjectFeed { root: ws.root, items })
        });
        if let Some(read) = self.conversation_jobs.reading.as_mut() {
            read.job = Some(job);
            read.from_run = from_run;
            // An awaited snapshot already contains events polled while its writer was busy.
            if from_run {
                read.events.clear();
            }
        }
    }

    pub(crate) fn conversation_read(&mut self, job: u64, root: PathBuf, mut items: Vec<FeedItem>) {
        if !self.conversation_jobs.reading.as_ref().is_some_and(|read| read.job == Some(job) && read.root == root) {
            return;
        }
        let Some(read) = self.conversation_jobs.reading.take() else { return };
        if !self.workspace.as_ref().is_some_and(|ws| ws.root == root) {
            return;
        }
        if let Some(queued) = self.conversation_jobs.queued.get(&root) {
            items.push(FeedItem::User(queued.user.clone()));
        }
        for event in read.events {
            apply(&mut items, &event);
        }
        // A failed start may have added an error while the worker read the existing feed.
        // The history already on screen is replaced, not appended for a second time.
        items.extend(self.state.feed.drain(read.retained_items.min(self.state.feed.len())..));
        self.state.feed = items;
        if !self.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { answer: None, .. })) {
            self.asking.remove(&root);
        }
    }

    pub(crate) fn conversation_job_failed(&mut self, job: u64) {
        self.conversation_jobs.answers.retain(|_, pending| *pending != job);
        if self.conversation_jobs.reading.as_ref().is_some_and(|read| read.job == Some(job))
            && let Some(mut read) = self.conversation_jobs.reading.take()
            && let Some(ws) = self.workspace.clone().filter(|ws| ws.root == read.root)
        {
            if !read.retried {
                // A failed thread start or receipt projection must not leave an opened
                // project's history hidden. Retry on a worker once, retaining what is shown.
                read.retried = true;
                read.job = None;
                let from_run = read.from_run;
                self.conversation_jobs.reading = Some(read);
                if !from_run {
                    self.read_conversation_from(ws, None);
                }
                return;
            }
            for event in read.events {
                apply(&mut self.state.feed, &event);
            }
        }
    }

    pub(crate) fn answer_written(
        &mut self,
        job: u64,
        root: PathBuf,
        id: String,
        shown: String,
        result: Result<String, craft_anything_engine::evidence::ToolError>,
        every_new_project: bool,
    ) {
        let key = (root.clone(), id.clone());
        if self.conversation_jobs.answers.get(&key) != Some(&job) {
            return;
        }
        self.conversation_jobs.answers.remove(&key);
        // "Start, and use these for every new project", once the card took it: the run saves it
        // too, but the app saves its own copy of the settings over config.toml. A refused answer
        // (the card had ended) leaves the card owed, and the setting as it was.
        if every_new_project && result.is_ok() {
            self.settings.build.limits_before_first_build = false;
            self.settings_changed();
        }
        if let Err(error) = &result {
            self.toast(error.for_people(), true);
        }
        let Some(ws) = self.workspace.clone().filter(|ws| ws.root == root) else { return };
        if result.is_ok() && self.state.answers.get(&id).is_some_and(|text| text.trim() == shown) {
            self.state.answers.remove(&id);
        }
        // A publication error can follow a successful save. Read its actual delivery state
        // instead of marking the row answered merely because its text is already on disk.
        self.read_conversation(&ws);
    }

    /// Every run's events: the open project's go to the screen (each run keeps its own
    /// project's feed). Queued runs start as others finish.
    pub fn poll_run(&mut self) {
        let language = crate::i18n::language();
        if self.conversation_jobs.language.as_ref().is_some_and(|previous| previous != &language)
            && let Some(ws) = self.workspace.clone()
        {
            self.read_conversation(&ws);
        }
        self.conversation_jobs.language = Some(language);
        self.runs.set_limit(self.settings.build.parallel);
        self.runs.set_held(self.installing_update());
        let mut events = std::mem::take(&mut self.conversation_jobs.bookkeeping);
        let already_displayed = events.len();
        events.extend(self.runs.poll(&self.hub));
        crate::raw_view::record_runs(&mut self.raw, events.get(already_displayed..).unwrap_or_default());
        self.conversation_jobs.queued.retain(|root, queued| self.runs.get(root).map(RebuildRun::started) == queued.before);
        let open = self.workspace.as_ref().map(|w| w.root.clone());
        let mut refreshed = None;
        if let Some(ws) = self.workspace.clone()
            && let Some(read) = self.conversation_jobs.reading.as_mut().filter(|read| read.root == ws.root)
        {
            let run = self.runs.get(&ws.root).map(RebuildRun::started);
            // A queued run can start and finish before the next frame. Its identity, rather
            // than its running flag, tells us to replace the older saved-feed read. A failed
            // queued start retains the old identity, so its synthetic error is still shown.
            if read.run != run {
                read.run = run;
                read.job = None;
                read.from_run = run.is_some();
                read.events.clear();
                self.state.feed.clear();
                read.retained_items = 0;
            }
            if read.job.is_none() {
                if read.from_run {
                    if let Some((items, pending)) = self.runs.get_mut(&ws.root).and_then(RebuildRun::try_snapshot) {
                        events.extend(pending.into_iter().map(|event| (ws.root.clone(), event)));
                        refreshed = Some(ws.root.clone());
                        self.read_conversation_from(ws, Some(items));
                    } else if let Some(ctx) = self.jobs.repaint_ctx() {
                        // A writer may be waiting on a slow disk or another process. Keep
                        // drawing and retry later without waiting on its in-memory mutex.
                        ctx.request_repaint_after(std::time::Duration::from_millis(20));
                    }
                } else {
                    self.read_conversation_from(ws, None);
                }
            }
        }
        if events.is_empty() {
            return;
        }
        let mut finished = Vec::new();
        for (index, (root, e)) in events.iter().enumerate() {
            if open.as_ref() == Some(root) {
                if index >= already_displayed && refreshed.as_ref() != Some(root) {
                    if let Some(read) = self.conversation_jobs.reading.as_mut().filter(|read| &read.root == root) {
                        read.events.push(e.clone());
                    } else {
                        apply(&mut self.state.feed, e);
                    }
                }
                if matches!(e, RunEvent::Agent(AgentEvent::ToolFinished { .. } | AgentEvent::TurnDone { .. })) {
                    self.view_dirty = true;
                }
            }
            // The run saves its usage at each agent turn and when it ends; read it again then.
            if matches!(e, RunEvent::Ask(_)) {
                self.asking.insert(root.clone());
                self.attention = true;
            }
            // A usage save beside the run doesn't belong to a feed item; a real run event means
            // the project has a run of its own, so a previous local start refusal is no longer
            // what the last card is about.
            if !matches!(e, RunEvent::UsageSaved { .. } | RunEvent::TurnUsage { .. }) {
                self.start_refused.remove(root);
            }
            let clock = self.usage.entry(root.clone()).or_default();
            match e {
                RunEvent::Finished { .. } => {
                    self.asking.remove(root);
                    clock.saved_again(root, false);
                    finished.push(root.clone());
                }
                RunEvent::Agent(AgentEvent::TurnDone { input_tokens, output_tokens, tokens_unknown, cost_usd, cost_is_estimate, .. }) => {
                    clock.saved_again(root, true);
                    // Only the TurnUsage that came with this turn can say which saved attempt it
                    // belongs to. Take it so a later turn whose save was lost can't reuse it;
                    // falling back to the saved record would tie an older attempt's turn to a
                    // newer one, so the saved tally wins on reopen when no event named it.
                    let attempt = self.usage_attempt.remove(root);
                    self.session_usage.tokens_incomplete |= *tokens_unknown;
                    self.session_usage.add_turn(*input_tokens, *output_tokens, *cost_usd, *cost_is_estimate);
                    self.last_run.entry(root.clone()).or_default().add_turn_at(
                        *input_tokens,
                        *output_tokens,
                        *tokens_unknown,
                        *cost_usd,
                        *cost_is_estimate,
                        attempt,
                    );
                }
                RunEvent::TurnUsage { attempt } => {
                    match attempt {
                        Some(attempt) => {
                            self.usage_attempt.insert(root.clone(), *attempt);
                        }
                        // No saved run tally: nothing a later TurnDone can belong to.
                        None => {
                            self.usage_attempt.remove(root);
                        }
                    }
                }
                // A periodic or final save is not a turn's result: it can't identify a TurnDone.
                RunEvent::UsageSaved { .. } => {}
                // A run's first event is its first step: the clock starts there.
                _ if !clock.working() => clock.saved_again(root, true),
                _ => {}
            }
        }
        if events.iter().any(|(root, _)| open.as_ref() == Some(root)) {
            self.refresh_side_panel();
        }
        if finished.is_empty() {
            return;
        }
        self.refresh_projects();
        for root in finished {
            // Every note of a finished run was read or goes next: none can be taken back now.
            self.drafts.retain(|_, d| d.root != root);
            // Notes the builder didn't get to (it finished, or "Send now" stopped it) go next.
            let left = self.runs.get(&root).map(RebuildRun::take_notes).unwrap_or_default();
            let join = |part: fn(&Note) -> &str| left.iter().map(part).collect::<Vec<_>>().join("\n\n");
            let (message, shown) = (join(|n| &n.text), join(|n| &n.shown));
            let pictures: Vec<PathBuf> = left.iter().flat_map(|n| n.pictures.clone()).collect();
            let carried_notes = left.iter().map(rebuild::notes::Carried::from).collect();
            if open.as_ref() == Some(&root) {
                if let Some(ws) = self.workspace.as_mut() {
                    let _ = ws.reload();
                }
                if !left.is_empty() {
                    if matches!(self.state.feed.last(), Some(FeedItem::Paused)) {
                        self.state.feed.pop();
                        if let Some(read) = self.conversation_jobs.reading.as_mut().filter(|read| read.root == root) {
                            read.retained_items = read.retained_items.min(self.state.feed.len());
                        }
                    }
                    self.state.feed.push(FeedItem::User(UserItem::new(shown.clone(), pictures.clone())));
                    self.resume_with_notes(Some(message), Some(shown), pictures, carried_notes);
                }
            } else if !left.is_empty() {
                // Another project's notes start its next run in the background.
                let Ok(ws) = Workspace::open(&root) else { continue };
                let Some(backend) = self.builder_backend(ws.manifest.builder.as_deref()) else { continue };
                let opts = RunOptions { carried_notes, ..self.run_options(Some(backend), Some(message), Some(shown), pictures) };
                if let Err(e) = self.launch(ws, opts) {
                    self.toast(e.message, true);
                }
            }
        }
    }

    pub fn preview_url(&self) -> Option<String> {
        self.open_run().and_then(RebuildRun::preview_url).or_else(|| self.preview.clone())
    }

    /// Open the built website in the browser (starting a local preview with project_preview if
    /// needed).
    pub fn open_preview(&mut self, ctx: &egui::Context) {
        if let Some(url) = self.preview_url() {
            ctx.open_url(egui::OpenUrl::new_tab(url));
        } else if let Some(ws) = &self.workspace {
            let root = ws.root.clone();
            self.act("project_preview", serde_json::json!({"project": root}), tr("Preview the website"));
        }
    }

    /// Pictures of the original: straight into the open project, else kept with the draft until
    /// Start. The size check runs on a worker.
    pub fn add_pictures(&mut self, files: Vec<PathBuf>) {
        if files.is_empty() {
            return;
        }
        if self.state.screen == Screen::Project
            && let Some(ws) = self.workspace.clone()
        {
            self.check_pictures(files, PictureTarget::Project(ws.root));
            return;
        }
        self.check_pictures(files, PictureTarget::Make);
    }

    /// Read picture sizes off the UI thread, then apply the result on it.
    fn check_pictures(&mut self, files: Vec<PathBuf>, target: PictureTarget) {
        match &target {
            PictureTarget::Attach(Some(root)) => *self.pending_attach_checks.entry(root.clone()).or_default() += 1,
            PictureTarget::Attach(None) => {}
            PictureTarget::Make => self.pending_make_checks += 1,
            PictureTarget::Project(_) => {}
        }
        // Only a message takes videos; pictures of the original are pictures only.
        let videos = matches!(target, PictureTarget::Attach(_));
        self.jobs.spawn(tr("Add pictures"), false, move |_| {
            let refused = oversized_name(&files, videos);
            Ok(Done::PicturesChecked { files, refused, target })
        });
    }

    /// Add pictures and videos that already passed the worker check to the project prompt box.
    fn attach_checked(&mut self, files: Vec<PathBuf>) {
        let list = &mut self.state.project_attachments;
        for f in files {
            if craft_anything_engine::workspace::is_attachment(&f) && !list.contains(&f) {
                list.push(f);
            }
        }
    }

    /// Keep checked pictures with a project the person switched away from, so their saved Send
    /// can use them when they come back.
    fn keep_attachments(&mut self, root: &Path, files: Vec<PathBuf>) {
        let saved = self.state.unsent.entry(root.to_path_buf()).or_default();
        for f in files {
            if !saved.1.contains(&f) {
                saved.1.push(f);
            }
        }
    }

    /// Add pictures that already passed the worker check to Make's draft.
    fn add_pictures_checked(&mut self, files: Vec<PathBuf>) {
        let d = &mut self.state.make.pictures;
        for f in files {
            if craft_anything_engine::workspace::is_picture(&f) && !d.contains(&f) {
                d.push(f);
            }
        }
    }

    /// Show the same refusal paste uses, or a video's own limit.
    fn show_picture_refused(&mut self, name: &str) {
        if craft_anything_engine::workspace::is_video(Path::new(name)) {
            self.toast(trf("{name} can't be attached: a message takes videos up to 100 MB.", &[("name", name)]), true);
        } else {
            self.toast(trf("{name} can't be attached: a message takes pictures up to 20 MB.", &[("name", name)]), true);
        }
    }

    /// The worker checked the pictures: refuse them, attach them, keep them for Make, or copy
    /// them into the project that is still open.
    pub(crate) fn pictures_checked(&mut self, files: Vec<PathBuf>, refused: Option<String>, target: PictureTarget) {
        if let Some(name) = refused {
            self.show_picture_refused(&name);
            self.picture_check_finished(&target, true);
            return;
        }
        match &target {
            PictureTarget::Attach(root) => {
                let showing = root.as_ref().is_none_or(|r| self.workspace.as_ref().is_some_and(|w| &w.root == r));
                if showing {
                    self.attach_checked(files);
                } else if let Some(root) = root {
                    self.keep_attachments(root, files);
                }
            }
            PictureTarget::Make => {
                if let Some(draft) = self.start_after_pictures.as_mut() {
                    for f in &files {
                        if craft_anything_engine::workspace::is_picture(f) && !draft.pictures.contains(f) {
                            draft.pictures.push(f.clone());
                        }
                    }
                }
                self.add_pictures_checked(files);
            }
            PictureTarget::Project(root) => {
                let showing = self.state.screen == Screen::Project;
                let ws = self.workspace.clone().filter(|w| &w.root == root);
                if let Some(ws) = ws.filter(|_| showing) {
                    self.jobs.spawn(tr("Add pictures"), false, move |_| Ok(Done::PicturesAdded(ws.add_references(&files).map_err(|e| e.message))));
                } else {
                    self.toast(tr("The pasted picture wasn't attached: another screen was opened meanwhile."), true);
                }
            }
        }
        self.picture_check_finished(&target, false);
    }

    /// One worker check finished: clear its wait, then send or start if that was the last check for
    /// the destination the person is waiting on.
    fn picture_check_finished(&mut self, target: &PictureTarget, refused: bool) {
        if let PictureTarget::Attach(Some(root)) = target {
            if let Some(left) = self.pending_attach_checks.get_mut(root) {
                *left = left.saturating_sub(1);
                if *left == 0 {
                    self.pending_attach_checks.remove(root);
                }
            }
            if refused {
                self.send_after_checks.remove(root);
            } else if !self.pending_attach_checks.contains_key(root)
                && self.send_after_checks.contains(root)
                && self.workspace.as_ref().is_some_and(|w| &w.root == root)
            {
                self.send_after_checks.remove(root);
                self.send_message();
            }
        }
        if !matches!(target, PictureTarget::Make) {
            return;
        }
        self.pending_make_checks = self.pending_make_checks.saturating_sub(1);
        if refused {
            self.start_after_pictures = None;
            return;
        }
        if self.pending_make_checks == 0
            && let Some(draft) = self.start_after_pictures.take()
            && draft == self.state.make
        {
            self.start_draft(draft);
        }
    }

    pub(crate) fn pictures_added(&mut self, added: Result<usize, String>) {
        match added {
            Ok(0) => self.toast(tr("Those aren't pictures we can use (PNG, JPEG, WebP or GIF, up to 20 MB)."), true),
            Ok(n) => self.toast(trf("Added {n} picture(s). The builder uses them from your next change.", &[("n", &n.to_string())]), false),
            Err(e) => self.toast(format!("{} {}", tr("Couldn't add the pictures:"), e), true),
        }
        self.refresh_side_panel();
    }

    /// Start a program this project built, in its own window (only ever on the person's click).
    /// Choose what the builder's questions get in this project. Shown at once; saved by the tool.
    pub fn set_questions(&mut self, root: &Path, mode: craft_anything_engine::workspace::Questions) {
        if let Some(ws) = self.workspace.as_mut().filter(|w| w.root == root) {
            ws.manifest.questions = Some(mode);
        }
        self.act("project_questions_set", serde_json::json!({"project": root, "mode": mode}), tr("Choose what the builder's questions get"));
    }

    /// Start the finished game or app (project_play: its own window, no console behind it).
    pub fn play(&mut self, ws: &Workspace) {
        self.act("project_play", serde_json::json!({"project": ws.root}), tr("Start it"));
    }

    pub fn thumb_ready(&mut self, path: PathBuf, image: Option<egui::TextureHandle>) {
        self.thumbs.insert(path, image.map_or(Thumb::Missing, Thumb::Ready));
    }

    /// A screenshot thumbnail (the top of the page), read and decoded on a worker the first time.
    /// Kept for the open project only (see `tick`).
    fn thumb(&mut self, ctx: &egui::Context, path: &Path) -> Thumb {
        if let Some(t) = self.thumbs.get(path) {
            return t.clone();
        }
        self.thumbs.insert(path.to_path_buf(), Thumb::Loading);
        let (p, ctx) = (path.to_path_buf(), ctx.clone());
        self.jobs.spawn("Load a screenshot", false, move |_| {
            use craft_anything_engine::tools::web_common::{crop, decode_png, resize};
            let image = std::fs::read(&p).ok().and_then(|b| decode_png(&b).ok()).map(|img| {
                let top = crop(&img, img.width, img.height.min(THUMB_TOP));
                // Shown at most half the feed wide: twice that is sharp on a high-density screen.
                let top = if top.width > THUMB_WIDTH { resize(&top, THUMB_WIDTH, (top.height * THUMB_WIDTH / top.width).max(1)) } else { top };
                let ci = egui::ColorImage::from_rgba_unmultiplied([top.width as usize, top.height as usize], &top.rgba);
                ctx.load_texture(p.display().to_string(), ci, egui::TextureOptions::LINEAR)
            });
            Ok(Done::Thumb { path: p, image })
        });
        Thumb::Loading
    }
}

impl CraftApp {
    /// A small picture of each file in `files` for its chip in a prompt box, decoded on a worker
    /// the first time it's asked for (`None` until then, or if it can't be read). Pictures no
    /// prompt box holds any more are forgotten.
    pub fn previews(&mut self, ctx: &egui::Context, files: &[PathBuf]) -> Vec<Option<egui::TextureHandle>> {
        let (attached, make) = (&self.state.project_attachments, &self.state.make.pictures);
        self.previews.retain(|p, _| attached.contains(p) || make.contains(p) || files.contains(p));
        files.iter().map(|p| self.preview(ctx, p)).collect()
    }

    fn preview(&mut self, ctx: &egui::Context, path: &Path) -> Option<egui::TextureHandle> {
        if let Some(t) = self.previews.get(path) {
            return if let Thumb::Ready(t) = t { Some(t.clone()) } else { None };
        }
        // A video has no picture to show (nothing here decodes video): its chip shows its name.
        if !craft_anything_engine::workspace::is_picture(path) {
            self.previews.insert(path.to_path_buf(), Thumb::Missing);
            return None;
        }
        self.previews.insert(path.to_path_buf(), Thumb::Loading);
        let (p, ctx) = (path.to_path_buf(), ctx.clone());
        self.jobs.spawn(tr("Load a picture"), false, move |_| {
            use craft_anything_engine::tools::web_common::{decode_picture, resize};
            // The same size limit as attaching: a larger file wouldn't be sent anyway.
            let small = std::fs::metadata(&p).is_ok_and(|m| m.len() <= 20 * 1024 * 1024);
            let image =
                small.then(|| std::fs::read(&p).ok()).flatten().and_then(|b| decode_picture(&b).ok()).filter(|i| i.width > 0 && i.height > 0).map(|img| {
                    let longest = img.width.max(img.height);
                    // In u64: a picture's own sizes can be anything up to the decode budget.
                    let scaled = |side: u32| u32::try_from(u64::from(side) * u64::from(PREVIEW_PIXELS) / u64::from(longest)).unwrap_or(PREVIEW_PIXELS).max(1);
                    let img = if longest > PREVIEW_PIXELS { resize(&img, scaled(img.width), scaled(img.height)) } else { img };
                    let ci = egui::ColorImage::from_rgba_unmultiplied([img.width as usize, img.height as usize], &img.rgba);
                    ctx.load_texture(format!("preview:{}", p.display()), ci, egui::TextureOptions::LINEAR)
                });
            Ok(Done::Preview { path: p, image })
        });
        None
    }

    pub fn preview_ready(&mut self, path: PathBuf, image: Option<egui::TextureHandle>) {
        // Removed from the box while it was decoded: nothing shows it.
        if self.previews.contains_key(&path) {
            self.previews.insert(path, image.map_or(Thumb::Missing, Thumb::Ready));
        }
    }
}

/// The longest side of an attachment's picture as decoded (twice its hover size in points, so
/// it's sharp on a high-density screen).
const PREVIEW_PIXELS: u32 = 720;

/// How much of a page's screenshot a thumbnail shows (from the top), and its widest, in pixels.
const THUMB_TOP: u32 = 1800;
const THUMB_WIDTH: u32 = 720;

/// A screenshot thumbnail: being read, ready, or not there (no file, or not a PNG we can read).
#[derive(Clone)]
pub enum Thumb {
    Loading,
    Ready(egui::TextureHandle),
    Missing,
}

/// The open project's checklist, if the builder made one and the person hasn't folded it (#504).
fn plan(feed: &[FeedItem]) -> Option<&[PlanStep]> {
    craft_anything_engine::feed::visible_plan(feed)
}

/// How tall the plan's steps get before they scroll, unless the person dragged the divider above
/// the plan to another height (#826), and the least they can be dragged to.
const PLAN_HEIGHT: f32 = 240.0;
const PLAN_MIN: f32 = 48.0;
/// Where the height the plan's steps were shown at is kept between frames.
const PLAN_SHOWN: &str = "plan-steps-shown";

/// The divider between the feed and the plan. Dragging it (or Up and Down while it has focus)
/// sets how tall the plan's steps are, kept across restarts; a double-click goes back to the usual
/// height. `shown` is the height the steps had on the last frame.
fn plan_divider(ui: &mut Ui, t: &Tokens, height: &mut Option<f32>, shown: f32) {
    let hint = tr("Drag to give the plan more or less room; double-click to reset");
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 10.0), egui::Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Splitter, true, &hint));
    let resp = resp.on_hover_cursor(egui::CursorIcon::ResizeVertical).on_hover_text(&hint);
    let active = resp.hovered() || resp.dragged() || resp.has_focus();
    ui.painter().rect_filled(egui::Rect::from_center_size(rect.center(), Vec2::new(36.0, 3.0)), 2.0, if active { t.text_faint } else { t.card_border });
    widgets::focus_ring(ui, &resp, rect);
    let mut by = -resp.drag_delta().y;
    if resp.has_focus() {
        ui.memory_mut(|m| m.set_focus_lock_filter(resp.id, egui::EventFilter { vertical_arrows: true, ..Default::default() }));
        by += ui.input(|i| f32::from(i8::from(i.key_pressed(egui::Key::ArrowUp)) - i8::from(i.key_pressed(egui::Key::ArrowDown)))) * 24.0;
    }
    if resp.double_clicked() {
        *height = None;
    } else if by != 0.0 {
        let most = (ui.ctx().content_rect().height() * 0.6).max(PLAN_MIN);
        // Shrinking starts from the height shown, since a small window may cap a taller saved
        // one (#2597); growing keeps that saved height for when the window grows.
        let from = height.unwrap_or(shown);
        let from = if by < 0.0 { from.min(shown) } else { from };
        *height = Some((from + by).clamp(PLAN_MIN, most));
    }
}

/// The builder's checklist, pinned above the prompt box: what's done, what it's on now, what's
/// next, and while it works how long it has been at it. Shown while it works, and afterwards only
/// if something was left undone. `fold` offers a control to fold it away (between runs); the
/// returned flag says the person pressed it. Its steps scroll past `height`; the height they
/// were shown at is kept under `shown_id` for the divider above.
fn checklist(ui: &mut Ui, steps: &[PlanStep], t: &Tokens, began: Option<std::time::Instant>, fold: bool, height: f32, shown_id: egui::Id) -> bool {
    let done = steps.iter().filter(|s| s.status == PlanStatus::Done).count();
    let mut folded = false;
    widgets::card(t).inner_margin(theme::pad::ROW).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            widgets::caption(ui, "Plan");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if fold && icons::button(ui, "x", theme::ControlSize::Small, false, &tr("Fold the plan")).clicked() {
                    folded = true;
                }
                if let Some(b) = began {
                    ui.label(RichText::new(crate::usage::duration_words(b.elapsed())).font(theme::mono(theme::CODE)).color(t.text_faint));
                    ui.add(crate::widgets::Spinner::new().size(theme::icon::XS).color(t.accent));
                    ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
                }
                ui.label(
                    RichText::new(trf("{done} of {all} done", &[("done", &done.to_string()), ("all", &steps.len().to_string())]))
                        .font(theme::mono(theme::CODE))
                        .color(t.text_faint),
                );
            });
        });
        ui.add_space(theme::space::SM);
        let list =
            egui::ScrollArea::vertical().id_salt("plan-steps").max_height(height).min_scrolled_height(height).auto_shrink([false, true]).show(ui, |ui| {
                for s in steps {
                    ui.horizontal(|ui| {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(18.0), egui::Sense::hover());
                        match s.status {
                            PlanStatus::Done => {
                                ui.painter().circle_filled(r.center(), 7.0, t.success);
                                icons::paint(ui, r.shrink(4.0), "check", theme::icon::XS, t.canvas);
                            }
                            PlanStatus::Doing => {
                                ui.painter().circle_stroke(r.center(), 6.5, egui::Stroke::new(1.5, t.accent));
                                ui.painter().circle_filled(r.center(), 3.0, t.accent);
                            }
                            PlanStatus::Todo => {
                                ui.painter().circle_stroke(r.center(), 6.5, egui::Stroke::new(1.0, t.field_border));
                            }
                            // #504: a run ended with this step open.
                            PlanStatus::Stopped => {
                                ui.painter().circle_stroke(r.center(), 6.5, egui::Stroke::new(1.5, t.warning));
                                ui.painter().circle_filled(r.center(), 3.0, t.warning);
                            }
                        }
                        let text = RichText::new(&s.text).size(theme::BODY);
                        let text = match s.status {
                            PlanStatus::Done => text.color(t.text_faint).strikethrough(),
                            PlanStatus::Doing => text.color(t.text).strong(),
                            PlanStatus::Todo => text.color(t.text_dim),
                            PlanStatus::Stopped => text.color(t.text_dim),
                        };
                        let resp = ui.add(egui::Label::new(text).wrap());
                        if s.status == PlanStatus::Stopped {
                            // Sighted users get the warning marker above; screen readers
                            // get the status through the accessible label and the text.
                            let name = format!("{}: {}", s.text, tr("Stopped here"));
                            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
                            ui.label(RichText::new(tr("Stopped here")).size(theme::SMALL).color(t.warning));
                        }
                    });
                }
            });
        ui.data_mut(|d| d.insert_temp(shown_id, list.inner_rect.height()));
    });
    folded
}

/// What the Project screen shows from the project's files, read on a worker when the project
/// opens and as its run reports (at most once a second), never while drawing: a slow or offline
/// drive must not freeze the window.
#[derive(Debug, Clone, Default)]
pub struct Facts {
    pub root: PathBuf,
    /// A built website to open.
    pub site: bool,
    /// A built program to start.
    pub program: bool,
    /// Pictures of the original to match.
    pub references: usize,
    /// Generated assets: how many, what they cost.
    pub assets: (usize, f64),
    /// The builder's open questions, most important first.
    pub open_questions: Vec<String>,
}

impl Facts {
    pub fn read(ws: &Workspace, godot: Option<&Path>, cargo: &CargoEnv) -> Facts {
        let dir = ws.app_dir();
        let a = ws.assets();
        Facts {
            root: ws.root.clone(),
            site: rebuild::site_dir(&dir).is_some(),
            program: craft_anything_engine::outputs::launch_in(&dir, godot, cargo).is_some(),
            references: ws.references().len(),
            // Summed from +0.0: an empty f64 `sum()` is -0.0, shown as "$-0.00".
            // A failed generation that may have been charged has a cost but no file.
            assets: (a.iter().filter(|x| !x.file.is_empty()).count(), a.iter().fold(0.0, |s, x| s + x.cost_usd)),
            open_questions: craft_anything_ai::rebuild::self_check::open_questions(ws).into_iter().map(|u| u.question).collect(),
        }
    }
}

/// Reading [`Facts`]: whether it's wanted again, the read under way, and when the last began.
#[derive(Debug, Default)]
pub struct FactsReader {
    wanted: bool,
    job: Option<u64>,
    at: Option<std::time::Instant>,
}

impl CraftApp {
    /// Read the open project's [`Facts`] again soon (on a worker).
    pub fn refresh_side_panel(&mut self) {
        self.facts_reader.wanted = true;
    }

    /// Start a wanted read when none is under way and the last began a second ago or more.
    pub(crate) fn read_facts(&mut self, ctx: &egui::Context) {
        const EVERY: std::time::Duration = std::time::Duration::from_secs(1);
        let r = &mut self.facts_reader;
        let Some(ws) = self.workspace.clone().filter(|_| r.wanted && r.job.is_none()) else { return };
        if let Some(wait) = r.at.map(|at| EVERY.saturating_sub(at.elapsed())).filter(|w| !w.is_zero()) {
            ctx.request_repaint_after(wait);
            return;
        }
        let godot = self.game_engines.as_ref().and_then(|i| i.best(craft_anything_engines::game::Builder::Godot)).map(|i| i.program.clone());
        let cargo = self.cargo_env.clone();
        r.wanted = false;
        r.at = Some(std::time::Instant::now());
        r.job = Some(self.jobs.spawn("Read the project", false, move |_| Ok(Done::Facts(Facts::read(&ws, godot.as_deref(), &cargo)))));
    }

    pub(crate) fn facts_read(&mut self, job: u64, facts: Option<Facts>) {
        if self.facts_reader.job == Some(job) {
            self.facts_reader.job = None;
        }
        if let Some(f) = facts.filter(|f| self.workspace.as_ref().is_some_and(|w| w.root == f.root)) {
            self.facts = f;
        }
    }

    /// What "Raise the budget" adds: the default budget from Settings (or $5 when that is 0).
    pub(crate) fn asset_budget_step(&self) -> f64 {
        let b = self.settings.assets.budget();
        if b > 0.0 { b } else { craft_anything_engine::workspace::ASSET_BUDGET_USD }
    }

    /// Give the open project another [`Self::asset_budget_step`] for generated assets, through
    /// the project_assets_budget tool.
    fn raise_asset_budget(&mut self) {
        let step = self.asset_budget_step();
        let Some(ws) = self.workspace.as_mut() else { return };
        // The builder's tools may have changed the manifest; start from what's on disk.
        let _ = ws.reload();
        let params = serde_json::json!({"project": ws.root, "budget_usd": (ws.manifest.asset_budget_usd + step).min(10_000.0)});
        self.act("project_assets_budget", params, tr("Raise the asset budget"));
    }

    /// Set a project's unreadable usage record aside so its builds are counted again, through the
    /// project_usage_reset tool.
    fn reset_usage(&mut self, root: &Path) {
        self.act(USAGE_RESET_TOOL, serde_json::json!({"project": root}), tr("Count the usage again"));
    }

    /// After project_usage_reset: read the new record, or say why it wasn't set aside.
    pub(crate) fn usage_reset(&mut self, result: Result<serde_json::Value, craft_anything_engine::evidence::ToolError>) {
        match result {
            Ok(v) => {
                if let Some(root) = v["project"].as_str().map(PathBuf::from)
                    && let Some(clock) = self.usage.get_mut(&root)
                {
                    // Only the record is read again: a running build's clock goes on from its start.
                    clock.read(&root);
                }
                self.toast(tr("Set aside as usage.unreadable.json. Builds are counted again from now."), false);
            }
            Err(e) => {
                let why = tr("Couldn't set the usage record aside.");
                self.toast(format!("{why} {}", e.for_people()), true);
            }
        }
    }

    /// After project_assets_budget, project_assets_allow, project_build_budget or
    /// project_command_limit: show the project's new settings.
    pub(crate) fn assets_changed(&mut self) {
        if let Some(ws) = self.workspace.as_mut() {
            let _ = ws.reload();
        }
        self.refresh_side_panel();
    }

    /// Set the open project's build spending limit (`None`: no limit), through the
    /// project_build_budget tool. Its control waits until this is saved.
    fn set_build_budget(&mut self, root: &Path, limit: Option<f64>) {
        let params = match limit {
            Some(usd) => serde_json::json!({"project": root, "budget_usd": usd}),
            None => serde_json::json!({"project": root, "no_limit": true}),
        };
        let job = self.act(BUILD_BUDGET_TOOL, params, tr("Set a project's build spending limit"));
        self.limit_jobs.insert(BUILD_BUDGET_TOOL, job);
    }

    /// Set the open project's own command time limit (`None`: the one in Settings), through the
    /// project_command_limit tool. Its control waits until this is saved.
    fn set_command_limit(&mut self, root: &Path, minutes: Option<u32>) {
        let params = match minutes {
            Some(m) => serde_json::json!({"project": root, "minutes": m}),
            None => serde_json::json!({"project": root, "from_settings": true}),
        };
        let job = self.act(COMMAND_LIMIT_TOOL, params, tr("Set a project's command time limit"));
        self.limit_jobs.insert(COMMAND_LIMIT_TOOL, job);
    }
}

/// The spending limits offered on the project page; another amount is set with the CLI.
const SPENDING_CHOICES: [f64; 5] = [5.0, 10.0, 25.0, 50.0, 100.0];
/// The command time limits offered on the project page, in minutes.
const COMMAND_CHOICES: [u32; 7] = [10, 20, 30, 60, 120, 240, 480];

/// "45 min", "2 h", "1 h 30 min".
fn minutes_words(minutes: u64) -> String {
    let (h, m) = (minutes / 60, minutes % 60);
    match (h, m) {
        (0, m) => trf("{n} min", &[("n", &m.to_string())]),
        (h, 0) => trf("{n} h", &[("n", &h.to_string())]),
        (h, m) => format!("{} {}", trf("{n} h", &[("n", &h.to_string())]), trf("{n} min", &[("n", &m.to_string())])),
    }
}

/// A limit's name and its drop-down, the drop-down named by its label: beside it when both fit,
/// else under it. `choices` are the texts its list shows. While a change to it is being saved
/// (`saving`) it can't be opened, so the last choice is the one saved.
fn limit_choice(ui: &mut Ui, label: &str, id: &str, selected: String, choices: &[String], saving: bool, add: impl FnOnce(&mut Ui)) {
    let t = Tokens::get(ui.ctx());
    let name = RichText::new(tr(label)).color(t.text);
    // As wide as its longest choice, so picking another doesn't move it, and never past the card:
    // one that ran past it widened the project's side panel, and the feed was drawn over the
    // panel's left edge (#2943). egui doesn't move a drop-down under its name by itself.
    let spacing = ui.spacing();
    let chrome = 2.0 * spacing.button_padding.x + spacing.icon_width + spacing.icon_spacing;
    let widest = choices.iter().chain([&selected]).map(|c| widgets::label_galley(ui, c, widgets::CONTROL_TEXT, t.text).size().x).fold(0.0_f32, f32::max);
    let width = (widest + chrome).ceil();
    let name_width =
        egui::WidgetText::from(name.clone()).into_galley(ui, Some(egui::TextWrapMode::Extend), f32::INFINITY, egui::FontSelection::Default).size().x;
    let beside = name_width + spacing.item_spacing.x + width <= ui.available_width();
    let row = |ui: &mut Ui| {
        let name = ui.label(name);
        let r = ui.add_enabled_ui(!saving, |ui| widgets::combo(ui, widgets::dropdown(id), width, selected, add).response).inner;
        r.labelled_by(name.id).on_disabled_hover_text(tr("Saving the last change…"));
    };
    if beside {
        widgets::control_line(ui, row);
    } else {
        ui.vertical(row);
    }
}

/// What the command time limit doesn't reach on `builder`'s builds, if anything: its own shell
/// commands, unless we run or limit them. The ones it runs through our tools keep it (#2973).
pub(crate) fn command_limit_note(builder: &craft_anything_ai::BackendConfig) -> Option<String> {
    use craft_anything_ai::cli_agents::grants;
    if grants::shell_limit(builder).by_us() {
        return None;
    }
    // Each text stays a literal in its own `trf` call, so the translation check finds it.
    let name = [("builder", builder.name.as_str())];
    Some(if grants::has_tool_server(builder) {
        trf(
            "Craft Anything doesn't set the time limit of {builder}'s own commands, so this limit reaches only the ones it runs through Craft Anything. A command that runs long is named in the build's feed.",
            &name,
        )
    } else {
        trf(
            "Craft Anything doesn't run {builder}'s commands or set their time limit, so this limit doesn't reach them. A command that runs long is named in the build's feed.",
            &name,
        )
    })
}

/// A plain note under a limit.
fn limit_note(ui: &mut Ui, text: String) -> egui::Response {
    let t = Tokens::get(ui.ctx());
    ui.add(egui::Label::new(RichText::new(text).color(t.text_dim).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION)))).wrap())
}

/// The project's two build limits (#399, #2429), each with a way to change it through its tool:
/// what builds billed to an API key may spend and what they were billed so far, and how long one
/// of the builder's commands may run. Each says when the chosen builder isn't held by it.
fn limits_card(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    let m = &ws.manifest;
    let builder = app.resolve_builder(m.builder.as_deref()).and_then(|name| app.backends.iter().find(|b| b.name == name).cloned());
    widgets::caption(ui, "Build limits");
    ui.add_space(theme::space::SM);
    // The spending limit, and what API keys were billed so far.
    let limit = m.build_budget();
    let shown = limit.map_or_else(|| tr("No limit"), |usd| format!("${usd:.2}"));
    let amounts = SPENDING_CHOICES.map(|usd| format!("${usd:.2}"));
    let choices: Vec<String> = std::iter::once(tr("No limit")).chain(amounts.iter().cloned()).collect();
    let mut pick_budget = None;
    let saving = app.limit_jobs.contains_key(BUILD_BUDGET_TOOL);
    limit_choice(ui, "Spending limit", "project-build-budget", shown, &choices, saving, |ui| {
        if widgets::menu_item(ui, limit.is_none(), choices[0].clone()).clicked() && limit.is_some() {
            pick_budget = Some(None);
        }
        for (usd, words) in SPENDING_CHOICES.into_iter().zip(&amounts) {
            let on = limit.is_some_and(|l| (l - usd).abs() < 0.005);
            if widgets::menu_item(ui, on, words.clone()).clicked() && !on {
                pick_budget = Some(Some(usd));
            }
        }
    });
    // An unreadable usage record is never shown as nothing billed, and one counted again since it
    // was set aside is a lower bound.
    match app.usage.get(&ws.root) {
        Some(c) if c.unreadable => {
            limit_note(ui, tr("What API keys were billed isn't known: the usage record can't be read."));
        }
        Some(c) => {
            let r = limit_note(ui, trf("Billed to API keys so far: {amount}", &[("amount", &c.api_billed_words())]));
            if c.saved.restarted {
                r.on_hover_text(c.explain("Every build of this project."));
            }
        }
        None => {}
    }
    // Only what Craft Anything's own builder is billed on a key counts (the check's own rule).
    let not_counted = |b: &craft_anything_ai::BackendConfig| match craft_anything_ai::billing_of(b) {
        craft_anything_ai::Billing::ApiKey => None,
        // Over SSH, what the agent is billed to isn't checked, so the limit doesn't hold it (R5.3).
        craft_anything_ai::Billing::AgentSignIn if b.ssh_host.as_deref().is_some_and(|h| !h.trim().is_empty()) => Some(trf(
            "{builder} runs on another computer over SSH, where Craft Anything doesn't check whether it uses an API key, so this limit doesn't hold its builds.",
            &[("builder", &b.name)],
        )),
        craft_anything_ai::Billing::AgentSignIn => Some(trf(
            "If {builder} uses an API key, the spending it reports counts against this limit. It is checked between the builder's turns, so one turn may go over the limit; Claude Code also stops itself at what is left. Builds on a plan don't count.",
            &[("builder", &b.name)],
        )),
        craft_anything_ai::Billing::OwnServer => {
            Some(trf("{builder} runs on a server of your own, so its builds aren't billed and don't count against this limit.", &[("builder", &b.name)]))
        }
        craft_anything_ai::Billing::Subscription => {
            Some(trf("{builder} isn't billed to an API key, so its builds don't count against this limit.", &[("builder", &b.name)]))
        }
    };
    if let Some(words) = builder.as_ref().and_then(not_counted) {
        limit_note(ui, words);
    }
    ui.add_space(theme::space::SM);
    // The command time limit in effect: the project's own, or the one in Settings.
    let settings_minutes = app.settings.build.command_limit().as_secs() / 60;
    let own = m.command_limit_minutes;
    let in_effect = app.settings.build.command_limit_for(m).as_secs() / 60;
    let shown = match own {
        Some(_) => minutes_words(in_effect),
        None => trf("{time}, from Settings", &[("time", &minutes_words(in_effect))]),
    };
    let times = COMMAND_CHOICES.map(|minutes| minutes_words(u64::from(minutes)));
    let choices: Vec<String> =
        std::iter::once(trf("From Settings ({time})", &[("time", &minutes_words(settings_minutes))])).chain(times.iter().cloned()).collect();
    let mut pick_minutes = None;
    let saving = app.limit_jobs.contains_key(COMMAND_LIMIT_TOOL);
    limit_choice(ui, "Command time limit", "project-command-limit", shown, &choices, saving, |ui| {
        if widgets::menu_item(ui, own.is_none(), choices[0].clone()).clicked() && own.is_some() {
            pick_minutes = Some(None);
        }
        for (minutes, words) in COMMAND_CHOICES.into_iter().zip(&times) {
            let on = own == Some(minutes);
            if widgets::menu_item(ui, on, words.clone()).clicked() && !on {
                pick_minutes = Some(Some(minutes));
            }
        }
    });
    if let Some(note) = builder.as_ref().and_then(command_limit_note) {
        limit_note(ui, note);
    }
    if let Some(b) = builder
        .as_ref()
        .filter(|b| matches!(craft_anything_ai::cli_agents::grants::shell_limit(b), craft_anything_ai::cli_agents::grants::ShellLimit::SetByUs(_)))
    {
        limit_note(
            ui,
            trf("A build {builder} is already running keeps the limit it started with; a change here applies from the next build.", &[("builder", &b.name)]),
        );
    }
    if let Some(limit) = pick_budget {
        app.set_build_budget(&ws.root, limit);
    }
    if let Some(minutes) = pick_minutes {
        app.set_command_limit(&ws.root, minutes);
    }
}

/// A game project's generated-assets switch, and "7 · $2.10 of $5.00" once it's on or assets were made.
fn asset_line(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    let t = Tokens::get(ui.ctx());
    if craft_anything_engines::game::Builder::from_stack(&ws.manifest.stack).is_none() {
        return;
    }
    widgets::caption(ui, "Generated assets");
    ui.add_space(theme::space::SM);
    crate::engine_ui::assets_toggle(app, ui, ws.manifest.generate_assets);
    let (n, spent) = app.facts.assets;
    if !ws.manifest.generate_assets && n == 0 && spent <= 0.0 {
        return;
    }
    ui.add_space(theme::space::SM);
    let budget = ws.manifest.asset_budget_usd;
    let amount = trf("{n} · ${spent} of ${budget}", &[("n", &n.to_string()), ("spent", &format!("{spent:.2}")), ("budget", &format!("{budget:.2}"))]);
    ui.label(RichText::new(amount).font(theme::mono(theme::CODE)).color(if spent >= budget { t.warning } else { t.text_dim }));
    let step = craft_anything_engines::assets::usd(app.asset_budget_step());
    if widgets::link(ui, &trf("Raise the budget by {amount}", &[("amount", &step)])).clicked() {
        app.raise_asset_budget();
    }
}

/// Which step is current, from the feed and the project's status, and whether it's being worked
/// on now (a paused or interrupted build shows where it stopped, not nothing).
fn current_step(app: &CraftApp, ws: &Workspace) -> Option<(Step, bool)> {
    if ws.manifest.status == Status::Ready {
        return Some((Step::Done, false));
    }
    let last = app.state.feed.iter().rev().find_map(|i| if let FeedItem::Step { step, .. } = i { Some(*step) } else { None })?;
    Some((last, app.running()))
}

// ---- screen -----------------------------------------------------------------------------------

/// The side panel's width, and the room the screen needs to keep it beside the feed.
const SIDE_W: f32 = 300.0;
const SIDE_BESIDE: f32 = 860.0;
/// The least the feed keeps when a tall composer needs the room: a few lines, still scrollable.
const MIN_FEED_HEIGHT: f32 = 80.0;

pub fn show(app: &mut CraftApp, ui: &mut Ui) {
    let Some(ws) = app.workspace.clone() else {
        app.state.screen = Screen::Home;
        return;
    };
    // What its builds took and used, saved in the project: loaded when it is first shown and
    // refreshed when it is reopened by `open_workspace_mode`. A run this app owns keeps the live
    // clock and tally; a stale saved read must not replace them.
    app.usage.entry(ws.root.clone()).or_insert_with(|| crate::usage::ProjectClock::load(&ws.root));
    let t = Tokens::get(ui.ctx());
    // The project's details sit on the right, where there's room for them beside a readable
    // feed; in a narrow window they fold into the top of the feed instead.
    let beside = ui.available_width() >= SIDE_BESIDE;
    if beside {
        egui::Panel::right("project-side")
            .exact_size(SIDE_W)
            .resizable(false)
            .frame(egui::Frame::new().fill(t.canvas).inner_margin(theme::pad::ROOMY))
            .show(ui, |ui| egui::ScrollArea::vertical().show(ui, |ui| side(app, ui, &ws)));
    }
    let waiting = app.open_run().filter(|r| r.is_running()).map(RebuildRun::waiting).unwrap_or_default();
    egui::CentralPanel::default().frame(egui::Frame::new().fill(t.canvas).inner_margin(chat::PANE_MARGIN)).show(ui, |ui| {
        let width = ui.available_width();
        let max_w = width.min(720.0);
        let pad = ((width - max_w) / 2.0).max(0.0);
        // The feed gets what the prompt box leaves; the box grows with its text, so its height
        // is measured each frame and used on the next. It keeps a few lines even when a tall
        // composer needs the room, and the composer scrolls instead.
        let comp_id = ui.scope_id().with("project-composer-h");
        let text_id = comp_id.with("text-height");
        let comp_h = ui.data(|d| d.get_temp::<f32>(comp_id)).unwrap_or(110.0);
        let text_h = ui.data(|d| d.get_temp::<f32>(text_id)).unwrap_or_default();
        let available = ui.available_height().max(0.0);
        let min_feed = MIN_FEED_HEIGHT.min(available * 0.5);
        let room_for_feed_and_composer = available - chat::COMPOSER_GAP - ui.spacing().item_spacing.y;
        // Pinned plans, picture tiles and controls share the same height as the draft. Use
        // their measured height so a draft cannot grow into space they already occupy.
        let text_limit = room_for_feed_and_composer - min_feed - (comp_h - text_h);
        // A pinned plan's steps get what's left after everything else, so in a small window they
        // scroll instead of pushing the prompt box's controls out of sight.
        let plan_shown = ui.data(|d| d.get_temp::<f32>(egui::Id::unique(PLAN_SHOWN))).unwrap_or(PLAN_HEIGHT);
        let limits = Room { pane: available, text: text_limit, plan: (room_for_feed_and_composer - min_feed - (comp_h - plan_shown)).max(0.0) };
        let feed_h = (room_for_feed_and_composer - comp_h).max(min_feed);
        let rest = Vec2::new(width, feed_h);
        let feed_area = ui.allocate_ui_with_layout(rest, egui::Layout::top_down(egui::Align::Min), |ui| {
            ui.set_min_height(rest.y);
            egui::ScrollArea::vertical().min_scrolled_height(0.0).max_height(rest.y).auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.add_space(pad);
                    ui.vertical(|ui| {
                        ui.set_width(max_w);
                        if !beside {
                            egui::CollapsingHeader::new(RichText::new(tr("Project details")).font(theme::semibold(theme::BODY)))
                                .id_salt("project-details")
                                .icon(widgets::disclosure_icon)
                                .show(ui, |ui| side(app, ui, &ws));
                            ui.add_space(chat::MESSAGE_GAP);
                        }
                        feed(app, ui, &ws, &waiting);
                    });
                });
            })
        });
        ui.add_space(chat::COMPOSER_GAP);
        let room = ui.available_height().max(0.0);
        let r = egui::ScrollArea::vertical().id_salt("project-composer").min_scrolled_height(0.0).max_height(room).auto_shrink([false, true]).show(ui, |ui| {
            ui.horizontal(|ui| {
                ui.add_space(pad);
                ui.vertical(|ui| composer(app, ui, max_w, &t, waiting.last(), &limits)).inner
            })
            .inner
        });
        if (text_h - r.inner).abs() > 0.5 {
            ui.ctx().request_discard("the project draft changed height");
        }
        chat::remember_composer_height(ui, comp_id, comp_h, r.content_size.y);
        // The layout regressions check the composer's own viewport, not only the window.
        ui.data_mut(|d| {
            d.insert_temp(text_id, r.inner);
            d.insert_temp(egui::Id::unique("project-feed-height"), feed_area.inner.inner_rect.height());
            d.insert_temp(egui::Id::unique("project-composer-clip"), r.inner_rect);
            d.insert_temp(egui::Id::unique("project-composer-content"), r.content_size.y);
        });
    });
}

fn side(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    let t = Tokens::get(ui.ctx());
    ui.add_space(theme::space::MD);
    let m = &ws.manifest;
    // What it is: its mark, its name and how it stands, then where it came from.
    ui.horizontal(|ui| {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(theme::ControlSize::Large.height()), egui::Sense::hover());
        ui.painter().rect_filled(rect, t.radius, t.accent_soft);
        icons::paint(ui, rect, make::project_icon(m), theme::icon::LG, t.accent_ink);
        ui.vertical(|ui| {
            ui.spacing_mut().item_spacing.y = theme::space::XS;
            ui.add(egui::Label::new(theme::heading(&m.name, theme::CARD)).truncate());
            let (label, fg, bg) = make::status_shown(app, ws, &t);
            widgets::pill(ui, label, fg, bg);
        });
    });
    if !matches!(m.target, TargetRef::None) {
        ui.add_space(theme::space::MD);
        widgets::caption(ui, "From");
        ui.add(egui::Label::new(RichText::new(m.target.label()).color(t.text_dim)).truncate());
    }
    if !m.stack.is_empty() && !app.beginner() {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, "Built with");
        ui.label(RichText::new(&m.stack).color(t.text_dim));
    }
    // The one thing to do with it, as wide as the panel.
    if outcome(app).is_some() {
        ui.add_space(theme::space::LG);
        outcome_button(app, ui, ws, theme::ControlSize::Medium, true);
    }
    ui.add_space(theme::space::LG);
    if steps(app, ui, ws) {
        app.reset_usage(&ws.root);
    }
    ui.add_space(theme::space::LG);
    open_questions(app, ui);
    if craft_anything_engines::game::Builder::from_stack(&m.stack).is_some() {
        widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
            ui.set_width(ui.available_width());
            asset_line(app, ui, ws);
        });
        ui.add_space(theme::space::LG);
    }
    // Everything else there is to do with it: one list, one row each.
    widgets::card(&t).inner_margin(theme::pad::TIGHT).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.spacing_mut().item_spacing.y = theme::space::XXS;
        // Pictures of the original: the look the builder matches (websites are photographed for it).
        if !matches!(m.target, TargetRef::Website { .. }) {
            let n = app.facts.references;
            let note = if n == 0 { tr("None yet. Screenshots help it look right.") } else { trf("{n} picture(s) to match.", &[("n", &n.to_string())]) };
            if widgets::action_row(ui, "paperclip", "Add pictures of the original", false)
                .on_hover_text(tr("Screenshots of how it should look. The builder opens each one and matches it."))
                .clicked()
            {
                app.pick(crate::Pick::Pictures);
            }
            // Under its row, in line with the row's words.
            ui.horizontal(|ui| {
                ui.add_space(theme::space::SM + theme::ControlSize::Medium.icon());
                ui.add(egui::Label::new(RichText::new(note).color(t.text_faint).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION)))).wrap());
            });
            ui.add_space(theme::space::XS);
        }
        if widgets::action_row(ui, "folder-open", "Open folder", false).clicked() {
            open_folder(app, ws);
        }
        // Not mid-build, so a website's copy isn't taken half-made; only a build there is to pin
        // (a preview still being served isn't one).
        if !app.running()
            && (app.facts.site || app.facts.program)
            && widgets::action_row(ui, "pin", "Pin this build", false).on_hover_text(tr("Keep this version in the sidebar to open any time.")).clicked()
        {
            app.ask_pin(&ws.root);
        }
        crate::manage::rows(app, ui, ws);
        if !app.beginner()
            && widgets::action_row(ui, "microscope", "Open in the workbench", false).on_hover_text(tr("The full toolset, evidence and logs.")).clicked()
        {
            app.state.screen = Screen::Workbench;
            // The workbench shows the target that's open, so open the project's own one first, unless
            // it already is (#1107). A website keeps what's open: it isn't looked inside like this,
            // and nor is anything in Clean room.
            match &ws.manifest.target {
                TargetRef::Local { path } if app.settings.deep_mode && app.view.active_target().is_none_or(|t| t.path != *path) => {
                    app.open_path_with(path.clone(), false);
                }
                _ => app.ensure_rail_loaded(),
            }
        }
        crate::manage::delete_row(app, ui, ws);
    });
    ui.add_space(theme::space::LG);
    // What its builds may spend and how long a command may run: set once, so below the actions.
    widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
        ui.set_width(ui.available_width());
        limits_card(app, ui, ws);
    });
    ui.add_space(theme::space::LG);
}

/// How to see what was made: open the built site, or start the built program.
enum Outcome {
    Site,
    /// A program to start (a Godot project opens in Godot).
    Program,
}

fn outcome(app: &CraftApp) -> Option<Outcome> {
    if app.preview_url().is_some() || app.facts.site {
        return Some(Outcome::Site);
    }
    // Not mid-build: a running program locks its file, so the next build couldn't replace it.
    (!app.running() && app.facts.program).then_some(Outcome::Program)
}

/// The words for what was made, from its kind, so a game never gets website examples.
fn outcome_words(kinds: &KindRegistry, ws: &Workspace) -> KindWords {
    let m = &ws.manifest;
    kinds.detect(&m.request, &m.target, &m.stack).map_or_else(|| AppKind.words(), |k| k.words())
}

/// The button that shows the result ("Play the game"); a program starts only on this click.
fn outcome_button(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace, size: theme::ControlSize, wide: bool) {
    let Some(o) = outcome(app) else { return };
    let w = outcome_words(&app.kinds, ws);
    let button = widgets::Button::new(widgets::ButtonKind::Primary, w.button).icon(Some(w.icon)).size(size);
    if ui.add(if wide { button.wide() } else { button }).clicked() {
        match o {
            Outcome::Site => app.open_preview(&ui.ctx().clone()),
            Outcome::Program => app.play(ws),
        }
    }
}

/// Show a folder in the system file manager (a `file://` URL would open the browser instead).
fn open_folder(app: &mut CraftApp, ws: &Workspace) {
    app.act("project_open_folder", serde_json::json!({"project": ws.root}), tr("Open the folder"));
}

/// What the builder couldn't find out about the original, so the person can answer it in a
/// follow-up; nothing when it has no open questions.
fn open_questions(app: &CraftApp, ui: &mut Ui) {
    if app.facts.open_questions.is_empty() {
        return;
    }
    let t = Tokens::get(ui.ctx());
    widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::caption(ui, "Open questions");
        ui.add_space(theme::space::SM);
        const SHOWN: usize = 5;
        for q in app.facts.open_questions.iter().take(SHOWN) {
            ui.horizontal_wrapped(|ui| {
                icons::show(ui, "info", theme::icon::SM, t.text_dim);
                ui.add(egui::Label::new(RichText::new(q).size(theme::SMALL).line_height(Some(theme::leading(theme::SMALL))).color(t.text)).wrap());
            });
        }
        if app.facts.open_questions.len() > SHOWN {
            let more = trf("and {n} more", &[("n", &(app.facts.open_questions.len() - SHOWN).to_string())]);
            ui.label(RichText::new(more).size(theme::SMALL).color(t.text_dim));
        }
        ui.add_space(theme::space::XS);
        ui.label(RichText::new(tr("Answer any of them in a message below.")).size(theme::SMALL).color(t.text_dim));
    });
    ui.add_space(theme::space::LG);
}

/// The project's progress and usage; true when the person asked to set an unreadable usage
/// record aside.
fn steps(app: &CraftApp, ui: &mut Ui, ws: &Workspace) -> bool {
    let t = Tokens::get(ui.ctx());
    let mut reset_usage = false;
    let current = current_step(app, ws);
    let live = current.is_some_and(|(_, live)| live);
    let idx = current.and_then(|(c, _)| Step::ALL.iter().position(|s| *s == c));
    widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::caption(ui, "Progress");
        ui.add_space(theme::space::SM);
        let row_h = 38.0;
        for (i, s) in Step::ALL.iter().enumerate() {
            // `here`: where a paused or interrupted build stopped.
            let (done, now, here) = match idx {
                Some(c) if *s == Step::Done && c == i => (true, false, false),
                Some(c) => (i < c, i == c && live, i == c && !live),
                None => (false, false, false),
            };
            let (row, resp) = ui.allocate_exact_size(Vec2::new(ui.available_width(), row_h), egui::Sense::hover());
            let marker = egui::Rect::from_min_size(egui::pos2(row.left(), row.center().y - 12.0), Vec2::splat(24.0));
            // The line to the next step: ink once this step is done, a hairline before that.
            if i + 1 < Step::ALL.len() {
                let x = marker.center().x;
                let col = if done { t.text_dim } else { t.separator };
                ui.painter().vline(x, marker.bottom()..=row.bottom() + 12.0, egui::Stroke::new(1.0, col));
            }
            let number = format!("{:02}", i + 1);
            let round = marker.width() / 2.0;
            if done {
                ui.painter().rect_filled(marker, round, t.text);
                icons::paint(ui, marker.shrink(5.0), "check", theme::icon::SM, t.canvas);
            } else if now {
                ui.painter().rect_filled(marker, round, t.accent);
                let g = widgets::label_galley(ui, &number, theme::CAPTION, t.on_accent);
                ui.painter().galley_with_override_text_color(marker.center() - g.size() / 2.0, g, t.on_accent);
                let pulse = (ui.input(|i| i.time) as f32 * 2.5).sin().abs();
                ui.painter().rect_stroke(
                    marker.expand(2.0 + pulse * 3.0),
                    round + 2.0 + pulse * 3.0,
                    egui::Stroke::new(1.0, t.accent.gamma_multiply(0.6 - pulse * 0.4)),
                    egui::StrokeKind::Outside,
                );
                widgets::animate(ui, widgets::FRAME);
            } else if here {
                ui.painter().rect(marker, round, t.card, egui::Stroke::new(1.5, t.accent), egui::StrokeKind::Inside);
                let g = widgets::label_galley(ui, &number, theme::CAPTION, t.accent_ink);
                ui.painter().galley_with_override_text_color(marker.center() - g.size() / 2.0, g, t.accent_ink);
            } else {
                ui.painter().rect(marker, round, t.card, egui::Stroke::new(1.0, t.field_border), egui::StrokeKind::Inside);
                let g = widgets::label_galley(ui, &number, theme::CAPTION, t.text_faint);
                ui.painter().galley_with_override_text_color(marker.center() - g.size() / 2.0, g, t.text_faint);
            }
            let x = marker.right() + 12.0;
            let (font, col) = if now || here {
                (theme::semibold(theme::SMALL), t.text)
            } else if done {
                (theme::medium(theme::SMALL), t.text)
            } else {
                (theme::medium(theme::SMALL), t.text_faint)
            };
            ui.painter().text(egui::pos2(x, row.center().y), egui::Align2::LEFT_CENTER, tr(s.label()), font, col);
            // State in words too, so it doesn't rely on colour.
            let state = if now {
                tr("Now")
            } else if here {
                tr("Stopped here")
            } else if done {
                tr("Done")
            } else {
                String::new()
            };
            // Painted, so named for screen readers: "Build: Now".
            let name = if state.is_empty() { tr(s.label()) } else { format!("{}: {state}", tr(s.label())) };
            resp.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Label, true, &name));
            if !state.is_empty() {
                let ink = if now || here { t.accent_ink } else { t.text_faint };
                let g = widgets::label_galley(ui, &state, theme::CAPTION, ink);
                let pos = egui::pos2(row.right() - g.size().x, row.center().y - g.size().y / 2.0);
                ui.painter().galley_with_override_text_color(pos, g, ink);
            }
        }
        // How long it has worked and what the AI has used, live while it builds.
        if let Some(u) = app.usage.get(&ws.root).filter(|u| u.shown()) {
            ui.add_space(theme::space::LG);
            let tip = || u.explain("Every build of this project.");
            let time = widgets::stat_row(ui, "Time spent", &u.time_words());
            if u.unreadable {
                time.on_hover_text(tip());
            }
            if let Some(cost) = u.cost() {
                widgets::stat_row(ui, cost.label, &cost.value).on_hover_text(tip());
                // Said outright, not only on hover: on a subscription this isn't what they pay.
                if let Some(note) = cost.note {
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(note))
                                .color(Tokens::get(ui.ctx()).text_faint)
                                .size(theme::CAPTION)
                                .line_height(Some(theme::leading(theme::CAPTION))),
                        )
                        .wrap(),
                    );
                }
            }
            if let Some(usage) = u.tokens() {
                widgets::stat_row(ui, "Tokens", &usage).on_hover_text(tip());
            }
            // Said where it can be fixed: until then no run adds to the record.
            if u.unreadable {
                ui.add(
                    egui::Label::new(
                        RichText::new(tr("Builds aren't counted while this record can't be read."))
                            .color(t.text_faint)
                            .size(theme::CAPTION)
                            .line_height(Some(theme::leading(theme::CAPTION))),
                    )
                    .wrap(),
                );
                reset_usage = widgets::link(ui, &tr("Set it aside and count again")).on_hover_text(tr(
                    "Moves usage.json aside as usage.unreadable.json in the project folder and starts a new record. Builds from now on are counted; earlier ones aren't included.",
                )).clicked();
            }
            if u.working() {
                ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
            }
        }
        if let Some(sim) = ws.manifest.checks.last().and_then(|c| c.similarity) {
            ui.add_space(theme::space::LG);
            widgets::stat_row(ui, "Likeness", &format!("{sim:.0}%"));
            let (bar, _) = ui.allocate_exact_size(Vec2::new(ui.available_width(), 4.0), egui::Sense::hover());
            ui.painter().rect_filled(bar, 2.0, t.separator);
            let filled = egui::Rect::from_min_size(bar.min, Vec2::new(bar.width() * (sim / 100.0).clamp(0.0, 1.0) as f32, bar.height()));
            ui.painter().rect_filled(filled, 2.0, t.accent);
        }
    });
    reset_usage
}

fn feed(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace, waiting: &[Note]) {
    let t = Tokens::get(ui.ctx());
    let ctx = ui.ctx().clone();
    if app.conversation_jobs.reading.as_ref().is_some_and(|read| read.root == ws.root) {
        widgets::working_since(ui, "Reading the conversation", None, None, None);
    }
    let mut answers: Vec<(String, Answer, String)> = Vec::new();
    let mut retry = false;
    // Lent out while it's drawn (the cards need the app), not copied every frame; a part that
    // fails to draw still gives it back.
    let items = std::mem::take(&mut app.state.feed);
    let drawn = crate::guard("feed", || draw_items(app, ui, ws, &items, &ctx, &mut answers, &mut retry));
    app.state.feed = items;
    if drawn.is_none() {
        ui.colored_label(t.danger, tr("Part of this screen hit a bug and was skipped. Your work is safe."));
    }
    if can_continue(app, ws) {
        continue_card(app, ui, ws);
    }
    // The finish line: a big, plain prompt to try what was made.
    if !app.running() && matches!(ws.manifest.status, Status::Ready) && outcome(app).is_some() {
        let w = outcome_words(&app.kinds, ws);
        widgets::card(&t).inner_margin(theme::pad::CARD).show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(44.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, t.radius, t.accent_soft);
                icons::paint(ui, rect, w.icon, theme::icon::XL, t.accent_ink);
                ui.vertical(|ui| {
                    ui.label(theme::heading(tr(w.ready), theme::CARD));
                    ui.label(RichText::new(tr("Try it out, then ask below for any changes.")).color(t.text_dim));
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| outcome_button(app, ui, ws, theme::ControlSize::Large, false));
            });
        });
        ui.add_space(theme::space::MD);
    }
    // Waiting notes scroll with the conversation. The live activity comes after them so it
    // stays visible when the feed follows the latest work.
    waiting_notes(app, ui, waiting, &t);
    let items = &app.state.feed;
    // With a plan pinned below, it shows the work and the clock; one progress display, not two.
    let pinned = plan(items).is_some();
    let status_row =
        app.running() && !pinned && !matches!(items.last(), Some(FeedItem::Agent { streaming: true, .. }) | Some(FeedItem::Ask { answer: None, .. }));
    if status_row {
        // What it's on (the latest step) and how much it has done since, so progress is visible
        // even in Simple mode where the tool-by-tool work is hidden.
        let step = items.iter().rposition(|i| matches!(i, FeedItem::Step { .. }));
        // The builder's own words for the step it's on, else the workflow's stage.
        let doing = plan(items).and_then(|p| p.iter().find(|s| s.status == PlanStatus::Doing)).map(|s| s.doing.as_str());
        let title = doing.or_else(|| {
            step.and_then(|s| match &items[s] {
                FeedItem::Step { text, .. } => Some(text.as_str()),
                _ => None,
            })
        });
        let done: usize = items[step.map_or(0, |s| s + 1)..]
            .iter()
            .map(|i| match i {
                FeedItem::Work { tools, .. } => tools.iter().filter(|(_, d)| d.is_some()).count(),
                _ => 0,
            })
            .sum();
        // The action under way: the command or file it's on, not only how many went before.
        let now = app.open_run().map(RebuildRun::activity_now);
        let detail =
            [now.as_ref().and_then(|n| now_words(app, n)), (done > 0).then(|| crate::i18n::trf("{n} actions done so far", &[("n", &done.to_string())]))]
                .into_iter()
                .flatten()
                .collect::<Vec<_>>()
                .join("  ·  ");
        let (began, quiet) = app.open_run().map_or((None, None), |r| (Some(r.started()), Some(r.quiet_for())));
        widgets::working_since(ui, title.unwrap_or("Working on it"), (!detail.is_empty()).then_some(detail.as_str()), began, quiet);
    }
    run_details(app, ui, status_row);
    for (id, a, shown) in answers {
        app.answer_request(&id, a, shown);
    }
    if retry {
        app.follow_up(None);
    }
}

/// How much of a command or a path fits on the status line; the details have the rest.
const NOW_LENGTH: usize = 90;

/// "Now: Running cargo test (42s)", or what finished last between actions.
fn now_words(app: &CraftApp, now: &ActivityNow) -> Option<String> {
    let short = |w: String| match w.char_indices().nth(NOW_LENGTH) {
        Some((end, _)) => format!("{}…", w.get(..end).unwrap_or_default()),
        None => w,
    };
    let words = |a: &Action| {
        let registry = app.engine.registry();
        short(a.words_with(|tool| registry.canonical(tool).and_then(|id| registry.get(id)).map(|s| s.title.to_string())))
    };
    // A card waiting for the person holds the action back: it hasn't started. A request can
    // come before its action is recorded; the card's own title says what it waits on then.
    let open = app.state.feed.iter().find_map(|i| match i {
        FeedItem::Ask { request, answer: None, .. } => Some(request),
        _ => None,
    });
    if let Some(request) = open {
        let what = now.current.as_ref().map_or_else(|| short(request.title.clone()), |(a, _)| words(a));
        return Some(trf("Waiting for your answer: {what}", &[("what", &what)]));
    }
    match (&now.current, &now.last) {
        (Some((a, took)), _) => {
            let line = trf("Now: {what} ({time})", &[("what", &words(a)), ("time", &crate::usage::duration_words(*took))]);
            Some(if now.others > 0 { trf("{line}, and {n} more", &[("line", &line), ("n", &now.others.to_string())]) } else { line })
        }
        (None, Some(a)) => Some(trf("Last: {what}", &[("what", &words(a))])),
        (None, None) => None,
    }
}

/// The run's activity, folded away until it's wanted: its latest lines as they arrive, and the
/// whole log to open. Inside the feed's scroll area, so it can never push the prompt box away.
/// `status_row`: the row above already says what it's on.
fn run_details(app: &mut CraftApp, ui: &mut Ui, status_row: bool) {
    let t = Tokens::get(ui.ctx());
    let running = app.running();
    let Some(ws) = app.workspace.as_ref() else { return };
    let (root, name) = (ws.root.clone(), ws.manifest.name.clone());
    let Some(run) = app.open_run() else { return };
    let count = run.activity_len();
    if count == 0 {
        return;
    }
    let title = if !running {
        tr("What happened in this build")
    } else if status_row {
        tr("More detail")
    } else {
        now_words(app, &run.activity_now()).unwrap_or_else(|| tr("More detail"))
    };
    let log = run.activity_log();
    let mut open_log = false;
    let mut pop_out = false;
    egui::CollapsingHeader::new(RichText::new(title).color(t.text_dim).size(theme::CAPTION)).id_salt("run_details").icon(widgets::disclosure_icon).show(
        ui,
        |ui| {
            // Each project's box keeps its own height and wrapping.
            pop_out = crate::activity_box::inline(ui, run, egui::Id::unique(("run_details", &root)));
            ui.horizontal(|ui| {
                ui.label(RichText::new(tr("A command's output shows here when it finishes.")).color(t.text_faint).size(theme::CAPTION));
                open_log = widgets::open_log_button(ui, &log);
            });
        },
    );
    if running {
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
    if open_log {
        app.open_log(&log);
    }
    if pop_out {
        crate::activity_box::pop_out(app, root, name);
    }
}

/// How tall each item of a conversation was last drawn, while what decides that (the project, the
/// column's width, the scale, the font, the mode and the language) stays the same.
#[derive(Default)]
pub(crate) struct FeedHeights {
    key: Option<(PathBuf, [u32; 3], bool, String)>,
    /// With the item's [`size_mark`] then: entries move when a folded checklist is replaced.
    heights: Vec<Option<(SizeMark, f32)>>,
}

type SizeMark = (std::mem::Discriminant<FeedItem>, usize, usize);

/// What tells an item from another that may take its place or a later state of itself, for the
/// kinds that can be skipped out of view. The rarer kinds ask or load something.
// shortcut: lengths, not the words; another item of the same kind and length keeps the old height until it's in view.
fn size_mark(item: &FeedItem) -> Option<SizeMark> {
    let (a, b) = match item {
        FeedItem::User(u) => (u.text().len(), 0),
        FeedItem::Step { text, .. } | FeedItem::Agent { text, streaming: false } => (text.len(), 0),
        FeedItem::Work { tools, notes } => (tools.len() + notes.len(), tools.iter().filter(|(_, d)| *d == Some(false)).count()),
        FeedItem::Paused => (0, 0),
        _ => return None,
    };
    Some((std::mem::discriminant(item), a, b))
}

/// Whether items out of view are needed this frame: a screen reader reads them, the keyboard may
/// move into them or be in them, and a selection that loses an end is dropped.
fn needs_whole_feed(ui: &Ui) -> bool {
    let ctx = ui.ctx();
    let moves = ui.input(|i| {
        i.events.iter().any(|e| {
            matches!(
                e,
                egui::Event::Key {
                    key: egui::Key::Tab | egui::Key::ArrowUp | egui::Key::ArrowDown | egui::Key::ArrowLeft | egui::Key::ArrowRight,
                    pressed: true,
                    ..
                }
            )
        })
    });
    moves
        || (ctx.memory(|m| m.focused().is_some()) && !ctx.text_edit_focused())
        || ctx.plugin_opt::<egui::text_selection::LabelSelectionState>().is_some_and(|p| p.lock().has_selection())
        || ctx.accesskit_node_builder(ui.unique_id(), |_| ()).is_some()
}

/// The Try again line: the live tally when this app saw the run, else the one saved with the
/// project's usage so it survives a restart.
fn last_run_words(app: &CraftApp, root: &Path) -> Option<String> {
    if app.start_refused.contains(root) {
        return None;
    }
    app.last_run
        .get(root)
        .and_then(crate::usage::RunTally::words)
        .or_else(|| app.usage.get(root).and_then(|clock| clock.saved.last_run.as_ref()).map(crate::usage::RunTally::from_saved).and_then(|tally| tally.words()))
}

/// Each item of the feed, in order. Answers and "Try again" are collected, to act on afterwards.
fn draw_items(
    app: &mut CraftApp,
    ui: &mut Ui,
    ws: &Workspace,
    items: &[FeedItem],
    ctx: &egui::Context,
    answers: &mut Vec<(String, Answer, String)>,
    retry: &mut bool,
) {
    let t = Tokens::get(ui.ctx());
    let advanced = !app.beginner();
    // Questions about the build, among the items they were asked after.
    let mut next_asked = 0;
    let mut questions_up_to = |app: &mut CraftApp, ui: &mut Ui, end: usize| {
        while let Some(a) = app.asked.get_mut(&ws.root).and_then(|l| l.get_mut(next_asked)).filter(|a| a.after <= end) {
            ui.push_id(("asked", next_asked), |ui| crate::just_ask::card(ui, a, !advanced));
            next_asked += 1;
        }
    };
    let width = ui.available_width();
    let sizes = [width, ui.ctx().pixels_per_point(), ui.text_style_height(&egui::TextStyle::Body)].map(f32::to_bits);
    let key = (ws.root.clone(), sizes, advanced, crate::i18n::language());
    let mut heights = std::mem::take(&mut app.feed_heights);
    if heights.key.as_ref() != Some(&key) {
        heights = FeedHeights { key: Some(key), heights: Vec::new() };
    }
    heights.heights.resize(items.len(), None);
    let whole = needs_whole_feed(ui);
    for (i, item) in items.iter().enumerate() {
        questions_up_to(app, ui, i);
        // The last item may still be growing.
        let mark = size_mark(item).filter(|_| i + 1 < items.len());
        if let Some((_, h)) = heights.heights[i].filter(|(m, _)| !whole && mark == Some(*m)) {
            let size = Vec2::new(width, h);
            if !ui.is_rect_visible(egui::Rect::from_min_size(ui.cursor().min, size)) {
                // One id, as drawing it takes, so the items after it keep theirs.
                ui.allocate_space(size);
                ui.add_space(chat::MESSAGE_GAP);
                continue;
            }
        }
        let drawn = ui.push_id(i, |ui| match item {
            FeedItem::User(text) => chat::user_bubble(ui, text.text(), false),
            FeedItem::Step { text, .. } => chat::activity_row(ui, RichText::new(text).color(t.text_dim).size(theme::SMALL)),
            FeedItem::Paused => chat::activity_row(ui, RichText::new(tr("Paused.")).color(t.text_dim).size(theme::SMALL)),
            FeedItem::Agent { text, streaming } => {
                chat::answer_bubble(ui, false, text.trim(), |ui| {
                    chat::rich_text(ui, text.trim(), !advanced);
                    if *streaming {
                        widgets::thinking(ui);
                    }
                });
            }
            // Tool-by-tool work is for Advanced mode; Simple mode shows the plain-words story.
            FeedItem::Work { tools, notes } if advanced => work(ui, tools, notes, advanced, &t),
            FeedItem::Work { .. } => {}
            // Pinned above the prompt box instead (see `checklist`).
            FeedItem::Plan(_) | FeedItem::PlanDismissed => {}
            FeedItem::Ask { request, answer, .. } => {
                if let Some(a) = ask_card(app, ui, request, answer.as_deref()) {
                    answers.push(a);
                }
            }
            FeedItem::Check(c) => check_card(app, ui, ctx, ws, c),
            FeedItem::Error { message, remediation, log } => {
                egui::Frame::new()
                    .fill(t.card)
                    .stroke(egui::Stroke::new(1.0, t.danger.gamma_multiply(0.6)))
                    .corner_radius(t.r_lg())
                    .inner_margin(theme::pad::CARD)
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            icons::show(ui, "triangle-alert", theme::icon::MD, t.danger);
                            ui.add(egui::Label::new(RichText::new(message).color(t.text)).wrap());
                        });
                        if let Some(r) = remediation {
                            ui.add(egui::Label::new(RichText::new(r).color(t.text_dim)).wrap());
                        }
                        if let Some(l) = log
                            && widgets::open_log_button(ui, l)
                        {
                            app.open_log(l);
                        }
                        let last = i + 1 == items.len();
                        // A pause or a stop part-way gets the Continue card below instead.
                        if last && !app.running() && !can_continue(app, ws) {
                            ui.add_space(theme::space::SM);
                            ui.horizontal(|ui| {
                                if widgets::primary_icon(ui, Some("refresh-cw"), "Try again", true).clicked() {
                                    *retry = true;
                                }
                                done_button(app, ui, ws);
                                // A fix that names a command to run (sign in, install…) offers to copy it.
                                if let Some(cmd) = remediation.as_deref().and_then(command_in)
                                    && widgets::secondary(ui, Some("copy"), "Copy the command").on_hover_text(cmd).clicked()
                                {
                                    ui.ctx().copy_text(cmd.to_string());
                                }
                            });
                            if let Some(words) = last_run_words(app, &ws.root) {
                                ui.add(egui::Label::new(RichText::new(words).color(t.text_dim).size(theme::SMALL)).wrap());
                            }
                        }
                    });
            }
        });
        heights.heights[i] = size_mark(item).map(|m| (m, drawn.response.rect.height()));
        ui.add_space(chat::MESSAGE_GAP);
    }
    app.feed_heights = heights;
    questions_up_to(app, ui, usize::MAX);
}

fn work(ui: &mut Ui, tools: &[(String, Option<bool>)], notes: &[String], advanced: bool, t: &Tokens) {
    let running = tools.iter().any(|(_, d)| d.is_none());
    let failed = tools.iter().filter(|(_, d)| *d == Some(false)).count();
    let title = if tools.is_empty() {
        one_line(notes.last().map(String::as_str).unwrap_or_default())
    } else {
        let n = tools.len().to_string();
        if running { trf("Working… ({n} steps so far)", &[("n", &n)]) } else { trf("Worked through {n} steps", &[("n", &n)]) }
    };
    // The notes in the body wrap inside the window (#666). A collapsing header's title never wraps
    // (egui lays it out on one line), so with no tool the title is the note's first line only.
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Wrap);
    egui::CollapsingHeader::new(RichText::new(title).color(t.text_dim).size(theme::CAPTION)).default_open(advanced).icon(widgets::disclosure_icon).show(
        ui,
        |ui| {
            for (tool, done) in tools {
                ui.horizontal(|ui| {
                    let (icon, col) = match done {
                        None => ("loader", t.text_faint),
                        Some(true) => ("check", t.success),
                        Some(false) => ("triangle-alert", t.warning),
                    };
                    icons::show(ui, icon, theme::icon::XS, col);
                    ui.label(RichText::new(tool.replace('_', " ")).font(theme::mono(theme::CODE)).color(t.text_dim));
                });
            }
            for n in notes {
                ui.label(RichText::new(n).italics().color(t.text_faint).size(theme::CAPTION));
            }
            if failed > 0 {
                ui.label(
                    RichText::new(trf("{n} step(s) didn't work and were retried or skipped.", &[("n", &failed.to_string())]))
                        .color(t.text_faint)
                        .size(theme::CAPTION),
                );
            }
        },
    );
}

/// A note's first line, cut to a length a header title can show on one line (#666).
fn one_line(text: &str) -> String {
    const MAX: usize = 90;
    let first = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or_default();
    if first.chars().count() <= MAX {
        first.to_string()
    } else {
        let cut: String = first.chars().take(MAX).collect();
        format!("{}…", cut.trim_end())
    }
}

/// A question or approval card. Returns the person's answer when they give one.
/// The project's last run stopped part-way without pausing (the app or the computer closed while
/// it worked): its saved status still says it's working, but nothing is.
pub fn interrupted(app: &CraftApp, ws: &Workspace) -> bool {
    !app.runs.is_busy(&ws.root) && matches!(ws.manifest.status, Status::Inspecting | Status::Building | Status::Checking)
}

/// The build can carry on where it stopped: it was paused, or interrupted.
pub fn can_continue(app: &CraftApp, ws: &Workspace) -> bool {
    interrupted(app, ws) || (!app.runs.is_busy(&ws.root) && ws.manifest.status == Status::Stopped)
}

/// "Paused" or "This build stopped part-way", with one Continue button: like a question card,
/// at the end of the feed.
fn continue_card(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    let t = Tokens::get(ui.ctx());
    let (title, body) = if interrupted(app, ws) {
        (
            "This build stopped part-way",
            "Craft Anything or the computer closed while it was working. Everything so far is kept; Continue picks up where it stopped.",
        )
    } else {
        ("Paused", "Everything so far is kept. Continue picks up where it stopped.")
    };
    let mut go = false;
    egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.5, t.accent)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::show(ui, "history", theme::icon::LG, t.accent);
            ui.add(egui::Label::new(RichText::new(tr(title)).font(theme::semibold(theme::BODY))).wrap());
        });
        ui.add(egui::Label::new(RichText::new(tr(body)).color(t.text_dim)).wrap());
        ui.add_space(theme::space::SM);
        ui.horizontal(|ui| {
            go = widgets::primary_icon(ui, Some("play"), "Continue", true).clicked();
            done_button(app, ui, ws);
        });
    });
    ui.add_space(chat::MESSAGE_GAP);
    if go {
        app.continue_build();
    }
}

/// "It's done": the person is happy with the build as it is, so it stops offering to carry on
/// (#210). Shown only when nothing is running.
fn done_button(app: &mut CraftApp, ui: &mut Ui, ws: &Workspace) {
    if widgets::secondary(ui, Some("check"), "It's done").on_hover_text(tr("Keep the build as it is and stop offering to carry on.")).clicked() {
        app.act("project_build_finish", serde_json::json!({"project": ws.root}), tr("Call the build done"));
    }
}

fn ask_card(app: &mut CraftApp, ui: &mut Ui, r: &Request, answered: Option<&str>) -> Option<(String, Answer, String)> {
    let t = Tokens::get(ui.ctx());
    let approval = r.kind == RequestKind::Approval;
    let border = if approval { t.warning } else { t.accent };
    let mut out = None;
    egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.5, border)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::show(ui, if approval { "shield" } else { "circle-help" }, theme::icon::LG, border);
            let title = if approval { trf("May I {action}?", &[("action", &lower_first(&r.title))]) } else { r.title.clone() };
            ui.add(egui::Label::new(RichText::new(title).font(theme::semibold(theme::BODY))).wrap());
        });
        if !r.detail.is_empty() {
            if approval {
                egui::CollapsingHeader::new(RichText::new(tr("Details")).color(t.text_faint).size(theme::CAPTION))
                    .id_salt(("detail", &r.id))
                    .icon(widgets::disclosure_icon)
                    .show(ui, |ui| {
                        ui.label(RichText::new(&r.detail).font(theme::mono(theme::CODE)).color(t.text_dim));
                    });
            } else {
                ui.add(egui::Label::new(RichText::new(&r.detail).color(t.text_dim)).wrap());
            }
        }
        ui.add_space(theme::space::SM);
        if let Some(a) = answered {
            ui.label(RichText::new(trf("You answered: {a}", &[("a", a)])).color(t.text_faint));
            return;
        }
        if app.workspace.as_ref().is_some_and(|ws| app.conversation_jobs.answers.contains_key(&(ws.root.clone(), r.id.clone()))) {
            ui.label(tr("Sending your answer…"));
            ui.disable();
        }
        if approval {
            ui.label(
                RichText::new(tr("This is outside what the builder may do on its own. Nothing happens until you say so."))
                    .color(t.text_faint)
                    .size(theme::CAPTION),
            );
            ui.add_space(theme::space::XS);
            ui.horizontal(|ui| {
                if widgets::primary(ui, "Allow once").clicked() {
                    out = Some((r.id.clone(), Answer { allow: Some(true), ..Default::default() }, tr("Allowed once")));
                }
                // An approval with no kind of action (going past a spending limit) has nothing to
                // remember for the project, so it's only allowed once.
                if r.action.is_some() && widgets::secondary(ui, None, "Always for this project").clicked() {
                    out = Some((r.id.clone(), Answer { allow: Some(true), always: true, ..Default::default() }, tr("Allowed for this project")));
                }
                if widgets::secondary(ui, None, "Don't allow").clicked() {
                    out = Some((r.id.clone(), Answer { allow: Some(false), ..Default::default() }, tr("Not allowed")));
                }
            });
            return;
        }
        ui.horizontal_wrapped(|ui| {
            for c in &r.choices {
                if widgets::secondary(ui, None, c).clicked() {
                    out = Some((r.id.clone(), Answer { choice: Some(c.clone()), ..Default::default() }, c.clone()));
                }
            }
        });
        if r.allow_text {
            ui.add_space(theme::space::XS);
            ui.horizontal(|ui| {
                let text = app.state.answers.entry(r.id.clone()).or_default();
                let w = ui.available_width() - 120.0;
                let resp = ui.add(widgets::field(ui, text, "Or type your answer…").desired_width(w));
                let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                let ready = !text.trim().is_empty();
                if (widgets::primary_icon(ui, Some("send"), "Send", ready).clicked() || enter) && ready {
                    let v = text.trim().to_string();
                    out = Some((r.id.clone(), Answer { text: Some(v.clone()), ..Default::default() }, v));
                }
            });
        }
    });
    out
}

/// The command a fix tells the person to run: the first `quoted` span that reads like one
/// (fixes quote commands, in any language they're written in).
pub fn command_in(remediation: &str) -> Option<&str> {
    let mut parts = remediation.split('`');
    parts.next()?;
    let cmd = parts.next()?.trim();
    // An unclosed quote isn't one, nor is a single word like `app/`.
    (parts.next().is_some() && cmd.contains(' ') && !cmd.contains('\n')).then_some(cmd)
}

fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_lowercase().chain(c).collect()).unwrap_or_default()
}

/// What the build must do, each on its own: how many hold, every one that doesn't (with why), what
/// couldn't be compared, and the ones that hold behind "Show the ones that are met".
fn claims_list(ui: &mut Ui, c: &CheckResult, t: &Tokens) {
    if c.claims.is_empty() && c.unknowns.is_empty() {
        return;
    }
    ui.add_space(theme::space::SM);
    if !c.claims.is_empty() {
        let held = c.claims.iter().filter(|x| x.passed).count();
        let line = trf("{held} of {n} requirements met", &[("held", &held.to_string()), ("n", &c.claims.len().to_string())]);
        ui.label(RichText::new(line).color(t.text_dim).size(theme::SMALL));
    }
    let row = |ui: &mut Ui, icon: &str, colour: Color32, text: String| {
        ui.horizontal_wrapped(|ui| {
            icons::show(ui, icon, theme::icon::SM, colour);
            ui.add(egui::Label::new(RichText::new(text).size(theme::SMALL).line_height(Some(theme::leading(theme::SMALL))).color(colour)).wrap());
        });
    };
    for claim in c.claims.iter().filter(|x| !x.passed) {
        let text = if claim.detail.is_empty() { claim.title.clone() } else { format!("{}: {}", claim.title, claim.detail) };
        row(ui, "triangle-alert", t.warning, text);
    }
    for u in &c.unknowns {
        row(ui, "info", t.text_dim, trf("Not compared yet: {what}", &[("what", u)]));
    }
    if c.claims.iter().any(|x| x.passed) {
        egui::CollapsingHeader::new(RichText::new(tr("Show the ones that are met")).size(theme::SMALL)).id_salt(("claims", c.round)).show(ui, |ui| {
            for claim in c.claims.iter().filter(|x| x.passed) {
                row(ui, "check", t.text_dim, claim.title.clone());
            }
        });
    }
}

/// A check card's title: its own number among the build's checks (a round runs several checks,
/// so the round alone gave two cards the same title, #2814), and how alike when compared.
fn check_title(c: &CheckResult) -> String {
    let n = c.shown_number().to_string();
    match c.similarity {
        Some(s) => trf("Check {n}: about {s}% like the original", &[("n", &n), ("s", &format!("{s:.0}"))]),
        None => trf("Check {n}", &[("n", &n)]),
    }
}

fn check_card(app: &mut CraftApp, ui: &mut Ui, ctx: &egui::Context, ws: &Workspace, c: &CheckResult) {
    let t = Tokens::get(ui.ctx());
    widgets::card(&t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.horizontal(|ui| {
            icons::show(ui, "scan-search", theme::icon::LG, t.accent_ink);
            let title = check_title(c);
            ui.label(RichText::new(title).font(theme::semibold(theme::BODY)));
        });
        // The per-width measurements are for Advanced mode; a failed check's reason always shows.
        if !app.beginner() || c.similarity.is_none() {
            ui.add(egui::Label::new(RichText::new(&c.note).color(t.text_dim).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION)))).wrap());
        }
        claims_list(ui, c, &t);
        // Several pages: each one's likeness; clicking one shows its pictures below.
        let picked_id = egui::Id::unique(("check-page", c.round));
        let mut picked: usize = ui.data(|d| d.get_temp(picked_id)).unwrap_or(0);
        if c.pages.len() > 1 {
            picked = picked.min(c.pages.len() - 1);
            ui.add_space(theme::space::SM);
            for (i, p) in c.pages.iter().enumerate() {
                let text = format!("{}  {:.0}%", if p.dir.is_empty() { tr("start page") } else { p.name.clone() }, p.similarity);
                let colour = if p.similarity >= app.settings.build.good_enough { t.text_dim } else { t.warning };
                if ui.selectable_label(i == picked, RichText::new(text).font(theme::mono(theme::CODE)).color(colour)).clicked() {
                    picked = i;
                    ui.data_mut(|d| d.insert_temp(picked_id, i));
                }
            }
        }
        let dir = c.pages.get(picked).map(|p| p.dir.as_str()).unwrap_or("");
        let shot = format!("screenshot-{}.png", app.settings.build.widths().first().copied().unwrap_or(1440));
        let (orig, built) = (ws.capture_dir().join(dir).join(&shot), ws.checks_dir().join(format!("round-{}", c.round)).join(dir).join(&shot));
        // Both pictures, read on a worker; nothing when either isn't there.
        let shots = c.similarity.map(|_| [("Original", app.thumb(ctx, &orig)), ("Your version", app.thumb(ctx, &built))]);
        if let Some(shots) = shots.filter(|s| !s.iter().any(|(_, t)| matches!(t, Thumb::Missing))) {
            ui.add_space(theme::space::SM);
            let w = (ui.available_width() - 12.0) / 2.0;
            ui.horizontal(|ui| {
                for (label, thumb) in shots {
                    ui.vertical(|ui| {
                        ui.set_width(w);
                        widgets::caption(ui, label);
                        match thumb {
                            Thumb::Ready(tex) => {
                                let size = tex.size_vec2();
                                let h = (w * size.y / size.x.max(1.0)).min(320.0);
                                let uv = egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, (h / (w * size.y / size.x.max(1.0))).min(1.0)));
                                ui.add(egui::Image::new(&tex).uv(uv).fit_to_exact_size(Vec2::new(w, h)).corner_radius(t.r()));
                            }
                            Thumb::Loading | Thumb::Missing => {
                                ui.allocate_exact_size(Vec2::new(w, 120.0), egui::Sense::hover());
                            }
                        }
                    });
                }
            });
        }
    });
}

/// Notes waiting for the builder's next step: each can be taken back, or all sent now.
fn waiting_notes(app: &mut CraftApp, ui: &mut Ui, waiting: &[Note], t: &Tokens) {
    let mut take_back = None;
    for (i, note) in waiting.iter().enumerate() {
        ui.push_id(("waiting-note", note.id), |ui| {
            chat::user_bubble(ui, &note.shown, false);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, "x", theme::ControlSize::Small, false, "Take back: puts it in the box again").clicked() {
                    take_back = Some(note.id);
                }
                // Said once, under the last note.
                if i + 1 == waiting.len() {
                    if widgets::link_sized(ui, "Send now", theme::SMALL)
                        .on_hover_text(tr("Stops the current step and sends your notes straight away."))
                        .clicked()
                    {
                        app.pause();
                    }
                    let line = if waiting.len() == 1 {
                        tr("Waiting: the builder reads it at its next step. Up arrow to edit.")
                    } else {
                        tr("Waiting: the builder reads these at its next step. Up arrow to edit the last.")
                    };
                    ui.label(RichText::new(line).color(t.text_dim).size(theme::SMALL));
                }
            });
        });
        ui.add_space(theme::space::XS);
    }
    if let Some(id) = take_back {
        app.unsend(id);
    }
}

/// The heights the composer has to fit in: the pane's, and the most its draft and its pinned
/// plan's steps may take.
struct Room {
    pane: f32,
    text: f32,
    plan: f32,
}

fn composer(app: &mut CraftApp, ui: &mut Ui, width: f32, t: &Tokens, last_waiting: Option<&Note>, room: &Room) -> f32 {
    let running = app.running();
    if let Some(steps) = plan(&app.state.feed).filter(|p| running || p.iter().any(|s| s.status != PlanStatus::Done)) {
        let began = app.open_run().filter(|_| running).map(RebuildRun::started);
        let mut fold = false;
        let shown_id = egui::Id::unique(PLAN_SHOWN);
        let mut height = app.state.plan_height;
        ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
            let shown = ui.data(|d| d.get_temp::<f32>(shown_id)).unwrap_or(PLAN_HEIGHT);
            plan_divider(ui, t, &mut height, shown);
            fold = checklist(ui, steps, t, began, !running, height.unwrap_or(PLAN_HEIGHT).min(room.plan), shown_id);
        });
        app.state.plan_height = height;
        if fold {
            app.fold_plan();
        }
        ui.add_space(theme::space::SM);
    }
    if let Some(n) = app.queue_position() {
        ui.horizontal(|ui| {
            icons::show(ui, "history", theme::icon::MD, t.accent_ink);
            let line = if n == 1 {
                tr("Waiting for another build to finish: this one starts next.")
            } else {
                trf("Waiting for other builds to finish: {n} in line.", &[("n", &n.to_string())])
            };
            ui.label(RichText::new(line).color(t.text_dim).size(theme::SMALL));
        });
        ui.add_space(theme::space::XS);
    }
    // Ghidra's analysis goes on after Pause, so nothing is lost: this is the way to stop it (#948).
    if let Some(root) = app.workspace.as_ref().map(|w| w.root.clone()).filter(|r| craft_anything_engine::tools::deep::analysing_for(r)) {
        ui.horizontal_wrapped(|ui| {
            icons::show(ui, "activity", theme::icon::MD, t.accent_ink);
            ui.label(RichText::new(tr("Ghidra is analysing the original. Pausing doesn't stop it, so nothing is lost.")).color(t.text_dim).size(theme::SMALL));
            if widgets::link(ui, "Stop the analysis")
                .on_hover_text(tr("Ghidra stays off for this project until your next request, which starts it again from the beginning. Until then, decompiling uses the built-in engine."))
                .clicked()
            {
                app.act("engines_analysis_stop", serde_json::json!({"project": root}), tr("Stop the analysis"));
            }
        });
        ui.add_space(theme::space::XS);
    }
    // Pause was pressed and the build hasn't stopped yet: the button says so until it does.
    let open_root = app.workspace.as_ref().map(|w| w.root.clone());
    if !running && let Some(root) = &open_root {
        app.pausing.remove(root);
    }
    let pausing = running && open_root.is_some_and(|r| app.pausing.contains(&r));
    let hint = if app.state.just_ask {
        cannot_answer(app).unwrap_or_else(|| tr("Ask about the build, e.g. \"where are the latest files?\" Nothing changes and no build starts."))
    } else if running {
        tr("Add more info. The builder reads it at its next step.")
    } else {
        tr(app
            .workspace
            .as_ref()
            .map(|ws| outcome_words(&app.kinds, ws).change_hint)
            .unwrap_or("Ask for a change, e.g. \"make the header blue\" or \"add a contact form\""))
    };
    ui.allocate_ui(Vec2::new(width, 0.0), |ui| {
        let previews = app.previews(ui.ctx(), &app.state.project_attachments.clone());
        let history = || {
            let asked = app.workspace.as_ref().and_then(|w| app.asked.get(&w.root)).map_or(&[][..], Vec::as_slice);
            crate::just_ask::prompts(&app.state.feed, asked)
        };
        // Looked up here so the check of shown strings (`cargo xtask i18n-coverage`) sees it;
        // the paperclip button looks it up again, which leaves a translated tooltip as it is.
        let attach_tip = tr("Attach pictures or videos (or drop them here; paste pictures)");
        let out = prompt_box::show(
            ui,
            &mut app.state.project_input,
            &app.state.project_attachments,
            prompt_box::PromptBox {
                name: "Ask for a change",
                hint,
                min_rows: 2,
                viewport_height: prompt_box::ViewportHeight::Pane(room.pane),
                text_height_limit: Some(room.text),
                attach: Some(&attach_tip),
                previews: &previews,
                // The one way to pause (Continue picks up where it stopped).
                stop_button: running.then_some("Pause"),
                stopping: pausing,
                send: true,
                recall: last_waiting.is_some(),
                history: Some(&history),
                font_size: theme::BODY,
            },
        );
        // Like the x on a note: the last one waiting comes back into the box to be edited.
        if out.recall
            && let Some(note) = last_waiting
        {
            app.unsend(note.id);
        }
        if let Some(i) = out.remove {
            app.state.project_attachments.remove(i);
        }
        // A past prompt brought back with Up (or the draft with Down) holds its own pictures.
        if let Some(pictures) = out.restore {
            app.state.project_attachments = pictures;
        }
        if out.attach {
            app.pick(crate::Pick::Attach);
        }
        if out.paste {
            app.paste_pictures(true);
        }
        if out.stop {
            app.pause();
        }
        if out.send {
            // /approvals changes a choice and sends nothing.
            match crate::approvals::command_in(&app.state.project_input) {
                Some(Ok((kind, choice))) => {
                    app.state.project_input.clear();
                    if let Some(root) = app.workspace.as_ref().map(|w| w.root.clone()) {
                        app.set_approval(&root, kind, choice);
                    }
                }
                Some(Err(why)) => app.toast(why, true),
                None => send_or_ask(app),
            }
        }
        questions_switch(app, ui);
        out.text_height
    })
    .inner
}

/// Send what's in the prompt box: a question (the switch, or /btw) is answered without building.
fn send_or_ask(app: &mut CraftApp) {
    match crate::just_ask::question_in(&app.state.project_input, app.state.just_ask) {
        Ok(Some(q)) => {
            // It stays in the box: the project's builder can't answer it (#1695).
            if let Some(why) = cannot_answer(app) {
                return app.toast(why, true);
            }
            app.state.project_input.clear();
            app.ask_about_build(q);
        }
        Ok(None) => app.send_message(),
        // It stays in the box to be fixed.
        Err(why) => app.toast(why, true),
    }
}

/// Why a question about the open project won't be answered: its builder is an agent that can't be
/// held to reading. Said before it's sent, not after (#1695).
fn cannot_answer(app: &CraftApp) -> Option<String> {
    let ws = app.workspace.as_ref()?;
    let b = rebuild::question::cannot_answer(&app.backends, ws.manifest.builder.as_deref(), app.builder.as_deref())?;
    Some(trf(
        "{name} can't be kept to only reading, so it isn't asked questions. Ask with Claude Code, or with an AI that has an API key.",
        &[("name", &b.name)],
    ))
}

/// Under the prompt box: what sending does (ask for a change, or just ask about the build), and
/// whether the builder's questions come to the person or it decides by itself, for this project
/// (`project_questions_set`; it applies from its next question).
fn questions_switch(app: &mut CraftApp, ui: &mut Ui) {
    let Some(ws) = &app.workspace else { return };
    let now = app.settings.questions_in(Some(&ws.manifest));
    let root = ws.root.clone();
    let t = Tokens::get(ui.ctx());
    ui.add_space(theme::space::XS);
    let (sending, asking) = (["Change it", "Just ask"], ["Ask me", "Decide yourself"]);
    let title = widgets::label_galley(ui, &tr(QUESTIONS_TITLE), theme::SMALL, t.text_dim).size().x;
    // The approvals menu's link, the space after it and one more item gap.
    let approvals = widgets::label_galley(ui, &tr("Approvals"), theme::BODY, t.text).size().x + theme::space::SM;
    // Room for the gaps and for enough of the hint to read: squeezed to nothing it sat on the title.
    let gaps = ui.spacing().item_spacing.x * 4.0 + theme::space::XXL;
    let title = title + approvals;
    // Side by side when both switches fit, else one under the other (a longer language, a narrow window).
    let fits =
        widgets::segmented_width(ui, &sending, theme::ControlSize::Small) + widgets::segmented_width(ui, &asking, theme::ControlSize::Small) + title + gaps
            <= ui.available_width();
    // Shown whole, never cut short ("or start with /b…" names no command): beside the switches
    // when it fits, else on a line of its own under them.
    let hint = RichText::new(tr("or start with /btw to just ask")).color(t.text_faint).size(theme::SMALL);
    let hint_width = widgets::label_galley(ui, hint.text(), theme::SMALL, t.text_faint).size().x + ui.spacing().item_spacing.x;
    let mut hint_shown = false;
    let mut beside = |ui: &mut Ui| {
        if hint_width <= ui.available_width() {
            ui.label(hint.clone());
            hint_shown = true;
        }
    };
    let right = egui::Layout::right_to_left(egui::Align::Center);
    ui.horizontal(|ui| {
        // The approvals menu starts the row, at the end away from Send: under Send, a click a
        // little low opened it instead of sending (#2435).
        crate::approvals::menu(app, ui, &root);
        ui.add_space(theme::space::SM);
        // What sending does: ask for a change, or just ask about the build.
        if let Some(i) = widgets::segmented(ui, &sending, usize::from(app.state.just_ask), theme::ControlSize::Small) {
            app.state.just_ask = i == 1;
        }
        if fits {
            ui.with_layout(right, |ui| {
                questions_controls(app, ui, now, &root, &t);
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| beside(ui));
            });
        } else {
            beside(ui);
        }
    });
    if !fits {
        ui.add_space(theme::space::XS);
        ui.horizontal(|ui| ui.with_layout(right, |ui| questions_controls(app, ui, now, &root, &t)));
    }
    if !hint_shown {
        ui.add(egui::Label::new(hint).wrap());
    }
}

const QUESTIONS_TITLE: &str = "Builder's questions:";

fn questions_controls(app: &mut CraftApp, ui: &mut Ui, now: craft_anything_engine::workspace::Questions, root: &Path, t: &Tokens) {
    use craft_anything_engine::workspace::Questions;
    {
        let sel = usize::from(now == Questions::Decide);
        if let Some(i) = widgets::segmented(ui, &["Ask me", "Decide yourself"], sel, theme::ControlSize::Small) {
            let mode = if i == 0 { Questions::Ask } else { Questions::Decide };
            app.set_questions(root, mode);
        }
        let tip = if now == Questions::Ask {
            tr("The builder's questions come to you as cards, and it waits for your answer.")
        } else {
            tr("The builder answers its own questions and says what it chose (\"I decided: …\"), so you can change it.")
        };
        ui.label(RichText::new(tr(QUESTIONS_TITLE)).color(t.text_dim).size(theme::SMALL)).on_hover_text(tip);
    }
}

/// A picture being pasted into a project's prompt box: its job, and whether Send was pressed
/// meanwhile (the message then goes once the picture is in, with it).
pub struct PendingPaste {
    pub job: u64,
    pub root: PathBuf,
    pub send: bool,
    /// The pasted picture was actually attached (false when it was refused, e.g. over 20 MB).
    pub attached: bool,
}

/// Where pictures that passed the worker check go.
pub enum PictureTarget {
    /// `Some(root)`: only attach while that project is still open.
    Attach(Option<PathBuf>),
    Make,
    Project(PathBuf),
}

/// The first picture over 20 MB (or, with `videos`, video over 100 MB), by display name. Reads
/// file sizes, so run it on a worker.
fn oversized_name(files: &[PathBuf], videos: bool) -> Option<String> {
    use craft_anything_engine::workspace::{attachment_too_large, picture_too_large};
    files
        .iter()
        .find(|f| if videos { attachment_too_large(f) } else { picture_too_large(f) })
        .map(|f| f.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| f.display().to_string()))
}

/// What was typed for a note while its project's builder worked.
pub struct Draft {
    pub root: PathBuf,
    pub text: String,
    pub attachments: Vec<PathBuf>,
}

impl CraftApp {
    /// Pictures and videos for the next message on the open project (once each). The size check
    /// runs on a worker.
    pub fn attach(&mut self, files: Vec<PathBuf>) {
        if !files.is_empty() {
            let root = self.workspace.as_ref().map(|w| w.root.clone());
            self.check_pictures(files, PictureTarget::Attach(root));
        }
    }

    /// Put saved attachments back without checking their size again; sending checks it.
    fn restore_attachments(&mut self, files: Vec<PathBuf>) {
        for f in files {
            if !self.state.project_attachments.contains(&f) {
                self.state.project_attachments.push(f);
            }
        }
    }

    /// Pictures pasted with Ctrl+V: attached to the project's next message (`attach`), else added
    /// as pictures of the original on Make. The clipboard is read on a worker; one with no
    /// picture says so.
    pub fn paste_pictures(&mut self, attach: bool) {
        // Tests never read the person's clipboard.
        if self.headless {
            return;
        }
        // One at a time: a second paste would take the first one's place as the paste a message
        // waits for, and the first picture would turn up in the next message.
        if self.pasting().is_some() {
            return;
        }
        // Where it goes is decided now: another project may be open by the time it's read.
        let project = if attach {
            match &self.workspace {
                Some(ws) => Some(ws.root.clone()),
                None => return,
            }
        } else {
            None
        };
        // Pastes still attached somewhere are kept when old ones are cleared out.
        let mut keep: Vec<PathBuf> = self.state.project_attachments.iter().chain(&self.state.make.pictures).cloned().collect();
        keep.extend(self.state.unsent.values().flat_map(|(_, files)| files.iter().cloned()));
        keep.extend(self.drafts.values().flat_map(|d| d.attachments.iter().cloned()));
        #[cfg(not(target_arch = "wasm32"))]
        {
            let root = project.clone();
            let job = self.jobs.spawn(tr("Paste pictures"), false, move |_| {
                let files = crate::paste::read_pictures(&craft_anything_engine::workspace::pasted_dir(), &keep)?;
                if files.is_empty() {
                    return Err(tr("There's no picture on the clipboard to paste."));
                }
                let refused = oversized_name(&files, false);
                Ok(Done::Pasted { project, files, refused })
            });
            // A message sent before the picture is in waits for it (`send_message`).
            if let Some(root) = root {
                self.pending_paste = Some(PendingPaste { job, root, send: false, attached: false });
            }
        }
    }

    /// The paste into a project's prompt box that is still being read, if one is.
    pub(crate) fn pasting(&self) -> Option<&PendingPaste> {
        self.pending_paste.as_ref().filter(|p| self.jobs.running().any(|j| j.id == p.job))
    }

    /// A job finished: when it was the paste a message is waiting for and the picture was attached,
    /// the message goes now, with it. If the paste failed or its picture was refused, what was
    /// typed stays in the box to send again.
    pub(crate) fn paste_done(&mut self, job: u64, ok: bool) {
        let Some(p) = self.pending_paste.take_if(|p| p.job == job) else { return };
        if p.send && ok && p.attached && self.state.screen == Screen::Project && self.workspace.as_ref().is_some_and(|w| w.root == p.root) {
            self.send_message();
        }
    }

    /// Pasted pictures were read: attached to the project they were pasted in while its screen is
    /// still showing, or added to Make's pictures while Make is still showing.
    pub(crate) fn pasted(&mut self, project: Option<PathBuf>, files: Vec<PathBuf>, refused: Option<String>) {
        let showing = |root: &PathBuf| self.state.screen == Screen::Project && self.workspace.as_ref().is_some_and(|w| &w.root == root);
        match project {
            Some(root) if showing(&root) => {
                let attached = match refused {
                    Some(name) => {
                        self.show_picture_refused(&name);
                        false
                    }
                    None => {
                        self.attach_checked(files);
                        true
                    }
                };
                if let Some(p) = self.pending_paste.as_mut() {
                    p.attached = attached;
                }
            }
            None if self.state.screen == Screen::Home => match refused {
                Some(name) => self.show_picture_refused(&name),
                None => self.add_pictures_checked(files),
            },
            _ => self.toast(tr("The pasted picture wasn't attached: another screen was opened meanwhile."), true),
        }
    }

    /// Send what's in the project's prompt box: a follow-up, or a note while it's working.
    pub fn send_message(&mut self) {
        let Some(ws) = self.workspace.clone() else { return };
        let text = self.state.project_input.trim().to_string();
        if text.is_empty() {
            return;
        }
        // Before anything is taken from the box: a project waiting its turn keeps what was typed.
        if self.queue_position().is_some() {
            return self.toast(tr("This project is waiting its turn. Send your message once it starts."), true);
        }
        // Attached pictures are still being checked: send this project's text once they finish.
        if self.pending_attach_checks.get(&ws.root).is_some_and(|left| *left > 0) {
            self.send_after_checks.insert(ws.root.clone());
            return;
        }
        // A picture still being pasted goes with the message: it's sent once the picture is in.
        if self.pasting().is_some_and(|p| p.root == ws.root) {
            if let Some(p) = self.pending_paste.as_mut() {
                p.send = true;
            }
            return;
        }
        self.state.project_input.clear();
        let attachments = std::mem::take(&mut self.state.project_attachments);
        if attachments.is_empty() {
            return self.deliver(ws.root, text, attachments, Ok(Vec::new()));
        }
        // Pictures are copied into the project on a worker, then the message goes.
        self.jobs.spawn(tr("Attach pictures"), false, move |_| {
            let files = ws.add_attachments(&attachments).map_err(|e| e.message);
            Ok(Done::Attached { root: ws.root, text, attachments, files })
        });
    }

    /// Send a message once its pictures are in the project (`files`: their copies there); if they
    /// couldn't be copied, it goes back in the box.
    pub(crate) fn deliver(&mut self, root: PathBuf, text: String, attachments: Vec<PathBuf>, files: Result<Vec<PathBuf>, String>) {
        let Some(ws) = self.workspace.clone().filter(|w| w.root == root) else {
            return self.toast(tr("Your message wasn't sent: another project was opened while its pictures were copied."), true);
        };
        let files = match files {
            Ok(f) => f,
            Err(e) => {
                self.state.project_input = text;
                self.state.project_attachments = attachments;
                return self.toast(format!("{} {}", tr("Couldn't attach the pictures:"), e), true);
            }
        };
        let message = craft_anything_engine::workspace::with_attachments(&text, &files, &ws.root);
        let shown = [text.clone(), prompt_box::attached_line(&files)].into_iter().filter(|s| !s.is_empty()).collect::<Vec<_>>().join("\n");
        match self.open_run() {
            Some(run) if run.is_running() => {
                // It joins the feed when the builder reads it; until then it can be taken back.
                let id = run.add_note(message, shown, files.clone());
                self.drafts.insert(id, Draft { root: ws.root.clone(), text, attachments });
            }
            _ => {
                self.state.feed.push(FeedItem::User(UserItem::new(shown.clone(), files.clone())));
                self.resume(Some(message), Some(shown), files);
            }
        }
    }

    /// Take back a note the builder hasn't read yet: what was typed (and its pictures) goes back
    /// in the prompt box, before anything typed since.
    pub fn unsend(&mut self, id: u64) {
        let Some(note) = self.open_run().and_then(|r| r.unsend(id)) else { return };
        let (text, attachments) = self.drafts.remove(&id).map_or((note.shown, Vec::new()), |d| (d.text, d.attachments));
        let input = &mut self.state.project_input;
        *input = if input.trim().is_empty() { text } else { format!("{text}\n{input}") };
        // These were saved with the note, so put them back as they were. Size is checked again
        // only when the message is sent.
        self.restore_attachments(attachments);
    }

    /// Start another run on the open project: with a message (already shown in the app's feed;
    /// `shown` puts it in the saved one, with `pictures`), or none to try again.
    fn resume(&mut self, message: Option<String>, shown: Option<String>, pictures: Vec<PathBuf>) {
        self.resume_with_notes(message, shown, pictures, Vec::new());
    }

    fn resume_with_notes(&mut self, message: Option<String>, shown: Option<String>, pictures: Vec<PathBuf>, carried_notes: Vec<rebuild::notes::Carried>) {
        let Some(ws) = self.workspace.clone() else { return };
        let ws = Workspace::open(&ws.root).unwrap_or(ws);
        let Some(backend) = self.builder_backend(ws.manifest.builder.as_deref()) else { return self.need_builder(false) };
        let opts = RunOptions { carried_notes, ..self.run_options(Some(backend), message, shown, pictures) };
        self.start_run_with(ws, opts);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_ai::AgentEvent;

    #[test]
    fn the_command_limit_note_says_it_reaches_commands_run_through_our_tools() {
        let agent = |id: &str| craft_anything_ai::BackendConfig {
            name: "Fixture builder".to_owned(),
            kind: craft_anything_ai::BackendKind::AgentCli,
            model: id.to_owned(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        };
        assert!(command_limit_note(&agent("claude-code")).is_none(), "a builder we hold to the limit has no note");
        let with_tools = command_limit_note(&agent("codex")).expect("Codex's own shell isn't limited by us");
        let without = command_limit_note(&agent("gemini-cli")).expect("nor is Gemini CLI's");
        assert!(with_tools.contains("through Craft Anything"), "Codex's build_command_run commands keep the limit (#2973): {with_tools}");
        assert!(!without.contains("through Craft Anything"), "a builder without our tools has no such commands: {without}");
    }

    fn settle_conversation(app: &mut CraftApp) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while (app.conversation_jobs.reading.is_some() || !app.conversation_jobs.answers.is_empty()) && std::time::Instant::now() < deadline {
            app.take_finished_jobs();
            app.poll_run();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.conversation_jobs.reading.is_none(), "the conversation read finished");
        assert!(app.conversation_jobs.answers.is_empty(), "the answer write finished");
    }

    fn wait_for_job(app: &mut CraftApp, job: u64) -> crate::jobs::Finished<Done> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let mut answer = None;
            for done in app.jobs.poll() {
                if done.job == job {
                    answer = Some(done);
                } else {
                    app.handle_done(done);
                }
            }
            if let Some(done) = answer {
                return done;
            }
            assert!(std::time::Instant::now() < deadline, "the selected worker finished");
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
    }

    fn app_with_runs(runs: &rebuild::StandIns) -> CraftApp {
        use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let backend =
            BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "claude-code".into(), base_url: None, ssh_host: None, enabled: true };
        let mut cfg = AiConfig::default();
        cfg.upsert(BackendEntry { config: backend.clone(), options: Default::default() });
        app.hub.save_config(&cfg).unwrap();
        app.backends = vec![backend];
        app.settings.build.parallel = 1;
        app.runs = rebuild::RunSet::new(1).with_starter(runs.starter());
        app
    }

    /// The side panel keeps to its width: a command time limit taken from Settings is long, and
    /// beside its label it pushed the panel under the feed.
    #[test]
    fn the_side_panels_limits_stay_within_its_width() {
        use egui_kittest::kittest::Queryable;
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let mut initialized = false;
        let mut h = egui_kittest::Harness::builder().with_size(egui::vec2(SIDE_W, 600.0)).build_ui_state(
            move |ui, app: &mut CraftApp| {
                if initialized {
                    // As wide as the panel is inside its margins. Compared with that number: egui
                    // widens a Ui's own limit to whatever overflows it.
                    let width = SIDE_W - theme::pad::ROOMY.sum().x;
                    ui.set_max_width(width);
                    // In its card, as the panel shows it.
                    let t = Tokens::get(ui.ctx());
                    widgets::card(&t).inner_margin(theme::pad::ROW).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        limits_card(app, ui, &ws);
                    });
                    // An action longer than the panel, as some languages make them.
                    widgets::card(&t).inner_margin(theme::pad::TIGHT).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        let row = widgets::action_row(ui, "paperclip", "Aggiungi tutte le immagini dell'originale che hai", false);
                        assert!(row.rect.height() > theme::ControlSize::Medium.height(), "the whole label shows, on two lines");
                    });
                    assert!(ui.min_rect().width() <= width + 0.5, "{} wider than {width}", ui.min_rect().width());
                } else {
                    CraftApp::setup_context(ui.ctx());
                    ui.ctx().request_repaint();
                    initialized = true;
                }
            },
            app,
        );
        h.run();
        h.get_by_label("Command time limit");
    }

    /// Two quick choices could be saved in either order, so a limit's control can't be opened
    /// again until its change is saved and shown: the last choice is the one kept.
    #[test]
    fn a_limits_control_waits_for_its_change_to_be_saved() {
        use egui::accesskit::Role;
        use egui_kittest::kittest::{NodeT, Queryable};
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws.clone());
        app.set_command_limit(&ws.root, Some(480));
        let job = app.limit_jobs[COMMAND_LIMIT_TOOL];
        let shown = ws.clone();
        let mut initialized = false;
        let mut h = egui_kittest::Harness::builder().build_ui_state(
            move |ui, app: &mut CraftApp| {
                if initialized {
                    limits_card(app, ui, &shown);
                } else {
                    // The app's fonts and theme before the first frame that draws text.
                    CraftApp::setup_context(ui.ctx());
                    ui.ctx().request_repaint();
                    initialized = true;
                }
            },
            app,
        );
        h.run();
        let control = |h: &egui_kittest::Harness<'_, CraftApp>, label: &str| h.get_by_role_and_label(Role::ComboBox, label).accesskit_node().is_disabled();
        assert!(control(&h, "Command time limit"), "held while its change is saved");
        assert!(!control(&h, "Spending limit"), "the other limit isn't");
        let done = wait_for_job(h.state_mut(), job);
        h.state_mut().handle_done(done);
        h.run();
        assert!(!control(&h, "Command time limit"), "free again once saved");
        assert_eq!(h.state().workspace.as_ref().and_then(|w| w.manifest.command_limit_minutes), Some(480), "and the saved value is shown");
    }

    /// A projects refresh that began before a build was called done must not put its older
    /// Stopped snapshot back over the saved Ready status.
    #[test]
    fn a_stale_projects_refresh_does_not_undo_a_build_finish() {
        use craft_anything_engine::{CallOptions, Caller};

        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        ws.set_status(Status::Stopped, "Paused.").unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let params = serde_json::json!({"project": ws.root});
        app.open_workspace(ws.clone());
        let stale_active = Some(Box::new(app.workspace.clone().unwrap()));
        let result = app.engine.call("project_build_finish", params.clone(), CallOptions::new(Caller::Cli)).unwrap().to_json()["result"].clone();
        app.acted(0, "project_build_finish", &params, Ok(result));
        assert_eq!(app.workspace.as_ref().unwrap().manifest.status, Status::Ready);

        let stale_project = ws.clone();
        app.handle_done(crate::jobs::Finished {
            job: 99,
            result: Ok(crate::Done::Projects { projects: vec![stale_project], active: stale_active, read: app.projects_read }),
        });
        assert_eq!(app.workspace.as_ref().unwrap().manifest.status, Status::Ready, "the stale refresh must not undo the finish");
    }

    #[test]
    fn calling_a_build_done_during_loading_displays_the_saved_completion_once() {
        use craft_anything_engine::{CallOptions, Caller};
        for snapshot_after_save in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let mut ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
            ws.set_status(Status::Stopped, "Paused.").unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            let params = serde_json::json!({"project": ws.root});
            let finish =
                |app: &CraftApp| app.engine.call("project_build_finish", params.clone(), CallOptions::new(Caller::Cli)).unwrap().to_json()["result"].clone();
            let result = snapshot_after_save.then(|| finish(&app));
            app.open_workspace(ws.clone());
            let job = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
            let old_read = wait_for_job(&mut app, job);
            let result = result.unwrap_or_else(|| finish(&app));
            app.acted(0, "project_build_finish", &params, Ok(result));
            app.handle_done(old_read);
            settle_conversation(&mut app);
            let completions = app
                .state
                .feed
                .iter()
                .filter(|item| {
                    matches!(item, FeedItem::Step { step: Step::Done, text }
                if text == craft_anything_engine::tools::project_tools::CALLED_DONE)
                })
                .count();
            assert_eq!(completions, 1, "the same saved completion is neither lost nor appended twice");
            assert_eq!(app.workspace.as_ref().unwrap().manifest.status, Status::Ready);
        }
    }

    #[test]
    fn a_failed_conversation_worker_retries_once_and_retains_known_history() {
        for fail_again in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Notes", "Keep this history", TargetRef::None).unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            app.open_workspace(ws.clone());
            if fail_again {
                settle_conversation(&mut app);
                app.read_conversation(&ws);
            }
            let first = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
            let stale = wait_for_job(&mut app, first);
            app.handle_done(crate::jobs::Finished { job: first, result: Err("Conversation worker failed.".into()) });
            let retry = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
            assert_ne!(retry, first, "the failed read gets one new worker");
            app.handle_done(stale);
            if fail_again {
                let stale = wait_for_job(&mut app, retry);
                app.handle_done(crate::jobs::Finished { job: retry, result: Err("Conversation worker failed again.".into()) });
                app.handle_done(stale);
                assert!(app.conversation_jobs.reading.is_none(), "a repeated failure cannot start an endless retry loop");
            } else {
                settle_conversation(&mut app);
            }
            assert_eq!(app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == "Keep this history")).count(), 1);
        }
    }

    #[test]
    fn a_replacement_read_keeps_unsaved_rows_until_the_run_adopts_them() {
        for queued in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
            let runs = rebuild::StandIns::new();
            let mut app = app_with_runs(&runs);
            let mut starter = runs.starter();
            let mut first = true;
            app.runs = rebuild::RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
                if ws.manifest.name == "Alpha" && first {
                    first = false;
                    return Err(craft_anything_engine::evidence::ToolError::invalid("First start refused."));
                }
                starter(hub, ws, opts)
            }));
            app.created(ws.clone(), "Add search".into(), "Agent".into(), None, true, feed::for_display(&ws));
            let old_job = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
            let old_read = wait_for_job(&mut app, old_job);
            // Exercise the locale-refresh route without changing the process-wide catalog
            // while other tests are using it. The original worker completion stays withheld.
            app.conversation_jobs.language = Some("previous test language".into());
            app.poll_run();
            assert_ne!(app.conversation_jobs.reading.as_ref().unwrap().job, Some(old_job));
            app.handle_done(old_read);
            settle_conversation(&mut app);
            let count = |app: &CraftApp, text: &str| app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == text)).count();
            assert_eq!(count(&app, "Make Alpha"), 1);
            assert_eq!(count(&app, "Add search"), 1, "a replacement read preserves the unsaved follow-up");
            assert_eq!(
                app.state.feed.iter().filter(|item| matches!(item, FeedItem::Error { message, .. } if message == "First start refused.")).count(),
                1,
                "a replacement read preserves the local start error"
            );

            let other = queued.then(|| Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap());
            if let Some(other) = &other {
                app.runs.start(&app.hub, other.clone(), RunOptions::default()).unwrap();
            }
            app.read_conversation(&ws);
            app.follow_up(Some("Add search".into()));
            settle_conversation(&mut app);
            assert_eq!(count(&app, "Add search"), 1, "an accepted run or queue replaces the unsaved copy");
            if let Some(other) = other {
                runs.finish(&other.root);
                app.poll_run();
                settle_conversation(&mut app);
                assert_eq!(count(&app, "Add search"), 1, "the newly started run adopts the queued copy once");
            }
            app.runs.stop_all();
        }
    }

    /// A project being created starts its build when its job ends, so an update doesn't install
    /// (and close the app) until then.
    #[test]
    fn an_update_waits_for_a_project_being_created() {
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        assert!(app.safe_to_install());
        app.creating = Some(1);
        assert!(!app.safe_to_install(), "the creation isn't finished");
    }

    /// An update closes the app, so no build starts while it installs, whatever starts it (here a
    /// message whose pictures a hidden job copied). The build waits, and starts if the update
    /// fails.
    #[test]
    fn a_build_waits_while_an_update_installs() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
        let runs = rebuild::StandIns::new();
        let mut app = app_with_runs(&runs);
        app.open_workspace(ws.clone());
        settle_conversation(&mut app);
        let ctx = egui::Context::default();
        let (release, wait) = std::sync::mpsc::channel::<()>();
        app.updates.install_using(&ctx, move || {
            let _ = wait.recv();
            Err("the download failed".into())
        });
        let root = ws.root.clone();
        app.jobs
            .spawn("Attach pictures", false, move |_| Ok(Done::Attached { root, text: "Add a title".into(), attachments: Vec::new(), files: Ok(Vec::new()) }));
        let mut frame = eframe::Frame::_new_kittest();
        let mut pass = |app: &mut CraftApp| {
            let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| eframe::App::logic(app, ctx, &mut frame));
        };
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        while app.runs.position(&ws.root).is_none() && std::time::Instant::now() < deadline {
            pass(&mut app);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.runs.position(&ws.root).is_some(), "the message's build waits in the queue");
        assert!(runs.started().is_empty(), "no build starts while the update installs");
        release.send(()).unwrap();
        while !runs.started().contains(&ws.root) && std::time::Instant::now() < deadline {
            pass(&mut app);
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!app.updates.installing(), "the update failed");
        assert!(runs.started().contains(&ws.root), "the build starts once the update failed");
        app.runs.stop_all();
    }

    /// A build's question asks for attention while the window is hidden, when only `App::logic`
    /// runs, but not while the window is in front.
    #[test]
    fn a_question_asks_for_attention_while_the_window_is_hidden() {
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let mut asked = |app: &mut CraftApp, focused: bool| {
            app.attention = true;
            let mut input = egui::RawInput::default();
            input.viewports.entry(egui::ViewportId::ROOT).or_default().focused = Some(focused);
            let output = ctx.run_logic(&input, |ctx| eframe::App::logic(app, ctx, &mut frame));
            output.viewport_commands.values().flatten().any(|c| matches!(c, egui::ViewportCommand::RequestUserAttention(_)))
        };
        assert!(asked(&mut app, false), "a hidden window asks for attention");
        assert!(!asked(&mut app, true), "a window in front doesn't");
    }

    /// While the window is hidden, eframe runs only `App::logic`: a queued build still starts
    /// when the one before it ends.
    #[test]
    fn a_queued_build_starts_while_the_window_is_hidden() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
        let runs = rebuild::StandIns::new();
        let mut app = app_with_runs(&runs);
        app.runs.start(&app.hub, a.clone(), RunOptions::default()).unwrap();
        app.runs.start(&app.hub, b.clone(), RunOptions::default()).unwrap();
        assert!(!runs.started().contains(&b.root), "Beta waits for Alpha");
        runs.finish(&a.root);
        let ctx = egui::Context::default();
        let mut frame = eframe::Frame::_new_kittest();
        let _ = ctx.run_logic(&egui::RawInput::default(), |ctx| eframe::App::logic(&mut app, ctx, &mut frame));
        assert!(runs.started().contains(&b.root), "Beta starts with no ui pass");
        app.runs.stop_all();
    }

    #[test]
    fn pausing_a_queued_follow_up_does_not_restore_it_when_reopened() {
        for previous_run in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let a = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
            let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
            let runs = rebuild::StandIns::new();
            let mut app = app_with_runs(&runs);
            if previous_run {
                app.runs.start(&app.hub, a.clone(), RunOptions::default()).unwrap();
                runs.finish(&a.root);
                app.poll_run();
            }
            app.runs.start(&app.hub, b.clone(), RunOptions::default()).unwrap();
            app.open_workspace(a.clone());
            settle_conversation(&mut app);
            app.follow_up(Some("Cancel this follow-up".into()));
            assert_eq!(app.queue_position(), Some(1));
            app.read_conversation(&a);
            settle_conversation(&mut app);
            assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::User(user) if user.text() == "Cancel this follow-up")));
            app.pause();
            assert_eq!(app.queue_position(), None);
            app.open_workspace(b.clone());
            settle_conversation(&mut app);
            app.open_workspace(a);
            settle_conversation(&mut app);
            assert!(
                !app.state.feed.iter().any(|item| matches!(item, FeedItem::User(user) if user.text() == "Cancel this follow-up")),
                "an explicitly unqueued follow-up cannot reappear from the display cache"
            );
            assert_eq!(app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == "Make Alpha")).count(), 1);
            app.runs.stop_all();
        }
    }

    #[test]
    fn an_answer_refresh_preserves_a_queued_message_until_a_run_adopts_it() {
        for fail_start in [false, true] {
            for pictures in [false, true] {
                let d = tempfile::tempdir().unwrap();
                let shown =
                    ["Repeat these words".to_string(), prompt_box::attached_line(&if pictures { vec![PathBuf::from("reference.png")] } else { Vec::new() })]
                        .into_iter()
                        .filter(|part| !part.is_empty())
                        .collect::<Vec<_>>()
                        .join("\n");
                let a = Workspace::create(d.path(), "Alpha", &shown, TargetRef::None).unwrap();
                let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
                let runs = if fail_start { rebuild::StandIns::new().failing("Alpha") } else { rebuild::StandIns::new() };
                let mut app = app_with_runs(&runs);
                app.runs.start(&app.hub, b.clone(), RunOptions::default()).unwrap();
                app.open_workspace(a.clone());
                settle_conversation(&mut app);
                let files = if pictures { vec![a.root.join("reference.png")] } else { Vec::new() };
                if pictures {
                    std::fs::write(&files[0], b"test picture").unwrap();
                    app.deliver(a.root.clone(), "Repeat these words".into(), Vec::new(), Ok(files.clone()));
                } else {
                    app.follow_up(Some("Repeat these words".into()));
                }
                assert_eq!(app.queue_position(), Some(1));
                app.open_workspace(b.clone());
                settle_conversation(&mut app);
                app.open_workspace(a.clone());
                settle_conversation(&mut app);
                let inbox = Inbox::new(a.inbox_dir());
                let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
                app.answer_request(&id, Answer { text: Some("Blue".into()), ..Default::default() }, "Blue".into());
                let answer_job = app.conversation_jobs.answers[&(a.root.clone(), id.clone())];
                let answer = wait_for_job(&mut app, answer_job);
                app.handle_done(answer);
                let read = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
                let snapshot = wait_for_job(&mut app, read);
                runs.finish(&b.root);
                app.poll_run();
                app.handle_done(snapshot);
                settle_conversation(&mut app);
                assert_eq!(
                    app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == shown)).count(),
                    2,
                    "an equal historical message and the new request are both shown exactly once"
                );
                assert!(app.state.feed.contains(&FeedItem::User(UserItem::new(shown.clone(), files))));
                if fail_start {
                    assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("No coding agent"))));
                }
                app.read_conversation(&a);
                settle_conversation(&mut app);
                assert_eq!(
                    app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == shown)).count(),
                    2,
                    "another refresh neither hides the failed queued request nor duplicates an adopted request"
                );
                app.runs.stop_all();
            }
        }
    }

    #[test]
    fn attaching_refreshes_replies_saved_after_the_creation_snapshot() {
        for start in ["running", "queued", "failed"] {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
            let inbox = Inbox::new(ws.inbox_dir());
            let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
            let stale = feed::for_display(&ws);
            inbox.answer_recorded(&ws, &id, &Answer { text: Some("Blue".into()), ..Default::default() }, "Blue").unwrap();
            let runs = if start == "failed" { rebuild::StandIns::new().failing("Alpha") } else { rebuild::StandIns::new() };
            let mut app = app_with_runs(&runs);
            if start == "queued" {
                let other = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
                app.runs.start(&app.hub, other, RunOptions::default()).unwrap();
            }
            app.created(ws.clone(), "Add search".into(), "Agent".into(), None, true, stale);
            settle_conversation(&mut app);
            assert!(
                app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: Some(answer), .. }
                if request.id == id && answer == "Blue")),
                "the worker's older pending card must be refreshed"
            );
            assert!(!app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
            assert_eq!(app.state.feed.iter().filter(|item| matches!(item, FeedItem::User(user) if user.text() == "Add search")).count(), 1);
            if start == "failed" {
                assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("No coding agent"))));
            }
            app.runs.stop_all();
        }
    }

    #[test]
    fn a_delayed_answer_does_not_change_the_newly_opened_project_or_its_draft() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
        let inbox = Inbox::new(a.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
        let held = craft_anything_platform::fs::open_lock_file(&inbox.dir().join(format!("{id}.request.lock")), true).unwrap();
        held.lock().unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(a.clone());
        app.state.feed = feed::for_display(&a);
        app.state.answers.insert(id.clone(), "Blue".into());
        app.answer_request(&id, Answer { text: Some("Blue".into()), ..Default::default() }, "Blue".into());
        assert_eq!(app.conversation_jobs.answers.len(), 1, "the UI returned while the real request lock is held");
        assert!(!inbox.dir().join(format!("{id}.answer.json")).exists());
        app.answer_request(&id, Answer { text: Some("Red".into()), ..Default::default() }, "Red".into());
        assert_eq!(app.conversation_jobs.answers.len(), 1, "another click cannot start a competing answer");
        app.open_workspace(b.clone());
        app.state.answers.insert(id.clone(), "A newer draft".into());
        held.unlock().unwrap();
        settle_conversation(&mut app);
        assert_eq!(app.workspace.as_ref().unwrap().root, b.root);
        assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::User(text) if text.text() == "Make Beta")));
        assert!(!app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, .. } if request.id == id)));
        assert_eq!(app.state.answers.get(&id).map(String::as_str), Some("A newer draft"));
        let sent: Answer = serde_json::from_slice(&std::fs::read(inbox.dir().join(format!("{id}.answer.json"))).unwrap()).unwrap();
        assert_eq!(sent.text.as_deref(), Some("Blue"), "the original destination gets the original answer once");
    }

    #[test]
    fn an_answer_save_failure_keeps_the_draft_and_can_be_retried() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
        let path = ws.root.join(feed::FEED_FILE);
        std::fs::create_dir(&path).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        app.state.feed = feed::for_display(&ws);
        app.state.answers.insert(id.clone(), "Blue".into());
        let answer = Answer { text: Some("Blue".into()), ..Default::default() };
        app.answer_request(&id, answer.clone(), "Blue".into());
        settle_conversation(&mut app);
        assert_eq!(app.state.answers.get(&id).map(String::as_str), Some("Blue"));
        assert!(!inbox.dir().join(format!("{id}.answer.json")).exists(), "unsaved words cannot be delivered");
        assert!(app.state.toasts.iter().any(|(_, error)| *error), "the failed save is reported");
        assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: None, .. } if request.id == id)));
        std::fs::remove_dir(&path).unwrap();
        app.answer_request(&id, answer, "Blue".into());
        settle_conversation(&mut app);
        assert!(!app.state.answers.contains_key(&id));
        assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: Some(text), .. } if request.id == id && text == "Blue")));
    }

    /// R5.3: "Start, and use these for every new project" turns the app's own setting off only once
    /// the card took the answer; a refused answer leaves the card owed and the setting on.
    #[test]
    fn using_the_limits_for_every_new_project_turns_the_setting_off_only_when_the_answer_is_taken() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let every = rebuild::limits::START_EVERY.to_string();
        let id = inbox.post(RequestKind::Question, "Before the first build", "", vec![every.clone()], false, None).unwrap();
        let path = ws.root.join(feed::FEED_FILE);
        std::fs::create_dir(&path).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.settings.build.limits_before_first_build = true;
        app.workspace = Some(ws.clone());
        app.state.feed = feed::for_display(&ws);
        let answer = Answer { choice: Some(every.clone()), ..Default::default() };
        app.answer_request(&id, answer.clone(), every.clone());
        settle_conversation(&mut app);
        assert!(app.settings.build.limits_before_first_build, "a refused answer changes nothing");
        std::fs::remove_dir(&path).unwrap();
        app.answer_request(&id, answer, every);
        settle_conversation(&mut app);
        assert!(!app.settings.build.limits_before_first_build);
    }

    #[test]
    fn live_events_during_a_conversation_read_follow_its_snapshot_once() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let runs = rebuild::StandIns::new();
        app.runs = rebuild::RunSet::new(1).with_starter(runs.starter());
        app.runs.start(&app.hub, ws.clone(), RunOptions::default()).unwrap();
        runs.send(&ws.root, RunEvent::Agent(AgentEvent::TextDelta { text: "Before".into() }));
        app.open_workspace(ws.clone());
        assert!(app.conversation_jobs.reading.is_some());
        app.poll_run();
        let job = app.conversation_jobs.reading.as_ref().unwrap().job.unwrap();
        let snapshot = wait_for_job(&mut app, job);
        runs.send(&ws.root, RunEvent::Agent(AgentEvent::TextDelta { text: " after".into() }));
        app.poll_run();
        assert!(!app.conversation_jobs.reading.as_ref().unwrap().events.is_empty(), "the later delta is buffered after the snapshot");
        app.handle_done(snapshot);
        settle_conversation(&mut app);
        let messages: Vec<_> = app
            .state
            .feed
            .iter()
            .filter_map(|item| match item {
                FeedItem::Agent { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(messages, ["Before after"], "events neither disappear nor replay twice across the worker boundary");
        app.runs.stop_all();
    }

    #[test]
    fn opening_a_live_conversation_does_not_wait_for_an_answer_save() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let runs = rebuild::StandIns::new();
        app.runs = rebuild::RunSet::new(1).with_starter(runs.starter());
        app.runs.start(&app.hub, ws.clone(), RunOptions::default()).unwrap();
        let inbox = Inbox::new(ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
        runs.send(&ws.root, RunEvent::Ask(inbox.pending().pop().unwrap()));
        app.workspace = Some(ws.clone());
        app.poll_run();
        std::thread::scope(|scope| {
            let (locked, ready) = std::sync::mpsc::channel();
            let (observed, release) = std::sync::mpsc::channel();
            let lock_path = ws.root.join(feed::FEED_LOCK);
            let holder = scope.spawn(move || {
                let held = craft_anything_platform::fs::open_lock_file(&lock_path, true).unwrap();
                held.lock().unwrap();
                locked.send(()).unwrap();
                // A blocking UI must not deadlock the test: release after the watchdog and
                // report that the pending snapshot was never observed while the lock held.
                let observed = release.recv_timeout(std::time::Duration::from_secs(10));
                held.unlock().unwrap();
                observed
            });
            ready.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
            app.answer_request(&id, Answer { text: Some("Blue".into()), ..Default::default() }, "Blue".into());
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            loop {
                if app.runs.get_mut(&ws.root).unwrap().try_snapshot().is_none() {
                    break;
                }
                assert!(std::time::Instant::now() < deadline, "the answer worker reached its save");
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            app.workspace = None;
            app.open_workspace(ws.clone());
            app.poll_run();
            let pending = app.conversation_jobs.reading.as_ref().is_some_and(|read| read.job.is_none());
            let unpublished = !inbox.dir().join(format!("{id}.answer.json")).exists();
            let _ = observed.send((pending, unpublished));
            let (pending, unpublished) = holder.join().unwrap().expect("the UI must report its pending snapshot before the lock is released");
            assert!(pending, "a busy snapshot waits for another frame");
            assert!(unpublished, "the answer remains unpublished while its feed save is locked");
        });
        settle_conversation(&mut app);
        assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Ask { request, answer: Some(text), .. } if request.id == id && text == "Blue")));
        app.runs.stop_all();
    }

    #[test]
    fn an_answer_refresh_keeps_turn_usage_and_completion_bookkeeping_once() {
        for finish in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            let runs = rebuild::StandIns::new();
            app.runs = rebuild::RunSet::new(1).with_starter(runs.starter());
            app.runs.start(&app.hub, ws.clone(), RunOptions::default()).unwrap();
            let inbox = Inbox::new(ws.inbox_dir());
            let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
            runs.send(&ws.root, RunEvent::Ask(inbox.pending().pop().unwrap()));
            app.workspace = Some(ws.clone());
            app.poll_run();
            app.answer_request(&id, Answer { text: Some("Blue".into()), ..Default::default() }, "Blue".into());
            let job = app.conversation_jobs.answers[&(ws.root.clone(), id)];
            let finished = wait_for_job(&mut app, job);
            runs.send(
                &ws.root,
                RunEvent::Agent(AgentEvent::TurnDone {
                    backend: "stand-in".into(),
                    input_tokens: 17,
                    output_tokens: 9,
                    tokens_unknown: false,
                    cost_usd: Some(0.25),
                    cost_is_estimate: false,
                }),
            );
            if finish {
                runs.finish(&ws.root);
            }
            // The job result precedes poll_run in the real frame. Its refresh must not eat
            // the turn or Finished event while replacing the displayed conversation.
            app.handle_done(finished);
            app.poll_run();
            settle_conversation(&mut app);
            app.poll_run();
            assert_eq!((app.session_usage.input_tokens, app.session_usage.output_tokens), (17, 9));
            assert_eq!(app.last_run[&ws.root].words().as_deref(), Some("This run used 26 tokens, about $0.25."));
            assert_eq!(app.usage[&ws.root].working(), !finish);
            assert!(!app.asking.contains(&ws.root), "a delivered answer or completed run clears attention");
            app.runs.stop_all();
        }
    }

    /// The Try again line is read back from usage.json when this app didn't see the run (a restart).
    #[test]
    fn a_restart_shows_the_saved_last_runs_usage() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut run = RunUsage::default();
        run.add_turn(9_000, 3_000, false, Some(0.25), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(run)).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.usage.insert(ws.root.clone(), crate::usage::ProjectClock::load(&ws.root));
        assert!(!app.last_run.contains_key(&ws.root), "this app did not see the run");
        assert_eq!(last_run_words(&app, &ws.root).as_deref(), Some("This run used 12k tokens, about $0.25."));
        app.clear_last_run(&ws.root);
        assert!(last_run_words(&app, &ws.root).is_none(), "a new attempt forgets the saved line before it starts");
    }

    /// A local start refusal has no run of its own: it must not show the previous failure's usage,
    /// even after reopening the same project and reading the saved record again.
    #[test]
    fn a_refused_start_keeps_the_previous_usage_off_its_card() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut run = RunUsage::default();
        run.add_turn(9_000, 3_000, false, Some(0.25), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(run.clone())).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        app.runs = rebuild::RunSet::new(1).with_starter(Box::new(|_, _, _| Err(craft_anything_engine::evidence::ToolError::invalid("No coding agent."))));
        app.start_run_with(ws.clone(), RunOptions::default());
        assert!(app.start_refused.contains(&ws.root), "the local refusal is remembered");

        // Reopening the selected project reads the saved usage again (the refusal's reset may not
        // have reached disk); the refusal card still must not show the previous failure's line.
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(run.clone())).unwrap();
        app.open_workspace(ws.clone());
        assert!(last_run_words(&app, &ws.root).is_none(), "reopening the same project keeps the refusal's card clean");

        // Closing and reopening reads the saved conversation, where the local refusal isn't kept:
        // the previous saved failure's tally belongs on its own card again.
        app.workspace = None;
        app.open_workspace(ws.clone());
        assert!(last_run_words(&app, &ws.root).is_some(), "the saved failure keeps its own tally");
        app.runs.stop_all();
    }

    /// Reopening reads usage saved since the first show and drops a stale live tally; a run this
    /// app owns would keep it.
    #[test]
    fn reopening_a_project_refreshes_its_saved_usage() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut old = RunUsage { attempt: 1, ..RunUsage::default() };
        old.add_turn(1_000, 0, false, Some(0.1), false);
        ProjectUsage::update(&ws.root, |u| {
            u.work_ms = 1_000;
            u.last_run = Some(old.clone());
        })
        .unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.usage.insert(ws.root.clone(), crate::usage::ProjectClock::load(&ws.root));
        assert_eq!(app.usage[&ws.root].saved.work_ms, 1_000);

        let mut newer = RunUsage { attempt: 2, ..RunUsage::default() };
        newer.add_turn(9_000, 3_000, false, Some(0.25), false);
        ProjectUsage::update(&ws.root, |u| {
            u.work_ms = 2_000;
            u.last_run = Some(newer);
        })
        .unwrap();
        app.last_run.insert(ws.root.clone(), crate::usage::RunTally::from_saved(&old));
        app.open_workspace(ws.clone());

        let clock = &app.usage[&ws.root];
        assert_eq!(clock.saved.work_ms, 2_000, "the saved usage is read again");
        assert!(clock.since.is_none(), "no run is owned now");
        assert!(!app.last_run.contains_key(&ws.root), "the stale live tally is dropped");
        assert_eq!(last_run_words(&app, &ws.root).as_deref(), Some("This run used 12k tokens, about $0.25."));
    }

    /// A newer saved attempt replaces a live tally left from an earlier attempt.
    #[test]
    fn reopening_replaces_a_live_tally_with_a_newer_saved_attempt() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut old = RunUsage { attempt: 1, ..RunUsage::default() };
        old.add_turn(5, 5, false, Some(0.5), false);
        let old_attempt = ProjectUsage::update(&ws.root, |u| u.last_run = Some(old)).unwrap().expect("the old attempt");
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let mut live = crate::usage::RunTally::default();
        live.add_turn_at(5, 5, false, Some(0.5), false, Some(old_attempt));
        app.last_run.insert(ws.root.clone(), live);

        let mut saved = RunUsage { attempt: 2, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        let saved_attempt = ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap().expect("the saved attempt");
        assert_ne!(old_attempt, saved_attempt);

        app.open_workspace(ws.clone());
        assert!(!app.last_run.contains_key(&ws.root), "the newer saved attempt replaces the stale live tally");
        assert_eq!(last_run_words(&app, &ws.root).as_deref(), Some("This run used 12k tokens, about $0.25."));
    }

    /// A delayed TurnDone from an older attempt cannot supersede newer saved usage.
    #[test]
    fn reopening_rejects_a_delayed_turn_done_from_an_older_attempt() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut old = RunUsage { attempt: 1, ..RunUsage::default() };
        old.add_turn(5, 5, false, Some(0.5), false);
        let old_attempt = ProjectUsage::update(&ws.root, |u| u.last_run = Some(old)).unwrap().expect("the old attempt");

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        app.conversation_jobs.bookkeeping.push((ws.root.clone(), RunEvent::TurnUsage { attempt: Some(old_attempt) }));
        app.conversation_jobs.bookkeeping.push((
            ws.root.clone(),
            RunEvent::Agent(AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 7,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: Some(0.01),
                cost_is_estimate: false,
            }),
        ));

        let mut saved = RunUsage { attempt: 2, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        let saved_attempt = ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap().expect("the saved attempt");
        assert_ne!(old_attempt, saved_attempt);

        app.open_workspace(ws.clone());
        app.poll_run();
        assert!(!app.last_run.contains_key(&ws.root), "the delayed old event doesn't supersede newer saved usage");
        assert_eq!(last_run_words(&app, &ws.root).as_deref(), Some("This run used 12k tokens, about $0.25."));
    }

    /// A periodic UsageSaved is not a turn's result and must not identify a TurnDone: the live
    /// tally keeps no attempt, so reopening keeps the saved tally instead of an unclaimed live one.
    #[test]
    fn a_periodic_usage_save_does_not_identify_a_turn() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut saved = RunUsage { attempt: 3, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        app.conversation_jobs.bookkeeping.push((ws.root.clone(), RunEvent::UsageSaved { attempt: Some(3) }));
        app.conversation_jobs.bookkeeping.push((
            ws.root.clone(),
            RunEvent::Agent(AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 7,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: Some(0.01),
                cost_is_estimate: false,
            }),
        ));
        app.poll_run();
        let live = app.last_run.get(&ws.root).expect("the turn makes a live tally");
        assert_eq!(live.attempt(), None, "a periodic save didn't identify the turn");

        app.workspace = None;
        app.open_workspace(ws.clone());
        assert!(!app.last_run.contains_key(&ws.root), "the saved tally wins when the live one has no attempt");
    }

    /// A TurnUsage from an earlier turn doesn't identify a later turn whose own save was lost:
    /// that turn keeps no attempt, so the saved tally wins on reopen.
    #[test]
    fn a_turn_without_its_own_usage_save_does_not_reuse_an_earlier_one() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut saved = RunUsage { attempt: 3, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        // The first turn's own save identifies it. Only the later turn's save is lost, so no event
        // identifies it; taking the first turn's attempt would wrongly keep the live tally.
        app.conversation_jobs.bookkeeping.push((ws.root.clone(), RunEvent::TurnUsage { attempt: Some(3) }));
        app.conversation_jobs.bookkeeping.push((
            ws.root.clone(),
            RunEvent::Agent(AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 7,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: Some(0.01),
                cost_is_estimate: false,
            }),
        ));
        app.poll_run();
        let live = app.last_run.get(&ws.root).expect("the first turn makes a live tally");
        assert_eq!(live.attempt(), Some(3), "the first turn's own save identifies it");

        app.conversation_jobs.bookkeeping.push((
            ws.root.clone(),
            RunEvent::Agent(AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 7,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: Some(0.01),
                cost_is_estimate: false,
            }),
        ));
        app.poll_run();
        let live = app.last_run.get(&ws.root).expect("the later turn stays in the live tally");
        assert_eq!(live.attempt(), None, "an earlier turn's result doesn't identify this one");

        app.workspace = None;
        app.open_workspace(ws.clone());
        assert!(!app.last_run.contains_key(&ws.root), "the saved tally wins when this turn has no attempt");
    }

    /// Two attempts with the same figures are still different attempts: the attempt id, not the
    /// tally's content, decides whether a live tally belongs to the saved run.
    #[test]
    fn reopening_distinguishes_two_attempts_with_the_same_figures() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut old = RunUsage { attempt: 1, ..RunUsage::default() };
        old.add_turn(5, 5, false, Some(0.5), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(old)).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let mut live = crate::usage::RunTally::default();
        live.add_turn_at(5, 5, false, Some(0.5), false, Some(1));
        app.last_run.insert(ws.root.clone(), live);

        let mut saved = RunUsage { attempt: 2, ..RunUsage::default() };
        saved.add_turn(5, 5, false, Some(0.5), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap();

        app.open_workspace(ws.clone());
        assert!(!app.last_run.contains_key(&ws.root), "the same figures from a newer attempt don't keep the old live tally");
    }

    /// A saved record from the same attempt with later turns replaces a stale live tally.
    #[test]
    fn reopening_uses_the_saved_figures_when_the_same_attempt_has_more_turns() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut saved = RunUsage { attempt: 1, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        saved.add_turn(1, 1, false, Some(0.01), false);
        ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let mut live = crate::usage::RunTally::default();
        live.add_turn_at(5, 5, false, Some(0.5), false, Some(1));
        app.last_run.insert(ws.root.clone(), live);

        app.open_workspace(ws.clone());
        assert!(!app.last_run.contains_key(&ws.root), "the saved record has a later turn this app never saw");
    }

    /// Reopening while this app owns the run keeps the live clock and tally, not the saved read.
    #[test]
    fn reopening_a_project_keeps_a_live_runs_usage() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let runs = rebuild::StandIns::new();
        let mut app = app_with_runs(&runs);
        app.runs.start(&app.hub, ws.clone(), RunOptions::default()).unwrap();

        let mut live = RunUsage::default();
        live.add_turn(5, 5, false, Some(0.5), false);
        app.usage.insert(
            ws.root.clone(),
            crate::usage::ProjectClock {
                saved: ProjectUsage { work_ms: 111, ..ProjectUsage::default() },
                since: Some(std::time::Instant::now()),
                unreadable: false,
            },
        );
        app.last_run.insert(ws.root.clone(), crate::usage::RunTally::from_saved(&live));
        ProjectUsage::update(&ws.root, |u| u.work_ms = 999).unwrap();

        app.open_workspace(ws.clone());
        assert_eq!(app.usage[&ws.root].saved.work_ms, 111, "the live clock isn't replaced");
        assert!(app.usage[&ws.root].since.is_some(), "the live timer is kept");
        assert!(app.last_run.contains_key(&ws.root), "the live tally is kept");
        app.runs.stop_all();
    }

    /// Pending completion bookkeeping is counted before deciding whether the live tally is old,
    /// so the session sees the turn once and the newer live tally is kept.
    #[test]
    fn reopening_processes_pending_completion_before_keeping_the_live_tally() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let mut saved = RunUsage { attempt: 1, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        let saved_attempt = ProjectUsage::update(&ws.root, |u| u.last_run = Some(saved)).unwrap().expect("the saved attempt");

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(ws.clone());
        let mut live = RunUsage::default();
        live.add_turn(5, 5, false, Some(0.5), false);
        app.last_run.insert(ws.root.clone(), crate::usage::RunTally::from_saved(&live));
        app.conversation_jobs.bookkeeping.push((ws.root.clone(), RunEvent::TurnUsage { attempt: Some(saved_attempt) }));
        app.conversation_jobs.bookkeeping.push((
            ws.root.clone(),
            RunEvent::Agent(AgentEvent::TurnDone {
                backend: "stand-in".into(),
                input_tokens: 7,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: Some(0.01),
                cost_is_estimate: false,
            }),
        ));

        app.open_workspace(ws.clone());
        app.poll_run();
        assert_eq!((app.session_usage.input_tokens, app.session_usage.output_tokens), (7, 2), "the bookkeeping turn is counted once");
        let live = app.last_run.get(&ws.root).expect("the newer live tally is kept after bookkeeping");
        assert!(live.words().is_some_and(|words| words.contains("19 tokens")), "{:?}", live.words());
    }

    /// A same-project reopen keeps the workspace the early poll refreshed, not the sidebar clone.
    #[test]
    fn reopening_the_same_project_keeps_the_refreshed_workspace() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "Make notes", TargetRef::None).unwrap();
        let stale = ws.clone();
        Workspace::open(&ws.root).unwrap().set_person(|m| m.note = "fresh".into()).unwrap();

        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(stale.clone());
        app.conversation_jobs.bookkeeping.push((ws.root.clone(), RunEvent::Finished { ok: true, message: "done".into(), paused: false }));
        app.open_workspace(stale);

        assert_eq!(app.workspace.as_ref().unwrap().manifest.note, "fresh", "the refreshed workspace isn't replaced by the stale sidebar clone");
    }

    /// A stopped run's events queued after the early poll are drained before its live tally is
    /// invalidated, even when a queued run starts during that poll.
    #[test]
    fn reopening_drains_bookkeeping_queued_after_the_early_poll() {
        use craft_anything_engine::workspace::{ProjectUsage, RunUsage};

        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
        let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
        let fake = std::sync::Arc::new(rebuild::StandIns::new());
        let mut app = app_with_runs(&fake);
        let b_root = b.root.clone();
        let fake_in = fake.clone();
        let mut starter = fake.starter();
        app.runs = rebuild::RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
            let run = starter(hub, ws.clone(), opts)?;
            if ws.root == b_root {
                fake_in.send(
                    &ws.root,
                    RunEvent::Agent(AgentEvent::TurnDone {
                        backend: "stand-in".into(),
                        input_tokens: 7,
                        output_tokens: 2,
                        tokens_unknown: false,
                        cost_usd: Some(0.01),
                        cost_is_estimate: false,
                    }),
                );
                fake_in.finish(&ws.root);
            }
            Ok(run)
        }));
        app.runs.start(&app.hub, a.clone(), RunOptions::default()).unwrap();
        app.runs.start(&app.hub, b.clone(), RunOptions::default()).unwrap();
        let mut saved = RunUsage { attempt: 1, ..RunUsage::default() };
        saved.add_turn(9_000, 3_000, false, Some(0.25), false);
        let saved_attempt = ProjectUsage::update(&b.root, |u| u.last_run = Some(saved)).unwrap().expect("the saved attempt");
        let mut live = RunUsage::default();
        live.add_turn(5, 5, false, Some(0.5), false);
        app.last_run.insert(b.root.clone(), crate::usage::RunTally::from_saved(&live));
        app.conversation_jobs.bookkeeping.push((b.root.clone(), RunEvent::TurnUsage { attempt: Some(saved_attempt) }));
        fake.finish(&a.root);
        app.workspace = Some(a.clone());

        app.open_workspace(b.clone());
        app.poll_run();
        assert_eq!((app.session_usage.input_tokens, app.session_usage.output_tokens), (7, 2), "the late bookkeeping turn is counted once");
        let live = app.last_run.get(&b.root).expect("the drained live tally is kept because it is newer");
        assert!(live.words().is_some_and(|words| words.contains("19 tokens")), "{:?}", live.words());
        app.runs.stop_all();
    }

    #[test]
    fn a_queued_start_failure_is_not_replaced_by_a_previous_runs_snapshot() {
        use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
        for via_answer in [false, true] {
            let d = tempfile::tempdir().unwrap();
            let a = Workspace::create(d.path(), "Alpha", "Make Alpha", TargetRef::None).unwrap();
            let b = Workspace::create(d.path(), "Beta", "Make Beta", TargetRef::None).unwrap();
            let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
            let backend =
                BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "claude-code".into(), base_url: None, ssh_host: None, enabled: true };
            let mut cfg = AiConfig::default();
            cfg.upsert(BackendEntry { config: backend, options: Default::default() });
            app.hub.save_config(&cfg).unwrap();
            app.settings.build.parallel = 1;
            let runs = rebuild::StandIns::new();
            let mut starter = runs.starter();
            let mut started_a = false;
            app.runs = rebuild::RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
                if ws.manifest.name == "Alpha" {
                    if started_a {
                        return Err(craft_anything_engine::evidence::ToolError::invalid("Queued start refused."));
                    }
                    started_a = true;
                }
                starter(hub, ws, opts)
            }));
            app.runs.start(&app.hub, a.clone(), RunOptions::default()).unwrap();
            runs.finish(&a.root);
            app.poll_run();
            let previous = app.runs.get(&a.root).unwrap().started();
            app.runs.start(&app.hub, b.clone(), RunOptions::default()).unwrap();
            assert!(matches!(app.runs.start(&app.hub, a.clone(), RunOptions::default()), Ok(Started::Queued { .. })));
            app.open_workspace(a.clone());
            assert!(app.conversation_jobs.reading.is_some());
            let answer = if via_answer {
                let inbox = Inbox::new(a.inbox_dir());
                let id = inbox.post(RequestKind::Question, "Which colour?", "", Vec::new(), true, None).unwrap();
                app.answer_request(&id, Answer { text: Some("Blue".into()), ..Default::default() }, "Blue".into());
                let job = app.conversation_jobs.answers[&(a.root.clone(), id)];
                Some(wait_for_job(&mut app, job))
            } else {
                None
            };
            runs.finish(&b.root);
            if let Some(answer) = answer {
                app.handle_done(answer);
            }
            app.poll_run();
            assert_eq!(app.runs.get(&a.root).unwrap().started(), previous, "the failed start retains the previous run");
            settle_conversation(&mut app);
            assert!(app.state.feed.iter().any(|item| matches!(item, FeedItem::Error { message, .. } if message.contains("Queued start refused"))));
        }
    }

    /// Every item used to be drawn on every frame, so a long conversation made each frame slow
    /// (#2448). What needs the items out of view still gets them, and nothing moves.
    #[test]
    fn a_long_conversation_draws_what_is_in_view() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Game", "Make a game", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.workspace = Some(ws);
        app.state.screen = Screen::Project;
        app.state.feed.push(FeedItem::Plan(Vec::new()));
        for i in 0..200 {
            app.state.feed.push(FeedItem::Agent { text: format!("Answer {i} with some `code` in it."), streaming: false });
            app.state.feed.push(FeedItem::Work { tools: vec![(format!("tool_{i}"), Some(true)); 3], notes: Vec::new() });
        }
        let ctx = egui::Context::default();
        CraftApp::setup_context(&ctx);
        // How many widgets the frame made, and the text it showed with where each piece is.
        let mut frame = |events: Vec<egui::Event>, remove_first: bool| {
            if remove_first {
                app.state.feed.remove(0);
            }
            let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, Vec2::new(1280.0, 820.0)));
            let mut out = ctx.run_ui(egui::RawInput { screen_rect, events, ..Default::default() }, |ui| app.show(ui));
            out.textures_delta.clear();
            let shown: Vec<_> = out
                .shapes
                .iter()
                .filter_map(|s| match &s.shape {
                    egui::Shape::Text(t) => Some((t.galley.text().to_string(), t.pos.x.round(), t.pos.y.round())),
                    _ => None,
                })
                .filter(|(text, ..)| text.contains("tool ") || text.starts_with("Answer"))
                .collect();
            (ctx.viewport(|v| v.prev_pass.widgets.layers().map(|(_, w)| w.len()).sum::<usize>()), shown)
        };
        for _ in 0..8 {
            frame(Vec::new(), false);
        }
        let (in_view, shown) = frame(Vec::new(), false);
        assert!(!shown.is_empty());
        let key = |key| egui::Event::Key { key, physical_key: None, pressed: true, repeat: false, modifiers: egui::Modifiers::NONE };
        // Keyboard navigation can go to any item.
        let (all, shown_whole) = frame(vec![key(egui::Key::Tab)], false);
        assert!(in_view * 5 < all, "{in_view} of {all} widgets");
        assert_eq!(shown, shown_whole, "what's in view stays where it is");
        ctx.memory_mut(|m| m.stop_text_input());
        assert!(frame(Vec::new(), false).0 * 5 < all);
        // A folded checklist is replaced: what follows it moves up, and keeps its own heights.
        frame(Vec::new(), true);
        frame(Vec::new(), false);
        let (_, shown) = frame(Vec::new(), false);
        assert_eq!(shown, frame(vec![key(egui::Key::Tab)], false).1);
        // A screen reader reads all of it.
        ctx.enable_accesskit();
        assert!(frame(Vec::new(), false).0 * 2 > all);
    }

    #[test]
    fn automatically_forwarded_notes_keep_their_saved_identities() {
        use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
        use craft_anything_platform::sync::Mutex;
        use std::sync::Arc;
        for opened in [true, false] {
            let d = tempfile::tempdir().unwrap();
            let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
            let engine = Arc::new(craft_anything_engine::Engine::new(craft_anything_engine::testing::session()));
            let mut app = crate::demo::app(engine);
            let backend =
                BackendConfig { name: "Agent".into(), kind: BackendKind::AgentCli, model: "claude-code".into(), base_url: None, ssh_host: None, enabled: true };
            app.backends = vec![backend.clone()];
            let mut cfg = AiConfig::default();
            cfg.upsert(BackendEntry { config: backend, options: Default::default() });
            app.hub.save_config(&cfg).unwrap();
            let fake = rebuild::StandIns::new();
            let mut start = fake.starter();
            let seen = Arc::new(Mutex::new(Vec::new()));
            let requests = seen.clone();
            app.runs = rebuild::RunSet::new(1).with_starter(Box::new(move |hub, ws, opts| {
                requests.lock().unwrap().push((opts.message.clone(), opts.carried_notes.clone()));
                start(hub, ws, opts)
            }));
            if opened {
                app.open_workspace(ws.clone());
            }
            app.runs.start(&app.hub, ws.clone(), RunOptions::default()).unwrap();
            let mut left = rebuild::notes::Left {
                text: "Make the header blue".into(),
                shown: "Use this blue".into(),
                pictures: vec![ws.root.join("blue.png")],
                added: None,
            };
            let id = app.runs.get(&ws.root).unwrap().add_note(left.text.clone(), left.shown.clone(), left.pictures.clone());
            left.added = Some(app.runs.get(&ws.root).unwrap().waiting().into_iter().find(|note| note.id == id).unwrap().added);
            fake.finish(&ws.root);
            app.poll_run();
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 2, "the waiting note starts a follow-up");
            assert_eq!(seen[1].0.as_deref(), Some(left.text.as_str()));
            assert_eq!(seen[1].1, [rebuild::notes::Carried { id, note: left }]);
        }
    }

    /// Counting again after a reset reads the new record but keeps a running build's clock.
    #[test]
    fn a_reset_keeps_a_running_builds_clock() {
        let d = tempfile::tempdir().unwrap();
        std::fs::write(d.path().join(craft_anything_engine::workspace::USAGE_FILE), b"{ not json").unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let mut clock = crate::usage::ProjectClock::load(d.path());
        clock.saved_again(d.path(), true);
        app.usage.insert(d.path().to_path_buf(), clock);
        std::thread::sleep(std::time::Duration::from_millis(30));
        let before = app.usage[d.path()].elapsed();
        craft_anything_engine::workspace::ProjectUsage::reset(d.path()).unwrap();
        app.usage_reset(Ok(serde_json::json!({"project": d.path()})));
        let clock = &app.usage[d.path()];
        assert!(clock.working() && !clock.unreadable, "the new record is read");
        assert!(clock.elapsed() >= before, "the build's time so far isn't lost");
    }

    #[test]
    fn the_app_starts_with_the_persons_settings_while_the_engine_is_busy() {
        let engine = crate::demo::engine(craft_anything_engine::Mode::Beginner, true);
        engine.session().settings.deep_mode = true;
        let (held, release) = (std::sync::mpsc::channel(), std::sync::mpsc::channel::<()>());
        let busy = {
            let engine = engine.clone();
            std::thread::spawn(move || {
                let _lock = engine.session();
                let _ = held.0.send(());
                let _ = release.1.recv_timeout(std::time::Duration::from_millis(300));
            })
        };
        held.1.recv().unwrap();
        let app = crate::demo::app(engine);
        busy.join().unwrap();
        assert!(app.settings.deep_mode, "a busy engine at startup must not mean default settings");
        drop(release.0);
    }

    /// Send pressed while a picture is still being pasted: the message waits for it and goes with it,
    /// instead of going without it and leaving the picture for the next message.
    #[test]
    fn a_message_sent_while_a_picture_is_pasted_waits_for_it() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let root = ws.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        app.state.screen = Screen::Project;
        let shot = d.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (project, files) = (Some(root.clone()), vec![shot.clone()]);
        let job = app.jobs.spawn("Paste pictures", false, move |_| {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(10));
            Ok(Done::Pasted { project, files, refused: None })
        });
        app.pending_paste = Some(PendingPaste { job, root, send: false, attached: false });
        // While it's read, it's the one paste: another Ctrl+V waits (`paste_pictures` checks this).
        assert!(app.pasting().is_some_and(|p| p.job == job));
        app.state.project_input = "Like this".into();
        app.send_message();
        assert_eq!(app.state.project_input, "Like this", "it waits for the picture");
        go.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.pending_paste.is_some() && std::time::Instant::now() < deadline {
            app.take_finished_jobs();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(app.state.project_input.is_empty() && app.state.project_attachments.is_empty(), "the message went");
        assert!(app.jobs.running().any(|j| j.title == "Attach pictures"), "with its picture");
        assert!(app.pasting().is_none(), "a next paste can start");
    }

    /// A video goes in the project's prompt box under its own limit: one over 100 MB is refused
    /// by name, one over a picture's 20 MB is attached, and the message goes with it.
    #[test]
    fn a_video_is_attached_up_to_100_mb_and_sent_with_the_message() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let root = ws.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        app.state.screen = Screen::Project;
        let wait = |app: &mut CraftApp, done: &dyn Fn(&CraftApp) -> bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
            while !done(app) && std::time::Instant::now() < deadline {
                app.take_finished_jobs();
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        };
        let long = d.path().join("long.mov");
        std::fs::File::create(&long).unwrap().set_len(100 * 1024 * 1024 + 1).unwrap();
        app.attach(vec![long]);
        wait(&mut app, &|a| !a.state.toasts.is_empty());
        assert!(app.state.toasts.iter().any(|(t, error)| *error && t.contains("long.mov") && t.contains("videos up to 100 MB")), "{:?}", app.state.toasts);
        assert!(app.state.project_attachments.is_empty(), "a refused video isn't attached");

        let clip = d.path().join("bug.mp4");
        std::fs::File::create(&clip).unwrap().set_len(30 * 1024 * 1024).unwrap();
        let shot = d.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();
        app.attach(vec![clip.clone(), shot.clone()]);
        wait(&mut app, &|a| a.state.project_attachments.len() == 2);
        assert_eq!(app.state.project_attachments, vec![clip, shot], "a 30 MB video is within its limit");
        app.state.project_input = "It crashes here".into();
        app.send_message();
        let sent =
            |a: &CraftApp| a.state.feed.iter().any(|f| matches!(f, FeedItem::User(t) if t.text() == "It crashes here\n(1 picture and 1 video attached)"));
        wait(&mut app, &sent);
        assert!(sent(&app), "{:?}", app.state.feed);
        assert!(root.join("attachments/video-1.mp4").is_file(), "the video is kept in the project like a picture");
        assert!(root.join("attachments/picture-1.png").is_file());
    }

    /// Checking a Make picture finishes after the person opened a project: it still belongs to the
    /// Make draft, not the project.
    #[test]
    fn a_make_picture_checked_after_opening_a_project_stays_in_the_draft() {
        let pic = PathBuf::from("shot.png");
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.state.screen = Screen::Project;
        app.pictures_checked(vec![pic.clone()], None, PictureTarget::Make);
        assert_eq!(app.state.make.pictures, vec![pic]);
    }

    /// Taking a note back restores the pictures saved with it, even if they have since grown past
    /// the size a new attachment may be; sending checks the size again.
    #[test]
    fn a_taken_back_note_restores_its_saved_pictures_without_the_size_guard() {
        let d = tempfile::tempdir().unwrap();
        let big = d.path().join("big.png");
        std::fs::File::create(&big).unwrap().set_len(20 * 1024 * 1024 + 1).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.restore_attachments(vec![big.clone()]);
        assert_eq!(app.state.project_attachments, vec![big]);
    }

    /// Send waits for the picture-size checks for the prompt box; once they pass, the message
    /// goes with the picture instead of leaving it for the next message.
    #[test]
    fn sending_while_pictures_are_checked_waits_for_them() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        app.state.screen = Screen::Project;
        let shot = d.path().join("shot.png");
        std::fs::write(&shot, b"\x89PNG\r\n\x1a\n").unwrap();
        app.attach(vec![shot]);
        app.state.project_input = "Like this".into();
        app.send_message();
        assert_eq!(app.state.project_input, "Like this", "it waits for the picture check");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.state.feed.iter().any(|f| matches!(f, FeedItem::User(t) if t.text().contains("Like this") && t.text().contains("1 picture attached")))
            && std::time::Instant::now() < deadline
        {
            app.take_finished_jobs();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.state.feed.iter().any(|f| matches!(f, FeedItem::User(t) if t.text().contains("Like this") && t.text().contains("1 picture attached"))),
            "{:?}",
            app.state.feed
        );
    }

    /// A Send waiting on one project's checks is not sent in another project, and is not lost when
    /// that project is opened again.
    #[test]
    fn a_waiting_send_stays_with_its_project_when_another_opens() {
        let d = tempfile::tempdir().unwrap();
        let a = Workspace::create(&d.path().join("a"), "Alpha", "A notes app", TargetRef::None).unwrap();
        let b = Workspace::create(&d.path().join("b"), "Beta", "A notes app", TargetRef::None).unwrap();
        let ra = a.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(a.clone());
        app.state.screen = Screen::Project;
        app.pending_attach_checks.insert(ra.clone(), 1);
        app.state.project_input = "For A".into();
        app.send_message();
        assert!(app.send_after_checks.contains(&ra));

        app.open_workspace(b.clone());
        app.state.project_input = "For B".into();
        app.send_message();
        assert_eq!(app.state.project_input, "", "B sends without waiting for A's check");
        let pic = d.path().join("shot.png");
        std::fs::write(&pic, b"\x89PNG\r\n\x1a\n").unwrap();
        app.pictures_checked(vec![pic], None, PictureTarget::Attach(Some(ra.clone())));
        assert!(app.send_after_checks.contains(&ra), "A's Send is kept");
        assert!(app.state.project_attachments.is_empty(), "B's box is untouched");

        app.open_workspace(a);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !app.state.feed.iter().any(|f| matches!(f, FeedItem::User(t) if t.text().contains("For A") && t.text().contains("1 picture attached")))
            && std::time::Instant::now() < deadline
        {
            app.take_finished_jobs();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(
            app.state.feed.iter().any(|f| matches!(f, FeedItem::User(t) if t.text().contains("For A") && t.text().contains("1 picture attached"))),
            "{:?}",
            app.state.feed
        );
    }

    /// A refused picture clears Send's wait and leaves the message in the box.
    #[test]
    fn a_refused_picture_clears_the_waiting_send() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let root = ws.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        app.state.screen = Screen::Project;
        app.pending_attach_checks.insert(root.clone(), 1);
        app.state.project_input = "Like this".into();
        app.send_message();
        assert!(app.send_after_checks.contains(&root));
        app.pictures_checked(Vec::new(), Some("big.png".into()), PictureTarget::Attach(Some(root.clone())));
        assert!(!app.send_after_checks.contains(&root));
        assert_eq!(app.state.project_input, "Like this");
        assert!(app.state.project_attachments.is_empty());
    }

    /// Make Start waits for the Make size checks instead of starting without the pictures.
    #[test]
    fn make_start_waits_for_picture_checks() {
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.backends.push(craft_anything_ai::BackendConfig {
            name: "Claude Code".into(),
            kind: craft_anything_ai::BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        });
        app.builder = Some("Claude Code".into());
        app.state.make.request = "A notes app".into();
        app.pending_make_checks = 1;
        app.start_make();
        assert!(app.start_after_pictures.is_some());
        assert!(app.creating.is_none(), "it doesn't create the project yet");
        app.pending_make_checks = 0;
        app.start_after_pictures = None;
    }

    /// The check finishing starts the draft Start was pressed for, not whatever is in Make now.
    #[test]
    fn make_start_fires_the_draft_it_deferred() {
        let d = tempfile::tempdir().unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.settings.projects_dir = Some(d.path().join("projects"));
        app.backends.push(craft_anything_ai::BackendConfig {
            name: "Claude Code".into(),
            kind: craft_anything_ai::BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        });
        app.builder = Some("Claude Code".into());
        app.state.make.request = "A notes app".into();
        app.pending_make_checks = 1;
        app.start_make();
        assert!(app.start_after_pictures.is_some());
        let pic = d.path().join("shot.png");
        std::fs::write(&pic, b"\x89PNG\r\n\x1a\n").unwrap();
        app.pictures_checked(vec![pic], None, PictureTarget::Make);
        assert!(app.start_after_pictures.is_none());
        assert!(app.creating.is_some(), "it starts the retained draft");
    }

    /// Editing Make while Start waits cancels that Start; the new draft is not started.
    #[test]
    fn changing_the_make_draft_cancels_the_deferred_start() {
        let d = tempfile::tempdir().unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.settings.projects_dir = Some(d.path().join("projects"));
        app.backends.push(craft_anything_ai::BackendConfig {
            name: "Claude Code".into(),
            kind: craft_anything_ai::BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        });
        app.builder = Some("Claude Code".into());
        app.state.make.request = "A notes app".into();
        app.pending_make_checks = 1;
        app.start_make();
        app.state.make.request = "Something else".into();
        let pic = d.path().join("shot.png");
        std::fs::write(&pic, b"\x89PNG\r\n\x1a\n").unwrap();
        app.pictures_checked(vec![pic], None, PictureTarget::Make);
        assert!(app.start_after_pictures.is_none());
        assert!(app.creating.is_none(), "the changed draft isn't started");
    }

    /// A refused paste (over 20 MB) must not send the message waiting for it.
    #[test]
    fn a_refused_paste_does_not_send_the_waiting_message() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let root = ws.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        app.state.screen = Screen::Project;
        let big = d.path().join("big.png");
        std::fs::File::create(&big).unwrap().set_len(20 * 1024 * 1024 + 1).unwrap();
        let (go, wait) = std::sync::mpsc::channel::<()>();
        let (project, files) = (Some(root.clone()), vec![big]);
        let job = app.jobs.spawn("Paste pictures", false, move |_| {
            let _ = wait.recv_timeout(std::time::Duration::from_secs(10));
            Ok(Done::Pasted { project, files, refused: Some("big.png".into()) })
        });
        app.pending_paste = Some(PendingPaste { job, root, send: false, attached: false });
        app.state.project_input = "Like this".into();
        app.send_message();
        assert_eq!(app.state.project_input, "Like this", "it waits for the picture");
        go.send(()).unwrap();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while app.pending_paste.is_some() && std::time::Instant::now() < deadline {
            app.take_finished_jobs();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert_eq!(app.state.project_input, "Like this", "the refused picture leaves the message in the box");
        assert!(app.state.project_attachments.is_empty());
        assert!(app.pasting().is_none(), "a next paste can start");
        assert!(app.state.toasts.iter().any(|(t, error)| *error && t.contains("20 MB")), "{:?}", app.state.toasts);
        assert!(!app.jobs.running().any(|j| j.title == "Attach pictures"), "nothing was sent");
    }

    /// A paste read while the person went Home goes nowhere, though the project is still the
    /// open one: it would land in a prompt box nobody can see.
    #[test]
    fn a_paste_reaches_a_project_only_while_its_screen_shows() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let root = ws.root.clone();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.open_workspace(ws);
        let shot = vec![PathBuf::from("pasted-1.png")];
        app.state.screen = Screen::Home;
        app.pasted(Some(root.clone()), shot.clone(), None);
        assert!(app.state.project_attachments.is_empty());
        assert!(app.state.toasts.iter().any(|(t, error)| *error && t.contains("another screen")), "{:?}", app.state.toasts);
        app.state.screen = Screen::Project;
        app.pasted(Some(root), shot.clone(), None);
        assert_eq!(app.state.project_attachments, shot);
    }

    #[test]
    fn a_fix_that_names_a_command_offers_it() {
        let hint = craft_anything_ai::cli_agents::sign_in_hint("Not logged in").unwrap();
        assert_eq!(command_in(&hint), Some("claude auth login"));
        assert_eq!(command_in("Run `codex login` in a terminal."), Some("codex login"));
        for none in ["Try again later.", "Files go in `app/`.", "An `unclosed quote"] {
            assert_eq!(command_in(none), None, "{none}");
        }
    }

    #[test]
    fn events_fold_into_a_readable_feed() {
        let mut feed = Vec::new();
        let ev = |e| RunEvent::Agent(e);
        for e in [
            RunEvent::Step { step: Step::Build, text: "Building".into() },
            ev(AgentEvent::TextDelta { text: "Looking at ".into() }),
            ev(AgentEvent::TextDelta { text: "the page.".into() }),
            ev(AgentEvent::ToolStarted { call_id: "1".into(), tool: "Write".into(), input: serde_json::json!({}) }),
            ev(AgentEvent::ToolStarted { call_id: "2".into(), tool: "Bash".into(), input: serde_json::json!({}) }),
            ev(AgentEvent::ToolFinished { call_id: "1".into(), tool: "Write".into(), ok: true, summary: String::new(), evidence_id: None }),
            ev(AgentEvent::TextDelta { text: "Done.".into() }),
            RunEvent::Checked(CheckResult { similarity: Some(88.0), ..CheckResult::new(CheckResult::WEB_VISUAL, 1, true, "n") }),
            RunEvent::Finished { ok: true, message: "Ready".into(), paused: false },
        ] {
            apply(&mut feed, &e);
        }
        assert!(matches!(&feed[1], FeedItem::Agent { text, streaming: false } if text == "Looking at the page."));
        assert!(matches!(&feed[2], FeedItem::Work { tools, .. } if tools.len() == 2 && tools[0].1 == Some(true) && tools[1].1.is_none()));
        assert!(matches!(&feed[3], FeedItem::Agent { text, .. } if text == "Done."));
        assert!(matches!(&feed[4], FeedItem::Check(_)));
        assert_eq!(feed.len(), 5, "a successful finish adds nothing");
        apply(&mut feed, &ev(AgentEvent::Error { message: "x".into(), remediation: None, log: None }));
        apply(&mut feed, &RunEvent::Finished { ok: false, message: "x".into(), paused: false });
        assert_eq!(feed.iter().filter(|f| matches!(f, FeedItem::Error { .. })).count(), 1, "an explained failure isn't repeated");
        // A pause isn't a failure: a calm line, not an error card.
        apply(&mut feed, &RunEvent::Finished { ok: false, message: "Paused.".into(), paused: true });
        assert!(matches!(feed.last(), Some(FeedItem::Paused)));
        assert_eq!(feed.iter().filter(|f| matches!(f, FeedItem::Error { .. })).count(), 1, "a pause adds no error");
    }

    /// #2814: two checks of one round, and a retry's round after them, each get their own title.
    #[test]
    fn check_cards_in_one_round_have_different_titles() {
        let numbered = |check: &str, round, number| CheckResult { number, ..CheckResult::new(check, round, true, "n") };
        let compared = CheckResult { similarity: Some(88.0), ..numbered(CheckResult::WEB_VISUAL, 1, 2) };
        let cards = [numbered(CheckResult::BUILD, 1, 1), numbered("mechanics", 1, 2), numbered(CheckResult::BUILD, 2, 3)];
        let titles: Vec<String> = cards.iter().map(check_title).collect();
        assert_eq!(titles, ["Check 1", "Check 2", "Check 3"]);
        assert_eq!(check_title(&compared), "Check 2: about 88% like the original");
        // A result no manifest numbered keeps its round, as before.
        assert_eq!(check_title(&CheckResult::new(CheckResult::BUILD, 4, true, "n")), "Check 4");
    }

    /// #966: a newly created project appears in app.projects immediately so the sidebar lists it.
    #[test]
    fn created_project_appears_in_projects_list_immediately() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        assert!(app.projects.is_empty());
        app.created(ws.clone(), "A notes app".into(), "test-backend".into(), None, false, Vec::new());
        assert!(!app.projects.is_empty(), "project is added to app.projects immediately");
        assert_eq!(app.projects[0].root, ws.root);
    }

    /// #966: opening a project ensures it is listed in app.projects immediately.
    #[test]
    fn opening_project_adds_to_projects_list() {
        let d = tempfile::tempdir().unwrap();
        let ws = Workspace::create(d.path(), "Timer", "A timer app", TargetRef::None).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        assert!(app.projects.is_empty());
        app.open_workspace(ws.clone());
        assert!(!app.projects.is_empty(), "open project is listed in app.projects");
        assert_eq!(app.projects[0].root, ws.root);
    }

    /// An attached folder keeps its saved settings, and its typed request starts the run as a
    /// follow-up instead of being dropped.
    #[test]
    fn an_attached_project_starts_with_the_typed_request() {
        use craft_anything_ai::{AiConfig, BackendConfig, BackendEntry, BackendKind};
        let d = tempfile::tempdir().unwrap();
        let mut ws = Workspace::create(d.path(), "Notes", "A notes app", TargetRef::None).unwrap();
        ws.set_person(|m| {
            m.builder = Some("Local".into());
            m.asset_budget_usd = 42.0;
            m.generate_assets = true;
        })
        .unwrap();
        ws.manifest.stack = "Godot".into();
        ws.save().unwrap();
        let mut original = craft_anything_ai::rebuild::feed::load_for_write(&ws);
        original.clear();
        original.push(FeedItem::User(UserItem::Text("earlier message".into())));
        craft_anything_ai::rebuild::feed::save(&ws.root, &mut original).unwrap();
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        let local = BackendConfig {
            name: "Local".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "qwen3:8b".into(),
            // Nothing listens there: the run only has to start and write its feed.
            base_url: Some("http://127.0.0.1:0/v1".into()),
            ssh_host: None,
            enabled: true,
        };
        app.backends = vec![local.clone()];
        let mut cfg = AiConfig::default();
        cfg.upsert(BackendEntry { config: local, options: Default::default() });
        app.hub.save_config(&cfg).unwrap();
        // "Off" isn't a backend: the attached project must use the builder it saved instead.
        app.created(ws.clone(), "add a jump".into(), "Off".into(), None, true, feed::for_display(&ws));
        assert!(app.state.feed.iter().any(|i| matches!(i, FeedItem::User(u) if u.text() == "earlier message")), "the saved feed is kept: {:?}", app.state.feed);
        assert!(app.state.feed.iter().any(|i| matches!(i, FeedItem::User(u) if u.text() == "add a jump")), "the new request is appended: {:?}", app.state.feed);
        let saved_feed = craft_anything_ai::rebuild::feed::load(&ws);
        assert!(
            saved_feed.iter().any(|i| matches!(i, FeedItem::User(u) if u.text() == "add a jump")),
            "the run recorded the request in the feed: {saved_feed:?}"
        );
        let feed = app.runs.get_mut(&ws.root).expect("the run started").feed_now();
        assert!(feed.iter().any(|i| matches!(i, FeedItem::User(u) if u.text() == "add a jump")), "the typed request is the run's follow-up: {feed:?}");
        let saved = Workspace::open(&ws.root).unwrap().manifest;
        assert_eq!(saved.builder.as_deref(), Some("Local"), "the saved builder is kept");
        assert_eq!(saved.asset_budget_usd, 42.0, "the saved budget is kept");
        assert!(saved.generate_assets, "the saved asset setting is kept");
        assert_eq!(saved.stack, "Godot", "the saved stack is kept");
        app.runs.stop_all();
    }
}

#[cfg(test)]
mod one_line_tests {
    use super::one_line;

    /// #666: a header title is one short line; the first line of a note, cut at 90 characters.
    #[test]
    fn a_header_title_is_the_first_line_cut_short() {
        assert_eq!(one_line("  Reading the code  \nmore"), "Reading the code");
        assert_eq!(one_line("\n\nSecond\n"), "Second");
        assert_eq!(one_line(""), "");
        let long = "x".repeat(200);
        let cut = one_line(&long);
        assert_eq!(cut.chars().count(), 91, "90 characters and an ellipsis");
        assert!(cut.ends_with('…'));
        let spaced = format!("{} tail", "a".repeat(89));
        assert_eq!(one_line(&spaced), format!("{}…", "a".repeat(89)), "a cut never leaves a space before the ellipsis");
    }
}
