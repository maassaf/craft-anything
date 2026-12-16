//! Coordination between cooperating Craft processes. The reservation lives in the project's
//! owned inbox and survives deletion; a new project in that shell gets a new incarnation.
//! External programs that rename these directories do not participate in this protocol.

use super::{MANIFEST, Manifest, OWN_NAMES, Workspace};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::fs::{open_lock_file, open_regular_file, read_file_capped, read_open_file_capped, write_atomic_private};
use same_file::Handle;
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub(crate) const LOCK: &str = "project.lock";
pub(crate) const RECORD: &str = "project-lifecycle.json";
const RECORD_KIND: &str = "craft-anything-project-lifecycle";
const MAX_RECORD_BYTES: u64 = 4096;
const LOCK_WAIT: Duration = Duration::from_secs(2);

/// A long-lived writer's original directory and project, captured when it is opened. Keeping
/// the directory handle alive prevents a reused directory inode from looking like the old one.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectIdentity {
    root: PathBuf,
    directory: Arc<Handle>,
    generation: Option<String>,
    created_ms: u64,
}

impl ProjectIdentity {
    pub(super) fn capture(root: &Path, manifest: &Manifest) -> Result<Self, ToolError> {
        if manifest.version <= super::MANIFEST_VERSION
            && manifest.generation.as_ref().is_some_and(|value| value.len() != 32 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()))
        {
            return Err(ToolError::invalid("The project's generation is not a 128-bit hexadecimal identity."));
        }
        let root = std::fs::canonicalize(root).map_err(|error| ToolError::io(root.display(), error))?;
        let directory = Arc::new(Handle::from_path(&root).map_err(|error| ToolError::io(root.display(), error))?);
        Ok(Self { root, directory, generation: manifest.generation.clone(), created_ms: manifest.created_ms })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn generation(&self) -> Option<&str> {
        self.generation.as_deref()
    }

    /// Read current person-owned choices without adopting a replacement at the same path.
    pub fn workspace(&self) -> Result<Workspace, ToolError> {
        let manifest = self.current_manifest()?;
        Ok(Workspace { root: self.root.clone(), manifest, identity: Some(self.clone()) })
    }

    /// A nonmutating read check. Call before and after a compound snapshot; its original
    /// identity, not a fresh path open, remains the authority for a later save.
    pub fn check_read(&self, root: &Path) -> Result<(), ToolError> {
        self.check_directory(root)?;
        self.current_manifest().map(|_| ())
    }

    fn current_manifest(&self) -> Result<Manifest, ToolError> {
        self.check_directory(&self.root)?;
        let manifest = Workspace::read_manifest_at(&self.root)?;
        self.check_directory(&self.root)?;
        if !self.matches(&manifest) {
            return Err(changed());
        }
        Ok(manifest)
    }

    pub(super) fn is_directory(&self, directory: &Handle) -> bool {
        self.directory.as_ref() == directory
    }

    pub(crate) fn check_directory(&self, root: &Path) -> Result<(), ToolError> {
        let current = Handle::from_path(root).map_err(|_| changed())?;
        if self.directory.as_ref() != &current {
            return Err(changed());
        }
        Ok(())
    }

    pub(super) fn matches(&self, manifest: &Manifest) -> bool {
        self.generation == manifest.generation && self.created_ms == manifest.created_ms
    }

    /// Acquire before any project-owned mutation. Callers already holding a reservation pass
    /// that guard down instead: the OS lock is deliberately not reentrant.
    pub fn reserve(&self) -> Result<ProjectGuard, ToolError> {
        self.reserve_for(false, None, false)
    }

    /// A waiter holds no feed/request lock while acquiring this guard. An already accepted
    /// answer must finish before cancellation or timeout can withdraw its request.
    pub(crate) fn reserve_waiting(&self, interrupted: &dyn Fn() -> Result<(), ToolError>) -> Result<ProjectGuard, ToolError> {
        self.reserve_for(false, Some(interrupted), false)
    }

    pub(super) fn reserve_delete(&self) -> Result<ProjectGuard, ToolError> {
        self.reserve_for(true, None, true)
    }

    /// Manifest read/modify/write and copying need a stable project-wide snapshot.
    pub fn reserve_exclusive(&self) -> Result<ProjectGuard, ToolError> {
        self.reserve_for(false, None, true)
    }

    fn reserve_for(&self, terminal: bool, wait: Option<&dyn Fn() -> Result<(), ToolError>>, exclusive: bool) -> Result<ProjectGuard, ToolError> {
        self.check_directory(&self.root)?;
        let ancestors = ProjectGuard::ancestors(&self.root, wait)?;
        let mut guard = self.reserve_self(terminal, wait, exclusive)?;
        guard.ancestors = ancestors;
        Ok(guard)
    }

    // Ancestors are already reserved in root-to-leaf order. A parent deletion also uses this
    // entry point for its descendants, without trying to reacquire its own exclusive lock.
    fn reserve_self(&self, terminal: bool, wait: Option<&dyn Fn() -> Result<(), ToolError>>, exclusive: bool) -> Result<ProjectGuard, ToolError> {
        self.reserve_self_observing(terminal, wait, exclusive, || {})
    }

