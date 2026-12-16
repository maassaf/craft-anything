//! The Craft Anything engine: one session, one registry of tools, one way in.
//!
//! The desktop UI, the CLI, the MCP server and the built-in AI agent all call [`Engine::call`]
//! with a tool id and JSON params. The engine checks availability and consent, runs the tool,
//! records the evidence it returns, and turns any escaped panic into an error.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]

pub mod ai_requests;
pub mod clean_room;

/// Tools an agent app may be told to approve on its own side (Codex's `approval_mode`), because
/// we limit each one ourselves, so approving it there skips nothing: `rebuild_start` asks the
/// person (`Effects::needs_consent`), and the asset tools run only when the person turned on
/// generated assets for the project, within its budget, asking before going over it (#1464).
/// Everything else keeps the app's own policy; a test in the AI crate checks each is registered.
pub const AGENT_APP_PREAPPROVED_TOOLS: &[&str] = &["rebuild_start", ASSETS_SPENDING_TOOLS[0], ASSETS_SPENDING_TOOLS[1]];

/// The tools that spend the person's money on generated assets, within the project's budget.
pub const ASSETS_SPENDING_TOOLS: [&str; 2] = ["assets_image_generate", "assets_model_generate"];

/// Tools that merge `config.toml` themselves against the session's current snapshot (`ai_model_set`
/// via `save_agent_selection`, `settings_set` via `read_for_merge_save`). Skipping the pre-call
/// reload lets them detect stale, damaged or newer on-disk settings and refuse the save without
/// mutating the session.
const OWN_SETTINGS_MERGE_TOOLS: &[&str] = &["ai_model_set", "settings_set"];
pub mod failure_log;
pub mod feed;
pub mod inbox;
pub mod journal;
pub mod mechanics;
pub mod outputs;
pub mod pins;
pub mod plugins;
pub mod project;
pub mod questions;
pub mod registry;
pub mod self_test;
pub mod session;
pub mod settings;
pub mod target;
#[doc(hidden)]
pub mod testing;
pub mod tool;
pub mod tool_list;
pub mod toolchains;
pub mod tools;
pub mod versioned;
pub mod wasm_plugins;
pub mod workspace;

pub use craft_anything_evidence as evidence;
pub use registry::Registry;
pub use session::Session;
pub use settings::{Mode, Settings};
pub use target::{Target, TargetKind};
pub use tool::{AGENT_ENV, Caller, CancelToken, CliRunMode, Ctx, Effects, Progress, Requires, ToolOutput, ToolSpec, Toolset, agent_env_value, cli_run_mode};

use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::{Mutex, MutexGuard};
use serde_json::Value;
use std::sync::PoisonError;

/// Whether the caller has the user's consent for a tool that runs code or changes a device.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Consent {
    /// Not asked: the engine refuses consent-gated tools unless the project or settings allow them.
    #[default]
    NotAsked,
    /// The user approved this one call.
    Granted,
}

/// Options for one call.
pub struct CallOptions<'a> {
    pub caller: Caller,
    pub consent: Consent,
    pub cancel: CancelToken,
    pub progress: &'a tool::ProgressFn,
}

fn no_progress(_: Progress) {}

impl CallOptions<'static> {
    pub fn new(caller: Caller) -> Self {
        CallOptions { caller, consent: Consent::NotAsked, cancel: CancelToken::default(), progress: &no_progress }
    }
}

impl<'a> CallOptions<'a> {
    pub fn with_consent(mut self, consent: Consent) -> Self {
        self.consent = consent;
        self
    }

    pub fn with_cancel(mut self, cancel: CancelToken) -> Self {
        self.cancel = cancel;
        self
    }

    pub fn with_progress<'b>(self, progress: &'b tool::ProgressFn) -> CallOptions<'b> {
        CallOptions { caller: self.caller, consent: self.consent, cancel: self.cancel, progress }
    }
}

/// Why a tool can't run right now, in words a beginner understands, plus how to fix it.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Availability {
    pub available: bool,
    pub reason: Option<String>,
    pub remediation: Option<String>,
}

impl Availability {
    fn ok() -> Self {
        Availability { available: true, reason: None, remediation: None }
    }

    pub(crate) fn no(reason: impl Into<String>, remediation: impl Into<String>) -> Self {
        Availability { available: false, reason: Some(reason.into()), remediation: Some(remediation.into()) }
    }
}

/// The engine. Cheap to share behind an `Arc`.
pub struct Engine {
    registry: Registry,
    session: Mutex<Session>,
    /// Sign-in evidence that couldn't reach the ledger because Stop came while another tool held
    /// the session, with the project root it belongs to. Taken in whenever the session is next
    /// locked (see [`Engine::settle`]). Locked only briefly, and never while waiting for the session.
    pending: Mutex<Vec<(Option<std::path::PathBuf>, craft_anything_evidence::Evidence)>>,
    /// The project root the session showed the last time it was locked. Read when the session is busy
    /// (see [`Engine::shown_project_root`]).
    shown_root: Mutex<Option<std::path::PathBuf>>,
    /// The engine this one works beside ([`Engine::for_a_run`]).
    app: Option<std::sync::Weak<Engine>>,
    /// The asset keys this engine and the runs beside it spend from, once a run loaded them. Kept
    /// outside every session's lock, so a key saved or removed through any of them reaches the rest
    /// at their next tool call, and nobody waits for a busy session to say so (#943 review).
    asset_keys: AssetKeysCell,
}

type AssetKeysCell = std::sync::Arc<KeysCell>;

/// The asset keys in use, and a lock that loads take in turn, so the keychain is read outside
/// the lock every tool call takes and a slow load still can't land after a newer one.
#[derive(Default)]
struct KeysCell {
    loading: Mutex<()>,
    keys: Mutex<Option<std::sync::Arc<tools::asset_tools::AssetKeys>>>,
}

/// A handle to the engine a tool runs in, for tools that start work which calls back into it (a
/// rebuild run). Only set on engines made with [`Engine::shared`]; it never keeps the engine alive.
pub struct EngineRef(pub std::sync::Weak<Engine>);

impl Engine {
    pub fn new(session: Session) -> Self {
        Engine {
            registry: Registry::with_all_tools(),
            session: Mutex::new(session),
            pending: Mutex::new(Vec::new()),
            shown_root: Mutex::new(None),
            app: None,
            asset_keys: AssetKeysCell::default(),
        }
    }

    /// The engine as most apps use it: shared, with tools from higher layers (`extra`, e.g. the
    /// AI layer's rebuild tools) registered next to the engine's own, and an [`EngineRef`] in the
    /// session so those tools can reach it. A duplicate id keeps the engine's own tool.
    pub fn shared(session: Session, extra: Vec<ToolSpec>) -> std::sync::Arc<Engine> {
        Engine::shared_with(session, extra, Vec::new())
    }

    /// [`Engine::shared`] plus tools defined at run time (a plugin's, an external MCP server's):
    /// owned names and a JSON schema, served by a function that can tell them apart by
    /// [`Ctx::tool`]. Invalid or duplicate ones are skipped and logged.
    pub fn shared_with(session: Session, extra: Vec<ToolSpec>, runtime: Vec<registry::RuntimeTool>) -> std::sync::Arc<Engine> {
        let mut tools = tools::all();
        tools.extend(extra);
        std::sync::Arc::new_cyclic(|me| {
            let mut session = session;
            session.ext.insert(std::sync::Arc::new(EngineRef(me.clone())));
            Engine {
                registry: Registry::new(tools).with_runtime(runtime),
                session: Mutex::new(session),
                pending: Mutex::new(Vec::new()),
                shown_root: Mutex::new(None),
                app: None,
                asset_keys: AssetKeysCell::default(),
            }
        })
    }

    /// An engine of its own for work whose tools point its session at one project: the same tools,
    /// with a session that takes on the person's changes here before each tool call
    /// ([`Session::follow`]). It's what lets two API-key builds work at once. Never waits: while
    /// this session is busy (a tool starting the run holds it), the run starts from `busy` (the
    /// saved settings) and catches up at its first tool call that finds this one free.
    pub fn for_a_run(self: &std::sync::Arc<Self>, busy: impl FnOnce() -> Session) -> std::sync::Arc<Engine> {
        let session = self.try_session().map(|s| s.for_a_run()).unwrap_or_else(busy);
        let (registry, asset_keys) = (self.registry.clone(), self.asset_keys.clone());
        std::sync::Arc::new_cyclic(|me| {
            let mut session = session;
            session.ext.insert(std::sync::Arc::new(EngineRef(me.clone())));
            Engine {
                registry,
                session: Mutex::new(session),
                pending: Mutex::new(Vec::new()),
                shown_root: Mutex::new(None),
                app: Some(std::sync::Arc::downgrade(self)),
                asset_keys,
            }
        })
    }

