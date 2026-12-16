//! A turn of an agent that prints nothing until it is done (Hermes's one-shot `-z`, #1692).
//!
//! Its silence alone says nothing: a turn that is thinking, waiting on its model or building
//! looks the same on stdout as one that has stalled. So the turn is judged on what can be seen
//! from outside while its process is alive: its own output (any line on stdout or stderr) and the
//! files in its working folder changing. When neither shows for [`SILENT_TURN_LIMIT`], the turn is
//! ended with [`crate::FailureKind::NoProgress`] instead of waiting for the process's idle
//! deadline (hours, for a builder). A quiet turn that keeps writing files is never ended by this.
//!
//! That promise holds only while the whole folder is seen. A look is bounded ([`MAX_ENTRIES`],
//! [`MAX_DEPTH`]); folders that hold tools' stores and caches rather than the agent's work
//! ([`UNWATCHED_FOLDERS`]) get a small glance of their own instead of a full walk, so a big
//! `node_modules` or `.git` doesn't use up the bound. When a look is still cut short, the folder
//! can't be judged: from then on the turn is judged on its output alone, by the idle deadline it
//! would have had without this watch ([`Ended::Idle`]), never ended as `NoProgress`.
//!
//! CPU time and child processes are not read: the platform layer doesn't report them, and a turn
//! waiting on a remote model uses neither, so they wouldn't tell a slow answer from a stall.

use std::collections::VecDeque;
use std::collections::hash_map::DefaultHasher;
use std::hash::{Hash, Hasher};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, Ordering};
use std::time::{Duration, Instant};

/// How long a turn of an agent that reports nothing until it is done may show no sign of work
/// (no output, no file changed in its folder) before it is ended. The one place this is set:
/// adapters that need the watch return it from
/// [`AgentAdapter::silent_turn`](super::adapters::AgentAdapter::silent_turn).
pub const SILENT_TURN_LIMIT: Duration = Duration::from_secs(20 * 60);

/// At most this many folder entries are looked at per look, glances included. A look that would
/// need more is [`Look::Partial`]: the folder can't be judged, and the turn isn't ended on it.
pub const MAX_ENTRIES: usize = 20_000;
/// Folders deeper than this under the working folder aren't looked into; a look that meets one
/// is [`Look::Partial`] too.
const MAX_DEPTH: usize = 32;

/// A folder, at any depth, that holds a tool's store or cache rather than the agent's own work.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Unwatched {
    /// The folder's exact name.
    pub name: &'static str,
    /// What fills it.
    pub holds: &'static str,
}

/// Folders a look glances into ([`GLANCE_DEPTH`], [`GLANCE_ENTRIES`]) instead of walking whole.
/// Each can hold far more entries than a project's own files, and a full walk of one would use up
/// [`MAX_ENTRIES`] before the agent's work is reached. A glance still sees an install, a commit or
/// a build adding entries near the top, so those count as signs of work; it never makes a look
/// partial.
pub const UNWATCHED_FOLDERS: &[Unwatched] = &[
    Unwatched { name: ".git", holds: "git's object store" },
    Unwatched { name: ".hg", holds: "Mercurial's store" },
    Unwatched { name: ".svn", holds: "Subversion's store" },
    Unwatched { name: "node_modules", holds: "npm packages" },
    Unwatched { name: "target", holds: "Cargo's build output" },
    Unwatched { name: ".venv", holds: "a Python virtual environment" },
    Unwatched { name: "__pycache__", holds: "Python bytecode" },
    Unwatched { name: ".gradle", holds: "Gradle's caches" },
    Unwatched { name: ".next", holds: "Next.js build output" },
    Unwatched { name: ".godot", holds: "Godot's import cache" },
];
/// How many levels below an unwatched folder a glance lists (`target/debug/deps`: 2).
const GLANCE_DEPTH: usize = 2;
/// At most this many entries per unwatched folder; a glance stops there without making the look
/// partial, since what's inside isn't taken for the agent's work.
const GLANCE_ENTRIES: usize = 2_000;

