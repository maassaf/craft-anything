//! The spending limit held request by request (R5.3): before our own agent loop sends a request
//! billed to an API key (a builder step, a summary that makes room, a retry), it reserves what the
//! request could cost at most, its estimated input plus all the output it may write, in a ledger
//! the project's processes share. A request that would take what API keys were billed and what is
//! reserved past the project's limit isn't sent. A reservation is open while its request runs,
//! then settled one of two ways:
//!
//! - at a known cost (what the answer cost, or nothing for a request the service turned away or
//!   never got), and it leaves the ledger once the turn's cost is in `usage.json`. When the turn's
//!   saved report has no cost (another of its requests had no price), its known costs aren't in
//!   `usage.json` either: they are kept as below;
//! - at its worst case when what it cost can't be known (an answer cut off, a wait that ran out
//!   after the request was sent, a stop). No turn's report includes that cost, so it is kept until
//!   the build run that made it ends: a few such requests can use up the rest of the limit, and
//!   the card that then asks says so.
//!
//! A coding agent on a key that takes a cap of its own (R5.3) is given what is left, and that is
//! reserved here the same way for its turn, settled at the cost the turn reports.
//!
//! A request is held at its estimated input and the output bound it is sent with. A service whose
//! requests carry no output bound (an OpenAI-compatible one; only OpenRouter's are capped, after it
//! says what a key can afford) may write a longer answer: the request can then go over what was
//! held by the difference, which is counted when it is settled at its real cost.
//!
//! The ledger is `inbox/spending-holds.json`, changed only under the OS lock on
//! `inbox/spending.lock` (builds run in their own process, #1972, beside the app's questions). A
//! reservation records the process and when it was last confirmed. This process's reservations
//! count while the run that made them is alive here, and stop counting at once after. Another
//! process's count until [`HOLD_LIFETIME_MS`] after that process last changed the ledger (each
//! change confirms all its live runs' reservations): one that ended without dropping them is
//! only seen that way. A run that waits that long without a request (a question nobody answers
//! for two hours) may have its unrecorded spending missed by another build of the same project.

use super::spending::{LimitRead, Spend};
use crate::config::Price;
use craft_anything_engine::workspace::{ProjectGuard, ProjectIdentity, ProjectUsage, Workspace};
use craft_anything_evidence::{ErrorCode, ToolError};
use craft_anything_platform::sync::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError};
use std::time::Duration;

/// The ledger of reservations, in the project folder.
pub const LEDGER_FILE: &str = craft_anything_engine::workspace::SPENDING_HOLDS;
/// The lock every change to the ledger holds. Never removed.
pub const LEDGER_LOCK: &str = craft_anything_engine::workspace::SPENDING_LOCK;
/// The ledger's format version.
pub const LEDGER_VERSION: u32 = 1;
/// How long another process's reservation counts after that process last changed the ledger:
/// longer than any one request runs (a whole answer at its output limit, streamed slowly).
pub const HOLD_LIFETIME_MS: u64 = 2 * 60 * 60 * 1000;
/// How long a change waits for another process's before it gives up.
const LOCK_WAIT: Duration = Duration::from_secs(2);
/// A real ledger holds a few reservations; anything this big isn't one.
const MAX_LEDGER_BYTES: u64 = 1024 * 1024;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Ledger {
    version: u32,
    #[serde(default)]
    holds: Vec<Hold>,
}

impl Default for Ledger {
    fn default() -> Self {
        Ledger { version: LEDGER_VERSION, holds: Vec::new() }
    }
}

/// One request's reservation.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
struct Hold {
    /// This reservation.
    id: String,
    /// The gate (one build run) that made it.
    owner: String,
    /// The process that made it.
    pid: u32,
    /// When its process last confirmed it (milliseconds since 1970, UTC).
    at_ms: u64,
    /// What it counts: the request's worst case until it is settled, then its real cost (still the
    /// worst case when the real cost isn't known).
    usd: f64,
    /// The answer came (or the request failed): this is spent.
    #[serde(default)]
    settled: bool,
    /// No saved report includes it: settled at its worst case because what it cost isn't known, or
    /// at a known cost in a turn whose saved report carried none. It stays until its run ends
    /// rather than leaving when a turn's cost is saved.
    #[serde(default)]
    unknown: bool,
}

/// The gates alive in this process: a reservation of this process whose gate is gone is stale.
static LIVE: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

fn now_ms() -> u64 {
    craft_anything_engine::inbox::now_ms()
}

/// Whether `h` still counts at `now`: this process's while its run is alive here, another's while
/// that process confirmed it recently.
fn counts(h: &Hold, now: u64, pid: u32, live: &BTreeSet<String>) -> bool {
    let sane = h.usd.is_finite() && h.usd >= 0.0;
    if h.pid == pid {
        return sane && live.contains(&h.owner);
    }
    let fresh = now.saturating_sub(h.at_ms) <= HOLD_LIFETIME_MS && h.at_ms <= now.saturating_add(HOLD_LIFETIME_MS);
    fresh && sane
}