    fn reserve_self_observing(
        &self,
        terminal: bool,
        wait: Option<&dyn Fn() -> Result<(), ToolError>>,
        exclusive: bool,
        observed: impl FnOnce(),
    ) -> Result<ProjectGuard, ToolError> {
        self.check_directory(&self.root)?;
        // Before the first coordination file exists, the legacy manifest is the existing
        // rendezvous with a parent deletion. Keep it until project.lock owns the reservation.
        let _legacy =
            if self.generation.is_none() && !entry_exists(&self.root.join("inbox").join(RECORD))? { Some(self.lock_legacy(false, wait)?) } else { None };
        observed();
        let manifest = Workspace::read_manifest_at(&self.root)?;
        if !self.matches(&manifest) {
            return Err(changed());
        }
        if manifest.version > super::MANIFEST_VERSION {
            return Err(newer_project(manifest.version));
        }
        let mut guard = ProjectGuard::open(&self.root, self.generation.is_none(), wait, exclusive)?;
        self.check_manifest(&guard)?;
        if guard.record.is_none() && self.generation.is_some() {
            return Err(invalid_reservation(&self.root.join("inbox")));
        }
        if guard.record.is_none() && !exclusive {
            // Legacy projects acquire their reservation once under an exclusive lock. Never
            // upgrade a held shared lock: another reader may be making the same transition.
            drop(guard);
            guard = ProjectGuard::open(&self.root, true, wait, true)?;
            self.check_manifest(&guard)?;
            if guard.record.is_none() {
                let current = Workspace::read_manifest_at(&self.root)?;
                guard.write_record(Record::for_manifest(&current, State::Active))?;
            }
            drop(guard);
            guard = ProjectGuard::open(&self.root, false, wait, false)?;
        }
        self.check_manifest(&guard)?;
        let current = Workspace::read_manifest_at(&self.root)?;
        if guard.record.is_none() {
            guard.write_record(Record::for_manifest(&current, State::Active))?;
        }
        let Some(record) = &guard.record else { return Err(changed()) };
        if !record.matches(self) || (!terminal && record.state != State::Active) {
            return Err(changed());
        }
        Ok(guard)
    }

    fn lock_legacy(&self, exclusive: bool, wait: Option<&dyn Fn() -> Result<(), ToolError>>) -> Result<std::fs::File, ToolError> {
        let path = self.root.join(MANIFEST);
        let (mut file, metadata) = open_regular_file(&path)?;
        lock_file(&file, &path, wait, exclusive)?;
        let held =
            Handle::from_file(file.try_clone().map_err(|error| ToolError::io(path.display(), error))?).map_err(|error| ToolError::io(path.display(), error))?;
        self.check_directory(&self.root)?;
        if held != Handle::from_path(&path).map_err(|_| changed())? {
            return Err(changed());
        }
        // Windows enforces an exclusive file lock on other read handles. Validate using the
        // handle that owns this lock, and reject an atomic replacement of its path as well.
        let manifest = super::read_manifest(&read_open_file_capped(&mut file, &path, &metadata, u64::MAX)?)?;
        self.check_directory(&self.root)?;
        if !self.matches(&manifest) || held != Handle::from_path(&path).map_err(|_| changed())? {
            return Err(changed());
        }
        if manifest.version > super::MANIFEST_VERSION {
            return Err(newer_project(manifest.version));
        }
        Ok(file)
    }