/// What an adapter says about a turn that prints nothing until it's done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SilentTurn {
    /// How long the turn may show no sign of work.
    pub limit: Duration,
    /// What to suggest when a turn is ended for it.
    pub fix: &'static str,
}

/// Why the watch ended a turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// No output and no change in a folder seen in full, for the silent limit: `NoProgress`.
    Silent,
    /// The folder couldn't be judged (a look was cut short, or the watcher never started), and
    /// there was no output for the idle deadline: the same end as the process's idle deadline.
    Idle,
}

const NOT_ENDED: u8 = 0;
const ENDED_SILENT: u8 = 1;
const ENDED_IDLE: u8 = 2;

/// The time of the turn's last sign of work, shared by the output readers, the folder watcher
/// and the process's cancel check.
#[derive(Debug)]
pub struct Liveness {
    start: Instant,
    /// Milliseconds after `start` of the last sign of work.
    last: AtomicU64,
    /// The silent limit, applied while the folder is judged in full (or there's none to watch).
    limit: Duration,
    /// The idle deadline, applied while it isn't.
    fallback: Duration,
    /// Whether the silent limit applies: true with no folder to watch, false from
    /// [`watch_folder`] until its first full look, and false for good after a partial one.
    judged: AtomicBool,
    /// How the watch ended the turn, if it did.
    ended: AtomicU8,
    /// Set once the run is over, so the watcher stops.
    done: AtomicBool,
}

impl Liveness {
    /// A watch that ends a turn after `limit` without a sign of work, or after `fallback` (the
    /// idle deadline, never shorter than `limit`) without output while its folder can't be judged.
    pub fn new(limit: Duration, fallback: Duration) -> Arc<Self> {
        Arc::new(Self {
            start: Instant::now(),
            last: AtomicU64::new(0),
            limit,
            fallback: fallback.max(limit),
            judged: AtomicBool::new(true),
            ended: AtomicU8::new(NOT_ENDED),
            done: AtomicBool::new(false),
        })
    }

    fn now_ms(&self) -> u64 {
        u64::try_from(self.start.elapsed().as_millis()).unwrap_or(u64::MAX)
    }

    /// Something showed the turn is working.
    pub fn saw_sign(&self) {
        self.saw_sign_at(self.now_ms());
    }

    fn saw_sign_at(&self, ms: u64) {
        self.last.fetch_max(ms, Ordering::SeqCst);
    }

    /// True once the turn has shown no sign of work for the limit that applies (and from then on).
    pub fn check(&self) -> bool {
        self.check_at(self.now_ms())
    }

    fn check_at(&self, ms: u64) -> bool {
        if self.ended.load(Ordering::SeqCst) != NOT_ENDED {
            return true;
        }
        let quiet = Duration::from_millis(ms.saturating_sub(self.last.load(Ordering::SeqCst)));
        let (limit, why) = if self.judged.load(Ordering::SeqCst) { (self.limit, ENDED_SILENT) } else { (self.fallback, ENDED_IDLE) };
        if quiet >= limit {
            // The first reason recorded stays.
            let _ = self.ended.compare_exchange(NOT_ENDED, why, Ordering::SeqCst, Ordering::SeqCst);
            return true;
        }
        false
    }

    /// How the watch ended the turn, if it did.
    pub fn ended(&self) -> Option<Ended> {
        match self.ended.load(Ordering::SeqCst) {
            ENDED_SILENT => Some(Ended::Silent),
            ENDED_IDLE => Some(Ended::Idle),
            _ => None,
        }
    }

    /// The silent limit.
    pub fn limit(&self) -> Duration {
        self.limit
    }

    /// The idle deadline that applies while the folder can't be judged.
    pub fn fallback(&self) -> Duration {
        self.fallback
    }

    /// The run is over: the watcher stops at its next step.
    pub fn finish(&self) {
        self.done.store(true, Ordering::SeqCst);
    }

    fn finished(&self) -> bool {
        self.done.load(Ordering::SeqCst)
    }