    /// Load the asset keys this engine and the runs beside it spend from, and use them in
    /// `session` (this engine's, which the caller holds). Loads take turns, so keys read before a
    /// change can't land after it; tool calls don't wait for `read` (the keychain can be slow).
    pub fn load_asset_keys(
        &self,
        session: &mut Session,
        read: impl FnOnce() -> tools::asset_tools::AssetKeys,
    ) -> std::sync::Arc<tools::asset_tools::AssetKeys> {
        let turn = self.asset_keys.loading.lock().unwrap_or_else(PoisonError::into_inner);
        turn.label("Read the asset keys");
        let keys = std::sync::Arc::new(read());
        *self.asset_keys.keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(keys.clone());
        session.ext.insert(keys.clone());
        keys
    }

    /// A run here (or beside this engine) loaded asset keys.
    pub fn asset_keys_loaded(&self) -> bool {
        self.asset_keys.keys.lock().unwrap_or_else(PoisonError::into_inner).is_some()
    }

    /// The engine this one works beside, if it was made with [`Engine::for_a_run`].
    pub fn app(&self) -> Option<std::sync::Arc<Engine>> {
        self.app.as_ref().and_then(std::sync::Weak::upgrade)
    }

    pub fn registry(&self) -> &Registry {
        &self.registry
    }

    /// Reload `config.toml` if it changed on disk, and for a per-run engine
    /// ([`Engine::for_a_run`]) pull the app session's latest settings.
    pub fn reload_settings_if_changed(&self) {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        self.settle(&mut session);
        self.sync_settings(&mut session);
    }

    /// Reload `config.toml` if changed on disk, and for a per-run engine pull the app session's
    /// latest settings without blocking on a busy app session. Returns whether `session` followed
    /// the app (always `true` when there is no parent app).
    fn sync_settings(&self, session: &mut Session) -> bool {
        match self.app() {
            Some(app) => match app.try_session() {
                Some(mut app) => {
                    app.reload_settings_if_changed();
                    session.follow(&app);
                    true
                }
                None => {
                    session.reload_settings_if_changed();
                    false
                }
            },
            None => {
                session.reload_settings_if_changed();
                true
            }
        }
    }

    /// Lock the session (recovering from a poisoned lock rather than cascading a panic).
    #[track_caller]
    pub fn session(&self) -> MutexGuard<'_, Session> {
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        self.settle(&mut session);
        session
    }

    /// The root of the project open now, without waiting for a tool that holds the session (a long
    /// job can hold it for minutes). When the session is busy, this is the root it showed the last
    /// time it was locked. A project switched during one hold shows only at the next lock.
    pub fn shown_project_root(&self) -> Option<std::path::PathBuf> {
        match self.try_session() {
            Some(session) => session.project_root(),
            None => self.shown_root.lock().unwrap_or_else(PoisonError::into_inner).clone(),
        }
    }

    /// Try to lock without blocking (the UI uses this so a long tool never freezes a frame).
    #[track_caller]
    pub fn try_session(&self) -> Option<MutexGuard<'_, Session>> {
        let mut session = match self.session.try_lock() {
            Ok(g) => g,
            Err(std::sync::TryLockError::Poisoned(p)) => p.into_inner(),
            Err(std::sync::TryLockError::WouldBlock) => return None,
        };
        self.settle(&mut session);
        Some(session)
    }

    /// Take pending sign-in evidence into `session`'s ledger when it belongs to the project open
    /// now (or to no project, with none open). Evidence for another project is already in that
    /// project's store, so it's dropped from memory here, not recorded in the wrong ledger.
    fn settle(&self, session: &mut Session) {
        let pending = std::mem::take(&mut *self.pending.lock().unwrap_or_else(PoisonError::into_inner));
        let open = session.project_root();
        *self.shown_root.lock().unwrap_or_else(PoisonError::into_inner) = open.clone();
        for (root, ev) in pending {
            if root == open
                && let Err(e) = session.record(ev)
            {
                log::warn!("couldn't record a stopped sign-in's evidence: {}", e.message);
            }
        }
    }

    pub fn availability(&self, spec: &ToolSpec, session: &Session) -> Availability {
        if let Some(no) = clean_room::availability(spec.id, session.clean_room()) {
            return no;
        }
        match spec.requires {
            Requires::Nothing => Availability::ok(),
            Requires::Target => {
                if session.active_id().is_some() {
                    Availability::ok()
                } else {
                    Availability::no("Nothing is open yet.", "Open a file, app or folder first.")
                }
            }
            Requires::Ghidra => {
                if !session.clean_room() {
                    let st = session.settings.ghidra_status();
                    if st.state.usable() {
                        Availability::ok()
                    } else {
                        // The verdict looked up once, so the words can't describe another state.
                        let (reason, remediation) = tools::deep::why_not_ghidra(&st);
                        Availability::no(reason, remediation)
                    }
                } else {
                    Availability::no("This needs Deep mode (with Ghidra), and you're in Clean room mode.", "Turn on Deep mode in the title bar or Settings.")
                }
            }
            Requires::Engine(id) => match session.settings.engine_path(id) {
                Some(_) => Availability::ok(),
                None => {
                    let (reason, remediation) = session.settings.engine_not_found(id);
                    Availability::no(reason, remediation)
                }
            },
            Requires::Os(hosts) => {
                if hosts.contains(&std::env::consts::OS) {
                    Availability::ok()
                } else {
                    let names = hosts.iter().map(|h| match *h {
                        "macos" => "macOS",
                        "windows" => "Windows",
                        "linux" => "Linux",
                        other => other,
                    });
                    let names = names.collect::<Vec<_>>().join(" or ");
                    Availability::no(
                        format!("This needs {names} and is not available on this host ({}).", craft_anything_evidence::host_triple()),
                        format!("Run it on {names}."),
                    )
                }
            }
        }
    }

    /// Run a tool by id. When a project is open, the call is appended to its journal.
    pub fn call(&self, id: &str, params: Value, opts: CallOptions<'_>) -> Result<ToolOutput, ToolError> {
        let started = std::time::Instant::now();
        let logged_params = journal::bounded(&params);
        let caller = opts.caller;
        let mut journal_at = JournalAt::Live;
        let result = self.call_inner(id, params, opts, &mut journal_at);
        let outcome = match &result {
            Ok(ToolOutput::Evidence(ev)) => serde_json::json!({"ok": true, "evidence_id": ev.id}),
            Ok(ToolOutput::Value(_)) => serde_json::json!({"ok": true}),
            Err(e) => serde_json::json!({"ok": false, "error_code": e.code, "error": e.message}),
        };
        let mut entry = serde_json::json!({"tool": id, "caller": caller, "params": logged_params, "duration_ms": started.elapsed().as_millis() as u64});
        if let (Some(m), serde_json::Value::Object(o)) = (entry.as_object_mut(), outcome) {
            m.extend(o);
        }
        match journal_at {
            JournalAt::Live => self.journal("tool_call", entry),
            // Written without the session: the call may have been stopped while another tool holds it.
            JournalAt::Project(Some(root)) => journal::append(&root, "tool_call", entry),
            JournalAt::Project(None) => {}
        }
        result
    }

    /// Append an entry to the open project's journal (no-op without a project). Never fails.
    pub fn journal(&self, kind: &str, entry: Value) {
        let root = self.session().project.as_ref().map(|p| p.root.clone());
        if let Some(root) = root {
            journal::append(&root, kind, entry);
        }
    }

    fn call_inner(&self, id: &str, params: Value, opts: CallOptions<'_>, journal_at: &mut JournalAt) -> Result<ToolOutput, ToolError> {
        let spec = *self.registry.get(id).ok_or_else(|| {
            ToolError::invalid(format!("No tool named {id}")).with_remediation("List tools with `craft-anything-cli commands` or the command palette.")
        })?;
        // Stop works while waiting for the session, and a holder that looks stuck is an error here,
        // not a wait forever. Tools are long jobs: the label says so (they have their own deadlines).
        let cancel = opts.cancel.clone();
        let mut session = match self.session.lock_unless(&|| cancel.is_cancelled()) {
            Ok(g) => {
                let mut g = g.unwrap_or_else(PoisonError::into_inner);
                self.settle(&mut g);
                g
            }
            Err(craft_anything_platform::sync::GaveUp::Stopped) => return Err(ToolError::cancelled()),
            Err(craft_anything_platform::sync::GaveUp::Stuck(why)) => {
                return Err(ToolError::new(ErrorCode::TimedOut, format!("{} couldn't start because another part of the app is stuck.", spec.title))
                    .with_remediation("Restart the app; your work is kept.")
                    .with_details(serde_json::json!({"lock": why})));
            }
        };
        session.label(spec.id);
        // Never waits: if the app's session is busy, this call still checks disk for external
        // settings changes, except for approvals (below), which it can't check without the app.
        // Tools in `OWN_SETTINGS_MERGE_TOOLS` skip this pre-call reload because they merge
        // `config.toml` against the session's own snapshot and must reject stale or damaged files
        // without mutating the session.
        let followed = if OWN_SETTINGS_MERGE_TOOLS.contains(&spec.id) {
            match self.app() {
                Some(app) => app.try_session().map(|app| session.follow(&app)).is_some(),
                None => true,
            }
        } else {
            self.sync_settings(&mut session)
        };
        let settings_rev_before = session.settings_rev();
        let unsynced_before = (self.app().is_some() && session.followed_app_settings_rev().is_none()).then(|| session.settings.clone());
        if let Some(keys) = self.asset_keys.keys.lock().unwrap_or_else(PoisonError::into_inner).clone() {
            session.ext.insert(keys);
        }
        if session.clean_room() && !clean_room::allows(spec.id) {
            return Err(clean_room::refusal(spec.id));
        }
        let avail = self.availability(&spec, &session);
        if !avail.available {
            let code = match spec.requires {
                Requires::Target => ErrorCode::NotFound,
                // A missing external engine (adb, frida, Ghidra…) is a provider problem, not a
                // capability the build lacks; agents branch on this to offer an install. The
                // handler says the same for Ghidra (`NotUsed::error_code`).
                Requires::Engine(_) | Requires::Ghidra => ErrorCode::EngineMissing,
                _ => ErrorCode::FeatureMissing,
            };
            let mut err = ToolError::new(code, avail.reason.unwrap_or_default());
            err.remediation = avail.remediation;
            if matches!(spec.requires, Requires::Os(_)) {
                err = err.with_details(serde_json::json!({"reason": "wrong_os", "tool": spec.id}));
            }
            return Err(err);
        }
        if spec.effects.needs_consent() && opts.consent != Consent::Granted {
            // Approvals last seen aren't approvals now: the person may have turned asking back on.
            let allowed = followed && (!session.settings.ask_before_running || session.project.as_ref().is_some_and(|p| p.is_allowed(spec.id)));
            if !allowed {
                return Err(ToolError::new(ErrorCode::ConsentRequired, format!("{} runs code or changes a device, so it needs your OK first.", spec.title))
                    .with_remediation("Approve it when asked, or allow it for this project in Settings.")
                    .with_details(serde_json::json!({"tool": spec.id})));
            }
        }
        // A model sometimes writes a number or a boolean as text (`"limit": "200"`): where the
        // tool's schema says the value is one, it's read as one rather than refused. A builder
        // used to retry the refused call until the run was out of room (#1825).
        let params = tool::params_as_schema(&self.registry.input_schema(&spec), params);
        let run = spec.run;
        let invoke = |session: &mut Session| {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let mut ctx = Ctx { tool: spec.id, session, cancel: opts.cancel.clone(), progress: opts.progress, caller: opts.caller };
                run(&mut ctx, params)
            }))
        };
        if spec.id == tools::site_sign_in::SIGN_IN_TOOL {
            // Sign-in needs launch settings, not exclusive access to the person's live session.
            let mut isolated = Session::isolated(&session.config_dir());
            isolated.settings = session.settings.clone();
            isolated.deep_for_run = session.deep_for_run;
            // The window may stay open while the person opens another project: what it saved
            // belongs to the project it was started from.
            let started_in = session.project.clone();
            *journal_at = JournalAt::Project(started_in.as_ref().map(|p| p.root.clone()));
            drop(session);
            let output = Self::finished(spec.id, spec.title, invoke(&mut isolated))?;
            self.record_sign_in(spec.id, &output, started_in.as_ref(), &cancel)?;
            return Ok(output);
        }
        let output = Self::finished(spec.id, spec.title, invoke(&mut session))?;
        if let ToolOutput::Evidence(ev) = &output {
            session.record((**ev).clone())?;
        }
        // Push the run's saved settings back only when the app session has not saved or reloaded
        // settings since this run last synced with it (or, when never synced, after strict disk
        // reconciliation). Keep the run's session guard held across the non-blocking app push so
        // the accepted app revision is always recorded before another caller can lock this run.
        if session.settings_rev() != settings_rev_before {
            if let Some(before) = unsynced_before {
                session.remember_unsynced_app_base(before);
            }
            if let Some(app) = self.app()
                && let Some(mut app_session) = app.try_session()
            {
                let expected_app_rev = session.followed_app_settings_rev();
                if let Some(new_rev) =
                    app_session.apply_saved_settings(session.settings.clone(), session.settings_stamp(), expected_app_rev, session.unsynced_app_base())
                {
                    session.advance_followed_app_settings_rev(expected_app_rev, new_rev);
                }
            }
        }
        drop(session);
        Ok(output)
    }

    /// A tool's own result, or its panic as an error (logged) instead of a crash.
    fn finished(id: &str, title: &str, result: std::thread::Result<Result<ToolOutput, ToolError>>) -> Result<ToolOutput, ToolError> {
        match result {
            Ok(r) => r,
            Err(panic) => {
                let what = panic.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| panic.downcast_ref::<String>().cloned()).unwrap_or_default();
                log::error!("tool {id} panicked: {what}");
                Err(ToolError::internal(format!("{title} hit a bug and stopped safely. Your work is kept. ({what})")))
            }
        }
    }

    /// Record a finished sign-in's evidence in the project it started in. The live session is
    /// waited for only until Stop; then, or when another project is open by now, the evidence goes
    /// straight to the starting project's store, so a saved profile is never left unrecorded.
    fn record_sign_in(&self, tool: &'static str, output: &ToolOutput, started_in: Option<&project::Project>, cancel: &CancelToken) -> Result<(), ToolError> {
        let ToolOutput::Evidence(ev) = output else { return Ok(()) };
        let root = started_in.map(|p| &p.root);
        if let Ok(guard) = self.session.lock_unless(&|| cancel.is_cancelled()) {
            let mut session = guard.unwrap_or_else(PoisonError::into_inner);
            self.settle(&mut session);
            session.label(tool);
            if session.project.as_ref().map(|p| &p.root) == root {
                return session.record((**ev).clone());
            }
            // Another project is open now: its ledger isn't where this belongs.
            return started_in.map_or(Ok(()), |project| project.store_evidence(ev));
        }
        // Stopped while another tool holds the session: keep it on disk now and in the ledger later.
        if let Some(project) = started_in {
            project.store_evidence(ev)?;
        }
        self.pending.lock().unwrap_or_else(PoisonError::into_inner).push((root.cloned(), (**ev).clone()));
        Ok(())
    }
}