    fn check_manifest(&self, guard: &ProjectGuard) -> Result<(), ToolError> {
        guard.check_directory()?;
        self.check_directory(&guard.root)?;
        let current = Workspace::read_manifest_at(&self.root)?;
        if !self.matches(&current) {
            return Err(changed());
        }
        if current.version > super::MANIFEST_VERSION {
            return Err(newer_project(current.version));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum State {
    Preparing,
    Active,
    Terminal,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Record {
    kind: String,
    version: u32,
    generation: Option<String>,
    created_ms: u64,
    app_in_root: bool,
    state: State,
}

impl Record {
    fn for_manifest(manifest: &Manifest, state: State) -> Self {
        Self {
            kind: RECORD_KIND.into(),
            version: 1,
            generation: manifest.generation.clone(),
            created_ms: manifest.created_ms,
            app_in_root: manifest.app_in_root,
            state,
        }
    }

    fn matches(&self, identity: &ProjectIdentity) -> bool {
        self.generation == identity.generation && self.created_ms == identity.created_ms
    }
}

/// One short project operation. Live answer callers take their FeedLog mutex before this
/// guard, then the request sidecar, then the feed lock. Never hold it while an agent waits.
#[derive(Debug)]
pub struct ProjectGuard {
    root: PathBuf,
    directory: Handle,
    coordination: Handle,
    _lock: std::fs::File,
    record: Option<Record>,
    created_inbox: bool,
    exclusive: bool,
    ancestors: Vec<ProjectGuard>,
}

pub(super) struct DescendantGuards {
    _projects: Vec<ProjectGuard>,
    legacy: Vec<LegacyDescendant>,
}

struct LegacyDescendant {
    root: PathBuf,
    identity: ProjectIdentity,
    lock: std::fs::File,
}

impl DescendantGuards {
    pub(super) fn remove_legacy_manifests(&mut self, path: &Path) -> Result<(), ToolError> {
        let mut index = 0;
        while index < self.legacy.len() {
            let child = &self.legacy[index];
            if !child.root.starts_with(path) {
                index += 1;
                continue;
            }
            child.identity.check_directory(&child.root)?;
            let manifest = child.root.join(MANIFEST);
            {
                let held = Handle::from_file(child.lock.try_clone().map_err(|error| ToolError::io(manifest.display(), error))?)
                    .map_err(|error| ToolError::io(manifest.display(), error))?;
                if held != Handle::from_path(&manifest).map_err(|_| changed())? {
                    return Err(changed());
                }
                // A first initializer may already be waiting on this manifest. Retire its
                // path under the lock, so it cannot establish new coordination after release.
                std::fs::remove_file(&manifest).map_err(|error| ToolError::io(manifest.display(), error))?;
            }
            // Close our handles before removing the containing directory: Windows keeps a
            // deleted, open manifest pending until its last handle is closed.
            drop(self.legacy.remove(index));
        }
        Ok(())
    }
}

impl ProjectGuard {
    fn open(root: &Path, create: bool, wait: Option<&dyn Fn() -> Result<(), ToolError>>, exclusive: bool) -> Result<Self, ToolError> {
        let directory = Handle::from_path(root).map_err(|error| ToolError::io(root.display(), error))?;
        let inbox = root.join("inbox");
        let mut created_inbox = false;
        if create {
            let builder = std::fs::DirBuilder::new();
            #[cfg(unix)]
            let mut builder = builder;
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt as _;
                builder.mode(0o700);
            }
            match builder.create(&inbox) {
                Ok(()) => created_inbox = true,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(ToolError::io(inbox.display(), error)),
            }
        }
        let metadata = std::fs::symlink_metadata(&inbox).map_err(|error| ToolError::io(inbox.display(), error))?;
        if !ordinary_directory(&metadata) {
            return Err(ToolError::invalid("The project's inbox is not an ordinary directory. Nothing was changed."));
        }
        let path = inbox.join(LOCK);
        let file = open_lock_file(&path, create)?;
        lock_file(&file, &path, wait, exclusive)?;
        let coordination =
            Handle::from_file(file.try_clone().map_err(|error| ToolError::io(path.display(), error))?).map_err(|error| ToolError::io(path.display(), error))?;
        let mut guard = Self { root: root.to_path_buf(), directory, coordination, _lock: file, record: None, created_inbox, exclusive, ancestors: Vec::new() };
        guard.check_directory()?;
        guard.record = read_record(&inbox)?;
        Ok(guard)
    }

    fn coordination_at(root: &Path) -> Result<(bool, bool), ToolError> {
        let inbox = root.join("inbox");
        match std::fs::symlink_metadata(&inbox) {
            Ok(metadata) if ordinary_directory(&metadata) => Ok((entry_exists(&inbox.join(LOCK))?, entry_exists(&inbox.join(RECORD))?)),
            Ok(_) => Ok((false, false)),
            Err(error) if matches!(error.kind(), std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory) => Ok((false, false)),
            Err(error) => Err(ToolError::io(inbox.display(), error)),
        }
    }

    fn legacy_at(root: &Path, has_lock: bool) -> Result<Option<ProjectIdentity>, ToolError> {
        // A lock-name collision alone is not a Craft project. A recognized legacy manifest
        // can own an existing lock, or initialize one when a writer first reserves it.
        let Ok(workspace) = Workspace::open(root) else { return Ok(None) };
        if workspace.is_read_only() {
            return if has_lock { Err(newer_project(workspace.manifest.version)) } else { Ok(None) };
        }
        if workspace.manifest.generation.is_some() {
            return if has_lock { Err(invalid_reservation(&root.join("inbox"))) } else { Ok(None) };
        }
        Ok(Some(workspace.identity()?.clone()))
    }

    fn at(root: &Path, wait: Option<&dyn Fn() -> Result<(), ToolError>>, exclusive: bool) -> Result<Option<Self>, ToolError> {
        let (has_lock, has_record) = Self::coordination_at(root)?;
        if !has_record {
            return Self::legacy_at(root, has_lock)?.map(|identity| identity.reserve_self(true, wait, exclusive)).transpose();
        }
        if entry_exists(&root.join(MANIFEST))? {
            let workspace = Workspace::open(root)?;
            return workspace.identity()?.reserve_self(true, wait, exclusive).map(Some);
        }
        // Preparing and terminal shells have no manifest. Their existing coordination file
        // still serializes a creator or cleanup; unknown partial state is not safe to remove.
        let guard = Self::open(root, false, wait, exclusive)?;
        if guard.record.is_none() {
            return Err(invalid_reservation(&root.join("inbox")));
        }
        Ok(Some(guard))
    }

    fn ancestors(root: &Path, wait: Option<&dyn Fn() -> Result<(), ToolError>>) -> Result<Vec<Self>, ToolError> {
        let mut roots: Vec<_> = root.ancestors().skip(1).collect();
        roots.reverse();
        let mut guards = Vec::new();
        for root in roots {
            if let Some(guard) = Self::at(root, wait, false)? {
                guards.push(guard);
            }
        }
        Ok(guards)
    }

    /// Called with the deleting parent's exclusive reservation, before its terminal record or
    /// any payload changes. Existing children that began before this ancestor was a project
    /// may not hold its shared lock, so also reserve their own coordination files directly.
    pub(super) fn descendants(paths: &[PathBuf]) -> Result<DescendantGuards, ToolError> {
        let mut pending = paths.to_vec();
        pending.sort();
        pending.reverse();
        let mut guards = DescendantGuards { _projects: Vec::new(), legacy: Vec::new() };
        while let Some(root) = pending.pop() {
            let metadata = match std::fs::symlink_metadata(&root) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => return Err(ToolError::io(root.display(), error)),
            };
            if !ordinary_directory(&metadata) {
                continue;
            }
            let (has_lock, has_record) = Self::coordination_at(&root)?;
            if has_record {
                let guard = Self::open(&root, false, None, true)?;
                let Some(record) = &guard.record else { return Err(invalid_reservation(&root.join("inbox"))) };
                if entry_exists(&root.join(MANIFEST))? {
                    let workspace = Workspace::open(&root)?;
                    let identity = workspace.identity()?;
                    identity.check_manifest(&guard)?;
                    if !record.matches(identity) {
                        return Err(changed());
                    }
                }
                guards._projects.push(guard);
            } else if let Some(identity) = Self::legacy_at(&root, has_lock)? {
                let legacy = identity.lock_legacy(true, None)?;
                // An initializer may have published its persistent lock while this scan
                // waited. Release the manifest before waiting on that lock: a live writer
                // must still be able to read it through another handle on Windows.
                let path = root.join("inbox").join(LOCK);
                if entry_exists(&path)? {
                    let coordination = Handle::from_file(open_lock_file(&path, false)?).map_err(|error| ToolError::io(path.display(), error))?;
                    drop(legacy);
                    let guard = Self::open(&root, false, None, true)?;
                    if guard.coordination != coordination {
                        return Err(changed());
                    }
                    identity.check_manifest(&guard)?;
                    if guard.record.as_ref().is_some_and(|record| !record.matches(&identity)) {
                        return Err(changed());
                    }
                    guards._projects.push(guard);
                } else {
                    guards.legacy.push(LegacyDescendant { root: root.clone(), identity, lock: legacy });
                }
            }
            let mut children = Vec::new();
            for entry in std::fs::read_dir(&root).map_err(|error| ToolError::io(root.display(), error))? {
                let entry = entry.map_err(|error| ToolError::io(root.display(), error))?;
                let kind = entry.file_type().map_err(|error| ToolError::io(entry.path().display(), error))?;
                if kind.is_dir() && !kind.is_symlink() {
                    children.push(entry.path());
                }
            }
            children.sort();
            pending.extend(children.into_iter().rev());
        }
        Ok(guards)
    }

    pub(super) fn prepare(root: &Path, manifest: &Manifest) -> Result<Self, ToolError> {
        Self::prepare_observing(root, manifest, || {})
    }

    fn prepare_observing(root: &Path, manifest: &Manifest, observed: impl FnOnce()) -> Result<Self, ToolError> {
        // An existing inbox is reusable only with a complete terminal reservation. An empty,
        // unknown or half-created inbox is never treated as our empty destination.
        let existing = entry_exists(&root.join("inbox"))?;
        observed();
        let mut guard = Self::open(root, !existing, None, true)?;
        // The atomic directory creation, not the earlier path observation, decides ownership.
        // A creator that waited behind a failed copy must preserve its Preparing reservation.
        if !guard.created_inbox || guard.record.is_some() {
            guard.check_terminal_shell()?;
        }
        guard.begin(manifest)?;
        Ok(guard)
    }

    pub(super) fn begin(&mut self, manifest: &Manifest) -> Result<(), ToolError> {
        if entry_exists(&self.root.join(MANIFEST))? {
            return Err(ToolError::invalid("This folder is already a project. Open it or choose another folder."));
        }
        self.write_record(Record::for_manifest(manifest, State::Preparing))
    }

    /// Inspect an existing reservation without creating any namespace or claiming its files.
    pub(super) fn terminal_shell(root: &Path) -> Result<Self, ToolError> {
        let guard = Self::open(root, false, None, true)?;
        guard.check_terminal_shell()?;
        Ok(guard)
    }

    /// Picker inspection never waits for a copy. Only a recognized reservation can be busy;
    /// an arbitrary personal inbox or lock-name collision remains an unknown folder.
    pub(super) fn try_terminal_shell(root: &Path) -> Result<Self, ToolError> {
        let inbox = root.join("inbox");
        read_record(&inbox)?.ok_or_else(|| invalid_reservation(&inbox))?;
        let busy = || {
            Err(ToolError::new(ErrorCode::TimedOut, "Another operation is using this project folder.")
                .with_remediation("Let its copy, creation or deletion finish, then pick the folder again."))
        };
        let guard = Self::open(root, false, Some(&busy), true)?;
        guard.check_terminal_shell()?;
        Ok(guard)
    }

    fn check_terminal_shell(&self) -> Result<(), ToolError> {
        let Some(record) = &self.record else { return Err(invalid_reservation(&self.root.join("inbox"))) };
        if record.state != State::Terminal || entry_exists(&self.root.join(MANIFEST))? {
            return Err(ToolError::invalid("This project has not finished being created or deleted.")
                .with_remediation("Keep the folder unchanged. Finish deleting the old project or choose another folder."));
        }
        for name in OWN_NAMES.iter().copied().filter(|name| *name != "inbox") {
            if entry_exists(&self.root.join(name))? {
                return Err(invalid_reservation(&self.root.join("inbox")));
            }
        }
        if !record.app_in_root && entry_exists(&self.root.join("app"))? {
            return Err(invalid_reservation(&self.root.join("inbox")));
        }
        for entry in std::fs::read_dir(self.root.join("inbox")).map_err(|error| ToolError::io(self.root.display(), error))? {
            let entry = entry.map_err(|error| ToolError::io(self.root.display(), error))?;
            if entry.file_name() != LOCK && entry.file_name() != RECORD {
                return Err(invalid_reservation(&self.root.join("inbox")));
            }
        }
        Ok(())
    }

    fn check_directory(&self) -> Result<(), ToolError> {
        for ancestor in &self.ancestors {
            ancestor.check_directory()?;
        }
        let current = Handle::from_path(&self.root).map_err(|_| changed())?;
        let lock = Handle::from_path(self.root.join("inbox").join(LOCK)).map_err(|_| changed())?;
        if self.directory != current || self.coordination != lock {
            return Err(changed());
        }
        Ok(())
    }

    pub fn check(&self, identity: &ProjectIdentity) -> Result<(), ToolError> {
        self.check_directory()?;
        identity.check_directory(&self.root)?;
        if !self.record.as_ref().is_some_and(|record| record.state == State::Active && record.matches(identity)) {
            return Err(changed());
        }
        let current = Workspace::read_manifest_at(&self.root)?;
        if !identity.matches(&current) {
            return Err(changed());
        }
        Ok(())
    }

    /// Validate a manifest writer without reacquiring its non-reentrant reservation.
    pub fn check_exclusive(&self, identity: &ProjectIdentity) -> Result<(), ToolError> {
        self.check(identity)?;
        if !self.exclusive {
            return Err(ToolError::internal("Changing project settings needs an exclusive project reservation."));
        }
        Ok(())
    }

    pub(super) fn activate(&mut self, manifest: &Manifest) -> Result<(), ToolError> {
        self.write_record(Record::for_manifest(manifest, State::Active))
    }

    pub(super) fn terminate(&mut self) -> Result<(), ToolError> {
        let Some(mut record) = self.record.clone() else { return Err(changed()) };
        record.state = State::Terminal;
        self.write_record(record)
    }

    fn write_record(&mut self, record: Record) -> Result<(), ToolError> {
        if !self.exclusive {
            return Err(ToolError::internal("A lifecycle transition needs an exclusive project reservation."));
        }
        self.check_directory()?;
        let bytes = serde_json::to_vec(&record).map_err(|error| ToolError::internal(error.to_string()))?;
        write_atomic_private(&self.root.join("inbox").join(RECORD), &bytes)?;
        self.record = Some(record);
        Ok(())
    }
}

fn read_record(inbox: &Path) -> Result<Option<Record>, ToolError> {
    let path = inbox.join(RECORD);
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => Err(invalid_reservation(inbox)),
        Ok(_) => {
            let bytes = read_file_capped(&path, MAX_RECORD_BYTES)?;
            let record: Record = serde_json::from_slice(&bytes).map_err(|_| invalid_reservation(inbox))?;
            if record.kind != RECORD_KIND || record.version != 1 {
                return Err(invalid_reservation(inbox));
            }
            Ok(Some(record))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(ToolError::io(path.display(), error)),
    }
}

fn lock_file(file: &std::fs::File, path: &Path, wait: Option<&dyn Fn() -> Result<(), ToolError>>, exclusive: bool) -> Result<(), ToolError> {
    let started = Instant::now();
    loop {
        match if exclusive { file.try_lock() } else { file.try_lock_shared() } {
            Ok(()) => return Ok(()),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => {
                if let Some(interrupted) = wait {
                    interrupted()?;
                }
                std::thread::sleep(Duration::from_millis(5));
            }
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another operation is using this project.")
                    .with_remediation("Let its save, copy or deletion finish, then retry."));
            }
            Err(std::fs::TryLockError::Error(error)) => return Err(ToolError::io(path.display(), error)),
        }
    }
}