    /// Take in one look at the folder, `seen` being the last full one. A changed full look is a
    /// sign of work; the first full look starts the silent limit's judging. A partial look stops
    /// it for the rest of the turn and returns false: the watcher has nothing more to tell.
    fn looked(&self, look: Look, seen: &mut Option<u64>) -> bool {
        match look {
            Look::Full(now) => {
                match seen {
                    Some(before) if *before != now => self.saw_sign(),
                    Some(_) => {}
                    // Judged from here on; a turn that was quiet while the first look ran isn't
                    // held to the silent limit for that time.
                    None => {
                        self.saw_sign();
                        self.judged.store(true, Ordering::SeqCst);
                    }
                }
                *seen = Some(now);
                true
            }
            Look::Partial => {
                self.judged.store(false, Ordering::SeqCst);
                false
            }
        }
    }
}

/// Watch `folder` on a thread of its own, counting any change in it as a sign of work, until
/// [`Liveness::finish`]. Top-level entries named in `skip` (Craft Anything's own files beside
/// app/, which it writes itself) aren't looked at. Until the first full look, and for good after a
/// partial one (`on_partial` is called then, once), the turn is judged by the idle deadline
/// instead. Returns false when the thread couldn't start; the idle deadline then applies.
pub fn watch_folder(folder: PathBuf, skip: &'static [&'static str], live: Arc<Liveness>, on_partial: impl FnOnce() + Send + 'static) -> bool {
    live.judged.store(false, Ordering::SeqCst);
    // Look a few times within the limit, but not so often that a big folder costs much.
    let every = (live.limit / 8).clamp(Duration::from_millis(100), Duration::from_secs(30));
    std::thread::Builder::new()
        .name("silent-turn-watch".into())
        .spawn(move || {
            let mut seen = None;
            loop {
                if !live.looked(fingerprint(&folder, skip), &mut seen) {
                    on_partial();
                    return;
                }
                // Short steps, so the thread ends soon after the run does.
                let until = Instant::now() + every;
                while Instant::now() < until {
                    if live.finished() {
                        return;
                    }
                    std::thread::sleep(Duration::from_millis(50).min(every));
                }
            }
        })
        .is_ok()
}

/// One look at a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Look {
    /// Every entry (outside skipped names, and with unwatched folders glanced at) was seen: a hash
    /// of their paths, kinds, sizes and modification times.
    Full(u64),
    /// The look was cut short by [`MAX_ENTRIES`] or [`MAX_DEPTH`]: entries it didn't reach may
    /// have changed, so it says nothing about whether the folder did.
    Partial,
}

/// Look at every entry under `root`, breadth first, within [`MAX_ENTRIES`] and [`MAX_DEPTH`].
/// Links aren't followed. Entries that can't be read count as their error, so one that becomes
/// readable is a change.
pub fn fingerprint(root: &Path, skip: &[&str]) -> Look {
    fingerprint_within(root, skip, MAX_ENTRIES)
}

fn fingerprint_within(root: &Path, skip: &[&str], max_entries: usize) -> Look {
    let mut h = DefaultHasher::new();
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((root.to_path_buf(), 0));
    let mut examined = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(e) => {
                (dir.as_os_str(), e.kind()).hash(&mut h);
                continue;
            }
        };
        for entry in entries {
            examined += 1;
            if examined > max_entries {
                return Look::Partial;
            }
            let Ok(entry) = entry else { continue };
            let name = entry.file_name();
            if depth == 0 && skip.iter().any(|s| name.as_os_str() == *s) {
                continue;
            }
            let path = entry.path();
            let Some(is_dir) = hash_entry(&path, &mut h) else { continue };
            if !is_dir {
                continue;
            }
            if UNWATCHED_FOLDERS.iter().any(|u| name.as_os_str() == u.name) {
                // Its entries are hashed in a glance of their own, which can't use up the bound
                // the agent's own files need.
                match examined.checked_add(glance(&path, &mut h)) {
                    Some(n) if n <= max_entries => examined = n,
                    _ => return Look::Partial,
                }
            } else if depth < MAX_DEPTH {
                queue.push_back((path, depth + 1));
            } else {
                return Look::Partial;
            }
        }
    }
    Look::Full(h.finish())
}