/// Where [`Engine::call`] journals a call: the live session's project, or one fixed when the call
/// started (a sign-in that ran without holding the session).
enum JournalAt {
    Live,
    Project(Option<std::path::PathBuf>),
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Replace only the browser callback; authorization and dispatch remain the real path.
    fn sign_in_engine(run: tool::ToolFn) -> std::sync::Arc<Engine> {
        let mut session = crate::testing::session();
        session.settings.engines.tools.chromium = Some(std::env::current_exe().unwrap());
        let mut specs = tools::all();
        specs.iter_mut().find(|s| s.id == tools::site_sign_in::SIGN_IN_TOOL).unwrap().run = run;
        std::sync::Arc::new(Engine {
            registry: Registry::new(specs),
            session: Mutex::new(session),
            pending: Mutex::new(Vec::new()),
            shown_root: Mutex::new(None),
            app: None,
            asset_keys: AssetKeysCell::default(),
        })
    }

    #[test]
    fn sign_in_wait_leaves_session_available_and_records_even_after_stop() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
            mpsc,
        };
        use std::time::{Duration, Instant};
        fn waiting(ctx: &mut Ctx<'_>, _: Value) -> Result<ToolOutput, ToolError> {
            assert!(ctx.session.settings.deep_mode);
            assert!(ctx.session.settings.engines.tools.chromium.is_some());
            assert!(ctx.session.project.is_none());
            assert!(ctx.session.ext.get::<EngineRef>().is_none());
            ctx.report(None, "waiting for the person");
            assert!(ctx.cancel.is_cancelled());
            ctx.session.settings.deep_mode = false;
            let forget = tools::site_sign_in::specs().into_iter().find(|s| s.id == tools::site_sign_in::SIGN_OUT_TOOL).unwrap();
            (forget.run)(ctx, serde_json::json!({"url": "https://example.com"}))
        }
        let e = sign_in_engine(waiting);
        let config = e.session().config_dir();
        let release = Arc::new(AtomicBool::new(false));
        let gate = release.clone();
        let (started, entered) = mpsc::channel();
        let cancel = CancelToken::default();
        let stop = cancel.clone();
        let worker = e.clone();
        let sign_in = std::thread::spawn(move || {
            let progress = move |_: Progress| {
                started.send(()).unwrap();
                let deadline = Instant::now() + Duration::from_secs(10);
                while !gate.load(Ordering::Acquire) && Instant::now() < deadline {
                    std::thread::park_timeout(Duration::from_millis(5));
                }
            };
            worker.call(
                tools::site_sign_in::SIGN_IN_TOOL,
                Value::Null,
                CallOptions::new(Caller::Cli).with_consent(Consent::Granted).with_cancel(cancel).with_progress(&progress),
            )
        });
        let waiting = entered.recv_timeout(Duration::from_secs(5));
        let worker = e.clone();
        let (sent, received) = mpsc::channel();
        let other = std::thread::spawn(move || {
            let result = worker.call("core_session_show", Value::Null, CallOptions::new(Caller::Cli));
            let _ = sent.send(result);
        });
        let concurrent = received.recv_timeout(Duration::from_secs(2));
        stop.cancel();
        release.store(true, Ordering::Release);
        let output = sign_in.join().unwrap().unwrap();
        other.join().unwrap();
        waiting.unwrap();
        concurrent.expect("another tool must complete before sign-in is released").unwrap();
        let ToolOutput::Evidence(ev) = output else { panic!("expected saved evidence") };
        let session = e.session();
        assert_eq!(session.config_dir(), config);
        assert!(session.settings.deep_mode, "the snapshot must not overwrite live settings");
        assert_eq!(session.ledger().filter(|record| record.id == ev.id).count(), 1);
    }

    /// A sign-in held at its window until `gate` opens; it then returns sign-out evidence.
    fn gated_sign_in(
        e: &std::sync::Arc<Engine>,
        cancel: CancelToken,
        gate: std::sync::Arc<std::sync::atomic::AtomicBool>,
    ) -> (std::thread::JoinHandle<Result<ToolOutput, ToolError>>, std::sync::mpsc::Receiver<()>) {
        let (started, entered) = std::sync::mpsc::channel();
        let worker = e.clone();
        let handle = std::thread::spawn(move || {
            let progress = move |_: Progress| {
                let _ = started.send(());
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !gate.load(std::sync::atomic::Ordering::Acquire) && std::time::Instant::now() < deadline {
                    std::thread::park_timeout(std::time::Duration::from_millis(5));
                }
            };
            worker.call(
                tools::site_sign_in::SIGN_IN_TOOL,
                Value::Null,
                CallOptions::new(Caller::Cli).with_consent(Consent::Granted).with_cancel(cancel).with_progress(&progress),
            )
        });
        (handle, entered)
    }

    fn signs_out(ctx: &mut Ctx<'_>, _: Value) -> Result<ToolOutput, ToolError> {
        ctx.report(None, "waiting for the person");
        let forget = tools::site_sign_in::specs().into_iter().find(|s| s.id == tools::site_sign_in::SIGN_OUT_TOOL).unwrap();
        (forget.run)(ctx, serde_json::json!({"url": "https://example.com"}))
    }

    fn journalled_sign_ins(root: &std::path::Path) -> usize {
        journal::days(root)
            .iter()
            .flat_map(|d| journal::read_day(root, d))
            .filter(|entry| entry.to_string().contains(tools::site_sign_in::SIGN_IN_TOOL))
            .count()
    }

    #[test]
    fn the_project_root_is_read_without_waiting_for_a_busy_session() {
        let dir = tempfile::tempdir().unwrap();
        let a = project::Project::create(&dir.path().join("a"), "A", project::Purpose::default()).unwrap();
        let e = std::sync::Arc::new(Engine::new(crate::testing::session()));
        e.session().project = Some(a.clone());
        let held = e.session();
        let (tx, rx) = std::sync::mpsc::channel();
        let other = e.clone();
        std::thread::spawn(move || {
            let _ = tx.send(other.shown_project_root());
        });
        let got = rx.recv_timeout(std::time::Duration::from_secs(5));
        drop(held);
        assert_eq!(got.expect("the read waited for the session").as_deref(), Some(a.root.as_path()));
    }

    /// Review of #1459: another project opened while the window is open doesn't get the sign-in's record.
    #[test]
    fn sign_in_records_in_the_project_it_started_in() {
        use std::sync::{Arc, atomic::AtomicBool};
        let dirs = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        let a = project::Project::create(&dirs.0.path().join("a"), "A", project::Purpose::default()).unwrap();
        let b = project::Project::create(&dirs.1.path().join("b"), "B", project::Purpose::default()).unwrap();
        let e = sign_in_engine(signs_out);
        e.session().project = Some(a.clone());
        let gate = Arc::new(AtomicBool::new(false));
        let (sign_in, entered) = gated_sign_in(&e, CancelToken::default(), gate.clone());
        entered.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
        e.session().project = Some(b.clone());
        gate.store(true, std::sync::atomic::Ordering::Release);
        let ToolOutput::Evidence(ev) = sign_in.join().unwrap().unwrap() else { panic!("expected evidence") };
        assert!(a.load_evidence(&ev.id).is_ok(), "the starting project keeps the record");
        assert!(b.load_evidence(&ev.id).is_err(), "the project opened meanwhile doesn't get it");
        assert!(e.session().evidence(&ev.id).is_none(), "nor its ledger");
        assert_eq!((journalled_sign_ins(&a.root), journalled_sign_ins(&b.root)), (1, 0));
    }

    /// Review of #1459: Stop ends the wait for a session another tool holds; the record is still kept.
    #[test]
    fn a_stopped_sign_in_does_not_wait_for_a_busy_session_and_keeps_its_record() {
        use std::sync::{Arc, atomic::AtomicBool};
        let dir = tempfile::tempdir().unwrap();
        let a = project::Project::create(&dir.path().join("a"), "A", project::Purpose::default()).unwrap();
        for with_project in [true, false] {
            let e = sign_in_engine(signs_out);
            if with_project {
                e.session().project = Some(a.clone());
            }
            let gate = Arc::new(AtomicBool::new(false));
            let cancel = CancelToken::default();
            let (sign_in, entered) = gated_sign_in(&e, cancel.clone(), gate.clone());
            entered.recv_timeout(std::time::Duration::from_secs(5)).unwrap();
            let busy = e.session();
            cancel.cancel();
            gate.store(true, std::sync::atomic::Ordering::Release);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !sign_in.is_finished() && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
            let finished = sign_in.is_finished();
            drop(busy);
            assert!(finished, "a stopped sign-in must not wait for the session (project: {with_project})");
            let ToolOutput::Evidence(ev) = sign_in.join().unwrap().unwrap() else { panic!("expected evidence") };
            if with_project {
                assert!(a.load_evidence(&ev.id).is_ok(), "the saved profile's evidence is kept");
                assert_eq!(journalled_sign_ins(&a.root), 1);
            }
            // Once the other tool lets go, the ledger has it too, once.
            let session = e.session();
            assert_eq!(session.ledger().filter(|r| r.id == ev.id).count(), 1, "project: {with_project}");
        }
    }

    /// A stopped sign-in's evidence waits for the project it started in, never another one.
    #[test]
    fn pending_sign_in_evidence_reaches_only_its_own_ledger() {
        let dir = tempfile::tempdir().unwrap();
        let a = project::Project::create(&dir.path().join("a"), "A", project::Purpose::default()).unwrap();
        let e = sign_in_engine(signs_out);
        let mut s = crate::testing::session();
        let ToolOutput::Evidence(ev) = signs_out(
            &mut Ctx { tool: tools::site_sign_in::SIGN_IN_TOOL, session: &mut s, cancel: CancelToken::default(), progress: &no_progress, caller: Caller::Cli },
            Value::Null,
        )
        .unwrap() else {
            panic!("expected evidence")
        };
        e.pending.lock().unwrap().push((Some(a.root.clone()), (*ev).clone()));
        assert!(e.session().evidence(&ev.id).is_none(), "no project is open: not this ledger");
        assert!(e.pending.lock().unwrap().is_empty(), "and it isn't kept waiting forever");
        e.session().project = Some(a.clone());
        e.pending.lock().unwrap().push((Some(a.root.clone()), (*ev).clone()));
        assert!(e.session().evidence(&ev.id).is_some(), "its own project is open: recorded");
    }

    /// #943 review: a run whose app session is busy can't see whether the person turned asking
    /// back on, so it doesn't run what needs consent on the approvals it last saw.
    #[test]
    fn a_run_asks_when_it_cant_read_the_apps_approvals() {
        let mut s = crate::testing::session();
        s.settings.ask_before_running = false;
        let app = Engine::shared(s, Vec::new());
        let run = app.for_a_run(crate::testing::session);
        let p = serde_json::json!({"program": std::env::temp_dir().join("no-such-program.exe")});
        let capture = || run.call("native_window_capture", p.clone(), CallOptions::new(Caller::Mcp));
        assert!(capture().unwrap_err().message.contains("isn't a program file"), "the app says not to ask: past consent");
        let busy = app.session();
        assert_eq!(capture().unwrap_err().code, ErrorCode::ConsentRequired, "the app's session is busy");
        drop(busy);
        assert!(capture().unwrap_err().message.contains("isn't a program file"), "and once it's free, as before");
    }

    #[test]
    fn isolated_sign_in_still_requires_consent_and_contains_panics() {
        fn broken(_: &mut Ctx<'_>, _: Value) -> Result<ToolOutput, ToolError> {
            panic!("stand-in browser bug");
        }
        let e = sign_in_engine(broken);
        let refused = e.call(tools::site_sign_in::SIGN_IN_TOOL, Value::Null, CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(refused.code, ErrorCode::ConsentRequired);
        let failed = e.call(tools::site_sign_in::SIGN_IN_TOOL, Value::Null, CallOptions::new(Caller::Cli).with_consent(Consent::Granted)).unwrap_err();
        assert_eq!(failed.code, ErrorCode::Internal);
        assert!(e.call("core_session_show", Value::Null, CallOptions::new(Caller::Cli)).is_ok());
    }

    #[test]
    fn unknown_tool_is_an_error_not_a_panic() {
        let e = Engine::new(crate::testing::session());
        let err = e.call("no_such_tool", Value::Null, CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadInput);
    }

    /// #841: Try again repeated "install a browser" for a person who had set a path to theirs.
    #[test]
    fn a_tool_says_when_the_path_set_for_its_engine_is_not_there() {
        let mut session = crate::testing::session();
        session.settings.engines.tools.chromium = Some("/nowhere/brave".into());
        let e = Engine::new(session);
        let err = e.call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Cli)).unwrap_err();
        assert_eq!(err.code, ErrorCode::EngineMissing);
        assert!(err.message.contains("isn't there") && err.message.contains("brave"), "{}", err.message);
    }

    /// Two API-key builds in one session wrote into whichever project started last.
    #[test]
    fn runs_with_their_own_engines_keep_to_their_own_projects() {
        use crate::inbox::InboxDir;
        use crate::workspace::{TargetRef, Workspace};
        let d = tempfile::tempdir().unwrap();
        let app = Engine::shared(crate::testing::session(), Vec::new());
        let start = |name: &str| {
            let ws = Workspace::create(d.path(), name, "A game", TargetRef::None).unwrap();
            let run = app.for_a_run(crate::testing::session);
            run.session().ext.insert(std::sync::Arc::new(InboxDir(ws.inbox_dir())));
            (ws, run)
        };
        let ((ws_a, a), (ws_b, b)) = (start("A"), start("B"));
        for (run, who) in [(&a, "a"), (&b, "b")] {
            run.call(
                "build_file_write",
                serde_json::json!({"path": "app/who.txt", "content": who}),
                CallOptions::new(Caller::Mcp).with_consent(Consent::Granted),
            )
            .unwrap();
        }
        assert_eq!(std::fs::read_to_string(ws_a.app_dir().join("who.txt")).unwrap(), "a");
        assert_eq!(std::fs::read_to_string(ws_b.app_dir().join("who.txt")).unwrap(), "b");
        assert!(app.session().ext.get::<InboxDir>().is_none(), "the app's session isn't pointed anywhere by them");
    }

    /// What the person changes in the app reaches a run that's working: settings, a removed key,
    /// and what they've allowed for its project.
    #[test]
    fn a_run_with_its_own_engine_takes_on_changes_made_in_the_app() {
        use crate::project::{Project, Purpose};
        use crate::tools::asset_tools::AssetKeys;
        let d = tempfile::tempdir().unwrap();
        let project = Project::create(d.path(), "A", Purpose::default()).unwrap();
        let app = Engine::shared(crate::testing::session(), Vec::new());
        let run = app.for_a_run(crate::testing::session);
        run.load_asset_keys(&mut run.session(), || AssetKeys([("fal".to_string(), "k-1".to_string())].into()));
        assert!(app.asset_keys_loaded(), "the app's engine goes by them too");
        assert!(std::sync::Arc::ptr_eq(&run.app().unwrap(), &app));
        let (mut with_app, mut with_run) = (project.clone(), project);
        with_app.meta.allowed_tools.clear();
        with_run.meta.allowed_tools.clear();
        app.session().project = Some(with_app);
        run.session().project = Some(with_run);

        let auto = !app.session().settings.auto_mode;
        {
            let mut s = app.session();
            s.settings.auto_mode = auto;
            app.load_asset_keys(&mut s, AssetKeys::default);
            s.project.as_mut().unwrap().meta.allowed_tools.push("some_tool".into());
        }
        let _ = run.call("core_session_show", Value::Null, CallOptions::new(Caller::Cli));
        let s = run.session();
        assert_eq!(s.settings.auto_mode, auto);
        assert_eq!(s.ext.get::<AssetKeys>().unwrap().get("fal"), None, "a removed key stops being spent");
        assert!(s.project.as_ref().unwrap().is_allowed("some_tool"));
    }

    /// A run keeps the mode it started in: Deep mode turned on in the app mustn't open the Deep
    /// tools to a Clean room run, nor Clean room close them on a Deep one midway.
    #[test]
    fn a_run_keeps_the_mode_it_started_in() {
        for deep in [false, true] {
            let mut s = crate::testing::session();
            s.settings.deep_mode = deep;
            let app = Engine::shared(s, Vec::new());
            let run = app.for_a_run(crate::testing::session);
            app.session().settings.deep_mode = !deep;
            let _ = run.call("core_session_show", Value::Null, CallOptions::new(Caller::Cli));
            let s = run.session();
            assert_eq!(s.settings.deep_mode, !deep, "the setting is still taken on");
            assert_eq!(s.clean_room(), !deep, "but not by the run");
        }
    }

    /// #2727: a setting written to config.toml by another process (the builder's MCP server) must
    /// reach the app's engine and its per-run checks without restarting the app.
    #[test]
    fn external_settings_set_reaches_app_run_checks() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.engines.only_configured = true;
        s.settings.engines.tools.chromium = Some("/nowhere/old-chromium".into());
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let app = Engine::shared(s, Vec::new());
        let run = app.for_a_run(|| Session::isolated(dir.path()));

        let before = run
            .call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Ui).with_consent(Consent::Granted))
            .unwrap_err();
        assert_eq!(before.code, ErrorCode::EngineMissing);
        assert!(before.message.contains("old-chromium"), "{}", before.message);

        // Simulate the separate `craft-anything-cli mcp` process running `settings_set`.
        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&mcp_session.settings_path());
        mcp_session.refresh_settings_stamp();
        let mcp = Engine::new(mcp_session);
        mcp.call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/new-chromium-browser"}), CallOptions::new(Caller::Mcp))
            .unwrap();

        let after = run
            .call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Ui).with_consent(Consent::Granted))
            .unwrap_err();
        assert_eq!(after.code, ErrorCode::EngineMissing);
        assert!(after.message.contains("new-chromium-browser"), "{}", after.message);
        assert!(!after.message.contains("old-chromium"), "{}", after.message);
        let app_s = app.session();
        assert_eq!(app_s.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
        assert!(app_s.settings.engines.only_configured, "runtime-only test flag survives reload");
    }

    /// #2727: `settings_set` called in-process on a per-run engine (an API builder) must not be
    /// reverted by the next call's `session.follow(&app)`, even on a same-tick same-length write.
    #[test]
    fn in_process_settings_set_on_run_is_not_reverted_by_follow() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.engines.only_configured = true;
        s.settings.engines.tools.chromium = Some("/nowhere/old-chromium".into());
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let app = Engine::shared(s, Vec::new());
        let run = app.for_a_run(|| Session::isolated(dir.path()));

        run.call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/new-chromium"}), CallOptions::new(Caller::Agent))
            .unwrap();

        let after = run
            .call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Ui).with_consent(Consent::Granted))
            .unwrap_err();
        assert_eq!(after.code, ErrorCode::EngineMissing);
        assert!(after.message.contains("new-chromium"), "{}", after.message);
        assert!(!after.message.contains("old-chromium"), "{}", after.message);
        assert_eq!(app.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium")));
    }

    /// Test tool that saves a chromium path into `config.toml` and reports progress while still
    /// holding the session lock.
    fn save_chromium_tool() -> ToolSpec {
        fn save_chromium(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
            let path = std::path::PathBuf::from(params["path"].as_str().unwrap());
            let mut next = ctx.session.settings.clone();
            next.engines.tools.chromium = Some(path);
            next.save_to(&ctx.session.settings_path())?;
            ctx.session.drop_site_browser_if_chromium_changed(&next);
            ctx.session.settings = next;
            ctx.session.refresh_settings_stamp();
            ctx.report(None, "saved");
            Ok(ToolOutput::Value(serde_json::json!({"ok": true})))
        }

        ToolSpec {
            id: "test_save_chromium",
            title: "Save chromium",
            summary: "Test tool that saves a chromium path.",
            beginner: "Test tool.",
            toolset: Toolset::Setup,
            effects: Effects::MUTATES_SESSION.union(Effects::WRITES_FILESYSTEM),
            requires: Requires::Nothing,
            input_schema: tool::empty_schema,
            run: save_chromium,
        }
    }

    /// A run's post-call settings push must not overwrite newer settings saved on the app session
    /// before the push arrives, while a push with no intervening app save (including a follow-up
    /// push after the run's own earlier push, even when another caller contends for the run lock
    /// during acknowledgment) must still be applied.
    #[test]
    fn stale_run_settings_push_does_not_overwrite_newer_app_settings() {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.deep_mode = true;
        s.settings.engines.only_configured = true;
        s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/init-brow"));
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();

        let app = Engine::shared(s, vec![save_chromium_tool()]);
        let run = app.for_a_run(|| Session::isolated(dir.path()));

        // Race: the run saves "/nowhere/run-older", and before its push reaches the app, the app
        // saves a different newer setting of the same length ("/nowhere/app-newer").
        let app_rev_after_app_save = std::sync::Arc::new(AtomicU64::new(0));
        let app_for_cb = app.clone();
        let rev_for_cb = app_rev_after_app_save.clone();
        let save_newer_in_app = move |_: Progress| {
            app_for_cb
                .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/app-newer"}), CallOptions::new(Caller::Ui))
                .unwrap();
            rev_for_cb.store(app_for_cb.session().settings_rev(), Ordering::Release);
        };
        run.call("test_save_chromium", serde_json::json!({"path": "/nowhere/run-older"}), CallOptions::new(Caller::Agent).with_progress(&save_newer_in_app))
            .unwrap();

        {
            let app_s = app.session();
            assert_eq!(
                app_s.settings.engines.tools.chromium,
                Some(PathBuf::from("/nowhere/app-newer")),
                "stale run push must not overwrite newer app settings"
            );
            assert_eq!(app_s.settings_rev(), app_rev_after_app_save.load(Ordering::Acquire), "skipped stale push must not bump app settings_rev");
        }
        // The run's next call follows the app's newer settings.
        let _ = run.call("core_session_show", Value::Null, CallOptions::new(Caller::Agent)).unwrap();
        assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/app-newer")));

        // Normal path with another caller contending for the run lock right as the tool finishes:
        // keeping the run guard held across the non-blocking app push guarantees the accepted app
        // revision is already recorded by the time any contender acquires the run lock.
        let contend_start = std::sync::Arc::new(std::sync::Barrier::new(2));
        let (run_t, app_t, contend_t) = (run.clone(), app.clone(), contend_start.clone());
        let contender = std::thread::spawn(move || {
            contend_t.wait();
            let busy_run = run_t.session();
            let app_s = app_t.try_session().expect("app session is free during run contention check");
            assert_eq!(app_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-fresh")), "app push completes before the run guard is released");
            assert_eq!(
                busy_run.followed_app_settings_rev(),
                Some(app_s.settings_rev()),
                "accepted app revision is recorded before any contender can lock the run"
            );
        });
        let trigger_contender = move |_: Progress| {
            contend_start.wait();
        };
        run.call("test_save_chromium", serde_json::json!({"path": "/nowhere/run-fresh"}), CallOptions::new(Caller::Agent).with_progress(&trigger_contender))
            .unwrap();
        contender.join().unwrap();
        assert_eq!(app.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-fresh")));
        // A periodic reload on the app seeing the same settings must cache the stamp without
        // invalidating the run's tracked app revision.
        app.reload_settings_if_changed();

        // Follow-up push while the app is briefly busy during pre-call sync (so `follow` cannot
        // run): the run sends the accepted revision and the app takes it.
        let locked = std::sync::Arc::new(std::sync::Barrier::new(2));
        let release = std::sync::Arc::new(std::sync::Barrier::new(2));
        let released = std::sync::Arc::new(std::sync::Barrier::new(2));
        let (app_t, locked_t, release_t, released_t) = (app.clone(), locked.clone(), release.clone(), released.clone());
        let holder = std::thread::spawn(move || {
            let busy = app_t.session();
            locked_t.wait();
            release_t.wait();
            drop(busy);
            released_t.wait();
        });
        locked.wait();
        let unblock_app = move |_: Progress| {
            release.wait();
            released.wait();
        };
        run.call("test_save_chromium", serde_json::json!({"path": "/nowhere/run-next2"}), CallOptions::new(Caller::Agent).with_progress(&unblock_app)).unwrap();
        holder.join().unwrap();
        assert_eq!(app.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-next2")));
    }

    /// A run started from disk while the app was busy (no parent revision) must still reconcile
    /// its save into the app when the app becomes free without having saved in between, even on an
    /// identical file stamp, while still rejecting pushes when the app saved newer settings.
    #[test]
    fn unsynced_run_reconciles_save_when_app_becomes_free_and_rejects_newer_app_save() {
        use std::path::PathBuf;
        use std::sync::atomic::{AtomicU64, Ordering};

        // Part 1: app is busy at startup and through pre-call sync, never saves, and becomes free
        // before the post-call push; the save is accepted and not reverted by the next `follow`.
        {
            let dir = tempfile::tempdir().unwrap();
            let mut s = Session::isolated(dir.path());
            s.settings.deep_mode = true;
            s.settings.engines.only_configured = true;
            s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/init-brow"));
            s.settings.save_to(&s.settings_path()).unwrap();
            s.refresh_settings_stamp();
            let path = s.settings_path();

            let app = Engine::shared(s, vec![save_chromium_tool()]);
            // Cache the initial file stamp on the app so a same-tick, same-length write would
            // otherwise be skipped by `reload_settings_if_changed`.
            app.reload_settings_if_changed();

            let locked = std::sync::Arc::new(std::sync::Barrier::new(2));
            let release = std::sync::Arc::new(std::sync::Barrier::new(2));
            let released = std::sync::Arc::new(std::sync::Barrier::new(2));
            let (app_t, locked_t, release_t, released_t) = (app.clone(), locked.clone(), release.clone(), released.clone());
            let holder = std::thread::spawn(move || {
                let busy = app_t.session();
                locked_t.wait();
                release_t.wait();
                drop(busy);
                released_t.wait();
            });
            locked.wait();

            let run = app.for_a_run(|| Session::for_a_run_from(Settings::load_from(&path), Some(dir.path().to_path_buf()), Some(true)));
            assert!(run.session().followed_app_settings_rev().is_none(), "run starts without parent revision while app is busy");

            let unblock_app = move |_: Progress| {
                release.wait();
                released.wait();
            };
            run.call("test_save_chromium", serde_json::json!({"path": "/nowhere/run-saved"}), CallOptions::new(Caller::Agent).with_progress(&unblock_app))
                .unwrap();
            holder.join().unwrap();

            {
                let app_s = app.session();
                assert_eq!(app_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-saved")));
                assert!(app_s.settings.engines.only_configured, "runtime-only flag is preserved");
                assert_eq!(run.session().followed_app_settings_rev(), Some(app_s.settings_rev()));
            }
            // Next call follows the app and keeps the run's saved setting.
            let _ = run.call("core_session_show", Value::Null, CallOptions::new(Caller::Agent)).unwrap();
            assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-saved")));
            assert_eq!(app.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/run-saved")));
        }

        // Part 2: app is busy at startup and through pre-call sync, then saves newer settings to
        // disk after the run saved; strict reconciliation sees disk differs and rejects the push.
        {
            let dir = tempfile::tempdir().unwrap();
            let mut s = Session::isolated(dir.path());
            s.settings.deep_mode = true;
            s.settings.engines.only_configured = true;
            s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/init-brow"));
            s.settings.save_to(&s.settings_path()).unwrap();
            s.refresh_settings_stamp();
            let path = s.settings_path();

            let app = Engine::shared(s, vec![save_chromium_tool()]);
            app.reload_settings_if_changed();

            let locked = std::sync::Arc::new(std::sync::Barrier::new(2));
            let release = std::sync::Arc::new(std::sync::Barrier::new(2));
            let released = std::sync::Arc::new(std::sync::Barrier::new(2));
            let (app_t, locked_t, release_t, released_t) = (app.clone(), locked.clone(), release.clone(), released.clone());
            let holder = std::thread::spawn(move || {
                let busy = app_t.session();
                locked_t.wait();
                release_t.wait();
                drop(busy);
                released_t.wait();
            });
            locked.wait();

            let run = app.for_a_run(|| Session::for_a_run_from(Settings::load_from(&path), Some(dir.path().to_path_buf()), Some(true)));
            let app_rev_after = std::sync::Arc::new(AtomicU64::new(0));
            let (app_cb, rev_cb) = (app.clone(), app_rev_after.clone());
            let app_saves_newer = move |_: Progress| {
                release.wait();
                released.wait();
                app_cb
                    .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/app-newer"}), CallOptions::new(Caller::Ui))
                    .unwrap();
                rev_cb.store(app_cb.session().settings_rev(), Ordering::Release);
            };
            run.call("test_save_chromium", serde_json::json!({"path": "/nowhere/run-older"}), CallOptions::new(Caller::Agent).with_progress(&app_saves_newer))
                .unwrap();
            holder.join().unwrap();

            let app_s = app.session();
            assert_eq!(app_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/app-newer")));
            assert_eq!(app_s.settings_rev(), app_rev_after.load(Ordering::Acquire));
            assert!(run.session().followed_app_settings_rev().is_none(), "rejected unsynced push leaves parent rev unset");
        }

        // Part 3: app's settings diverged while busy even though the run's save is last on disk;
        // strict reconciliation compares against the run's base and rejects the push.
        {
            let dir = tempfile::tempdir().unwrap();
            let mut s = Session::isolated(dir.path());
            s.settings.deep_mode = true;
            s.settings.engines.only_configured = true;
            s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/init-brow"));
            s.settings.save_to(&s.settings_path()).unwrap();
            s.refresh_settings_stamp();
            let path = s.settings_path();

            let app = Engine::shared(s, vec![save_chromium_tool()]);
            app.reload_settings_if_changed();

            let locked = std::sync::Arc::new(std::sync::Barrier::new(2));
            let release = std::sync::Arc::new(std::sync::Barrier::new(2));
            let released = std::sync::Arc::new(std::sync::Barrier::new(2));
            let app_rev_after = std::sync::Arc::new(AtomicU64::new(0));
            let (app_t, locked_t, release_t, released_t, rev_t) = (app.clone(), locked.clone(), release.clone(), released.clone(), app_rev_after.clone());
            let holder = std::thread::spawn(move || {
                let mut busy = app_t.session();
                locked_t.wait();
                release_t.wait();
                busy.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/app-newer"));
                busy.refresh_settings_stamp();
                rev_t.store(busy.settings_rev(), Ordering::Release);
                drop(busy);
                released_t.wait();
            });
            locked.wait();

            let run = app.for_a_run(|| Session::for_a_run_from(Settings::load_from(&path), Some(dir.path().to_path_buf()), Some(true)));
            let diverge_and_release = move |_: Progress| {
                release.wait();
                released.wait();
            };
            run.call(
                "test_save_chromium",
                serde_json::json!({"path": "/nowhere/run-older"}),
                CallOptions::new(Caller::Agent).with_progress(&diverge_and_release),
            )
            .unwrap();
            holder.join().unwrap();

            let app_s = app.session();
            assert_eq!(app_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/app-newer")));
            assert_eq!(app_s.settings_rev(), app_rev_after.load(Ordering::Acquire));
            assert!(run.session().followed_app_settings_rev().is_none());
        }
    }

    /// Reloading `deep_mode = true` from disk must not flip an already-started Clean room run.
    #[test]
    fn external_deep_mode_change_does_not_flip_clean_room_run() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.deep_mode = false;
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let app = Engine::shared(s, Vec::new());
        let run = app.for_a_run(|| Session::isolated(dir.path()));
        assert!(run.session().clean_room());

        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&mcp_session.settings_path());
        mcp_session.refresh_settings_stamp();
        Engine::new(mcp_session).call("settings_set", serde_json::json!({"key": "deep_mode", "value": true}), CallOptions::new(Caller::Mcp)).unwrap();

        run.reload_settings_if_changed();
        let _ = run.call("core_session_show", Value::Null, CallOptions::new(Caller::Ui)).unwrap();
        let run_s = run.session();
        assert!(run_s.settings.deep_mode, "the saved setting was reloaded");
        assert!(run_s.clean_room(), "the running Clean room build stays Clean room");
    }

    /// A malformed config.toml on disk leaves the current in-memory settings and the file untouched.
    #[test]
    fn malformed_config_toml_keeps_in_memory_settings_and_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.engines.only_configured = true;
        s.settings.engines.tools.chromium = Some("/nowhere/kept-chromium".into());
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let path = s.settings_path();
        let app = Engine::shared(s, Vec::new());

        let broken = b"not valid toml = = = [broken";
        std::fs::write(&path, broken).unwrap();
        app.reload_settings_if_changed();

        let err = app
            .call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Ui).with_consent(Consent::Granted))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::EngineMissing);
        assert!(err.message.contains("kept-chromium"), "{}", err.message);
        assert_eq!(app.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/kept-chromium")));
        assert_eq!(std::fs::read(&path).unwrap(), broken, "the file is neither overwritten nor moved aside");
    }

    /// #2756: pending UI edits that clear optional fields survive external changes to sibling
    /// fields and engine reloads, while a newer-version `config.toml` on disk is never overwritten.
    #[test]
    fn pending_ui_edit_clears_optional_field_and_preserves_newer_version_file() {
        use std::path::PathBuf;

        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.engines.only_configured = true;
        s.settings.ui_scale = Some(1.5);
        s.settings.engines.tools.adb = Some(PathBuf::from("/nowhere/old-adb"));
        s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/old-chromium"));
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let path = s.settings_path();
        let app = Engine::shared(s, Vec::new());
        let run = app.for_a_run(|| Session::isolated(dir.path()));

        // UI clears `ui_scale` and `engines.tools.adb` back to `None`.
        let base = app.session().settings.clone();
        let mut edited = base.clone();
        edited.ui_scale = None;
        edited.engines.tools.adb = None;
        app.session().record_ui_edits(&base, &edited);

        // External process changes sibling field `engines.tools.chromium` on disk.
        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&path);
        mcp_session.refresh_settings_stamp();
        Engine::new(mcp_session)
            .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/new-chromium"}), CallOptions::new(Caller::Mcp))
            .unwrap();

        // Engine sync reloads disk without restoring the cleared optional fields.
        run.reload_settings_if_changed();
        {
            let app_s = app.session();
            assert_eq!(app_s.settings.ui_scale, None);
            assert_eq!(app_s.settings.engines.tools.adb, None);
            assert_eq!(app_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/new-chromium")));
            assert!(app_s.settings.engines.only_configured);
        }

        // Saving merges the cleared fields onto disk and keeps the external sibling field.
        app.session().save_pending_ui_settings().unwrap();
        let on_disk = Settings::load_from(&path);
        assert_eq!(on_disk.ui_scale, None);
        assert_eq!(on_disk.engines.tools.adb, None);
        assert_eq!(on_disk.engines.tools.chromium, Some(PathBuf::from("/nowhere/new-chromium")));

        // A newer-version config.toml written externally must not be overwritten by a pending edit.
        let base2 = app.session().settings.clone();
        let mut edited2 = base2.clone();
        edited2.language = "fr".into();
        app.session().record_ui_edits(&base2, &edited2);
        let newer = "version = 99\nlanguage = \"ja\"\nfuture_flag = true\n";
        std::fs::write(&path, newer).unwrap();
        let err = app.session().save_pending_ui_settings().unwrap_err();
        assert_eq!(err.code, ErrorCode::BadSettings);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    }

    /// A child run that followed the app's pending UI edit must keep that pending overlay when the
    /// parent app is busy and the run falls back to reloading disk, without relaxing the
    /// busy-parent consent check.
    #[test]
    fn child_run_preserves_pending_ui_edits_on_busy_parent_disk_reload() {
        use std::path::PathBuf;

        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.deep_mode = true;
        s.settings.engines.only_configured = true;
        s.settings.ask_before_running = false;
        s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/chromium-a"));
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let path = s.settings_path();
        fn needs_consent(_: &mut Ctx<'_>, _: Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::Value(serde_json::json!({"ok": true})))
        }
        let consent_tool = ToolSpec {
            id: "test_needs_consent",
            title: "Consent check",
            summary: "Test tool requiring consent.",
            beginner: "Test tool.",
            toolset: Toolset::Core,
            effects: Effects::EXECUTES_FOREIGN_CODE,
            requires: Requires::Nothing,
            input_schema: tool::empty_schema,
            run: needs_consent,
        };
        let app = Engine::shared(s, vec![consent_tool]);

        // User selects Chromium B in the UI, pending before the debounced save lands.
        {
            let mut app_s = app.session();
            let base = app_s.settings.clone();
            let mut edited = base.clone();
            edited.engines.tools.chromium = Some(PathBuf::from("/nowhere/chromium-b"));
            app_s.record_ui_edits(&base, &edited);
        }

        // Child run follows the app, observing Chromium B and its pending overlay.
        let run = app.for_a_run(|| Session::isolated(dir.path()));
        assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-b")));

        // Another process changes only the theme on disk (disk still has Chromium A).
        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&path);
        mcp_session.refresh_settings_stamp();
        Engine::new(mcp_session).call("settings_set", serde_json::json!({"key": "theme", "value": "studio"}), CallOptions::new(Caller::Mcp)).unwrap();

        // While the parent app is busy, the run falls back to reloading disk: it picks up the new
        // theme while re-applying its last observed pending overlay (Chromium B).
        let busy_app = app.session();
        run.reload_settings_if_changed();
        {
            let run_s = run.session();
            assert_eq!(run_s.settings.theme, "studio");
            assert_eq!(run_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-b")));
        }
        // The busy-parent consent check is unchanged: a consent-gated tool without explicit
        // consent is still refused while the parent app session cannot be inspected.
        let consent_err = run.call("test_needs_consent", Value::Null, CallOptions::new(Caller::Agent)).unwrap_err();
        assert_eq!(consent_err.code, ErrorCode::ConsentRequired);
        // With consent granted, the tool sees Chromium B, not the reverted Chromium A.
        let browser_err = run
            .call("web_site_open", serde_json::json!({"url": "https://example.com"}), CallOptions::new(Caller::Ui).with_consent(Consent::Granted))
            .unwrap_err();
        assert_eq!(browser_err.code, ErrorCode::EngineMissing);
        assert!(browser_err.message.contains("chromium-b"), "{}", browser_err.message);
        assert!(!browser_err.message.contains("chromium-a"), "{}", browser_err.message);
        drop(busy_app);

        // Once the app saves and clears its pending edits, following the app clears the run's
        // copied overlay too so later external changes to Chromium are no longer overridden.
        // Use a different-length path so `(mtime, len)` changes even within the same tick.
        app.session().save_pending_ui_settings().unwrap();
        run.reload_settings_if_changed();
        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&path);
        mcp_session.refresh_settings_stamp();
        Engine::new(mcp_session)
            .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/chromium-c-external"}), CallOptions::new(Caller::Mcp))
            .unwrap();
        let busy_app_again = app.session();
        run.reload_settings_if_changed();
        assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-c-external")));
        drop(busy_app_again);
    }

    /// `settings_set` on a child run carrying a stale copied pending UI overlay must merge only
    /// the requested key onto the current `config.toml` on disk, preserving external changes to
    /// other fields while keeping the pending overlay and runtime-only flags in memory.
    #[test]
    fn child_run_settings_set_does_not_clobber_external_disk_change_with_stale_overlay() {
        use std::path::PathBuf;

        let dir = tempfile::tempdir().unwrap();
        let mut s = Session::isolated(dir.path());
        s.settings.deep_mode = true;
        s.settings.engines.only_configured = true;
        s.settings.theme = "system".into();
        s.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/chromium-a"));
        s.settings.save_to(&s.settings_path()).unwrap();
        s.refresh_settings_stamp();
        let path = s.settings_path();
        let app = Engine::shared(s, Vec::new());

        // User edits Chromium in the UI (pending); child run follows and copies that overlay.
        {
            let mut app_s = app.session();
            let base = app_s.settings.clone();
            let mut edited = base.clone();
            edited.engines.tools.chromium = Some(PathBuf::from("/nowhere/chromium-b"));
            app_s.record_ui_edits(&base, &edited);
        }
        let run = app.for_a_run(|| Session::isolated(dir.path()));
        assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-b")));

        // App saves and clears its own pending edit, while the child run still holds the stale copy.
        app.session().save_pending_ui_settings().unwrap();

        // An external writer changes `engines.tools.chromium` on disk.
        let mut mcp_session = Session::isolated(dir.path());
        mcp_session.settings = Settings::load_from(&path);
        mcp_session.refresh_settings_stamp();
        Engine::new(mcp_session)
            .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/chromium-external"}), CallOptions::new(Caller::Mcp))
            .unwrap();

        // While the parent app is busy, the child run reloads disk (re-applying its stale chromium
        // overlay in memory) and then calls `settings_set` for `theme` only.
        let busy_app = app.session();
        run.reload_settings_if_changed();
        assert_eq!(run.session().settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-b")));

        run.call("settings_set", serde_json::json!({"key": "theme", "value": "studio"}), CallOptions::new(Caller::Agent)).unwrap();

        // Disk keeps the external chromium path and gets the new theme.
        let on_disk = Settings::load_from(&path);
        assert_eq!(on_disk.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-external")));
        assert_eq!(on_disk.theme, "studio");

        // In memory, `publish_saved_settings` kept the pending overlay and runtime-only flags.
        {
            let run_s = run.session();
            assert_eq!(run_s.settings.theme, "studio");
            assert_eq!(run_s.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/chromium-b")));
            assert!(run_s.settings.engines.only_configured);
        }

        // Malformed or newer-version `config.toml` on disk is refused without mutating disk or session.
        let before = run.session().settings.clone();
        let newer = "version = 99\ntheme = \"studio-light\"\nfuture_flag = true\n";
        std::fs::write(&path, newer).unwrap();
        let err = run.call("settings_set", serde_json::json!({"key": "language", "value": "fr"}), CallOptions::new(Caller::Agent)).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadSettings);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        assert_eq!(run.session().settings, before);
        drop(busy_app);
    }

    #[test]
    fn every_engine_a_tool_needs_is_in_the_engine_table() {
        let e = Engine::new(crate::testing::session());
        for spec in e.registry().all() {
            if let Requires::Engine(id) = spec.requires {
                assert!(craft_anything_engines::engine(id).is_some(), "{} needs unknown engine {id:?}", spec.id);
            }
        }
    }

    #[test]
    fn target_tools_explain_what_to_do() {
        let e = Engine::new(crate::testing::session());
        let err = e.call("native_cursor_show", Value::Null, CallOptions::new(Caller::Mcp)).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert!(err.remediation.is_some());
    }

    #[test]
    fn higher_layers_add_tools_and_reach_the_engine() {
        fn whoami(ctx: &mut Ctx<'_>, _: Value) -> Result<ToolOutput, ToolError> {
            let alive = ctx.session.ext.get::<EngineRef>().and_then(|r| r.0.upgrade()).is_some();
            Ok(ToolOutput::Value(serde_json::json!({"engine": alive})))
        }
        let extra = ToolSpec {
            id: "test_whoami",
            title: "Who am I",
            summary: "Test tool.",
            beginner: "Test tool.",
            toolset: Toolset::Core,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            input_schema: tool::empty_schema,
            run: whoami,
        };
        let e = Engine::shared(crate::testing::session(), vec![extra]);
        assert!(e.registry().get("core_target_triage").is_some(), "the engine's own tools are still there");
        let out = e.call("test_whoami", Value::Null, CallOptions::new(Caller::Cli)).unwrap().to_json();
        assert_eq!(out["result"]["engine"], true);
    }

    #[test]
    fn tools_defined_at_run_time_get_their_own_schema_group_and_id() {
        use registry::{RuntimeTool, custom_toolset};
        fn echo(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
            Ok(ToolOutput::Value(serde_json::json!({"tool": ctx.tool, "params": params})))
        }
        let group = custom_toolset("demo_plugin").unwrap();
        let tool = |id: &str, schema: Value| RuntimeTool {
            id: id.into(),
            title: format!("Demo {id}"),
            summary: "A demo tool.".into(),
            beginner: "A demo tool.".into(),
            toolset: group,
            effects: Effects::READ_ONLY,
            requires: Requires::Nothing,
            schema,
            run: echo,
        };
        let schema = serde_json::json!({"type": "object", "properties": {"word": {"type": "string"}}});
        let e = Engine::shared_with(
            crate::testing::session(),
            Vec::new(),
            vec![
                tool("demo_one", schema.clone()),
                tool("demo_two", schema.clone()),
                tool("Bad Id", schema.clone()),
                tool("core_target_triage", schema.clone()),
                tool("demo_three", serde_json::json!("not an object")),
            ],
        );
        let r = e.registry();
        assert!(r.get("demo_one").is_some() && r.get("demo_two").is_some());
        assert!(r.get("demo_three").is_none(), "a schema must be an object");
        assert_ne!(r.get("core_target_triage").map(|s| s.title), Some("Demo core_target_triage"), "an engine tool keeps its id");
        assert!(r.get("bad_id").is_none());
        // One function serves both; it knows which was called.
        let out = e.call("demo_two", serde_json::json!({"word": "hi"}), CallOptions::new(Caller::Cli)).unwrap().to_json();
        assert_eq!(out["result"]["tool"], "demo_two");
        let spec = *r.get("demo_one").unwrap();
        assert_eq!(r.mcp_descriptor(&spec)["inputSchema"], schema);
        assert!(r.toolsets().contains(&group) && r.toolset("demo_plugin") == Some(group));
        assert_eq!(serde_json::to_value(group).unwrap(), "demo_plugin");
        assert!(custom_toolset("No Spaces").is_none());
        assert_eq!(custom_toolset("core"), Some(Toolset::Core), "a built-in id is the built-in group");
        // A run-time tool's params follow the schema it was registered with, as a built-in tool's
        // do: its number written as text is read as a number, its text stays text (#1825).
        let numeric = tool("demo_four", serde_json::json!({"type": "object", "properties": {"count": {"type": "integer"}, "note": {"type": "string"}}}));
        let e = Engine::shared_with(crate::testing::session(), Vec::new(), vec![numeric]);
        let out = e.call("demo_four", serde_json::json!({"count": "200", "note": "200"}), CallOptions::new(Caller::Cli)).unwrap().to_json();
        assert_eq!(out["result"]["params"], serde_json::json!({"count": 200, "note": "200"}));
    }
}