/// What a request could cost at most: `input_tokens` at the dearer of the input and cache-write
/// rates, plus `max_tokens` of output. `None` when no price is known for `model`.
pub(crate) fn worst_case(model: &str, input_tokens: u64, max_tokens: u32, prices: &BTreeMap<String, Price>) -> Option<f64> {
    let price = prices.get(model).copied().or_else(|| crate::price::builtin(model))?;
    let input = price.input_per_mtok.max(price.cache_write_per_mtok.unwrap_or(price.input_per_mtok * 1.25));
    let usd = input_tokens as f64 * input / 1_000_000.0 + f64::from(max_tokens) * price.output_per_mtok / 1_000_000.0;
    usd.is_finite().then_some(usd)
}

/// Make `<root>/inbox` as the other inbox records do (never its parents, never through a link),
/// then hold the ledger's lock, waiting up to [`LOCK_WAIT`].
fn lock(root: &Path) -> Result<std::fs::File, ToolError> {
    craft_anything_engine::inbox::ensure_dir(root)?;
    let path = root.join(LEDGER_LOCK);
    let file = craft_anything_platform::fs::open_lock_file(&path, true)?;
    let started = std::time::Instant::now();
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(file),
            Err(std::fs::TryLockError::WouldBlock) if started.elapsed() < LOCK_WAIT => std::thread::sleep(Duration::from_millis(5)),
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(ToolError::new(ErrorCode::TimedOut, "Another build is changing this project's spending ledger."));
            }
            Err(std::fs::TryLockError::Error(e)) => return Err(ToolError::io(path.display(), e)),
        }
    }
}

/// The ledger as saved; none means no reservations. One that can't be read, or is from a newer
/// Craft Anything, is an error: what it reserves isn't known, so it isn't written over.
fn read(root: &Path) -> Result<Ledger, ToolError> {
    let path = root.join(LEDGER_FILE);
    match craft_anything_platform::fs::read_file_capped(&path, MAX_LEDGER_BYTES) {
        Err(e) if e.code == ErrorCode::NotFound => Ok(Ledger::default()),
        Err(e) => Err(e),
        Ok(bytes) => match serde_json::from_slice::<Ledger>(&bytes) {
            Ok(l) if l.version <= LEDGER_VERSION => Ok(l),
            Ok(_) => Err(ToolError::unsupported(format!("{LEDGER_FILE} was written by a newer Craft Anything."))),
            Err(e) => Err(ToolError::invalid(format!("{LEDGER_FILE} couldn't be read: {e}"))),
        },
    }
}

fn write(root: &Path, ledger: &Ledger) -> Result<(), ToolError> {
    let json = serde_json::to_vec_pretty(ledger).map_err(|e| ToolError::internal(e.to_string()))?;
    craft_anything_platform::fs::write_atomic(&root.join(LEDGER_FILE), &json)
}

/// Under the lock: read the ledger, drop what no longer counts, confirm this process's live
/// reservations (so other processes keep counting them), let `f` change it, and save it when
/// anything changed.
fn change<T>(root: &Path, f: impl FnOnce(&mut Ledger) -> T) -> Result<T, ToolError> {
    let _lock = lock(root)?;
    let mut ledger = read(root)?;
    let before = ledger.clone();
    let (now, pid) = (now_ms(), std::process::id());
    {
        let live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
        ledger.holds.retain(|h| counts(h, now, pid, &live));
    }
    for h in ledger.holds.iter_mut().filter(|h| h.pid == pid) {
        h.at_ms = now;
    }
    let out = f(&mut ledger);
    if ledger != before {
        ledger.version = LEDGER_VERSION;
        write(root, &ledger)?;
    }
    Ok(out)
}

/// What the ledger's reservations that still count add up to: all of them, and those settled at
/// their worst case because their cost isn't known.
fn held_in(ledger: &Ledger) -> (f64, f64) {
    let (now, pid) = (now_ms(), std::process::id());
    let live = LIVE.lock().unwrap_or_else(PoisonError::into_inner);
    let counting = || ledger.holds.iter().filter(|h| counts(h, now, pid, &live));
    (counting().map(|h| h.usd).sum(), counting().filter(|h| h.unknown).map(|h| h.usd).sum())
}

/// What every process has reserved for this project and not yet seen in `usage.json`, as the ledger
/// says now. Read without the lock (a reader that only shows it).
pub fn reserved(root: &Path) -> Option<f64> {
    read(root).ok().map(|ledger| held_in(&ledger).0)
}

/// What API keys were billed for a project's builds and what requests under way have reserved,
/// read together under the ledger's lock, so a turn's cost moving from one to the other can't be
/// counted twice or missed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct Standing {
    pub billed: f64,
    pub held: f64,
    /// The part of `held` for requests whose cost isn't known.
    pub unsure: f64,
}

/// The project's [`Standing`] now; `None` when usage.json or the ledger can't be read or locked.
pub(super) fn standing(root: &Path) -> Option<Standing> {
    let _lock = lock(root).ok()?;
    let ledger = read(root).ok()?;
    let billed = ProjectUsage::read(root).known()?.api_billed_usd;
    let (held, unsure) = held_in(&ledger);
    Some(Standing { billed, held, unsure })
}

