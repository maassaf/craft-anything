//! The session: open targets, the evidence ledger, unknowns, annotations and caches.

use crate::project::Project;
use crate::settings::Settings;
use crate::target::{Target, TargetId};
use craft_anything_evidence::{ErrorCode, Evidence, ToolError, Unknown};
use std::any::{Any, TypeId};
use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;

/// Per-target annotations made by people or agents (names, comments, bookmarks).
#[derive(Debug, Clone, Default, serde::Serialize, serde::Deserialize)]
pub struct Annotations {
    pub names: BTreeMap<u64, String>,
    pub comments: BTreeMap<u64, String>,
    pub inline_comments: BTreeMap<u64, String>,
    pub bookmarks: BTreeMap<u64, String>,
}

impl Annotations {
    /// Overlay unsaved in-memory annotations onto stored annotations loaded from a project,
    /// preserving stored entries for untouched addresses while keeping unsaved edits.
    fn merge_unsaved(&mut self, unsaved: Annotations) {
        let Annotations { names, comments, inline_comments, bookmarks } = unsaved;
        self.names.extend(names);
        self.comments.extend(comments);
        self.inline_comments.extend(inline_comments);
        self.bookmarks.extend(bookmarks);
    }
}

/// Where the user (or agent) is looking in a target.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cursor {
    pub address: Option<u64>,
}

/// Type-keyed cache slots that analysis layers attach to a target (disassembly, module graphs…).
#[derive(Default)]
pub struct Extensions(HashMap<TypeId, Arc<dyn Any + Send + Sync>>);

impl Extensions {
    pub fn get<T: Any + Send + Sync>(&self) -> Option<Arc<T>> {
        self.0.get(&TypeId::of::<T>()).and_then(|a| a.clone().downcast::<T>().ok())
    }

    pub fn insert<T: Any + Send + Sync>(&mut self, value: Arc<T>) {
        self.0.insert(TypeId::of::<T>(), value);
    }

    pub fn remove<T: Any + Send + Sync>(&mut self) -> Option<Arc<T>> {
        self.0.remove(&TypeId::of::<T>()).and_then(|a| a.downcast::<T>().ok())
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }
}

impl std::fmt::Debug for Extensions {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Extensions({} slots)", self.0.len())
    }
}

/// One open target with its annotations and caches.
#[derive(Debug)]
pub struct OpenTarget {
    pub target: Target,
    pub annotations: Annotations,
    pub cursor: Cursor,
    pub ext: Extensions,
}

/// How many project evidence records a session keeps in memory (newest first). Older ones stay on
/// disk and still resolve by id.
pub const MAX_LOADED_EVIDENCE: usize = 5_000;
/// Total bytes of project evidence a session loads into memory before leaving the rest on disk.
const MAX_LOADED_EVIDENCE_BYTES: u64 = 64 * 1024 * 1024;

/// All state a tool can touch.
#[derive(Debug, Default)]
pub struct Session {
    pub settings: Settings,
    pub project: Option<Project>,
    targets: BTreeMap<TargetId, OpenTarget>,
    active: Option<TargetId>,
    ledger: BTreeMap<String, Evidence>,
    /// Insertion order of the ledger, for "latest first" views.
    order: Vec<String>,
    unknowns: BTreeMap<String, Unknown>,
    /// Project records left on disk because the project holds more than [`MAX_LOADED_EVIDENCE`].
    /// They still resolve by id through [`Session::resolve_evidence`].
    unloaded_evidence: usize,
    /// Raw-file digests for the last refresh's verified, budgeted records. They refer to the
    /// corresponding ledger values, so replacing one locally invalidates its digest.
    project_evidence_digests: HashMap<String, String>,
    project_evidence_root: Option<std::path::PathBuf>,
    /// Session-wide caches not tied to a target (device lists, browser connections…).
    pub ext: Extensions,
    /// Where this session keeps config.toml and plugin caches, when not the usual folder
    /// ([`crate::settings::config_dir`]); see [`Session::isolated`].
    config_dir: Option<std::path::PathBuf>,
    /// Deep mode (`true`) or Clean room (`false`) for this process only, over
    /// `settings.deep_mode` and never saved: the CLI's `--deep` and `--clean-room`.
    pub deep_for_run: Option<bool>,
    /// Where Cargo builds, as the environment says, for finding a Rust build by its files; `None`
    /// reads this process's environment. Tests give one ([`crate::testing::session`]) so they
    /// don't depend on this computer's Cargo home or `CARGO_TARGET_DIR`.
    pub cargo_env: Option<crate::outputs::CargoEnv>,
    /// `(mtime, len)` of this session's `config.toml` when last loaded or saved; `None` when no
    /// file existed yet.
    settings_stamp: Option<crate::settings::SettingsStamp>,
    /// Monotonic counter incremented when settings are saved through this session, reloaded from
    /// disk, or taken on from the app session via [`Session::follow`], so parent engines, check
    /// rounds and the UI can tell when `settings` changed.
    settings_rev: u64,
    /// Parent app session's `settings_rev` when this run session last synced with it (via
    /// [`Session::follow`]) or applied its own saved settings back to it.
    followed_app_settings_rev: Option<u64>,
    /// Pre-save settings snapshot of a run session that has not yet synced with its parent app
    /// (`followed_app_settings_rev` is `None`), used for strict disk reconciliation when the app
    /// later becomes free. Cleared as soon as the run syncs with or pushes to the app.
    unsynced_app_base: Option<Settings>,
    /// UI settings edits pushed into this session but not yet written to disk. Re-applied on top
    /// of external reloads so an engine reload during the UI's debounce window never reverts an
    /// unsaved user edit, and applied on top of a fresh disk read when saving.
    pending_ui_edits: crate::settings::PendingUiEdits,
}

impl Session {
    /// The root of the open project, if one is open.
    pub fn project_root(&self) -> Option<std::path::PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    /// Start a session with caller-supplied `settings`. Leaves `settings_stamp` unknown (`None`)
    /// because `settings` was read or constructed before this call, so the first reload checks
    /// `config.toml` instead of pairing older settings with a newer file's stamp.
    pub fn new(settings: Settings) -> Self {
        Session { settings, settings_stamp: None, ..Default::default() }
    }

    /// [`Session::cargo_env`], or this process's environment when none was given.
    pub fn cargo(&self) -> crate::outputs::CargoEnv {
        self.cargo_env.clone().unwrap_or_else(crate::outputs::CargoEnv::of_process)
    }

    /// A session that keeps everything under `dir` (config.toml, plugin caches, the engine store,
    /// new projects) instead of this computer's own folders: for tests, and anything that must not
    /// touch the person's setup.
    pub fn isolated(dir: &std::path::Path) -> Self {
        let mut settings = Settings::default();
        settings.engines.store_dir = Some(dir.join("engines"));
        settings.projects_dir = Some(dir.join("projects"));
        let settings_stamp = crate::settings::file_stamp(&dir.join("config.toml"));
        Session { settings, config_dir: Some(dir.to_path_buf()), settings_stamp, ..Default::default() }
    }