/// Hash one entry's path, size, modification time and kind. Returns whether it's a real folder
/// (a link isn't), or None when its details can't be read (that is hashed too).
fn hash_entry(path: &Path, h: &mut DefaultHasher) -> Option<bool> {
    path.as_os_str().hash(h);
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        0xffu8.hash(h);
        return None;
    };
    meta.len().hash(h);
    if let Ok(modified) = meta.modified()
        && let Ok(since) = modified.duration_since(std::time::UNIX_EPOCH)
    {
        since.as_nanos().hash(h);
    }
    let kind = meta.file_type();
    (kind.is_dir(), kind.is_symlink()).hash(h);
    Some(kind.is_dir())
}

/// Hash the first [`GLANCE_ENTRIES`] entries of an unwatched folder, [`GLANCE_DEPTH`] levels
/// down, breadth first. Returns how many it looked at.
fn glance(folder: &Path, h: &mut DefaultHasher) -> usize {
    let mut queue: VecDeque<(PathBuf, usize)> = VecDeque::new();
    queue.push_back((folder.to_path_buf(), 0));
    let mut examined = 0usize;
    while let Some((dir, depth)) = queue.pop_front() {
        let Ok(entries) = std::fs::read_dir(&dir) else { continue };
        for entry in entries {
            if examined >= GLANCE_ENTRIES {
                return examined;
            }
            examined += 1;
            let Ok(entry) = entry else { continue };
            let path = entry.path();
            if hash_entry(&path, h) == Some(true) && depth < GLANCE_DEPTH {
                queue.push_back((path, depth + 1));
            }
        }
    }
    examined
}

#[cfg(test)]
mod tests {
    use super::*;

    fn full(look: Look) -> u64 {
        match look {
            Look::Full(h) => h,
            Look::Partial => panic!("a partial look"),
        }
    }

    #[test]
    fn a_turn_is_stalled_only_after_the_whole_limit_without_a_sign() {
        // The clock is driven by hand: milliseconds after the turn started.
        let live = Liveness::new(Duration::from_millis(300), Duration::from_secs(60));
        assert!(!live.check_at(299));
        live.saw_sign_at(200);
        assert!(!live.check_at(400), "a sign 200 ms ago restarts the limit");
        live.saw_sign_at(100);
        assert!(!live.check_at(499), "an older sign doesn't move the last one back");
        assert!(live.check_at(500), "the whole limit since the last sign");
        live.saw_sign_at(600);
        assert!(live.check_at(601) && live.ended() == Some(Ended::Silent), "once ended, a late sign doesn't revive it");
    }