/// What is left of the project's spending limit: the limit less what API keys were billed and what
/// requests under way have reserved, never below nothing. `None` when the project has no limit.
/// What can't be read never counts as money left: nothing is then left.
pub fn left(root: &Path) -> Option<f64> {
    let limit = match Workspace::open(root) {
        Ok(ws) => ws.manifest.build_budget()?,
        Err(_) => return Some(0.0),
    };
    Some(standing(root).map_or(0.0, |s| (limit - s.billed - s.held).max(0.0)))
}

/// A build run's hold on its project's spending limit: the reservations of its API loops (the
/// builder's and the extractor's), and what the limit last held back.
pub struct SpendGate {
    root: PathBuf,
    identity: Option<ProjectIdentity>,
    owner: String,
    state: Mutex<GateState>,
}

#[derive(Default)]
struct GateState {
    /// The last request the limit held back, for the run to ask about.
    refused: Option<Spend>,
    /// The person let this builder turn go on unheld (the limit couldn't be raised further, or what
    /// it would be held against can't be read); cleared when the next turn starts.
    unheld_allowed: bool,
    /// The person let this builder turn go on though its AI has no known price; cleared when the
    /// next turn starts.
    unpriced_allowed: bool,
    /// Known settlements not yet covered by a turn's report. A usage timer does not retire
    /// them while their turn is still running.
    settled: BTreeSet<String>,
    /// Whether each reported settlement's cost is in the retained usage sample. Keep this
    /// distinction across a busy project or failed save, even when a later turn has a price.
    reported: BTreeMap<String, bool>,
    /// Ticket settlements that could not reach the ledger while a copy held the project.
    pending_settlements: BTreeMap<String, (f64, bool)>,
}

impl std::fmt::Debug for SpendGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SpendGate").field("root", &self.root).field("owner", &self.owner).finish_non_exhaustive()
    }
}

/// Why a request wasn't sent: the gate keeps what held it ([`SpendGate::take_refused`]).
#[derive(Debug)]
pub(crate) struct HeldBack;

impl SpendGate {
    /// A gate for the project currently at `root`. A failed open remains unreadable; the gate
    /// never adopts a project created at that path later.
    pub fn new(root: &Path) -> Arc<SpendGate> {
        let identity = Workspace::open(root).ok().and_then(|ws| ws.identity().ok().cloned());
        Self::with_identity(root, identity)
    }

    /// A gate for a run that already owns a particular project generation.
    pub fn for_project(identity: &ProjectIdentity) -> Arc<SpendGate> {
        Self::with_identity(identity.root(), Some(identity.clone()))
    }

    fn with_identity(root: &Path, identity: Option<ProjectIdentity>) -> Arc<SpendGate> {
        let root = identity.as_ref().map_or_else(|| root.to_path_buf(), |identity| identity.root().to_path_buf());
        let owner = format!("{}-{}-{}", std::process::id(), now_ms(), craft_anything_engine::inbox::next_counter());
        LIVE.lock().unwrap_or_else(PoisonError::into_inner).insert(owner.clone());
        Arc::new(SpendGate { root, identity, owner, state: Mutex::new(GateState::default()) })
    }

    fn project(&self) -> Result<&ProjectIdentity, ToolError> {
        self.identity.as_ref().ok_or_else(|| ToolError::invalid("The spending ledger's original project could not be opened."))
    }

    fn change<T>(&self, f: impl FnOnce(&mut Ledger) -> T) -> Result<T, ToolError> {
        let _project = self.project()?.reserve()?;
        change(&self.root, f)
    }

    /// Reserve what a request could cost at most (see [`worst_case`]) before it is sent. `Ok(None)`:
    /// nothing to hold (no limit, or the person let this turn go on unheld). Refused when the
    /// request could take what was billed and what is reserved past the limit, or when what it
    /// would be held against isn't known; the gate keeps why.
    pub(crate) fn reserve(
        self: &Arc<Self>,
        model: &str,
        input_tokens: u64,
        max_tokens: u32,
        prices: &BTreeMap<String, Price>,
    ) -> Result<Option<HoldTicket>, HeldBack> {
        let identity = self.project().map_err(|_| self.refuse(Spend::ProjectUnreadable))?;
        let _project = identity.reserve().map_err(|_| self.refuse(Spend::ProjectUnreadable))?;
        let (unheld, unpriced) = {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            (state.unheld_allowed, state.unpriced_allowed)
        };
        if unheld {
            return Ok(None);
        }
        let limit = identity.workspace().map_or(LimitRead::Unreadable, |ws| LimitRead::Known(ws.manifest.build_budget()));
        let limit = match limit {
            LimitRead::Known(None) => return Ok(None),
            LimitRead::Unreadable => return Err(self.refuse(Spend::ProjectUnreadable)),
            LimitRead::Known(Some(limit)) => limit,
        };
        let Some(next) = worst_case(model, input_tokens, max_tokens, prices) else {
            return if unpriced { Ok(None) } else { Err(self.refuse(Spend::UnknownPrice { limit })) };
        };
        let id = format!("{}-{}", self.owner, craft_anything_engine::inbox::next_counter());
        let decided = change(&self.root, |ledger| {
            let Some(usage) = ProjectUsage::read(&self.root).known() else { return Err(Spend::Unreadable { limit }) };
            let billed = usage.api_billed_usd;
            let (held, unsure) = held_in(ledger);
            if billed + held + next > limit + 1e-9 {
                return Err(Spend::Next { limit, billed, held, unsure, next });
            }
            let hold = Hold { id: id.clone(), owner: self.owner.clone(), pid: std::process::id(), at_ms: now_ms(), usd: next, settled: false, unknown: false };
            ledger.holds.push(hold);
            Ok(())
        });
        match decided {
            Ok(Ok(())) => Ok(Some(HoldTicket { gate: Arc::clone(self), id, worst: next, settled: false })),
            Ok(Err(spend)) => Err(self.refuse(spend)),
            Err(e) => {
                log::warn!("The spending ledger couldn't be changed: {}", e.message);
                Err(self.refuse(Spend::HoldsUnreadable { limit }))
            }
        }
    }