    /// A session for one piece of work beside this one ([`crate::Engine::for_a_run`]): the same
    /// settings, plugins and asset providers, nothing open, and this session's mode, kept for the
    /// whole run.
    pub fn for_a_run(&self) -> Session {
        let mut run = Session { config_dir: self.config_dir.clone(), deep_for_run: Some(!self.clean_room()), ..Default::default() };
        run.follow(self);
        run
    }

    /// A session for one piece of work from the saved settings, for when the session it works
    /// beside is busy ([`crate::Engine::for_a_run`]); `config_dir` is where they were read from.
    /// Leaves `settings_stamp` unknown (`None`) because `settings` was read before this call, so
    /// the first reload re-reads `config.toml` instead of pairing older settings with a newer
    /// file's stamp.
    pub fn for_a_run_from(settings: Settings, config_dir: Option<std::path::PathBuf>, deep_for_run: Option<bool>) -> Session {
        Session { settings, config_dir, deep_for_run, settings_stamp: None, ..Default::default() }
    }

    /// Take on what the person changes in the app while this session works: settings and what
    /// they've allowed for this project. Asset keys are shared by the engines themselves
    /// ([`crate::Engine::load_asset_keys`]). Not the mode: a Clean room run that took on Deep mode
    /// would read inside the original for a build recorded as Clean room.
    pub fn follow(&mut self, app: &Session) {
        use craft_anything_engines::assets::AssetProviders;
        if self.settings != app.settings {
            self.drop_site_browser_if_chromium_changed(&app.settings);
            self.settings.clone_from(&app.settings);
            self.settings_rev = self.settings_rev.wrapping_add(1);
        }
        self.pending_ui_edits.clone_from(&app.pending_ui_edits);
        self.settings_stamp = app.settings_stamp;
        self.followed_app_settings_rev = Some(app.settings_rev);
        self.unsynced_app_base = None;
        if let Some(plugins) = app.ext.get::<crate::plugins::Plugins>() {
            self.ext.insert(plugins);
        }
        if let Some(providers) = app.ext.get::<AssetProviders>() {
            self.ext.insert(providers);
        }
        if let (Some(mine), Some(theirs)) = (self.project.as_mut(), app.project.as_ref())
            && mine.root == theirs.root
        {
            mine.meta.allowed_tools.clone_from(&theirs.meta.allowed_tools);
        }
    }

    /// Path to this session's `config.toml`.
    pub fn settings_path(&self) -> std::path::PathBuf {
        self.config_dir().join("config.toml")
    }

    /// Revision counter incremented when settings are saved through this session, reloaded from
    /// disk, or taken on from the app session via [`Session::follow`].
    pub fn settings_rev(&self) -> u64 {
        self.settings_rev
    }

    pub(crate) fn settings_stamp(&self) -> Option<crate::settings::SettingsStamp> {
        self.settings_stamp
    }

    pub(crate) fn followed_app_settings_rev(&self) -> Option<u64> {
        self.followed_app_settings_rev
    }

    pub(crate) fn unsynced_app_base(&self) -> Option<&Settings> {
        self.unsynced_app_base.as_ref()
    }

    /// Record the pre-save settings snapshot for an unsynced run before its first save, so strict
    /// disk reconciliation can tell whether the parent app's settings diverged while it was busy.
    pub(crate) fn remember_unsynced_app_base(&mut self, before: Settings) {
        if self.followed_app_settings_rev.is_none() && self.unsynced_app_base.is_none() {
            self.unsynced_app_base = Some(before);
        }
    }

    /// Record the new parent app `settings_rev` after this run's own saved settings were applied
    /// to it, so a later push from this run does not mistake its own push for an app save.
    pub(crate) fn advance_followed_app_settings_rev(&mut self, expected: Option<u64>, next: u64) {
        if self.followed_app_settings_rev == expected {
            self.followed_app_settings_rev = Some(next);
            self.unsynced_app_base = None;
        }
    }

    /// Clear the cached `config.toml` stamp and bump `settings_rev` after this process saved
    /// `self.settings` to disk. Leaving the stamp unknown avoids recording another writer's stamp
    /// if a concurrent write lands right after the save; the next check reads the file once and
    /// applies whatever is on disk.
    pub fn refresh_settings_stamp(&mut self) {
        self.settings_stamp = None;
        self.settings_rev = self.settings_rev.wrapping_add(1);
    }

    /// Drop any cached website browser when `next` selects a different Chromium binary than
    /// `self.settings`.
    pub fn drop_site_browser_if_chromium_changed(&mut self, next: &Settings) {
        if next.engines.tools.chromium != self.settings.engines.tools.chromium {
            self.ext.remove::<crate::tools::website_tools::SiteBrowser>();
        }
    }

    /// Copy runtime-only flags (`engines.only_configured`, `not_loaded`) from `self.settings`
    /// onto `settings` so comparisons and reloads preserve session-local flags.
    pub(crate) fn with_runtime_flags(&self, mut settings: Settings) -> Settings {
        settings.engines.only_configured = self.settings.engines.only_configured;
        settings.not_loaded.clone_from(&self.settings.not_loaded);
        settings
    }

    /// Re-apply any unsaved UI edits on top of `settings`, so reloads never drop pending edits
    /// (the user's pending UI edit wins if both sides touched the same field).
    fn with_pending_ui_edits(&self, settings: Settings) -> Settings {
        if self.pending_ui_edits.is_empty() {
            return settings;
        }
        match self.pending_ui_edits.apply_to(&settings) {
            Ok(merged) => merged,
            Err(e) => {
                log::warn!("couldn't re-apply pending UI settings edits: {}", e.message);
                settings
            }
        }
    }

    /// Record the fields edited in the UI (`base` -> `edited`, excluding `version` and `ai`) as
    /// pending edits and apply them onto `self.settings` immediately.
    pub fn record_ui_edits(&mut self, base: &Settings, edited: &Settings) {
        if let Err(e) = self.pending_ui_edits.record_diff(base, edited) {
            log::warn!("couldn't diff pending UI settings edits: {}", e.message);
            return;
        }
        let next = self.with_pending_ui_edits(self.settings.clone());
        if next != self.settings {
            self.drop_site_browser_if_chromium_changed(&next);
            self.settings = next;
            self.settings_rev = self.settings_rev.wrapping_add(1);
        }
    }

    /// Publish a settings snapshot that was just written to disk into `self.settings`, preserving
    /// runtime-only flags and re-applying any pending UI edits so consumers never observe a
    /// reverted pending value. Drops a cached browser if the effective `chromium` path changed,
    /// clears `settings_stamp`, and bumps `settings_rev`.
    pub fn publish_saved_settings(&mut self, next: Settings) {
        let next = self.with_runtime_flags(next);
        let next = self.with_pending_ui_edits(next);
        self.drop_site_browser_if_chromium_changed(&next);
        self.settings = next;
        self.refresh_settings_stamp();
    }

