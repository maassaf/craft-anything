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
    /// A build investigation's captured owner, independent of the session's question inbox.
    project_owner: Option<(std::path::PathBuf, crate::workspace::ProjectIdentity)>,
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
}

impl Session {
    /// The root of the open project, if one is open.
    pub fn project_root(&self) -> Option<std::path::PathBuf> {
        self.project.as_ref().map(|p| p.root.clone())
    }

    pub fn new(settings: Settings) -> Self {
        Session { settings, ..Default::default() }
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
        Session { settings, config_dir: Some(dir.to_path_buf()), ..Default::default() }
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
    pub fn for_a_run_from(settings: Settings, config_dir: Option<std::path::PathBuf>, deep_for_run: Option<bool>) -> Session {
        Session { settings, config_dir, deep_for_run, ..Default::default() }
    }

    /// Take on what the person changes in the app while this session works: settings and what
    /// they've allowed for this project. Asset keys are shared by the engines themselves
    /// ([`crate::Engine::load_asset_keys`]). Not the mode: a Clean room run that took on Deep mode
    /// would read inside the original for a build recorded as Clean room.
    pub fn follow(&mut self, app: &Session) {
        use craft_anything_engines::assets::AssetProviders;
        self.settings.clone_from(&app.settings);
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

    /// Keep a project started in a folder the person picked in the project list
    /// ([`Settings::remember_project`]), saving settings when that changed them.
    pub fn remember_project(&mut self, root: &std::path::Path) -> Result<(), craft_anything_evidence::ToolError> {
        let mut next = self.settings.clone();
        if next.remember_project(root) {
            next.save_to(&self.config_dir().join("config.toml"))?;
            self.settings = next;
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
            let _project = self.reserve_project(project)?;
            project.save_annotations(&t.target.sha256, &t.annotations)?;
        }
        Ok(())
    }

    // ---- evidence ----

    /// Record evidence in the ledger (and the project store, when a project is open).
    pub fn record(&mut self, ev: Evidence) -> Result<(), ToolError> {
        if let Some(project) = &self.project {
            let _project = self.reserve_project(project)?;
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
        self.project_owner = None;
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
            let _project = self.reserve_project(project)?;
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
        self.project_owner = None;
        crate::tools::investigation_tools::refresh(self);
        Ok(())
    }

    /// Bind the open investigation while its owner's reservation is held. The app may retain
    /// another run's question inbox, so its investigation keeps this identity separately.
    pub fn bind_project_owner(&mut self, identity: &crate::workspace::ProjectIdentity) {
        self.project_owner = self
            .project
            .as_ref()
            .filter(|project| project_belongs_to(project, identity.root()))
            .map(|project| (crate::workspace::normalized(&project.root), identity.clone()));
    }

    fn owner_of(&self, project: &Project) -> Result<Option<crate::workspace::ProjectIdentity>, ToolError> {
        if let Some((root, identity)) = &self.project_owner
            && *root == crate::workspace::normalized(&project.root)
        {
            return Ok(Some(identity.clone()));
        }
        let Some(bound) = self.ext.get::<crate::inbox::InboxDir>() else { return Ok(None) };
        let Some(root) = bound.inbox.project_root() else { return Ok(None) };
        if !project_is_workspace_investigation(project, root) {
            return Ok(None);
        }
        Ok(bound.inbox.project_identity()?.cloned())
    }

    fn reserve_project(&self, project: &Project) -> Result<Option<crate::workspace::ProjectGuard>, ToolError> {
        self.owner_of(project)?.map(|identity| identity.reserve()).transpose()
    }

    /// Refresh the attached investigation without opening a replacement at its old pathname.
    /// An explicit `open_project` starts a new attachment instead.
    pub fn refresh_project(&mut self) -> Result<(), ToolError> {
        let Some(project) = self.project.clone() else { return Ok(()) };
        let owner = self.owner_of(&project)?;
        let _project = owner.as_ref().map(crate::workspace::ProjectIdentity::reserve).transpose()?;
        let bound = self.project_owner.clone();
        self.open_project(project)?;
        self.project_owner = bound;
        Ok(())
    }
}

fn project_belongs_to(project: &Project, root: &std::path::Path) -> bool {
    crate::workspace::normalized(&project.root).starts_with(root) || crate::workspace::really_inside(root, &project.root)
}

fn project_is_workspace_investigation(project: &Project, root: &std::path::Path) -> bool {
    use crate::workspace::{inside, normalized, real_path};
    let expected = normalized(&root.join("investigation.cany"));
    let actual = normalized(&project.root);
    if inside(&expected, &actual) && inside(&actual, &expected) {
        return true;
    }
    let (Some(expected), Some(actual)) = (real_path(&expected), real_path(&actual)) else { return false };
    inside(&expected, &actual) && inside(&actual, &expected)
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

    #[test]
    fn a_failed_inbox_identity_blocks_only_its_own_investigation() {
        use crate::inbox::InboxDir;
        use crate::workspace::{MANIFEST, TargetRef, Workspace};
        for outside_inbox in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let ws = Workspace::create(dir.path(), "Broken", "Keep it", TargetRef::None).unwrap();
            let owned = Project::create(&ws.investigation_dir(), "Owned", Purpose::default()).unwrap();
            #[cfg(unix)]
            let owned = {
                let alias = dir.path().join("investigation-alias");
                std::os::unix::fs::symlink(&owned.root, &alias).unwrap();
                [owned, Project::open(&alias).unwrap()]
            };
            #[cfg(not(unix))]
            let owned = [owned];
            let standalones =
                [dir.path().join("standalone.cany"), ws.root.join("other.cany")].map(|path| Project::create(&path, "Standalone", Purpose::default()).unwrap());
            std::fs::write(ws.root.join(MANIFEST), b"{ incomplete manifest").unwrap();
            let inbox = if outside_inbox {
                InboxDir { inbox: crate::inbox::Inbox::for_project(&ws, dir.path().join("elsewhere")) }
            } else {
                InboxDir::new(ws.inbox_dir())
            };
            let failed = inbox.inbox.project_identity().unwrap_err();
            let mut session = crate::testing::session();
            session.ext.insert(std::sync::Arc::new(inbox));
            let target = Target::from_bytes(dir.path().join("fixture.bin"), "fixture.bin".into(), b"fixture".to_vec());
            for standalone in standalones {
                session.open_project(standalone.clone()).unwrap();
                let item = evidence("standalone despite unrelated inbox failure");
                session.record(item.clone()).expect("an unrelated failed inbox must not block standalone evidence");
                assert_eq!(standalone.load_evidence(&item.id).unwrap().id, item.id);
                let unknown = Unknown::new("Standalone question", "storage", Severity::Medium);
                session.put_unknown(unknown.clone()).unwrap();
                session.add_target(target.clone());
                session.active_mut().unwrap().annotations.comments.insert(1, "standalone annotation".into());
                session.save_annotations().unwrap();
                assert_eq!(standalone.load_annotations(&target.sha256).unwrap().comments.get(&1).map(String::as_str), Some("standalone annotation"));
                session.refresh_project().unwrap();
                assert!(session.unknown(&unknown.id).is_some());
            }

            for owned in owned {
                session.open_project(owned).unwrap();
                assert_eq!(session.record(evidence("owned failure")).unwrap_err().message, failed.message);
                assert_eq!(session.put_unknown(Unknown::new("Owned question", "storage", Severity::Medium)).unwrap_err().message, failed.message);
                session.add_target(target.clone());
                assert_eq!(session.save_annotations().unwrap_err().message, failed.message);
                assert_eq!(session.refresh_project().unwrap_err().message, failed.message);
            }
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_failed_inbox_keeps_its_captured_owner_when_an_alias_disappears() {
        use crate::inbox::InboxDir;
        use crate::workspace::{MANIFEST, TargetRef, Workspace};
        let directory = tempfile::tempdir().unwrap();
        let ws = Workspace::create(directory.path(), "Original", "Keep its ownership", TargetRef::None).unwrap();
        let project = Project::create(&ws.investigation_dir(), "Owned", Purpose::default()).unwrap();
        let alias = directory.path().join("alias");
        std::os::unix::fs::symlink(&ws.root, &alias).unwrap();
        std::fs::write(ws.root.join(MANIFEST), b"{ incomplete manifest").unwrap();
        let inbox = InboxDir::new(alias.join("inbox"));
        let failed = inbox.inbox.project_identity().unwrap_err();
        std::fs::remove_file(alias).unwrap();
        let mut session = crate::testing::session();
        session.open_project(project).unwrap();
        session.ext.insert(std::sync::Arc::new(inbox));
        let error =
            session.record(evidence("owned after alias disappeared")).expect_err("a failed inbox must retain its original owner after its alias disappears");
        assert_eq!(error.message, failed.message);
    }

    #[test]
    fn retained_unknowns_and_annotations_cannot_reach_a_replacement() {
        use crate::inbox::InboxDir;
        use crate::workspace::{MANIFEST, TargetRef, Workspace};
        for explicit_owner in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let ws = Workspace::create(dir.path(), "Original", "Keep it", TargetRef::None).unwrap();
            let project = Project::create(&ws.investigation_dir(), "Original", Purpose::default()).unwrap();
            let target = Target::from_bytes(dir.path().join("fixture.bin"), "fixture.bin".into(), b"fixture".to_vec());
            let mut session = crate::testing::session();
            session.open_project(project).unwrap();
            if explicit_owner {
                let _project = ws.reserve().unwrap();
                session.bind_project_owner(ws.identity().unwrap());
            } else {
                session.ext.insert(std::sync::Arc::new(InboxDir::for_project(&ws)));
            }
            session.add_target(target);
            session.put_unknown(Unknown::new("Original question", "storage", Severity::Medium)).unwrap();
            session.save_annotations().unwrap();
            ws.clone().delete().unwrap();
            let replacement = Workspace::create_at(&ws.root, "Replacement", "Leave it intact", TargetRef::None, None).unwrap();
            let manifest = std::fs::read(replacement.root.join(MANIFEST)).unwrap();
            let unknown = Unknown::new("Stale question", "storage", Severity::Medium);
            let unknown_id = unknown.id.clone();
            let error = session.put_unknown(unknown).expect_err("a retained unknown must not reach the replacement");
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(session.unknown(&unknown_id).is_none());
            session.active_mut().unwrap().annotations.comments.insert(1, "stale annotation".into());
            let error = session.save_annotations().expect_err("retained annotations must not reach the replacement");
            assert_eq!(error.code, ErrorCode::FileChanged);
            assert!(!replacement.investigation_dir().exists());
            assert_eq!(std::fs::read(replacement.root.join(MANIFEST)).unwrap(), manifest);
        }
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
}