    fn refuse(&self, spend: Spend) -> HeldBack {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).refused = Some(spend);
        HeldBack
    }

    /// What held the last request back, once.
    pub(super) fn take_refused(&self) -> Option<Spend> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).refused.take()
    }

    /// The person let the rest of this turn go on without its requests being held.
    pub(super) fn allow_unheld(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).unheld_allowed = true;
    }

    /// The person let this turn go on though no price is known for its AI.
    pub(super) fn allow_unpriced(&self) {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).unpriced_allowed = true;
    }

    /// A new builder turn: what the person allowed for the last one doesn't carry over.
    pub(super) fn new_turn(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.unheld_allowed = false;
        state.unpriced_allowed = false;
    }

    /// Whether a request was held back and not yet asked about.
    pub(super) fn has_refused(&self) -> bool {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).refused.is_some()
    }

    /// Associate this turn's settlements with its report before attempting a usage save. This
    /// is only memory: a copy can hold the project while the worker retains its finished turn.
    pub(super) fn reported(&self, carried: bool) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        for id in std::mem::take(&mut state.settled) {
            state.reported.insert(id, carried);
        }
    }

    /// Hold what is left of the limit, less `unsaved` (billed but not in usage.json), for a coding
    /// agent's next turn, which is given it as its cap: another build of the project then sees only
    /// what isn't held. Read and held under the lock, so two can't both be given the same money.
    /// `None`: the project has no limit. Under a cent nothing is held. A busy or changed
    /// project is an error, not a zero cap that could outlive the operation blocking this read.
    /// The ticket is settled at what the turn reports it cost.
    pub(super) fn hold_rest(self: &Arc<Self>, unsaved: f64) -> Result<Option<(f64, Option<HoldTicket>)>, ToolError> {
        let identity = self.project()?;
        let _project = identity.reserve()?;
        let Some(limit) = identity.workspace()?.manifest.build_budget() else { return Ok(None) };
        let id = format!("{}-{}", self.owner, craft_anything_engine::inbox::next_counter());
        let rest = change(&self.root, |ledger| {
            let billed = ProjectUsage::read(&self.root).known()?.api_billed_usd;
            // A turn whose save failed is still held here at its known cost, waiting for a save:
            // only what `unsaved` has beyond those holds is counted again.
            let waiting: f64 = ledger.holds.iter().filter(|h| h.owner == self.owner && h.settled && !h.unknown).map(|h| h.usd).sum();
            let unheld = (unsaved - waiting).max(0.0);
            let rest = ((limit - billed - unheld - held_in(ledger).0).max(0.0) * 100.0).floor() / 100.0;
            if rest >= 0.01 {
                let hold =
                    Hold { id: id.clone(), owner: self.owner.clone(), pid: std::process::id(), at_ms: now_ms(), usd: rest, settled: false, unknown: false };
                ledger.holds.push(hold);
            }
            Some(rest)
        })?;
        match rest {
            Some(rest) if rest >= 0.01 => Ok(Some((rest, Some(HoldTicket { gate: Arc::clone(self), id, worst: rest, settled: false })))),
            _ => Ok(Some((0.0, None))),
        }
    }

    /// Save a finished turn's cost with `save`, under the ledger's lock. When it was saved, this
    /// run's reservations settled at a known cost are in `usage.json` now if the saved report
    /// `carried` a cost: they leave, as they are counted there. If it carried none (another request
    /// of the turn had no price), their cost isn't in `usage.json`, so they are kept until the run
    /// ends, as one whose cost isn't known is; a later turn's save, which never includes them,
    /// doesn't take them away.
    /// A ledger that can't be locked doesn't stop the save; the reservations then wait for the next.
    #[cfg(test)]
    pub(super) fn recorded_with<T>(&self, carried: bool, save: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
        self.reported(carried);
        let project = self.project()?.reserve()?;
        self.recorded_with_reserved(&project, save)
    }

    /// The usage writer already reserved the same project, before the ledger and usage locks.
    pub(super) fn recorded_with_reserved<T>(&self, project: &ProjectGuard, save: impl FnOnce() -> Result<T, ToolError>) -> Result<T, ToolError> {
        project.check(self.project()?)?;
        let _lock = match lock(&self.root) {
            Ok(l) => Some(l),
            Err(e) => {
                log::warn!("The spending ledger couldn't be locked while the turn's cost was saved: {}", e.message);
                return save();
            }
        };
        let saved = save()?;
        match read(&self.root) {
            Ok(mut ledger) => {
                let before = ledger.clone();
                let (reported, pending) = {
                    let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                    (state.reported.clone(), state.pending_settlements.clone())
                };
                ledger.holds.retain_mut(|h| {
                    if h.owner != self.owner {
                        return true;
                    }
                    if let Some((usd, unknown)) = pending.get(&h.id) {
                        h.usd = *usd;
                        h.settled = true;
                        h.unknown = *unknown;
                    }
                    if !h.settled || h.unknown {
                        return true;
                    }
                    match reported.get(&h.id) {
                        Some(true) => false,
                        Some(false) => {
                            h.unknown = true;
                            true
                        }
                        None => true,
                    }
                });
                if ledger != before
                    && let Err(e) = write(&self.root, &ledger)
                {
                    log::warn!("The spending ledger couldn't drop the settled reservations: {}", e.message);
                    return Ok(saved);
                }
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                for id in reported.keys() {
                    state.reported.remove(id);
                }
                for id in pending.keys() {
                    state.pending_settlements.remove(id);
                }
            }
            Err(e) => log::warn!("The spending ledger couldn't be read after the turn's cost was saved: {}", e.message),
        }
        Ok(saved)
    }

    fn settle(&self, id: &str, usd: f64, unknown: bool) {
        let settled = self.change(|ledger| {
            if let Some(h) = ledger.holds.iter_mut().find(|h| h.id == id) {
                h.usd = usd;
                h.settled = true;
                h.unknown = unknown;
            }
        });
        if let Err(e) = settled {
            log::warn!("A reservation in the spending ledger couldn't be settled; its worst case stays held while the settlement waits: {}", e.message);
            self.state.lock().unwrap_or_else(PoisonError::into_inner).pending_settlements.insert(id.to_owned(), (usd, unknown));
        }
        if !unknown {
            self.state.lock().unwrap_or_else(PoisonError::into_inner).settled.insert(id.to_owned());
        }
    }
}