    /// Save pending UI edits by re-reading the latest `config.toml` from disk, applying only the
    /// pending UI-edited fields on top (so external changes to other fields survive, and the user's
    /// pending UI edit wins when both sides changed the same field), writing the merged result, and
    /// clearing the pending record. A malformed, unreadable, or newer-version file is never
    /// overwritten.
    pub fn save_pending_ui_settings(&mut self) -> Result<(), ToolError> {
        if self.pending_ui_edits.is_empty() {
            return Ok(());
        }
        let path = self.settings_path();
        let disk = crate::settings::read_for_merge_save(&path, &self.settings)?;
        let disk = self.with_runtime_flags(disk);
        let merged = self.pending_ui_edits.apply_to(&disk)?;
        merged.save_to(&path)?;
        self.drop_site_browser_if_chromium_changed(&merged);
        self.settings = merged;
        self.pending_ui_edits.clear();
        self.refresh_settings_stamp();
        Ok(())
    }

    /// Defer this session's pending UI edits to `config.pending.toml` for startup recovery when
    /// saving to `config.toml` failed with a recoverable I/O error at exit. Startup recovery
    /// merges only these pending edits onto the latest `config.toml` on disk so unrelated external
    /// edits survive even when `config.toml` could not be read at shutdown.
    pub fn defer_pending_ui_settings(&self) -> Result<(), ToolError> {
        if self.pending_ui_edits.is_empty() {
            return Ok(());
        }
        self.pending_ui_edits.defer_save_to(&self.settings_path(), &self.settings)
    }

    /// Replace `self.settings` and `self.settings_stamp`, preserving runtime-only flags and any
    /// pending UI edits, and dropping any cached browser if `chromium` changed. Bumps
    /// `settings_rev` only when settings actually changed, so re-reading our own save after
    /// [`Session::refresh_settings_stamp`] caches the file stamp without invalidating child runs'
    /// tracked revisions.
    fn apply_settings_snapshot(&mut self, next: Settings, stamp: Option<crate::settings::SettingsStamp>) {
        let next = self.with_runtime_flags(next);
        let next = self.with_pending_ui_edits(next);
        if next != self.settings {
            self.drop_site_browser_if_chromium_changed(&next);
            self.settings = next;
            self.settings_rev = self.settings_rev.wrapping_add(1);
        }
        self.settings_stamp = stamp;
    }

    /// Apply settings saved by a child run engine ([`crate::Engine::for_a_run`]) back into this app
    /// session when `self.settings_rev` still matches `expected_rev` (the app revision the run
    /// last synced with). When the run has never synced with the app (`expected_rev` is `None`),
    /// reconcile strictly against `config.toml` on disk (bypassing `settings_stamp`): accept the
    /// push only when disk still matches `next` and this session's settings still match the run's
    /// pre-save base, so newer app saves or pending edits are never overwritten. Returns the
    /// current `settings_rev` when applied, or `None` when skipped as stale.
    pub(crate) fn apply_saved_settings(
        &mut self,
        next: Settings,
        stamp: Option<crate::settings::SettingsStamp>,
        expected_rev: Option<u64>,
        unsynced_base: Option<&Settings>,
    ) -> Option<u64> {
        match expected_rev {
            Some(rev) if rev == self.settings_rev => {
                self.apply_settings_snapshot(next, stamp);
                Some(self.settings_rev)
            }
            Some(_) => {
                log::debug!("skipping stale run settings push (expected app settings_rev {expected_rev:?}, current {})", self.settings_rev);
                None
            }
            None => self.reconcile_unsynced_saved_settings(next, stamp, unsynced_base),
        }
    }