pub(super) fn newer_project(version: u32) -> ToolError {
    ToolError::unsupported(format!("This project was saved by a newer Craft Anything (craft.json version {version}). Nothing was changed."))
        .with_remediation("Update Craft Anything to keep working on this project. Nothing was written.")
}

pub(crate) fn ordinary_directory(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt as _;
        // Junctions and other reparse points are not an owned reservation directory either.
        metadata.is_dir() && metadata.file_attributes() & 0x400 == 0
    }
    #[cfg(not(windows))]
    {
        metadata.is_dir() && !metadata.file_type().is_symlink()
    }
}

fn invalid_reservation(inbox: &Path) -> ToolError {
    ToolError::invalid(format!("{} is not a completed Craft project reservation; its files were kept.", inbox.display()))
        .with_remediation("Keep these files unchanged. Finish the original creation or deletion, or choose another folder.")
}

pub(crate) fn changed() -> ToolError {
    ToolError::new(ErrorCode::FileChanged, "This project was deleted, replaced, or has not finished being created. Nothing was written.")
        .with_remediation("Reopen the current project. If deletion stopped part-way, retry deleting that project before reusing its folder.")
}

pub(super) fn entry_exists(path: &Path) -> Result<bool, ToolError> {
    match std::fs::symlink_metadata(path) {
        Ok(_) => Ok(true),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(ToolError::io(path.display(), error)),
    }
}