impl Drop for SpendGate {
    /// The run is over: what it settled is in `usage.json` or never will be, so its reservations go.
    fn drop(&mut self) {
        let owner = self.owner.clone();
        if let Err(e) = self.change(|ledger| ledger.holds.retain(|h| h.owner != owner)) {
            log::warn!("The spending ledger couldn't drop a finished run's reservations; they lapse on their own: {}", e.message);
        }
        LIVE.lock().unwrap_or_else(PoisonError::into_inner).remove(&self.owner);
    }
}

/// One request's reservation, settled when its answer comes. Dropped without one (the request
/// failed or was stopped), it keeps its worst case until the run ends: what it cost isn't known.
#[derive(Debug)]
pub(crate) struct HoldTicket {
    gate: Arc<SpendGate>,
    id: String,
    worst: f64,
    settled: bool,
}

impl HoldTicket {
    /// Settle it at what the answer cost; an unknown cost keeps the worst case until the run ends.
    pub(crate) fn settle(mut self, cost: Option<f64>) {
        self.settled = true;
        match cost.filter(|c| c.is_finite() && *c >= 0.0) {
            Some(usd) => self.gate.settle(&self.id, usd, false),
            None => self.gate.settle(&self.id, self.worst, true),
        }
    }
}

impl Drop for HoldTicket {
    fn drop(&mut self) {
        if !self.settled {
            self.gate.settle(&self.id, self.worst, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::workspace::TargetRef;

    /// A project with a `limit` and `billed` already billed to keys.
    fn project(dir: &Path, limit: Option<f64>, billed: f64) -> PathBuf {
        let mut ws = Workspace::create(dir, "Held", "Build an app", TargetRef::None).unwrap();
        ws.set_person(|m| m.build_budget_usd = limit).unwrap();
        if billed > 0.0 {
            ProjectUsage::update(&ws.root, |u| u.add_turn(10, 10, Some(billed), false)).unwrap();
        }
        ws.root
    }

    fn priced() -> BTreeMap<String, Price> {
        // $1 per million tokens in and out: a million tokens is a dollar.
        BTreeMap::from([("m".to_string(), Price { input_per_mtok: 1.0, output_per_mtok: 1.0, cache_read_per_mtok: None, cache_write_per_mtok: Some(1.0) })])
    }

    fn million(gate: &Arc<SpendGate>) -> Result<Option<HoldTicket>, HeldBack> {
        gate.reserve("m", 500_000, 500_000, &priced())
    }

    /// A request whose worst case would pass the limit isn't reserved, and the gate says why.
    #[test]
    fn a_request_that_could_pass_the_limit_is_held_back() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(1.5), 0.75);
        let gate = SpendGate::new(&root);
        assert!(million(&gate).is_err(), "$0.75 billed and $1 more could pass $1.50");
        assert!(matches!(gate.take_refused(), Some(Spend::Next { .. })));
        let other = tempfile::tempdir().unwrap();
        let roomy = project(other.path(), Some(5.0), 0.75);
        assert!(matches!(million(&SpendGate::new(&roomy)), Ok(Some(_))), "room for it");
    }

    /// Two runs (two gates, as two processes have) can't both reserve the last of the budget.
    #[test]
    fn two_runs_cannot_both_reserve_the_last_of_the_budget() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(1.5), 0.0);
        let (one, two) = (SpendGate::new(&root), SpendGate::new(&root));
        let first = million(&one).unwrap();
        assert!(first.is_some());
        assert!(million(&two).is_err(), "the first run's reservation counts for the second");
        assert!(reserved(&root).unwrap() > 0.0);
        // Settled for less than its worst case, the rest is free again until the cost is recorded.
        first.unwrap().settle(Some(0.1));
        assert!(matches!(million(&two), Ok(Some(_))));
        // At the same moment, under the file lock: one of them gets it.
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(1.5), 0.0);
        let start = Arc::new(std::sync::Barrier::new(2));
        let racers: Vec<_> = (0..2)
            .map(|_| {
                let (root, start) = (root.clone(), Arc::clone(&start));
                std::thread::spawn(move || {
                    let gate = SpendGate::new(&root);
                    start.wait();
                    let got = million(&gate).map(|t| t.is_some()).unwrap_or(false);
                    (got, gate)
                })
            })
            .collect();
        let got: Vec<_> = racers.into_iter().map(|r| r.join().unwrap()).collect();
        assert_eq!(got.iter().filter(|(won, _)| *won).count(), 1);
    }

    /// A reservation from a process that ended without settling it stops counting once it is
    /// older than any request runs; until then it holds the budget.
    #[test]
    fn a_stale_reservation_stops_counting() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(1.5), 0.0);
        let left = |age: u64| Ledger {
            version: LEDGER_VERSION,
            holds: vec![Hold { id: "x".into(), owner: "gone".into(), pid: u32::MAX, at_ms: now_ms() - age, usd: 1.0, settled: false, unknown: false }],
        };
        write(&root, &left(60_000)).unwrap();
        assert!(million(&SpendGate::new(&root)).is_err(), "a minute-old reservation still counts");
        write(&root, &left(HOLD_LIFETIME_MS + 60_000)).unwrap();
        assert!(matches!(million(&SpendGate::new(&root)), Ok(Some(_))), "one older than any request has lapsed");
        // This process's reservation whose run is gone doesn't wait for that.
        let orphan = Ledger {
            version: LEDGER_VERSION,
            holds: vec![Hold { id: "y".into(), owner: "ended".into(), pid: std::process::id(), at_ms: now_ms(), usd: 1.0, settled: false, unknown: false }],
        };
        write(&root, &orphan).unwrap();
        assert!(matches!(million(&SpendGate::new(&root)), Ok(Some(_))));
    }

    /// A live run's spending that isn't in usage.json yet keeps counting however long the run waits
    /// (a question answered hours later), and another process's is kept fresh while it changes the
    /// ledger.
    #[test]
    fn a_live_runs_reservations_do_not_lapse_with_age() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(1.5), 0.0);
        let gate = SpendGate::new(&root);
        million(&gate).unwrap().unwrap().settle(Some(1.0));
        // Hours pass before the turn's cost is saved.
        let mut ledger = read(&root).unwrap();
        ledger.holds.iter_mut().for_each(|h| h.at_ms = now_ms() - HOLD_LIFETIME_MS - 60_000);
        write(&root, &ledger).unwrap();
        assert!(million(&SpendGate::new(&root)).is_err(), "the waiting run's dollar still counts");
        assert!(read(&root).unwrap().holds.iter().all(|h| now_ms() - h.at_ms < 60_000), "and was confirmed when the ledger changed");
    }

    /// A request whose cost isn't known keeps its worst case when the turn's (known) cost is saved,
    /// and leaves with its run; the turn's known costs leave with the save.
    #[test]
    fn a_reservation_whose_cost_is_unknown_stays_until_the_run_ends() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(4.0), 0.0);
        let gate = SpendGate::new(&root);
        drop(million(&gate).unwrap());
        million(&gate).unwrap().unwrap().settle(Some(0.5));
        let s = standing(&root).unwrap();
        assert!(s.unsure > 0.9 && s.held > s.unsure, "{s:?}");
        gate.recorded_with(true, || ProjectUsage::update(&root, |u| u.add_turn(1, 1, Some(0.5), false))).unwrap();
        let after = standing(&root).unwrap();
        assert!((after.held - s.unsure).abs() < 1e-9 && (after.unsure - after.held).abs() < 1e-9, "only the cut-off request is left: {after:?}");
        let other = SpendGate::new(&root);
        for _ in 0..8 {
            let _ = million(&other).map(|t| t.map(|t| t.settle(Some(0.0))));
        }
        assert!(other.take_refused().is_none(), "room was left");
        drop(million(&gate).unwrap());
        drop(million(&gate).unwrap());
        assert!(million(&other).is_err());
        assert!(matches!(other.take_refused(), Some(Spend::Next { unsure, .. }) if unsure > 2.9), "the card can say why");
        drop(gate);
        assert_eq!(reserved(&root), Some(0.0), "they went with their run");
    }

    /// A settled reservation counts until the turn's cost is in usage.json, then leaves; a run that
    /// ends takes its reservations with it.
    #[test]
    fn a_settled_reservation_leaves_when_its_cost_is_recorded() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(10.0), 0.0);
        let gate = SpendGate::new(&root);
        million(&gate).unwrap().unwrap().settle(Some(0.5));
        let before = reserved(&root).unwrap();
        assert!(before > 0.0, "spent but not yet recorded");
        gate.recorded_with(true, || ProjectUsage::update(&root, |u| u.add_turn(1, 1, Some(0.5), false))).unwrap();
        assert!(reserved(&root).unwrap() < before);
        let open = million(&gate).unwrap();
        drop(open);
        assert!(reserved(&root).unwrap() > 0.0, "a request that never settled keeps its worst case");
        drop(gate);
        assert_eq!(reserved(&root), Some(0.0), "the run's reservations went with it");
    }

    #[test]
    fn a_replaced_projects_gate_cannot_reserve_settle_or_clean_up_the_replacement() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(10.0), 0.0);
        let original = Workspace::open(&root).unwrap();
        let gate = SpendGate::for_project(original.identity().unwrap());
        let ticket = million(&gate).unwrap().unwrap();
        original.delete().unwrap();
        let mut replacement = Workspace::create_at(&root, "Replacement", "Keep it", TargetRef::None, None).unwrap();
        replacement.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
        ticket.settle(Some(0.5));
        assert!(million(&gate).is_err(), "a late request cannot spend the replacement's limit");
        assert!(matches!(gate.take_refused(), Some(Spend::ProjectUnreadable)));
        let error = gate.hold_rest(0.0).expect_err("a replaced owner must fail instead of publishing a synthetic zero cap");
        assert_eq!(error.code, craft_anything_evidence::ErrorCode::FileChanged);
        drop(gate);
        assert!(!root.join(LEDGER_FILE).exists());
        assert!(!root.join(LEDGER_LOCK).exists(), "late settlement and cleanup cannot even create a lock in the replacement");
        let fresh = SpendGate::for_project(replacement.identity().unwrap());
        assert!(million(&fresh).unwrap().is_some(), "the replacement's own run can reserve its limit");
    }

    /// A turn whose saved report carried no cost (one of its requests had no price) didn't put its
    /// priced requests' costs in usage.json: they are kept, and a later turn's save that does carry
    /// a cost (its own) doesn't take them away.
    #[test]
    fn known_costs_a_save_did_not_carry_are_kept_for_the_run() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(10.0), 0.0);
        let gate = SpendGate::new(&root);
        million(&gate).unwrap().unwrap().settle(Some(0.5));
        gate.recorded_with(false, || ProjectUsage::update(&root, |u| u.add_turn(1, 1, None, false))).unwrap();
        assert!((reserved(&root).unwrap() - 0.5).abs() < 1e-9, "not in usage.json, so still held");
        million(&gate).unwrap().unwrap().settle(Some(0.25));
        gate.recorded_with(true, || ProjectUsage::update(&root, |u| u.add_turn(1, 1, Some(0.25), false))).unwrap();
        assert!((reserved(&root).unwrap() - 0.5).abs() < 1e-9, "the later turn's own cost left; the earlier one stays");
        drop(gate);
        assert_eq!(reserved(&root), Some(0.0));
    }

    /// What is left is held for a coding agent's turn, so a second build of the project, in
    /// another process, isn't given the same money; the turn's reported cost replaces the hold.
    #[test]
    fn the_rest_held_for_an_agents_turn_isnt_given_twice() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(5.0), 1.0);
        let (one, two) = (SpendGate::new(&root), SpendGate::new(&root));
        let other = tempfile::tempdir().unwrap();
        let (unsaved, _held) = SpendGate::new(&project(other.path(), Some(5.0), 1.0)).hold_rest(0.5).unwrap().unwrap();
        assert!((unsaved - 3.5).abs() < 1e-9, "the limit less what was billed, saved or not: {unsaved}");
        let (rest, ticket) = one.hold_rest(0.0).unwrap().unwrap();
        assert!((rest - 4.0).abs() < 1e-9, "{rest}");
        let (second, none) = two.hold_rest(0.0).unwrap().unwrap();
        assert!(second < 0.01 && none.is_none(), "the other build is given nothing: {second}");
        ticket.unwrap().settle(Some(1.0));
        one.recorded_with(true, || ProjectUsage::update(&root, |u| u.add_turn(1, 1, Some(1.0), false))).unwrap();
        let (after, _) = two.hold_rest(0.0).unwrap().unwrap();
        assert!((after - 3.0).abs() < 1e-9, "only what the turn reported is spent: {after}");
        assert_eq!(SpendGate::new(&project(tempfile::tempdir().unwrap().path(), None, 1.0)).hold_rest(0.0).unwrap().map(|(r, _)| r), None, "no limit, no cap");
    }

    /// A turn whose usage save failed is both held at its known cost and counted as unsaved: it is
    /// taken off what is left once, not twice. Unsaved spending no hold covers still counts.
    #[test]
    fn a_turn_whose_save_failed_is_counted_once() {
        let dir = tempfile::tempdir().unwrap();
        let root = project(dir.path(), Some(5.0), 0.0);
        let gate = SpendGate::new(&root);
        let (_, ticket) = gate.hold_rest(0.0).unwrap().unwrap();
        ticket.unwrap().settle(Some(3.0));
        assert!(gate.recorded_with(true, || Err::<(), _>(ToolError::internal("disk full"))).is_err());
        let (rest, again) = gate.hold_rest(3.0).unwrap().unwrap();
        assert!((rest - 2.0).abs() < 1e-9, "the $3 turn is taken off once: {rest}");
        again.unwrap().settle(Some(0.0));
        let (rest, _) = gate.hold_rest(4.0).unwrap().unwrap();
        assert!((rest - 1.0).abs() < 1e-9, "the dollar no hold covers counts too: {rest}");

        // A later save can succeed even when the ledger can no longer be read for cleanup.
        // Its receipt still identifies the durable attempt, and retrying cleanup adds no turn.
        let ledger = std::fs::read(root.join(LEDGER_FILE)).unwrap();
        let attempt = gate
            .recorded_with(true, || {
                let attempt = ProjectUsage::update(&root, |u| u.add_run_turn(7, 2, false, Some(3.0), false, true))?;
                std::fs::write(root.join(LEDGER_FILE), b"{ not a ledger").unwrap();
                Ok(attempt)
            })
            .unwrap()
            .expect("the successful usage write keeps its attempt despite cleanup failure");
        let saved = ProjectUsage::read(&root).known().unwrap();
        assert_eq!(saved.last_run_attempt(), Some(attempt));
        assert_eq!((saved.last_run.as_ref().unwrap().turns, saved.tokens(), saved.api_billed_usd), (1, 9, 3.0));
        assert!(!gate.state.lock().unwrap().reported.is_empty(), "the unretired reports stay available for cleanup");
        std::fs::write(root.join(LEDGER_FILE), ledger).unwrap();
        assert_eq!(gate.recorded_with(true, || Ok(Some(attempt))).unwrap(), Some(attempt));
        let after = ProjectUsage::read(&root).known().unwrap();
        assert_eq!((after.last_run_attempt(), after.last_run.as_ref().unwrap().turns, after.tokens(), after.api_billed_usd), (Some(attempt), 1, 9, 3.0));
    }

    /// No limit holds nothing; an unknown price or an unreadable ledger never counts as money left.
    #[test]
    fn nothing_is_held_without_a_limit_and_the_unknown_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let free = project(dir.path(), None, 50.0);
        assert!(matches!(million(&SpendGate::new(&free)), Ok(None)));
        assert!(!free.join(LEDGER_FILE).exists(), "nothing written");
        let other = tempfile::tempdir().unwrap();
        let limited = project(other.path(), Some(10.0), 0.0);
        let gate = SpendGate::new(&limited);
        assert!(gate.reserve("unpriced", 1, 1, &priced()).is_err());
        assert!(matches!(gate.take_refused(), Some(Spend::UnknownPrice { .. })));
        gate.allow_unpriced();
        assert!(matches!(gate.reserve("unpriced", 1, 1, &priced()), Ok(None)), "allowed for this turn");
        gate.new_turn();
        std::fs::create_dir_all(limited.join("inbox")).unwrap();
        std::fs::write(limited.join(LEDGER_FILE), b"{ not json").unwrap();
        assert!(million(&gate).is_err());
        assert!(matches!(gate.take_refused(), Some(Spend::HoldsUnreadable { .. })));
        assert_eq!(std::fs::read(limited.join(LEDGER_FILE)).unwrap(), b"{ not json", "left as it was");
    }

    /// The worst case is the input at its dearer rate plus every output token allowed.
    #[test]
    fn the_worst_case_grows_with_input_and_output() {
        let small = worst_case("claude-opus-5-5", 1_000, 1_000, &BTreeMap::new()).unwrap();
        assert!(worst_case("claude-opus-5-5", 100_000, 1_000, &BTreeMap::new()).unwrap() > small);
        assert!(worst_case("claude-opus-5-5", 1_000, 64_000, &BTreeMap::new()).unwrap() > small);
        assert_eq!(worst_case("unpriced", 1, 1, &BTreeMap::new()), None);
    }
}