    fn reconcile_unsynced_saved_settings(
        &mut self,
        next: Settings,
        stamp: Option<crate::settings::SettingsStamp>,
        unsynced_base: Option<&Settings>,
    ) -> Option<u64> {
        if self.settings.not_loaded.is_some() {
            return None;
        }
        let base = unsynced_base?;
        if self.with_runtime_flags(base.clone()) != self.settings {
            log::debug!("skipping unsynced run settings push: app settings diverged from the run's base");
            return None;
        }
        let path = self.settings_path();
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                log::debug!("skipping unsynced run settings push: couldn't read {}: {e}", path.display());
                return None;
            }
        };
        let disk = match crate::settings::read_settings(&text) {
            Ok(settings) => self.with_runtime_flags(settings),
            Err(e) => {
                log::debug!("skipping unsynced run settings push: couldn't parse {}: {e}", path.display());
                return None;
            }
        };
        let next = self.with_runtime_flags(next);
        if disk != next {
            log::debug!("skipping unsynced run settings push: disk settings differ from the run's saved settings");
            return None;
        }
        self.apply_settings_snapshot(next, stamp);
        Some(self.settings_rev)
    }

    /// Re-read `config.toml` when it exists and its `(mtime, len)` changed since this session last
    /// loaded or saved it. Strict on errors: an unreadable or malformed file leaves the current
    /// settings and the file untouched, while caching the new stamp so the same broken file is not
    /// re-read and re-logged on every call until it changes again. Keeps runtime-only fields
    /// (`engines.only_configured`, `not_loaded`, `deep_for_run`) and drops a cached `SiteBrowser`
    /// if `chromium` changed.
    pub fn reload_settings_if_changed(&mut self) -> bool {
        if self.settings.not_loaded.is_some() {
            return false;
        }
        let path = self.settings_path();
        let Some(stamp) = crate::settings::file_stamp(&path) else {
            return false;
        };
        if self.settings_stamp == Some(stamp) {
            return false;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(e) => {
                log::warn!("couldn't reload {}: {e}", path.display());
                // Content that isn't text stays broken until the file changes; any other read error
                // (a sharing violation, a virus scanner's lock) may pass, so it is tried again.
                if e.kind() == std::io::ErrorKind::InvalidData {
                    self.settings_stamp = Some(stamp);
                }
                return false;
            }
        };
        let next = match crate::settings::read_settings(&text) {
            Ok(settings) => settings,
            Err(e) => {
                log::warn!("couldn't reload {}: {e}", path.display());
                self.settings_stamp = Some(stamp);
                return false;
            }
        };
        self.apply_settings_snapshot(next, Some(stamp));
        true
    }

    /// Keep a project started in a folder the person picked in the project list
    /// ([`Settings::remember_project`]), saving settings when that changed them.
    pub fn remember_project(&mut self, root: &std::path::Path) -> Result<(), craft_anything_evidence::ToolError> {
        let mut next = self.settings.clone();
        if next.remember_project(root) {
            next.save_to(&self.settings_path())?;
            self.settings = next;
            self.refresh_settings_stamp();
        }
        Ok(())
    }

    /// Where this session's config.toml and plugin caches live.
    pub fn config_dir(&self) -> std::path::PathBuf {
        self.config_dir.clone().unwrap_or_else(crate::settings::config_dir)
    }

    /// True in Clean room: nothing inside a target is read ([`crate::clean_room`]).
    pub fn clean_room(&self) -> bool {
        !self.deep_for_run.unwrap_or(self.settings.deep_mode)
    }

    // ---- targets ----

    /// Metadata for a local MCP child, with the active target last so restoring the list also
    /// restores selection. No file bytes or analysis caches cross the process boundary.
    pub fn shared_targets(&self) -> Vec<crate::target::TargetContext> {
        let active = self.active().ok().map(|target| &target.target.path);
        let mut targets: Vec<_> = self.targets().map(|target| crate::target::TargetContext::from_target(&target.target)).collect();
        targets.sort_by_key(|target| active == Some(&target.path));
        targets
    }

    /// Restore a bounded target handoff before serving MCP. Validate every target before
    /// changing the session; the last entry is the desktop's active target.
    pub fn restore_targets(&mut self, targets: &[crate::target::TargetContext]) -> Result<(), ToolError> {
        if targets.len() > 128 {
            return Err(ToolError::invalid("At most 128 targets can be shared with an agent."));
        }
        let opened: Result<Vec<_>, _> = targets.iter().map(|target| target.open(self.clean_room())).collect();
        for target in opened? {
            self.add_target(target);
        }
        Ok(())
    }

    /// Give an external agent a durable store shared with this session. Existing projects stay
    /// open; unsaved evidence, unknowns and investigation memory are copied before attaching a
    /// new project. Call on a worker: creating and refreshing projects does disk I/O.
    pub fn ensure_shared_project(&mut self) -> Result<std::path::PathBuf, ToolError> {
        if let Some(project) = &self.project {
            return Ok(project.root.clone());
        }
        let investigation = crate::tools::investigation_tools::load(self);
        let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_err(|error| ToolError::internal(error.to_string()))?;
        let root = self.config_dir().join("investigations").join(format!("session-{}.cany", stamp.as_nanos()));
        let project = Project::create(&root, "Investigation", crate::project::Purpose::default())?;
        for evidence in self.ledger() {
            project.store_evidence(evidence)?;
        }
        for unknown in self.unknowns() {
            project.store_unknown(unknown)?;
        }
        self.project = Some(project);
        if let Err(error) = crate::tools::investigation_tools::save_new_project(self, investigation) {
            self.project = None;
            return Err(error);
        }
        Ok(root)
    }

    pub fn add_target(&mut self, target: Target) -> TargetId {
        let id = target.id.clone();
        let annotations = self.project.as_ref().and_then(|p| p.load_annotations(&target.sha256).ok()).unwrap_or_default();
        self.targets.insert(id.clone(), OpenTarget { target, annotations, cursor: Cursor::default(), ext: Extensions::default() });
        self.active = Some(id.clone());
        id
    }

    pub fn close_target(&mut self, id: &TargetId) -> Option<OpenTarget> {
        let removed = self.targets.remove(id);
        if self.active.as_ref() == Some(id) {
            self.active = self.targets.keys().next_back().cloned();
        }
        removed
    }

    pub fn targets(&self) -> impl Iterator<Item = &OpenTarget> {
        self.targets.values()
    }

    pub fn target(&self, id: &TargetId) -> Option<&OpenTarget> {
        self.targets.get(id)
    }

    pub fn target_mut(&mut self, id: &TargetId) -> Option<&mut OpenTarget> {
        self.targets.get_mut(id)
    }

    pub fn active_id(&self) -> Option<&TargetId> {
        self.active.as_ref()
    }

    pub fn set_active(&mut self, id: &TargetId) -> Result<(), ToolError> {
        if self.targets.contains_key(id) {
            self.active = Some(id.clone());
            Ok(())
        } else {
            Err(ToolError::new(ErrorCode::NotFound, format!("No open target {id}")))
        }
    }

    /// The active target, or a `not_found` error that tells the caller what to do.
    pub fn active(&self) -> Result<&OpenTarget, ToolError> {
        self.active.as_ref().and_then(|id| self.targets.get(id)).ok_or_else(ToolError::target_required)
    }

    pub fn active_mut(&mut self) -> Result<&mut OpenTarget, ToolError> {
        match self.active.clone() {
            Some(id) => self.targets.get_mut(&id).ok_or_else(ToolError::target_required),
            None => Err(ToolError::target_required()),
        }
    }

    /// Persist the active target's annotations to the project, if one is open.
    pub fn save_annotations(&self) -> Result<(), ToolError> {
        if let (Some(project), Ok(t)) = (&self.project, self.active()) {
            project.save_annotations(&t.target.sha256, &t.annotations)?;
        }
        Ok(())
    }

    // ---- evidence ----

    /// Record evidence in the ledger (and the project store, when a project is open).
    pub fn record(&mut self, ev: Evidence) -> Result<(), ToolError> {
        if let Some(project) = &self.project {
            project.store_evidence(&ev)?;
        }
        // An existing content-addressed file is not overwritten by store_evidence. The new
        // in-memory record may have different display fields and is not that disk snapshot.
        self.project_evidence_digests.remove(&ev.id);
        if !self.ledger.contains_key(&ev.id) {
            self.order.push(ev.id.clone());
        }
        self.ledger.insert(ev.id.clone(), ev);
        Ok(())
    }

    pub fn evidence(&self, id: &str) -> Option<&Evidence> {
        self.ledger.get(id).or(None)
    }

    /// Look up evidence in memory, then in the project store.
    pub fn resolve_evidence(&self, id: &str) -> Result<Evidence, ToolError> {
        if let Some(e) = self.ledger.get(id) {
            return Ok(e.clone());
        }
        if let Some(project) = &self.project
            && let Ok(e) = project.load_evidence(id)
        {
            return Ok(e);
        }
        Err(ToolError::invalid(format!("Unknown evidence id {id}")).with_details(serde_json::json!({"reason": "missing", "evidence_id": id})))
    }

    /// Evidence, newest first.
    pub fn ledger(&self) -> impl Iterator<Item = &Evidence> {
        self.order.iter().rev().filter_map(|id| self.ledger.get(id))
    }

    pub fn ledger_len(&self) -> usize {
        self.ledger.len()
    }

    /// Project records not loaded into the ledger because the project is larger than the in-memory cap.
    pub fn unloaded_evidence(&self) -> usize {
        self.unloaded_evidence
    }

    pub fn clear_ledger(&mut self) {
        self.ledger.clear();
        self.order.clear();
        self.unknowns.clear();
        self.unloaded_evidence = 0;
        self.project_evidence_digests.clear();
        self.project_evidence_root = None;
    }

    /// Detach any open project and clear its loaded ledger, open questions, open targets and cached
    /// investigation state so subsequent session work starts clean and old targets' annotations
    /// cannot be saved into a new project.
    pub fn close_project(&mut self) {
        self.project = None;
        self.clear_ledger();
        self.targets.clear();
        self.active = None;
        crate::tools::investigation_tools::cache(self, crate::tools::investigation_tools::Investigation::default());
    }

    /// Detach the open project when it is a build workspace's `investigation.cany` store,
    /// leaving standalone `.cany` projects untouched (#2341). Returns `true` if detached.
    pub fn detach_workspace_investigation(&mut self) -> bool {
        let Some(root) = self.project.as_ref().map(|p| p.root.clone()) else {
            return false;
        };
        if !crate::workspace::is_workspace_investigation(&root) {
            return false;
        }
        self.close_project();
        true
    }

    // ---- unknowns ----

    pub fn unknowns(&self) -> impl Iterator<Item = &Unknown> {
        self.unknowns.values()
    }

    pub fn unknown(&self, id: &str) -> Option<&Unknown> {
        self.unknowns.get(id)
    }

    pub fn put_unknown(&mut self, u: Unknown) -> Result<(), ToolError> {
        if let Some(project) = &self.project {
            project.store_unknown(&u)?;
        }
        self.unknowns.insert(u.id.clone(), u);
        Ok(())
    }

    pub fn unknown_mut(&mut self, id: &str) -> Option<&mut Unknown> {
        self.unknowns.get_mut(id)
    }

    /// Open a project: its evidence and unknowns become available.
    ///
    /// Opening a different project while one is already open replaces the session's ledger and
    /// open questions with the new project's and closes the previous project's open targets, so a
    /// report can't name them and an annotation can't be saved into the new project's store.
    /// Opening the first project loads each already-open target's stored annotations from that
    /// project and merges any unsaved edits made before the project opened, so a later save does
    /// not overwrite the project's stored annotations.
    /// Opening the same project again refreshes its stored records and keeps its targets in
    /// place. The newest stored records (by write time) are loaded into the ledger, up
    /// to [`MAX_LOADED_EVIDENCE`] records and a byte budget; the rest stay on disk and resolve by
    /// id. New or changed records pass their integrity check; tampered or unreadable ones are
    /// skipped. Unchanged records reuse the verified ledger value after checking a digest of the
    /// entire file, including display fields. Refresh still scans and reads the stored files.
    pub fn open_project(&mut self, project: Project) -> Result<(), ToolError> {
        // Read the new project's questions first: a failed read leaves the current project as it was.
        let unknowns = project.load_unknowns()?;
        let first_open = self.project.is_none();
        let switched = self.project.as_ref().is_some_and(|open| crate::workspace::normalized(&open.root) != crate::workspace::normalized(&project.root));
        if switched {
            self.clear_ledger();
            // The old project's targets aren't this one's: a report would name them, and
            // save_annotations would write their annotations into this project's store.
            self.targets.clear();
            self.active = None;
        } else if first_open {
            for open_target in self.targets.values_mut() {
                match project.load_annotations(&open_target.target.sha256) {
                    Ok(mut stored) => {
                        let unsaved = std::mem::take(&mut open_target.annotations);
                        stored.merge_unsaved(unsaved);
                        open_target.annotations = stored;
                    }
                    Err(e) if e.code == ErrorCode::NotFound => {}
                    Err(e) => log::warn!("skipping stored annotations for {}: {}", open_target.target.id, e.message),
                }
            }
        }
        let root = crate::workspace::normalized(&project.root);
        if self.project_evidence_root.as_ref() != Some(&root) {
            self.project_evidence_digests.clear();
        }
        // Recomputed below; an old count from a larger open must not survive this one.
        self.unloaded_evidence = 0;
        for u in unknowns {
            self.unknowns.insert(u.id.clone(), u);
        }
        let mut stored = project.evidence_files();
        // Newest first, so the budget keeps the most recent work.
        stored.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| a.id.cmp(&b.id)));
        let mut loaded = Vec::new();
        let mut loaded_count = 0usize;
        let mut digests = HashMap::new();
        let mut bytes = 0u64;
        for (i, f) in stored.iter().enumerate() {
            if loaded_count >= MAX_LOADED_EVIDENCE || bytes.saturating_add(f.bytes) > MAX_LOADED_EVIDENCE_BYTES {
                self.unloaded_evidence = stored.len().saturating_sub(i);
                break;
            }
            let previous = self.project_evidence_digests.get(&f.id).filter(|_| self.ledger.contains_key(&f.id)).map(String::as_str);
            match project.refresh_evidence(&f.id, previous) {
                Ok((evidence, digest)) => {
                    // Reusing an allocation does not make the record free: it consumes the same
                    // count and byte budgets as a fresh load, and only selected digests survive.
                    loaded_count += 1;
                    bytes = bytes.saturating_add(f.bytes);
                    digests.insert(f.id.clone(), digest);
                    if let Some(ev) = evidence {
                        loaded.push(ev);
                    }
                }
                Err(e) => log::warn!("skipping project evidence {}: {}", f.id, e.message),
            }
        }
        // Oldest first into the ledger so `ledger()` (newest first) matches write order.
        for ev in loaded.into_iter().rev() {
            if !self.ledger.contains_key(&ev.id) {
                self.order.push(ev.id.clone());
            }
            self.ledger.insert(ev.id.clone(), ev);
        }
        self.project_evidence_digests = digests;
        self.project_evidence_root = Some(root);
        self.project = Some(project);
        crate::tools::investigation_tools::refresh(self);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::project::{Project, Purpose};
    use craft_anything_evidence::{Environment, Evidence, EvidenceBuilder, Severity, Subject, Unknown};

    /// A record that differs by `tag`, and so gets its own id.
    fn evidence(tag: &str) -> Evidence {
        EvidenceBuilder::new("test", Subject::default(), Environment::builtin(true)).result(serde_json::json!({"tag": tag})).build().unwrap()
    }

    fn ledger_ids(session: &Session) -> Vec<String> {
        session.ledger().map(|e| e.id.clone()).collect()
    }

    /// A session that opens a second project must not carry the first project's ledger or open
    /// questions into it; reopening the same project still refreshes it without clearing it.
    #[test]
    fn opening_another_project_starts_from_its_own_evidence() {
        let dir = crate::testing::temp_dir();
        let a = Project::create(&dir.join("a.cany"), "A", Purpose::Education).unwrap();
        let b = Project::create(&dir.join("b.cany"), "B", Purpose::Education).unwrap();
        let ev_a = evidence("a");
        let ev_b = evidence("b");
        let q_a = Unknown::new("A's question", "native", Severity::Medium);
        a.store_evidence(&ev_a).unwrap();
        b.store_evidence(&ev_b).unwrap();
        a.store_unknown(&q_a).unwrap();

        let mut session = crate::testing::session();
        session.open_project(a.clone()).unwrap();
        assert_eq!(ledger_ids(&session), vec![ev_a.id.clone()]);
        assert!(session.unknown(&q_a.id).is_some());
        session.unloaded_evidence = 9;

        session.open_project(b.clone()).unwrap();
        assert_eq!(ledger_ids(&session), vec![ev_b.id.clone()], "B starts from its own store");
        assert_eq!(session.unknowns().count(), 0, "A's open question is gone");
        assert_eq!(session.unloaded_evidence(), 0, "A's unloaded count is gone");

        // Reopening the same project keeps its ledger and doesn't add the record twice.
        session.open_project(b).unwrap();
        assert_eq!(ledger_ids(&session), vec![ev_b.id.clone()]);

        // A's records are still in its own store and come back when it is opened again.
        session.open_project(a).unwrap();
        assert_eq!(ledger_ids(&session), vec![ev_a.id.clone()]);
        assert!(session.unknown(&q_a.id).is_some());

        // A new, empty project starts empty rather than inheriting A's records.
        let empty = Project::create(&dir.join("empty.cany"), "Empty", Purpose::Education).unwrap();
        session.open_project(empty).unwrap();
        assert!(ledger_ids(&session).is_empty(), "a new project starts without evidence");
        assert_eq!(session.unknowns().count(), 0, "and without open questions");
    }

    /// #2341: detaching a build workspace's `investigation.cany` clears its loaded ledger,
    /// unknowns, open targets/selection and cached investigation state so a later shared
    /// investigation starts clean (and cannot receive the build target's annotations), while
    /// standalone `.cany` projects (even one named `investigation.cany` without a sibling
    /// `craft.json`) remain attached with their targets intact.
    #[test]
    fn detaching_a_workspace_investigation_clears_state_and_leaves_standalone_projects() {
        use crate::workspace::{TargetRef, Workspace};

        let dir = crate::testing::temp_dir();
        let ws = Workspace::create(&dir.join("projects"), "AppA", "Build app A", TargetRef::None).unwrap();
        let inv = Project::create(&ws.investigation_dir(), "AppA", Purpose::default()).unwrap();
        let ev_a = evidence("from-build-a");
        let q_a = Unknown::new("Build A question", "native", Severity::Medium);
        let target_a = Target::from_bytes(dir.join("build-a.bin"), "build-a.bin".into(), b"\x7fELF\x02\x01".to_vec());
        inv.store_evidence(&ev_a).unwrap();
        inv.store_unknown(&q_a).unwrap();

        let mut session = Session::isolated(&dir.join("cfg"));
        session.open_project(inv.clone()).unwrap();
        session.add_target(target_a.clone());
        session.active_mut().unwrap().annotations.comments.insert(0x1000, "from build A".into());
        session.save_annotations().unwrap();
        let stale_inv = crate::tools::investigation_tools::Investigation { handoff: Some("Build A handoff".into()), ..Default::default() };
        crate::tools::investigation_tools::cache(&mut session, stale_inv);

        assert!(session.detach_workspace_investigation(), "build workspace investigation is detached");
        assert!(session.project.is_none());
        assert!(ledger_ids(&session).is_empty());
        assert_eq!(session.unknowns().count(), 0);
        assert_eq!(session.targets().count(), 0, "build targets are closed on detach");
        assert!(session.active_id().is_none(), "active target selection is cleared on detach");
        assert!(session.shared_targets().is_empty(), "build targets are not handed to a new chat");
        assert!(crate::tools::investigation_tools::cached(&session).handoff.is_none(), "cached investigation state is cleared");

        // Creating a shared project afterwards must not copy build A's evidence, unknowns, handoff
        // or target annotations into the new `session-*.cany`.
        let shared = session.ensure_shared_project().unwrap();
        assert_ne!(shared, ws.investigation_dir());
        assert!(shared.starts_with(dir.join("cfg").join("investigations")));
        session.save_annotations().unwrap();
        let new_project = Project::open(&shared).unwrap();
        assert!(new_project.load_annotations(&target_a.sha256).is_err(), "build target's annotations must not be saved into the new session project");
        assert_eq!(
            inv.load_annotations(&target_a.sha256).unwrap().comments.get(&0x1000).map(String::as_str),
            Some("from build A"),
            "build A's own annotations stay intact"
        );
        let loaded = crate::tools::investigation_tools::load(&session);
        assert!(loaded.handoff.is_none(), "new shared investigation starts clean");
        assert!(ledger_ids(&session).is_empty());
        assert_eq!(session.unknowns().count(), 0);

        // Standalone `.cany` projects — including one beside `craft.json` with a different name
        // and one named `investigation.cany` without `craft.json` — stay open with their targets.
        for path in [dir.join("standalone.cany"), ws.root.join("other.cany"), dir.join("not-a-workspace").join("investigation.cany")] {
            let p = Project::create(&path, "Standalone", Purpose::Education).unwrap();
            session.open_project(p).unwrap();
            let tid = session.add_target(target_a.clone());
            assert!(!session.detach_workspace_investigation(), "standalone {} stays attached", path.display());
            assert_eq!(session.project.as_ref().map(|p| &p.root), Some(&path));
            assert_eq!(session.targets().count(), 1, "standalone {} keeps its target", path.display());
            assert_eq!(session.active_id(), Some(&tid), "standalone {} keeps its active target", path.display());
        }
    }

    /// A project switch must close the first project's open targets: a report for the new project
    /// would name them, and an annotation saved afterwards would go to the new project's store
    /// under the old target. Reopening the same project keeps its targets.
    #[test]
    fn opening_another_project_closes_its_targets_and_keeps_annotations_apart() {
        let dir = crate::testing::temp_dir();
        let a = Project::create(&dir.join("a.cany"), "A", Purpose::Education).unwrap();
        let b = Project::create(&dir.join("b.cany"), "B", Purpose::Education).unwrap();
        let target = Target::from_bytes(dir.join("tool.bin"), "tool.bin".into(), b"\x7fELF\x02\x01".to_vec());
        let mut session = crate::testing::session();

        session.open_project(a.clone()).unwrap();
        let id = session.add_target(target.clone());
        session.active_mut().unwrap().annotations.comments.insert(0x1000, "from A".into());
        session.save_annotations().unwrap();
        assert_eq!(a.load_annotations(&target.sha256).unwrap().comments.get(&0x1000).map(String::as_str), Some("from A"), "A keeps its own annotation");

        // Another project starts without the first project's target, and a save writes nothing to it.
        session.open_project(b.clone()).unwrap();
        assert_eq!(session.targets().count(), 0, "A's target is closed");
        assert!(session.active().is_err(), "and nothing is active");
        session.save_annotations().unwrap();
        assert!(b.load_annotations(&target.sha256).is_err(), "no annotation reached B's store");

        // Reopening the same project keeps a target opened for it, and its selection.
        session.open_project(b.clone()).unwrap();
        session.add_target(target.clone());
        session.open_project(b).unwrap();
        assert_eq!(session.targets().count(), 1, "reopening the same project keeps its target");
        assert_eq!(session.active().map(|t| t.target.id.clone()).ok(), Some(id.clone()), "and its selection");

        // Coming back to A doesn't reopen a target that was closed, and A's annotation is intact.
        session.open_project(a.clone()).unwrap();
        assert_eq!(session.targets().count(), 0, "returning to A doesn't reopen what was closed");
        assert_eq!(a.load_annotations(&target.sha256).unwrap().comments.get(&0x1000).map(String::as_str), Some("from A"));
    }

    /// A project that can't be read doesn't open, so the current project and its target stay as
    /// they were. A project whose unknowns folder is simply gone still opens, with none.
    #[test]
    fn an_unreadable_project_leaves_the_current_project_and_its_targets_alone() {
        let dir = crate::testing::temp_dir();
        let a = Project::create(&dir.join("a.cany"), "A", Purpose::Education).unwrap();
        let b = Project::create(&dir.join("b.cany"), "B", Purpose::Education).unwrap();
        let target = Target::from_bytes(dir.join("tool.bin"), "tool.bin".into(), b"\x7fELF\x02\x01".to_vec());
        let mut session = crate::testing::session();
        session.open_project(a.clone()).unwrap();
        let id = session.add_target(target);

        let Some(closed) = crate::tools::artifact_tools::walk_testing::close(&b.root.join("unknowns")) else { return };
        let refused = session.open_project(b);
        drop(closed);
        assert!(refused.is_err(), "an unreadable unknowns folder fails the open");
        assert_eq!(session.project.as_ref().map(|p| p.root.clone()), Some(a.root.clone()), "A is still open");
        assert_eq!(session.targets().count(), 1, "A's target is still open");
        assert_eq!(session.active_id(), Some(&id), "and still selected");

        // A project whose unknowns folder is missing still opens, with no questions.
        let c = Project::create(&dir.join("c.cany"), "C", Purpose::Education).unwrap();
        std::fs::remove_dir_all(c.root.join("unknowns")).unwrap();
        session.open_project(c).unwrap();
        assert_eq!(session.unknowns().count(), 0);
    }

    /// Guards that opening the first project loads stored annotations for targets already open
    /// before the project, so a later edit and save preserves existing project annotations.
    #[test]
    fn opening_the_first_project_loads_stored_annotations_for_open_targets() {
        let dir = crate::testing::temp_dir();
        let project = Project::create(&dir.join("p.cany"), "P", Purpose::Education).unwrap();
        let target = Target::from_bytes(dir.join("tool.bin"), "tool.bin".into(), b"\x7fELF\x02\x01".to_vec());

        let mut stored = Annotations::default();
        stored.names.insert(0x1000, "init_window".into());
        stored.comments.insert(0x1000, "stored comment".into());
        stored.inline_comments.insert(0x1004, "stored inline".into());
        stored.bookmarks.insert(0x1008, "stored bookmark".into());
        project.save_annotations(&target.sha256, &stored).unwrap();

        let mut session = crate::testing::session();
        session.add_target(target.clone());
        assert!(session.active().unwrap().annotations.names.is_empty(), "before opening a project, annotations start empty");

        session.open_project(project.clone()).unwrap();
        let loaded = &session.active().unwrap().annotations;
        assert_eq!(loaded.names.get(&0x1000).map(String::as_str), Some("init_window"));
        assert_eq!(loaded.comments.get(&0x1000).map(String::as_str), Some("stored comment"));
        assert_eq!(loaded.inline_comments.get(&0x1004).map(String::as_str), Some("stored inline"));
        assert_eq!(loaded.bookmarks.get(&0x1008).map(String::as_str), Some("stored bookmark"));

        session.active_mut().unwrap().annotations.comments.insert(0x2000, "added after open".into());
        session.save_annotations().unwrap();
        let persisted = project.load_annotations(&target.sha256).unwrap();
        assert_eq!(persisted.comments.get(&0x1000).map(String::as_str), Some("stored comment"));
        assert_eq!(persisted.comments.get(&0x2000).map(String::as_str), Some("added after open"));
        assert_eq!(persisted.names.get(&0x1000).map(String::as_str), Some("init_window"));
        assert_eq!(persisted.inline_comments.get(&0x1004).map(String::as_str), Some("stored inline"));
        assert_eq!(persisted.bookmarks.get(&0x1008).map(String::as_str), Some("stored bookmark"));
    }

    /// Guards that unsaved annotations made before opening the first project merge onto the
    /// project's stored annotations without losing either side, and that reopening the same
    /// project does not overwrite unsaved in-memory edits.
    #[test]
    fn opening_the_first_project_merges_unsaved_annotations_and_tolerates_corrupt_files() {
        let dir = crate::testing::temp_dir();
        let project = Project::create(&dir.join("merge.cany"), "Merge", Purpose::Education).unwrap();
        let target = Target::from_bytes(dir.join("a.bin"), "a.bin".into(), b"\x7fELF\x02\x01".to_vec());
        let corrupt_target = Target::from_bytes(dir.join("b.bin"), "b.bin".into(), b"\x7fELF\x02\x02".to_vec());

        let mut stored = Annotations::default();
        stored.names.insert(0x1000, "from_project".into());
        stored.names.insert(0x1004, "overridden_by_unsaved".into());
        stored.comments.insert(0x1000, "project comment".into());
        stored.comments.insert(0x1004, "old comment".into());
        stored.inline_comments.insert(0x1000, "project inline".into());
        stored.inline_comments.insert(0x1004, "old inline".into());
        stored.bookmarks.insert(0x1000, "project bookmark".into());
        stored.bookmarks.insert(0x1004, "old bookmark".into());
        project.save_annotations(&target.sha256, &stored).unwrap();

        // Corrupt the second target's annotation file on disk; open_project must still succeed.
        std::fs::write(project.root.join("annotations").join(format!("{}.json", corrupt_target.sha256)), b"{not json").unwrap();

        let mut session = crate::testing::session();
        let id_a = session.add_target(target.clone());
        let id_b = session.add_target(corrupt_target.clone());
        {
            let a = &mut session.target_mut(&id_a).unwrap().annotations;
            a.names.insert(0x1004, "fresh_local_name".into());
            a.names.insert(0x2000, "unsaved_name".into());
            a.comments.insert(0x1004, "fresh local comment".into());
            a.comments.insert(0x2000, "unsaved comment".into());
            a.inline_comments.insert(0x1004, "fresh local inline".into());
            a.inline_comments.insert(0x2000, "unsaved inline".into());
            a.bookmarks.insert(0x1004, "fresh local bookmark".into());
            a.bookmarks.insert(0x2000, "unsaved bookmark".into());
        }
        session.target_mut(&id_b).unwrap().annotations.comments.insert(0x3000, "kept on corrupt".into());

        session.open_project(project.clone()).unwrap();

        let merged = &session.target(&id_a).unwrap().annotations;
        assert_eq!(merged.names.get(&0x1000).map(String::as_str), Some("from_project"));
        assert_eq!(merged.names.get(&0x1004).map(String::as_str), Some("fresh_local_name"));
        assert_eq!(merged.names.get(&0x2000).map(String::as_str), Some("unsaved_name"));
        assert_eq!(merged.comments.get(&0x1000).map(String::as_str), Some("project comment"));
        assert_eq!(merged.comments.get(&0x1004).map(String::as_str), Some("fresh local comment"));
        assert_eq!(merged.comments.get(&0x2000).map(String::as_str), Some("unsaved comment"));
        assert_eq!(merged.inline_comments.get(&0x1000).map(String::as_str), Some("project inline"));
        assert_eq!(merged.inline_comments.get(&0x1004).map(String::as_str), Some("fresh local inline"));
        assert_eq!(merged.inline_comments.get(&0x2000).map(String::as_str), Some("unsaved inline"));
        assert_eq!(merged.bookmarks.get(&0x1000).map(String::as_str), Some("project bookmark"));
        assert_eq!(merged.bookmarks.get(&0x1004).map(String::as_str), Some("fresh local bookmark"));
        assert_eq!(merged.bookmarks.get(&0x2000).map(String::as_str), Some("unsaved bookmark"));
        assert_eq!(session.target(&id_b).unwrap().annotations.comments.get(&0x3000).map(String::as_str), Some("kept on corrupt"));

        // Reopening the same project must keep unsaved in-memory edits (including removals) instead of reloading from disk.
        session.target_mut(&id_a).unwrap().annotations.names.insert(0x1004, "edited_in_memory".into());
        session.target_mut(&id_a).unwrap().annotations.names.remove(&0x1000);
        session.open_project(project).unwrap();
        assert_eq!(session.target(&id_a).unwrap().annotations.names.get(&0x1004).map(String::as_str), Some("edited_in_memory"));
        assert!(!session.target(&id_a).unwrap().annotations.names.contains_key(&0x1000));
    }

    /// Settings passed into `Session::for_a_run_from` were read earlier by the caller; leaving the
    /// stamp unknown ensures a write between that read and the first refresh is picked up instead
    /// of pairing older settings with the newer file's stamp.
    #[test]
    fn for_a_run_from_picks_up_file_changed_before_first_refresh() {
        let dir = crate::testing::temp_dir();
        let path = dir.join("config.toml");

        let mut settings_a = Settings::default();
        settings_a.engines.tools.chromium = Some(std::path::PathBuf::from("/nowhere/chromium-a"));
        settings_a.save_to(&path).unwrap();
        let read_a = Settings::load_from(&path);

        // File changes to B between the caller's read of A and constructing the run session.
        let mut settings_b = Settings::default();
        settings_b.engines.tools.chromium = Some(std::path::PathBuf::from("/nowhere/chromium-b"));
        settings_b.save_to(&path).unwrap();

        let mut session = Session::for_a_run_from(read_a, Some(dir.clone()), Some(false));
        assert!(session.settings_stamp().is_none(), "stamp starts unknown for caller-read settings");
        assert!(session.reload_settings_if_changed(), "first refresh reads the newer file on disk");
        assert_eq!(session.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/chromium-b")));
        assert!(!session.reload_settings_if_changed(), "subsequent refresh skips the unchanged file");

        // Normal no-write case: settings B passed in, file unchanged, first refresh keeps B cleanly.
        let read_b = Settings::load_from(&path);
        let mut unchanged = Session::for_a_run_from(read_b, Some(dir), Some(false));
        assert!(unchanged.reload_settings_if_changed());
        assert_eq!(unchanged.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/chromium-b")));
        assert!(!unchanged.reload_settings_if_changed());
    }

    /// `refresh_settings_stamp` leaves `settings_stamp` unknown so an external write landing right
    /// after a save (even with the same length and mtime tick) is never recorded as ours and
    /// skipped, while a subsequent check after an uncontested save keeps our saved settings and
    /// runtime-only flags without spuriously bumping `settings_rev`.
    #[test]
    fn refresh_settings_stamp_applies_external_write_before_next_check() {
        use std::path::PathBuf;

        let dir = crate::testing::temp_dir();
        let mut session = Session::isolated(&dir);
        let path = session.settings_path();
        session.settings.engines.only_configured = true;

        // Case 1: external writer writes same-length content between `save_to` and `refresh_settings_stamp`.
        session.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/saved-aaaa"));
        session.settings.save_to(&path).unwrap();

        let mut external = Settings::load_from(&path);
        external.engines.tools.chromium = Some(PathBuf::from("/nowhere/ext-writer"));
        external.save_to(&path).unwrap();

        let rev_before = session.settings_rev();
        session.refresh_settings_stamp();
        assert!(session.settings_stamp().is_none(), "stamp stays unknown after save");
        assert_eq!(session.settings_rev(), rev_before + 1, "save increments settings_rev");

        assert!(session.reload_settings_if_changed(), "next check reads disk and applies the external write");
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/ext-writer")));
        assert!(session.settings.engines.only_configured, "runtime-only flag survives reload");
        assert!(!session.reload_settings_if_changed(), "stamp is cached after reading");

        // Case 2: external write lands after `refresh_settings_stamp` and before the next check.
        session.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/saved-bbbb"));
        session.settings.save_to(&path).unwrap();
        session.refresh_settings_stamp();

        let mut external_after = Settings::load_from(&path);
        external_after.engines.tools.chromium = Some(PathBuf::from("/nowhere/ext-second"));
        external_after.save_to(&path).unwrap();

        assert!(session.reload_settings_if_changed());
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/ext-second")));

        // Case 3: uncontested save followed by a check keeps our settings without bumping `settings_rev`.
        session.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/saved-cccc"));
        session.settings.save_to(&path).unwrap();
        session.refresh_settings_stamp();
        let rev_after_save = session.settings_rev();

        assert!(session.reload_settings_if_changed());
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/saved-cccc")));
        assert!(session.settings.engines.only_configured);
        assert_eq!(session.settings_rev(), rev_after_save, "re-reading identical saved settings does not spuriously bump settings_rev");
        assert!(!session.reload_settings_if_changed());
    }

    /// `Session::new` starts with an unknown `settings_stamp` (`None`) so caller-supplied settings
    /// are never paired with a newer file's stamp.
    #[test]
    fn new_starts_with_unknown_settings_stamp() {
        let session = Session::new(Settings::default());
        assert!(session.settings_stamp().is_none());
    }

    /// On a parse or read error, `reload_settings_if_changed` keeps the old settings and caches
    /// the broken file's stamp so subsequent calls do not re-read and re-log it until the file
    /// changes again, at which point a valid rewrite is picked up.
    #[test]
    fn reload_settings_records_stamp_on_read_or_parse_error_and_reloads_when_fixed() {
        use std::path::PathBuf;

        let dir = crate::testing::temp_dir();
        let mut session = Session::isolated(&dir);
        let path = session.settings_path();
        session.settings.engines.tools.chromium = Some(PathBuf::from("/nowhere/initial-chromium"));
        session.settings.save_to(&path).unwrap();
        session.refresh_settings_stamp();
        assert!(session.reload_settings_if_changed());
        let rev_before = session.settings_rev();

        // Parse error: malformed TOML keeps old settings and caches the broken file's stamp.
        std::fs::write(&path, b"not valid toml = = = [broken").unwrap();
        let malformed_stamp = crate::settings::file_stamp(&path).unwrap();
        assert!(!session.reload_settings_if_changed());
        assert_eq!(session.settings_stamp(), Some(malformed_stamp), "malformed file stamp is cached");
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/initial-chromium")));
        assert_eq!(session.settings_rev(), rev_before);
        // Repeated calls with the same broken file short-circuit without changing state.
        assert!(!session.reload_settings_if_changed());
        assert_eq!(session.settings_stamp(), Some(malformed_stamp));

        // Read error (invalid UTF-8, different byte length -> new stamp): also keeps old settings and caches stamp.
        std::fs::write(&path, [0xff, 0xfe, 0xfd]).unwrap();
        let non_utf8_stamp = crate::settings::file_stamp(&path).unwrap();
        assert_ne!(non_utf8_stamp, malformed_stamp);
        assert!(!session.reload_settings_if_changed());
        assert_eq!(session.settings_stamp(), Some(non_utf8_stamp), "unreadable file stamp is cached");
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/initial-chromium")));
        assert_eq!(session.settings_rev(), rev_before);
        assert!(!session.reload_settings_if_changed());
        assert_eq!(session.settings_stamp(), Some(non_utf8_stamp));

        // A later valid write (new stamp) is read and applied.
        let mut fixed = Settings::default();
        fixed.engines.tools.chromium = Some(PathBuf::from("/nowhere/fixed-chromium"));
        fixed.save_to(&path).unwrap();
        let fixed_stamp = crate::settings::file_stamp(&path).unwrap();
        assert_ne!(fixed_stamp, non_utf8_stamp);
        assert!(session.reload_settings_if_changed(), "fixed config.toml with new stamp is reloaded");
        assert_eq!(session.settings_stamp(), Some(fixed_stamp));
        assert_eq!(session.settings.engines.tools.chromium, Some(PathBuf::from("/nowhere/fixed-chromium")));
        assert_eq!(session.settings_rev(), rev_before + 1);
        assert!(!session.reload_settings_if_changed());
    }
}
