//! Helpers for tests in this and other crates. Tests never touch the real machine
//! (docs/pitfalls.md): use [`session`] instead of `Session::default()`, which points at this
//! computer's config folder and engine store.

use crate::Session;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// The start of the name of each test process's own folder in the system temp folder.
const RUN_PREFIX: &str = "craft-anything-test-run-";
/// The file a test process keeps locked in its own folder while it runs.
const RUN_LOCK: &str = ".lock";
/// What a sweep renames an ended process's folder to before removing it, so a removal cut short
/// (the sweeping process ended, a file was held) is still recognised and finished by the next one.
const DEAD_PREFIX: &str = "craft-anything-test-dead-";
/// A run folder younger than this is never removed: its process may be between making the folder
/// and locking it.
const SWEEP_MIN_AGE: Duration = Duration::from_secs(60);

/// A fresh, empty folder under the system temp folder, unique to this call. It is never one an
/// earlier test process left behind, even when the system gives this process an earlier one's id
/// (Windows reuses them). A later test process removes them once this one has ended (when the
/// temp folder can't hold a run folder, the folder made instead stays behind).
pub fn temp_dir() -> PathBuf {
    static N: AtomicUsize = AtomicUsize::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    if let Some(root) = run_root() {
        // The run folder was made new for this process, so nothing else is in it.
        let dir = root.join(n.to_string());
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // No run folder (the temp folder can't be written to, say): a new folder of its own, still
    // never an existing one, left behind.
    let temp = std::env::temp_dir();
    let stem = format!("craft-anything-test-{}-{}-{n}", std::process::id(), nanos());
    fresh_dir(&temp, &stem).unwrap_or_else(|_| temp.join(stem))
}

/// This test process's own folder, made on first use; `None` when it can't be made.
fn run_root() -> Option<&'static Path> {
    struct RunRoot {
        path: PathBuf,
        /// Locked while this process runs; the system lets go of the lock when it ends.
        _lock: std::fs::File,
    }
    static ROOT: OnceLock<Option<RunRoot>> = OnceLock::new();
    ROOT.get_or_init(|| {
        let temp = std::env::temp_dir();
        let stem = format!("{RUN_PREFIX}{}-{}", std::process::id(), nanos());
        // A sweep that locked the new folder first (it can't be a minute old, so it never does)
        // would have it removed: take another.
        for _ in 0..4 {
            let path = fresh_dir(&temp, &stem).ok()?;
            let lock = std::fs::File::create_new(path.join(RUN_LOCK)).ok()?;
            match lock.try_lock() {
                Ok(()) => {}
                Err(std::fs::TryLockError::WouldBlock) => continue,
                // No locks on this file system: the folder is still this process's alone, and a
                // sweep, which can't lock it either, leaves it.
                Err(std::fs::TryLockError::Error(e)) if e.kind() == std::io::ErrorKind::Unsupported => {}
                // Any other failure might not happen to a later sweep, which would then remove the
                // folder under this process: take another.
                Err(std::fs::TryLockError::Error(_)) => continue,
            }
            // Earlier processes' folders go in the background, so no test waits for them.
            let _ = std::thread::Builder::new().name("test-temp-sweep".into()).spawn(move || sweep(&temp, SWEEP_MIN_AGE));
            return Some(RunRoot { path, _lock: lock });
        }
        None
    })
    .as_ref()
    .map(|r| r.path.as_path())
}

/// Make a new folder in `parent` named `<stem>-<k>` for the first `k` whose name isn't taken.
fn fresh_dir(parent: &Path, stem: &str) -> std::io::Result<PathBuf> {
    for k in 0..1000 {
        let dir = parent.join(format!("{stem}-{k}"));
        match std::fs::create_dir(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(std::io::Error::new(std::io::ErrorKind::AlreadyExists, format!("no free folder name for {stem} in {}", parent.display())))
}

/// Remove the run folders in `temp` whose process has ended (their lock is free) and that are at
/// least `min_age` old, and what earlier sweeps left of theirs. Anything else in `temp` is left
/// alone, older-style test folders included: a test binary from before run folders may still be
/// using them.
fn sweep(temp: &Path, min_age: Duration) {
    let Ok(entries) = std::fs::read_dir(temp) else { return };
    for entry in entries.flatten() {
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else { continue };
        if !entry.file_type().is_ok_and(|t| t.is_dir()) {
            continue;
        }
        if name.starts_with(DEAD_PREFIX) {
            let _ = std::fs::remove_dir_all(entry.path());
            continue;
        }
        let Some(rest) = name.strip_prefix(RUN_PREFIX) else { continue };
        let dir = entry.path();
        let Ok(lock) = std::fs::File::open(dir.join(RUN_LOCK)) else { continue };
        let old_enough = lock.metadata().and_then(|m| m.modified()).ok().and_then(|made| made.elapsed().ok()).is_some_and(|age| age >= min_age);
        if !old_enough || lock.try_lock().is_err() {
            continue;
        }
        // Its process has ended, so nothing will lock it again. Renamed first, so a removal cut
        // short leaves a folder the next sweep finishes rather than one with its `.lock` gone.
        drop(lock);
        let dead = temp.join(format!("{DEAD_PREFIX}{rest}"));
        if std::fs::rename(&dir, &dead).is_ok() {
            let _ = std::fs::remove_dir_all(&dead);
        }
    }
}

/// Nanoseconds since 1970, so a process that gets an earlier one's id still names its folders anew.
fn nanos() -> u128 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos())
}