pub(super) fn generation() -> Result<String, ToolError> {
    let mut bytes = [0_u8; 16];
    getrandom::fill(&mut bytes).map_err(|error| ToolError::internal(format!("A new project identity could not be created: {error}")))?;
    Ok(hex::encode(bytes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::feed::{self, FeedItem, UserItem};
    use crate::inbox::{Activity, Answer, Inbox, RequestKind};
    use crate::workspace::{ExistingFiles, ProjectUsage, TargetRef, WebsiteLanguage};
    use std::sync::mpsc;

    fn project(root: &Path) -> Workspace {
        Workspace::create_at(root, "Example", "Keep this project", TargetRef::None, None).unwrap()
    }

    #[test]
    fn reserved_settings_and_answers_require_the_original_workspace_and_write_guard() {
        use crate::questions::{self, AskedQuestion};

        let directory = tempfile::tempdir().unwrap();
        let mut owner = project(&directory.path().join("owner"));
        let mut other = project(&directory.path().join("other"));
        let answer = AskedQuestion::new("Which layout?".into(), "Keep it".into(), true, "Fixture".into(), None, 0);
        questions::add(&owner, answer.clone()).unwrap();
        questions::add(&other, answer.clone()).unwrap();
        let saved = std::fs::read(other.root.join(MANIFEST)).unwrap();
        let answers = std::fs::read(other.root.join(questions::QUESTIONS_FILE)).unwrap();
        let shared = owner.reserve().unwrap();
        assert!(owner.set_person_reserved(&shared, |manifest| manifest.name = "Not exclusive".into()).is_err());
        drop(shared);

        let guard = owner.reserve_exclusive().unwrap();
        let mut redirected = owner.clone();
        redirected.root = other.root.clone();
        for workspace in [&mut redirected, &mut other] {
            assert_eq!(workspace.set_person_reserved(&guard, |manifest| manifest.name = "Wrong owner".into()).unwrap_err().code, ErrorCode::FileChanged);
            assert_eq!(questions::mark_told_reserved(workspace, std::slice::from_ref(&answer), &guard).unwrap_err().code, ErrorCode::FileChanged);
        }
        assert_eq!(std::fs::read(other.root.join(MANIFEST)).unwrap(), saved);
        assert_eq!(std::fs::read(other.root.join(questions::QUESTIONS_FILE)).unwrap(), answers);
        owner.set_person_reserved(&guard, |manifest| manifest.website_language = Some(WebsiteLanguage::Requested { tag: "fr".into() })).unwrap();
        questions::mark_told_reserved(&owner, std::slice::from_ref(&answer), &guard).unwrap();
        drop(guard);
        assert_eq!(Workspace::open(&owner.root).unwrap().manifest.website_language, Some(WebsiteLanguage::Requested { tag: "fr".into() }));
        assert!(questions::untold(&owner, true).is_empty());
        assert_eq!(questions::untold(&other, true), [answer]);
    }

    #[test]
    fn a_relative_inbox_keeps_the_project_identity_through_delivery_and_recreation() {
        const CHILD: &str = "CRAFT_TEST_RELATIVE_PROJECT_INBOX";
        if std::env::var_os(CHILD).is_some() {
            let ws = Workspace::open(Path::new(".")).unwrap();
            let inbox = Inbox::new("inbox");
            inbox.expect_generation(ws.identity().unwrap().generation().unwrap()).unwrap();
            let id = inbox.post(RequestKind::Question, "Continue?", "", vec![], true, None).unwrap();
            inbox.answer(&id, &Answer { text: Some("Yes".into()), ..Default::default() }).unwrap();
            assert_eq!(inbox.try_wait(&id, Duration::from_secs(2), &|| false).unwrap().unwrap().as_text(), "Yes");
            ws.delete().unwrap();
            let replacement = project(Path::new("."));
            assert!(inbox.post(RequestKind::Question, "Old question", "", vec![], true, None).is_err());
            let current = Inbox::new("inbox");
            current.expect_generation(replacement.identity().unwrap().generation().unwrap()).unwrap();
            assert!(current.pending().is_empty());
            return;
        }
        let directory = tempfile::tempdir().unwrap();
        let ws = project(directory.path());
        craft_anything_platform::Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "workspace::lifecycle::tests::a_relative_inbox_keeps_the_project_identity_through_delivery_and_recreation", "--test-threads=1"])
            .cwd(&ws.root)
            .env(CHILD, "1")
            .timeout(Duration::from_secs(10))
            .stdout_cap(64 * 1024)
            .stderr_cap(64 * 1024)
            .run_checked()
            .expect("a relative inbox must retain the same project authority as an absolute inbox");
    }

    #[test]
    fn old_writers_cannot_revive_or_adopt_a_recreated_project() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let mut old = project(&root);
        old.set_person(|manifest| manifest.website_language = Some(WebsiteLanguage::Requested { tag: "fr".into() })).unwrap();
        let old_feed = feed::load_for_write(&old);
        let inbox = Inbox::for_project(&old, old.inbox_dir());
        let question = inbox.post(RequestKind::Question, "Which colour?", "", vec![], true, None).unwrap();
        let activity = Activity::for_inbox(&inbox);
        activity.say("An old tool is still running");
        let identity = old.identity().unwrap().clone();
        let reservation = Handle::from_path(old.inbox_dir().join(LOCK)).unwrap();
        old.clone().delete().unwrap();
        assert!(old.save().is_err());
        assert!(feed::save(&root, &mut old_feed.clone()).is_err());
        assert!(ProjectUsage::update_project(&identity, |usage| usage.work_ms = 1).is_err());
        activity.say("A late log line");
        assert!(!root.join(MANIFEST).exists() && !root.join(feed::FEED_FILE).exists());

        let mut current = project(&root);
        assert_ne!(old.manifest.generation, current.manifest.generation);
        // Millisecond timestamps are not an identity: force the same clock reading while
        // keeping the new generation, then reopen the current project normally.
        {
            let mut guard = current.identity().unwrap().reserve_exclusive().unwrap();
            current.manifest.created_ms = old.manifest.created_ms;
            write_atomic_private(&root.join(MANIFEST), &serde_json::to_vec(&current.manifest).unwrap()).unwrap();
            guard.write_record(Record::for_manifest(&current.manifest, State::Active)).unwrap();
        }
        current = Workspace::open(&root).unwrap();
        let delayed = Inbox::new(current.inbox_dir());
        assert!(delayed.expect_generation(old.identity().unwrap().generation().unwrap()).is_err(), "a delayed old command must not attach to a replacement");
        assert!(delayed.expect_generation("legacy").is_err());
        delayed.expect_generation(current.identity().unwrap().generation().unwrap()).unwrap();
        let mut current_feed = feed::load_for_write(&current);
        current_feed.push(FeedItem::User(UserItem::new("The new project's words".into(), vec![])));
        feed::save(&root, &mut current_feed).unwrap();
        let manifest = std::fs::read(root.join(MANIFEST)).unwrap();
        let conversation = std::fs::read(root.join(feed::FEED_FILE)).unwrap();
        assert_eq!(Handle::from_path(current.inbox_dir().join(LOCK)).unwrap(), reservation, "recreation must reuse the same reservation inode");
        assert!(old.save().is_err() && old.reload().is_err());
        assert!(old.set_person(|manifest| manifest.name = "Old rename".into()).is_err());
        assert!(old.clone().delete().is_err() && old.duplicate("Old copy").is_err());
        assert!(feed::save(&root, &mut old_feed.clone()).is_err());
        assert!(inbox.post(RequestKind::Question, "Old task", "", vec![], true, None).is_err());
        assert!(inbox.answer(&question, &Answer { text: Some("Old reply".into()), ..Default::default() }).is_err());
        assert!(ProjectUsage::update_project(&identity, |usage| usage.work_ms = 2).is_err());
        activity.say("This must not appear in the new project");
        drop(activity);
        assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), manifest);
        assert_eq!(std::fs::read(root.join(feed::FEED_FILE)).unwrap(), conversation);
        assert!(!current.inbox_dir().join("activity").exists() && !root.join(crate::workspace::USAGE_FILE).exists());
    }

    #[test]
    fn a_legacy_handle_keeps_its_identity_before_and_after_the_first_save() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let mut legacy = Manifest::new("Legacy", "Original words", TargetRef::None).unwrap();
        legacy.version = 7;
        legacy.generation = None;
        legacy.website_language = Some(WebsiteLanguage::Original);
        std::fs::write(root.join(MANIFEST), serde_json::to_vec(&legacy).unwrap()).unwrap();
        let first = Workspace::open(root).unwrap();
        let second = Workspace::open(root).unwrap();
        assert_eq!(first, second, "two opens compare file identities, not Arc addresses");
        feed::for_display(&first);
        feed::load_for_write(&second);
        assert!(!root.join("inbox").exists(), "display and writer snapshots do not migrate or write a legacy folder");
        first.save().unwrap();
        second.save().unwrap();
        let saved = Workspace::open(root).unwrap();
        assert_eq!(saved.manifest.version, super::super::MANIFEST_VERSION);
        assert_eq!(saved.manifest.generation, None, "ordinary legacy saves do not silently assign a different identity");
        assert_eq!(saved.manifest.website_language, Some(WebsiteLanguage::Original));
        saved.delete().unwrap();
        let replacement = project(root);
        assert!(replacement.manifest.generation.is_some());
        assert!(first.save().is_err() && second.save().is_err());
    }

    #[test]
    fn legacy_descendant_discovery_preserves_payload_and_coordinates_the_first_reservation() {
        let legacy = |root: &Path| {
            std::fs::create_dir_all(root).unwrap();
            let mut manifest = Manifest::new("Legacy child", "Keep these files", TargetRef::None).unwrap();
            manifest.version = 7;
            manifest.generation = None;
            std::fs::write(root.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
            Workspace::open(root).unwrap()
        };
        let publish_parent = |root: &Path| {
            let manifest = Manifest::new("Parent", "Keep its existing children", TargetRef::None).unwrap();
            let guard = ProjectGuard::prepare(root, &manifest).unwrap();
            Workspace::publish(root.to_path_buf(), manifest, guard).unwrap()
        };

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("parent");
        let a = legacy(&root.join("app/a"));
        let z = legacy(&root.join("app/z"));
        std::fs::write(a.root.join("keep.txt"), b"legacy payload").unwrap();
        let manifest_before = std::fs::read(a.root.join(MANIFEST)).unwrap();
        // This reservation predates the parent, so deletion must discover its own lock.
        let busy = z.reserve().unwrap();
        let parent = publish_parent(&root);
        let record_before = std::fs::read(parent.inbox_dir().join(RECORD)).unwrap();
        assert_eq!(parent.clone().delete().unwrap_err().code, ErrorCode::TimedOut);
        assert!(!a.inbox_dir().exists(), "a blocked parent deletion must not initialize an earlier legacy descendant");
        assert_eq!(std::fs::read(a.root.join(MANIFEST)).unwrap(), manifest_before);
        assert_eq!(std::fs::read(a.root.join("keep.txt")).unwrap(), b"legacy payload");
        assert_eq!(std::fs::read(parent.inbox_dir().join(RECORD)).unwrap(), record_before);
        drop(busy);
        parent.delete().unwrap();
        assert!(!root.join("app").exists(), "an idle legacy child does not prevent deletion");

        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("late-parent");
        let child = legacy(&root.join("app/child"));
        let mut parent = None;
        let guard = child
            .identity()
            .unwrap()
            .reserve_self_observing(false, None, false, || {
                // The writer has reached initialization before this ancestor is a project,
                // but has not created its inbox or lock. The existing manifest serializes it.
                let created = publish_parent(&root);
                let before = std::fs::read(created.inbox_dir().join(RECORD)).unwrap();
                let error = created.clone().delete().expect_err("a late parent deletion must wait for the first legacy reservation");
                assert_eq!(error.code, ErrorCode::TimedOut);
                assert!(!child.inbox_dir().exists(), "waiting for initialization must not create the child's inbox");
                assert_eq!(std::fs::read(created.inbox_dir().join(RECORD)).unwrap(), before);
                parent = Some(created);
            })
            .unwrap();
        guard.check(child.identity().unwrap()).unwrap();
        assert!(child.inbox_dir().join(RECORD).is_file());
        drop(guard);

        // In the other order, a scan's read-only reservation prevents a first initializer
        // that had already passed its ancestor discovery from growing a deleted subtree.
        let unstarted = legacy(&root.join("app/unstarted"));
        parent
            .unwrap()
            .delete_using(|path| {
                if path == root.join("app") {
                    let error = unstarted.identity()?.reserve_self(false, None, false).unwrap_err();
                    assert_eq!(error.code, ErrorCode::TimedOut);
                    assert!(!unstarted.inbox_dir().exists());
                }
                Ok(())
            })
            .unwrap();
        assert!(!root.join("app").exists());
    }

    #[test]
    fn retiring_a_legacy_descendant_prevents_its_first_initializer_from_resuming() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("parent");
        let child_root = root.join("app/child");
        std::fs::create_dir_all(&child_root).unwrap();
        let mut manifest = Manifest::new("Legacy child", "Do not revive this subtree", TargetRef::None).unwrap();
        manifest.version = 7;
        manifest.generation = None;
        std::fs::write(child_root.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
        let child = Workspace::open(&child_root).unwrap();
        let parent_manifest = Manifest::new("Parent", "Delete its owned app", TargetRef::None).unwrap();
        let preparing = ProjectGuard::prepare(&root, &parent_manifest).unwrap();
        let parent = Workspace::publish(root.clone(), parent_manifest, preparing).unwrap();
        let app = root.join("app");
        let mut deleting = parent.identity().unwrap().reserve_delete().unwrap();
        let mut descendants = ProjectGuard::descendants(std::slice::from_ref(&app)).unwrap();
        deleting.terminate().unwrap();
        descendants.remove_legacy_manifests(&app).unwrap();

        // This entry point models a writer whose ancestor scan preceded parent publication.
        // Once its legacy lock is released, the retired manifest still prevents initialization.
        assert!(child.identity().unwrap().reserve_self(false, None, false).is_err());
        assert!(!child.inbox_dir().exists(), "retirement must not let the old writer create a coordination namespace");
        std::fs::remove_dir_all(&app).expect("retired manifest handles must not keep the deleted subtree non-empty");
        assert!(!app.exists());
    }

    #[test]
    fn a_held_legacy_directory_distinguishes_a_path_replacement_with_identical_manifest_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("original");
        std::fs::create_dir(&root).unwrap();
        let mut manifest = Manifest::new("Legacy", "Original words", TargetRef::None).unwrap();
        manifest.version = 7;
        manifest.generation = None;
        let bytes = serde_json::to_vec(&manifest).unwrap();
        std::fs::write(root.join(MANIFEST), &bytes).unwrap();
        let old = Workspace::open(&root).unwrap();
        // This replacement completes before the operation. The protocol does not claim
        // atomic protection against an external namespace swap during an operation.
        std::fs::rename(&root, directory.path().join("kept-original")).unwrap();
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join(MANIFEST), &bytes).unwrap();
        assert!(old.save().is_err() && old.clone().delete().is_err());
        assert_eq!(std::fs::read(root.join(MANIFEST)).unwrap(), bytes);
        assert!(!root.join("inbox").exists(), "a stale handle must not create a reservation in the replacement");
    }

    #[test]
    fn partial_deletion_is_readable_but_only_same_incarnation_cleanup_can_continue() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("project");
        let old = project(&root);
        std::fs::create_dir(old.app_dir()).unwrap();
        std::fs::write(old.app_dir().join("built.txt"), b"generated output").unwrap();
        let lock = Handle::from_path(old.inbox_dir().join(LOCK)).unwrap();
        let failed = old.clone().delete_using(|path| if path.ends_with("app") { Err(ToolError::invalid("injected cleanup refusal")) } else { Ok(()) });
        assert_eq!(failed.unwrap_err().message, "injected cleanup refusal");
        assert!(root.join(MANIFEST).is_file() && old.app_dir().join("built.txt").is_file());
        let partial = Workspace::open(&root).unwrap();
        assert!(partial.save().is_err());
        assert!(Workspace::create_at(&root, "New", "Not yet", TargetRef::None, None).is_err());
        partial.delete().unwrap();
        assert!(!root.join(MANIFEST).exists() && !old.app_dir().exists());
        assert_eq!(Handle::from_path(old.inbox_dir().join(LOCK)).unwrap(), lock);
        let replacement = project(&root);
        assert!(old.delete().is_err());
        assert!(replacement.root.join(MANIFEST).is_file());
    }

    #[test]
    fn a_new_generation_with_missing_coordination_is_not_reinitialized_as_legacy() {
        let directory = tempfile::tempdir().unwrap();
        let workspace = project(directory.path());
        let manifest = std::fs::read(workspace.root.join(MANIFEST)).unwrap();
        std::fs::remove_file(workspace.inbox_dir().join(RECORD)).unwrap();
        assert!(workspace.save().is_err());
        assert!(!workspace.inbox_dir().join(RECORD).exists(), "a missing new-format record is not legacy initialization");
        std::fs::remove_dir_all(workspace.inbox_dir()).unwrap();
        assert!(workspace.save().is_err());
        assert!(!workspace.inbox_dir().exists(), "the failed writer must not create a replacement coordination namespace");
        assert_eq!(std::fs::read(workspace.root.join(MANIFEST)).unwrap(), manifest);
    }

    #[test]
    fn a_manifest_published_before_activation_is_readable_and_can_be_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let manifest = Manifest::new("Interrupted", "Not activated", TargetRef::None).unwrap();
        let guard = ProjectGuard::prepare(root, &manifest).unwrap();
        std::fs::write(root.join(MANIFEST), serde_json::to_vec(&manifest).unwrap()).unwrap();
        drop(guard);
        let unfinished = Workspace::open(root).unwrap();
        assert!(unfinished.save().is_err(), "Preparing is not normal write authority");
        unfinished.delete().unwrap();
        assert!(!root.join(MANIFEST).exists());
        project(root).save().unwrap();
    }

    #[test]
    fn a_failed_copy_never_publishes_or_reuses_its_partial_payload() {
        let directory = tempfile::tempdir().unwrap();
        let source = Workspace::create(directory.path(), "Source", "Keep source", TargetRef::None).unwrap();
        std::fs::create_dir(source.app_dir()).unwrap();
        std::fs::write(source.app_dir().join("built.txt"), b"generated output").unwrap();
        let mut destination = None;
        let copied = source.duplicate_using("Copy", |from, to, skip| {
            let root = to.parent().unwrap();
            destination = Some(root.to_path_buf());
            assert!(!root.join(MANIFEST).exists(), "the project must not be listed before its payload is copied");
            let competing = open_lock_file(&source.inbox_dir().join(LOCK), false).unwrap();
            assert!(matches!(competing.try_lock_shared(), Err(std::fs::TryLockError::WouldBlock)), "copy must exclude source writes and deletion");
            super::super::copy_tree(from, to, skip, 0)?;
            Err(ToolError::invalid("injected copy failure after writing a file"))
        });
        assert!(copied.is_err());
        let destination = destination.unwrap();
        assert!(!destination.join(MANIFEST).exists());
        assert_eq!(std::fs::read(destination.join("app/built.txt")).unwrap(), b"generated output");
        assert!(Workspace::create_at(&destination, "Retry", "Preserve partial copy", TargetRef::None, Some(ExistingFiles::StartFrom)).is_err());
        assert_eq!(std::fs::read(destination.join("app/built.txt")).unwrap(), b"generated output");
        source.save().unwrap();
    }

    #[test]
    fn two_creators_that_observed_no_inbox_cannot_take_over_a_failed_preparation() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path();
        let first = Manifest::new("First", "Keep partial creation", TargetRef::None).unwrap();
        let second = Manifest::new("Second", "Do not take over", TargetRef::None).unwrap();
        let (observed, observations) = mpsc::channel();
        let (release_first, first_ready) = mpsc::channel();
        let (release_second, second_ready) = mpsc::channel();
        std::thread::scope(|scope| {
            let first_observed = observed.clone();
            let one = scope.spawn(move || {
                let guard = ProjectGuard::prepare_observing(root, &first, || {
                    first_observed.send(()).unwrap();
                    first_ready.recv_timeout(Duration::from_secs(10)).unwrap();
                })
                .unwrap();
                std::fs::write(root.join("partial.txt"), b"first creator's bytes").unwrap();
                drop(guard);
            });
            let two = scope.spawn(move || {
                ProjectGuard::prepare_observing(root, &second, || {
                    observed.send(()).unwrap();
                    second_ready.recv_timeout(Duration::from_secs(10)).unwrap();
                })
            });
            observations.recv_timeout(Duration::from_secs(10)).unwrap();
            observations.recv_timeout(Duration::from_secs(10)).unwrap();
            release_first.send(()).unwrap();
            one.join().unwrap();
            let record = std::fs::read(root.join("inbox").join(RECORD)).unwrap();
            release_second.send(()).unwrap();
            assert!(two.join().unwrap().is_err());
            assert_eq!(std::fs::read(root.join("inbox").join(RECORD)).unwrap(), record);
        });
        assert_eq!(std::fs::read(root.join("partial.txt")).unwrap(), b"first creator's bytes");
    }

    #[test]
    fn an_exclusive_copy_lock_does_not_hide_wait_cancellation_or_the_real_deadline() {
        let directory = tempfile::tempdir().unwrap();
        let ws = project(directory.path());
        let inbox = Inbox::for_project(&ws, ws.inbox_dir());
        let id = inbox.post(RequestKind::Question, "Continue?", "", vec![], true, None).unwrap();
        let copy = ws.identity().unwrap().reserve_exclusive().unwrap();
        std::thread::scope(|scope| {
            let (sent, received) = mpsc::channel();
            let (inbox, id) = (&inbox, &id);
            scope.spawn(move || {
                let cancelled = inbox.try_wait(id, Duration::from_secs(30), &|| true).unwrap_err();
                let expired = inbox.try_wait(id, Duration::from_millis(25), &|| false).unwrap_err();
                sent.send((cancelled, expired)).unwrap();
            });
            let outcome = received.recv_timeout(Duration::from_secs(5));
            // Release even on the negative control's timeout, before scope joins its worker.
            drop(copy);
            let (cancelled, expired) = outcome.expect("a held copy lock must not block the waiter indefinitely");
            assert_eq!(cancelled.code, ErrorCode::Cancelled);
            assert_eq!(expired.code, ErrorCode::TimedOut);
            assert!(cancelled.message.contains("Waiting ended") && expired.message.contains("Waiting ended"));
        });
        assert!(!inbox.request_withdrawn(&id).unwrap(), "without the lifecycle reservation no request file is changed");
    }
}