    #[test]
    fn the_fingerprint_changes_with_files_and_skips_our_own() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("app/src")).unwrap();
        std::fs::write(d.path().join("feed.json"), b"[]").unwrap();
        let skip: &[&str] = &["feed.json"];
        let first = full(fingerprint(d.path(), skip));
        assert_eq!(first, full(fingerprint(d.path(), skip)), "nothing changed");
        std::fs::write(d.path().join("feed.json"), b"[1, 2, 3]").unwrap();
        assert_eq!(first, full(fingerprint(d.path(), skip)), "our own file is not the agent's work");
        std::fs::write(d.path().join("app/src/main.rs"), b"fn main() {}").unwrap();
        let second = full(fingerprint(d.path(), skip));
        assert_ne!(first, second, "a new file deep in app/");
        std::fs::write(d.path().join("app/src/main.rs"), b"fn main() { println!(); }").unwrap();
        assert_ne!(second, full(fingerprint(d.path(), skip)), "a file that grew");
    }

    #[test]
    fn a_missing_folder_has_a_steady_fingerprint() {
        let d = tempfile::tempdir().unwrap();
        let gone = d.path().join("nope");
        assert_eq!(fingerprint(&gone, &[]), fingerprint(&gone, &[]));
        assert!(matches!(fingerprint(&gone, &[]), Look::Full(_)));
    }

    /// A folder too big for one look can't be judged: the look says so rather than hashing the
    /// entries it met first, which would read as "nothing changed" while the rest changes.
    #[test]
    fn a_look_cut_short_is_partial() {
        let d = tempfile::tempdir().unwrap();
        std::fs::create_dir_all(d.path().join("assets")).unwrap();
        for i in 0..50 {
            std::fs::write(d.path().join("assets").join(format!("{i}.png")), b"").unwrap();
        }
        assert_eq!(fingerprint_within(d.path(), &[], 20), Look::Partial);
        assert!(matches!(fingerprint_within(d.path(), &[], 60), Look::Full(_)), "within the bound it's whole");
    }

    /// #1692 review: a huge `node_modules` met before the agent's files used up the bound, and
    /// changes to those files were never hashed. Unwatched folders are glanced at on their own.
    #[test]
    fn an_unwatched_folder_does_not_use_up_the_look() {
        let d = tempfile::tempdir().unwrap();
        for pkg in 0..30 {
            let dir = d.path().join("node_modules").join(format!("pkg-{pkg}"));
            std::fs::create_dir_all(&dir).unwrap();
            for f in 0..100 {
                std::fs::write(dir.join(format!("{f}.js")), b"").unwrap();
            }
        }
        std::fs::create_dir_all(d.path().join("app/src")).unwrap();
        std::fs::write(d.path().join("app/src/main.rs"), b"a").unwrap();
        // Fewer than node_modules holds (3,030 entries): a walk into it would be cut short. The
        // glance (at most GLANCE_ENTRIES) and the project's own entries fit.
        const BOUND: usize = GLANCE_ENTRIES + 100;
        let first = full(fingerprint_within(d.path(), &[], BOUND));
        std::fs::write(d.path().join("app/src/main.rs"), b"ab").unwrap();
        assert_ne!(first, full(fingerprint_within(d.path(), &[], BOUND)), "the agent's file is seen");
        // An install near its top still shows.
        let second = full(fingerprint_within(d.path(), &[], BOUND));
        std::fs::create_dir_all(d.path().join("node_modules/pkg-new")).unwrap();
        assert_ne!(second, full(fingerprint_within(d.path(), &[], BOUND)), "a new package is a sign of work");
    }

    /// A partial look never lets the turn end as `NoProgress`: the silent limit stops applying and
    /// only the idle deadline (on output) can end it, as an idle end.
    #[test]
    fn a_partial_look_never_yields_no_progress() {
        let live = Liveness::new(Duration::from_millis(300), Duration::from_millis(5_000));
        live.judged.store(false, Ordering::SeqCst);
        let mut seen = None;
        assert!(live.looked(Look::Full(1), &mut seen), "a full look keeps watching");
        assert!(live.judged.load(Ordering::SeqCst));
        assert!(!live.looked(Look::Partial, &mut seen), "a partial look stops the watcher");
        assert!(!live.check_at(301) && !live.check_at(4_999), "the silent limit no longer applies");
        assert!(live.check_at(60_000));
        assert_eq!(live.ended(), Some(Ended::Idle), "ended by the idle deadline, not as NoProgress");
    }

    /// Before the first full look the folder isn't judged yet, so a slow first look can't end a
    /// turn as silent either; a full look starts the silent limit from then.
    #[test]
    fn the_silent_limit_applies_only_once_a_full_look_was_made() {
        let live = Liveness::new(Duration::from_millis(300), Duration::from_secs(60));
        live.judged.store(false, Ordering::SeqCst);
        assert!(!live.check_at(1_000), "no full look yet");
        let mut seen = None;
        assert!(live.looked(Look::Full(7), &mut seen));
        assert!(live.check_at(60_000), "judged by the silent limit once seen in full");
        assert_eq!(live.ended(), Some(Ended::Silent));
    }
}