/// A session whose config, plugin caches, engine store and projects live in a fresh temp folder.
/// It is in Deep mode, so tools may look inside the sample targets tests open; a test of Clean room
/// turns `deep_mode` off. It finds no engine this computer has on PATH or in the usual install
/// folders (`engines.only_configured`), so a test behaves the same whether Ghidra or adb is
/// installed; a test that needs an engine points the settings or the store at one. It reads no
/// Cargo environment (`CARGO_TARGET_DIR`, Cargo's home config) either.
pub fn session() -> Session {
    let mut s = Session::isolated(&temp_dir());
    s.settings.deep_mode = true;
    s.settings.engines.only_configured = true;
    s.cargo_env = Some(crate::outputs::CargoEnv::default());
    s
}

/// A [`session`] that finds the engines this computer has installed, for the `#[ignore]` tests
/// that run a real one (a browser, Ghidra).
pub fn live_session() -> Session {
    let mut s = session();
    s.settings.engines.only_configured = false;
    live_browser(&mut s);
    s
}

/// `CRAFT_ANYTHING_TEST_CHROMIUM`, when set, is the browser live tests use (one the usual search
/// doesn't find, or can't start in a test shell).
pub fn live_browser(s: &mut Session) {
    if let Some(exe) = std::env::var_os("CRAFT_ANYTHING_TEST_CHROMIUM") {
        s.settings.engines.tools.chromium = Some(PathBuf::from(exe));
    }
}

/// Cache a non-owning stub `SiteBrowser` in `session.ext` for testing browser eviction when
/// `engines.tools.chromium` changes, without starting Chromium or touching the network.
pub fn cache_stub_site_browser(session: &mut Session) -> Result<(), craft_anything_evidence::ToolError> {
    let browser = crate::tools::website_tools::SiteBrowser::stub()?;
    session.ext.insert(std::sync::Arc::new(browser));
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A process that gets an earlier one's id used to start in that one's folder and find its
    /// projects there ("a.cany already exists").
    #[test]
    fn a_new_folder_is_never_one_that_is_already_there() {
        let parent = tempfile::tempdir().unwrap();
        let taken = parent.path().join("run-0");
        std::fs::create_dir(&taken).unwrap();
        std::fs::write(taken.join("a.cany"), b"an earlier run's").unwrap();
        let dir = fresh_dir(parent.path(), "run").unwrap();
        assert_ne!(dir, taken);
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 0, "it starts empty");
    }

    #[test]
    fn a_sweep_removes_only_the_folders_of_processes_that_have_ended() {
        let temp = tempfile::tempdir().unwrap();
        let run = |name: &str, age: Duration| {
            let dir = temp.path().join(format!("{RUN_PREFIX}{name}"));
            std::fs::create_dir_all(dir.join("0")).unwrap();
            let lock = std::fs::File::create_new(dir.join(RUN_LOCK)).unwrap();
            lock.set_modified(SystemTime::now() - age).unwrap();
            (dir, lock)
        };
        let hour = Duration::from_secs(3600);
        let (ended, _) = run("ended", hour);
        let (live, held) = run("live", hour);
        held.try_lock().unwrap();
        let (new, _) = run("new", Duration::ZERO);
        let older_style = temp.path().join("craft-anything-test-1-0");
        std::fs::create_dir(&older_style).unwrap();
        // What an earlier sweep cut short left: no `.lock` any more.
        let cut_short = temp.path().join(format!("{DEAD_PREFIX}earlier"));
        std::fs::create_dir_all(cut_short.join("3")).unwrap();
        sweep(temp.path(), SWEEP_MIN_AGE);
        assert!(!ended.exists(), "an ended process's folder is removed");
        assert_eq!(
            std::fs::read_dir(temp.path()).unwrap().flatten().filter(|e| e.file_name().to_string_lossy().starts_with(DEAD_PREFIX)).count(),
            0,
            "nothing of it is left, nor of a removal cut short"
        );
        assert!(live.exists(), "a running process's folder is kept");
        assert!(new.exists(), "a folder that may not be locked yet is kept");
        assert!(older_style.exists(), "an older-style folder is left to whoever made it");
    }
}
