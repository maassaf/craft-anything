//! The spending limit on builds billed to an API key (#399): before each builder turn, what API
//! keys were billed for the project's builds (`usage.json`'s `api_billed_usd`) is held against the
//! project's `build_budget_usd`. Subscription and local-model builds never count and are never
//! stopped by it. With a limit set, a cost that can't be known never counts as money left.

use super::ledger::LEDGER_FILE;
use crate::cli_agents::NO_SPENDING_CAP;
use crate::{AgentEvent, BackendConfig, Billing, billing_of};
use craft_anything_engine::tools::project_tools::{BUILD_BUDGET_TOOL, USAGE_RESET_TOOL};
use craft_anything_engine::workspace::{MANIFEST, USAGE_FILE, UsageRead};
use craft_anything_evidence::{ErrorCode, ToolError};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// What the run knows about its builder's spending beside `usage.json`.
#[derive(Debug, Default)]
pub(super) struct SpendWatch {
    /// The builder is billed to an API key: only then does the limit hold it.
    pub key_billed: bool,
    /// A finished builder turn on the key reported no price or no usage, so what it cost isn't known.
    pub unaccounted: bool,
    /// Whether any report since it was last cleared left its cost unknown (see
    /// [`turn_unaccounted`]), whichever conversation it was. A builder turn clears it before it
    /// starts and reads it after, so its automatic retries count and other turns' reports don't.
    pub last_turn_unaccounted: bool,
    /// What API keys were billed for turns whose record couldn't be saved to usage.json. Each turn
    /// adds its own cost to the file, so a failed save would drop it for good: the run counts it
    /// here and adds it to the next save that works ([`Worker::record_usage`](super::Worker)).
    pub unsaved_billed_usd: f64,
    /// A coding agent whose own sign-in check says it uses an API key (R5.3): the cost it reports is
    /// the best figure there is for what the key was billed, so it counts against the limit, checked
    /// between turns (one turn may go over, unless the agent takes a cap of its own).
    pub agent_on_key: bool,
    /// What is left of the limit for the agent's next turn, in cents, shared with its runs: an agent
    /// that takes a cap (Claude Code's `--max-budget-usd`) is given it. `NO_SPENDING_CAP`: no limit.
    pub cap: Option<Arc<AtomicU64>>,
    /// A turn the agent ended at that cap, for the run to ask about.
    pub capped: Option<Spend>,
    /// The cap given to the agent's next turn, held in the project's spending ledger so another
    /// build of the project isn't given the same money; settled at what the turn reports.
    pub cap_hold: Option<super::ledger::HoldTicket>,
    /// The agent's last try reported no cost it was billed (R5.3): one more isn't started without
    /// the check on a cost that isn't known.
    pub last_try_cost_unknown: bool,
}

impl SpendWatch {
    /// `e` as the limit counts it: a coding agent on a key reports its cost as an estimate, which is
    /// still the best figure for what the key was billed, so it counts as billed.
    pub(super) fn as_billed(&self, e: &AgentEvent) -> AgentEvent {
        match e {
            AgentEvent::TurnDone { backend, input_tokens, output_tokens, tokens_unknown, cost_usd, .. } if self.agent_on_key => AgentEvent::TurnDone {
                backend: backend.clone(),
                input_tokens: *input_tokens,
                output_tokens: *output_tokens,
                tokens_unknown: *tokens_unknown,
                cost_usd: *cost_usd,
                cost_is_estimate: false,
            },
            e => e.clone(),
        }
    }

    /// What is left of the limit at `root` for the agent's next turn: what the ledger says is left,
    /// less what turns this run couldn't save to usage.json were billed. `None`: no limit.
    fn agent_left(&self, root: &Path) -> Option<f64> {
        super::ledger::left(root).map(|usd| (usd - self.unsaved_billed_usd).max(0.0))
    }

    /// Give the agent's next turn what is left of the limit at `root` as its cap. With the run's
    /// `gate`, that is held in the ledger for the turn ([`super::ledger::SpendGate::hold_rest`]); a
    /// cap held before and never used by a turn is let go first.
    pub(super) fn set_cap(&mut self, root: &Path, gate: Option<&Arc<super::ledger::SpendGate>>) -> Result<(), ToolError> {
        let Some(cell) = self.cap.clone() else { return Ok(()) };
        self.release_cap();
        let usd = match gate {
            Some(gate) => gate.hold_rest(self.unsaved_billed_usd)?.map(|(usd, ticket)| {
                self.cap_hold = ticket;
                usd
            }),
            None => self.agent_left(root),
        };
        let cents = usd.map_or(NO_SPENDING_CAP, |usd| (usd * 100.0).floor().clamp(0.0, 1e12) as u64);
        cell.store(cents, Ordering::SeqCst);
        Ok(())
    }

    /// Let go of a held cap no turn used.
    fn release_cap(&mut self) {
        if let Some(ticket) = self.cap_hold.take() {
            ticket.settle(Some(0.0));
        }
    }

    /// A turn ended, reporting `e`: its held cap is settled at what it says it cost, or kept at the
    /// whole cap until the run ends when it says nothing.
    pub(super) fn turn_reported(&mut self, e: &AgentEvent) {
        let cost = reported_cost(e);
        self.last_try_cost_unknown = cost.is_none();
        if let Some(ticket) = self.cap_hold.take() {
            ticket.settle(cost);
        }
    }

    /// The cap the agent's last turn was given, in dollars, when it was given one.
    fn cap_usd(&self) -> Option<f64> {
        let cents = self.cap.as_ref()?.load(Ordering::SeqCst);
        (cents != NO_SPENDING_CAP).then(|| cents as f64 / 100.0)
    }

    /// A coding agent on a key with less than a cent of the limit left: its next turn (or retry)
    /// isn't started, whether or not it takes a cap of its own (R5.3). What the limit says at
    /// `root`, to ask about or stop at; `None` when there is room, no limit, or it isn't such an
    /// agent. A project that can't be read is left to the check before the turn.
    pub(super) fn used_up(&self, root: &Path) -> Option<Spend> {
        if !self.agent_on_key {
            return None;
        }
        let limit = craft_anything_engine::workspace::Workspace::open(root).ok()?.manifest.build_budget()?;
        // A capped agent was given what is left (and it is held for it): that is what it has.
        let left = match self.cap.as_ref().map(|c| c.load(Ordering::SeqCst)) {
            Some(NO_SPENDING_CAP) => return None,
            Some(cents) => cents as f64 / 100.0,
            None => self.agent_left(root)?,
        };
        if left >= 0.01 {
            return None;
        }
        let s = super::ledger::standing(root);
        let (billed, held, unsure) = s.map_or((limit, 0.0, 0.0), |s| (s.billed + self.unsaved_billed_usd, s.held, s.unsure));
        Some(Spend::Spent { limit, billed, held, unsure })
    }

    /// Let the agent's next turn go on without a cap: the person allowed it to carry on with the
    /// limit as it is, which can't be raised further.
    pub(super) fn lift_cap(&mut self) {
        self.release_cap();
        if let Some(cell) = &self.cap {
            cell.store(NO_SPENDING_CAP, Ordering::SeqCst);
        }
    }

    /// A failed agent turn that ended at its cap: it spent about all of it (`spent`, at least nine
    /// tenths, the agent's own figure for one turn being close but not exact), or said its budget
    /// ran out. What the limit then says, read from `root`. The first rule needs a cap of at least
    /// [`SPENT_CAP_MIN`]: under it, any failure would have spent "about all of it".
    pub(super) fn ended_at_cap(&self, root: &Path, spent: f64, error: &str) -> Option<Spend> {
        let cap = self.cap_usd()?;
        let spent_it = cap >= SPENT_CAP_MIN && spent + 0.01 >= cap * 0.9;
        if !(error.to_lowercase().contains("budget") || spent_it) {
            return None;
        }
        let limit = craft_anything_engine::workspace::Workspace::open(root).ok()?.manifest.build_budget()?;
        let billed = craft_anything_engine::workspace::ProjectUsage::read(root).known().map_or(limit, |u| u.api_billed_usd);
        Some(Spend::AgentCap { limit, billed, cap })
    }
}

/// The smallest cap a failed turn is taken to have ended at for having spent about all of it.
const SPENT_CAP_MIN: f64 = 0.10;

/// What a finished turn's report says it cost, when it says (not an estimate): the saved report
/// then carries a cost.
pub(super) fn reported_cost(e: &AgentEvent) -> Option<f64> {
    match e {
        AgentEvent::TurnDone { cost_usd: Some(c), cost_is_estimate: false, .. } if c.is_finite() && *c >= 0.0 => Some(*c),
        _ => None,
    }
}

/// What a finished turn's report says a key was billed, when it says (not an estimate).
pub(super) fn billed_in(e: &AgentEvent) -> f64 {
    match e {
        AgentEvent::TurnDone { cost_usd: Some(c), cost_is_estimate: false, .. } if c.is_finite() && *c >= 0.0 => *c,
        _ => 0.0,
    }
}

/// Whether a builder on `config` is billed to an API key (our own loop on a paid service). A
/// coding agent's own sign-in reports its cost as an estimate, which isn't what a key was billed.
pub(super) fn key_billed(config: &BackendConfig) -> bool {
    billing_of(config) == Billing::ApiKey
}

/// A finished turn whose report leaves what a key was billed unknown: no price, a price that is
/// only an estimate, tokens it couldn't count, or no use at all. A priced turn whose record
/// couldn't be saved isn't one: its cost is known and counted in [`SpendWatch::unsaved_billed_usd`].
pub(super) fn turn_unaccounted(e: &AgentEvent) -> bool {
    match e {
        AgentEvent::TurnDone { input_tokens, output_tokens, tokens_unknown, cost_usd, cost_is_estimate, .. } => {
            *tokens_unknown || *cost_is_estimate || !cost_usd.is_some_and(|c| c.is_finite() && c >= 0.0) || (*input_tokens == 0 && *output_tokens == 0)
        }
        _ => false,
    }
}

/// The project's spending limit as read from craft.json just now.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) enum LimitRead {
    /// None: no limit.
    Known(Option<f64>),
    /// craft.json couldn't be read, so the limit isn't known. The run's own copy may be from
    /// before the person lowered it, so it isn't used instead.
    Unreadable,
}

/// What the limit says before a builder turn.
#[derive(Debug, Clone, PartialEq)]
pub(super) enum Spend {
    Go,
    /// API keys were billed the limit or more.
    Reached {
        limit: f64,
        billed: f64,
    },
    /// The last finished turn's cost isn't known.
    UnknownTurn {
        limit: f64,
    },
    /// `usage.json` can't be read, so what was billed isn't known.
    Unreadable {
        limit: f64,
    },
    /// craft.json can't be read, so the limit isn't known.
    ProjectUnreadable,
    /// The builder's next request could cost up to `next`, which with what keys were billed and
    /// what requests under way have reserved (`held`, of which `unsure` for requests whose cost
    /// isn't known) would pass the limit (R5.3).
    Next {
        limit: f64,
        billed: f64,
        held: f64,
        unsure: f64,
        next: f64,
    },
    /// Less than a cent of the limit is left for a coding agent's next turn, which wasn't started
    /// (R5.3).
    Spent {
        limit: f64,
        billed: f64,
        held: f64,
        unsure: f64,
    },
    /// No price is known for the builder's model, so its next request can't be held to the limit.
    UnknownPrice {
        limit: f64,
    },
    /// The project's spending ledger can't be read or changed, so what requests under way have
    /// reserved isn't known.
    HoldsUnreadable {
        limit: f64,
    },
    /// A coding agent on an API key stopped its turn at `cap`, what was left of the limit (R5.3).
    AgentCap {
        limit: f64,
        billed: f64,
        cap: f64,
    },
}

/// The decision before a builder turn, from the project's limit, its usage record and what the
/// run saw. A builder not billed to a key is never stopped, whatever can or can't be read.
pub(super) fn before_turn(limit: LimitRead, usage: UsageRead, watch: &SpendWatch) -> Spend {
    if !watch.key_billed {
        return Spend::Go;
    }
    let limit = match limit {
        LimitRead::Unreadable => return Spend::ProjectUnreadable,
        LimitRead::Known(None) => return Spend::Go,
        LimitRead::Known(Some(limit)) => limit,
    };
    if watch.unaccounted {
        return Spend::UnknownTurn { limit };
    }
    match usage.known() {
        None => Spend::Unreadable { limit },
        Some(u) => {
            let billed = u.api_billed_usd + watch.unsaved_billed_usd;
            if billed + 1e-9 >= limit { Spend::Reached { limit, billed } } else { Spend::Go }
        }
    }
}

/// Whether a raise the person allowed may be written: only while the saved limit is still the one
/// the card was based on. One they changed meanwhile is theirs, and is checked again instead.
pub(super) fn raise_still_applies(card_limit: f64, saved_now: Option<f64>) -> bool {
    saved_now.is_some_and(|now| (now - card_limit).abs() < 1e-9)
}

/// The most the tool takes, so a raise from the card is one it would accept.
pub(super) const MAX_LIMIT: f64 = 10_000.0;

/// What raising the limit from the card sets it to: what was billed plus as much again as the
/// limit (at least $5), in whole cents. None when the most the tool takes leaves no room past what
/// was billed: a raise there would change nothing.
pub(super) fn raised(limit: f64, billed: f64) -> Option<f64> {
    let next = billed.max(limit) + limit.max(5.0);
    let to = ((next * 100.0).ceil() / 100.0).min(MAX_LIMIT);
    (to > billed && to > limit).then_some(to)
}

pub(super) fn usd(x: f64) -> String {
    format!("${x:.2}")
}

impl Spend {
    /// The limit a raise from the card would replace, and what it raises it to: for a limit that was
    /// reached, or that the next request could pass.
    pub(super) fn raise(&self) -> Option<(f64, Option<f64>)> {
        match *self {
            Spend::Reached { limit, billed } => Some((limit, raised(limit, billed))),
            Spend::Next { limit, billed, held, next, .. } => Some((limit, raised(limit, billed + held + next))),
            Spend::Spent { limit, billed, held, .. } => Some((limit, raised(limit, billed + held))),
            Spend::AgentCap { limit, billed, .. } => Some((limit, raised(limit, billed))),
            _ => None,
        }
    }

    /// The approval card's title (an action the person allows) and detail.
    pub(super) fn card(&self) -> (String, String) {
        match *self {
            Spend::Go => (String::new(), String::new()),
            Spend::Reached { limit, billed } => (
                format!("Keep building past this project's {} spending limit", usd(limit)),
                match raised(limit, billed) {
                    Some(to) => format!(
                        "API keys have been billed {} for this project's builds. Allow to raise the limit to {} and carry on; don't allow to stop the build here.",
                        usd(billed),
                        usd(to)
                    ),
                    None => format!(
                        "API keys have been billed {} for this project's builds, and the limit can't be raised further. Allow to carry on for one more turn, with the limit as it is; don't allow to stop the build here.",
                        usd(billed)
                    ),
                },
            ),
            Spend::UnknownTurn { limit } => (
                "Keep building though the last turn's cost isn't known".to_string(),
                format!(
                    "This project has a {} spending limit, but the builder's AI reported no price or no usage for its last turn, so it can't be counted. Allow to carry on; don't allow to stop the build here.",
                    usd(limit)
                ),
            ),
            Spend::ProjectUnreadable => (
                "Keep building though this project's spending limit can't be read".to_string(),
                format!(
                    "{MANIFEST} can't be read, so this project's spending limit isn't known. Allow to carry on for one more turn; don't allow to stop the build here."
                ),
            ),
            Spend::Unreadable { limit } => (
                "Keep building though this project's spending can't be read".to_string(),
                format!(
                    "{USAGE_FILE} can't be read, so what API keys were billed against this project's {} spending limit isn't known. Allow to carry on for one more turn; don't allow to stop the build here.",
                    usd(limit)
                ),
            ),
            Spend::Spent { limit, billed, held, unsure } => (
                format!("Keep building past this project's {} spending limit", usd(limit)),
                format!(
                    "Less than a cent is left of this project's spending limit: {} billed to API keys for its builds{}. The builder's next turn wasn't started. {}",
                    usd(billed),
                    held_words(held, unsure),
                    match raised(limit, billed + held) {
                        Some(to) => format!("Allow to raise the limit to {} and carry on; don't allow to stop the build here.", usd(to)),
                        None => "The limit can't be raised further. Allow to carry on for one more turn, with the limit as it is; don't allow to stop the build here.".to_string(),
                    }
                ),
            ),
            Spend::Next { limit, billed, held, unsure, next } => (
                format!("Keep building past this project's {} spending limit", usd(limit)),
                format!(
                    "The builder's next request could cost up to {}. With {} billed to API keys for this project's builds{}, that could pass the limit, so it wasn't sent. {}",
                    usd(next),
                    usd(billed),
                    held_words(held, unsure),
                    match raised(limit, billed + held + next) {
                        Some(to) => format!("Allow to raise the limit to {} and carry on; don't allow to stop the build here.", usd(to)),
                        None => "The limit can't be raised further. Allow to carry on to the end of this turn, with the limit as it is; don't allow to stop the build here.".to_string(),
                    }
                ),
            ),
            Spend::UnknownPrice { limit } => (
                "Keep building though this AI's price isn't known".to_string(),
                format!(
                    "This project has a {} spending limit, but no price is known for the builder's AI, so what its requests cost can't be held to it. Allow to carry on to the end of this turn; don't allow to stop the build here.",
                    usd(limit)
                ),
            ),
            Spend::AgentCap { limit, billed, cap } => (
                format!("Keep building past this project's {} spending limit", usd(limit)),
                format!(
                    "The builder stopped its turn when it had spent {}, what was left of this project's spending limit; API keys have been billed {} for its builds. {}",
                    usd(cap),
                    usd(billed),
                    match raised(limit, billed) {
                        Some(to) => format!("Allow to raise the limit to {} and carry on; don't allow to stop the build here.", usd(to)),
                        None => "The limit can't be raised further. Allow to carry on for one more turn, with the limit as it is; don't allow to stop the build here.".to_string(),
                    }
                ),
            ),
            Spend::HoldsUnreadable { limit } => (
                "Keep building though this project's spending can't be read".to_string(),
                format!(
                    "{LEDGER_FILE} can't be read or changed, so what requests under way have reserved against this project's {} spending limit isn't known. Allow to carry on to the end of this turn; don't allow to stop the build here.",
                    usd(limit)
                ),
            ),
        }
    }

    /// Why the build stopped (under Auto mode, or when the person didn't allow it), and how to
    /// carry on.
    pub(super) fn stopped(&self, project: &Path) -> ToolError {
        let cli = BUILD_BUDGET_TOOL.replace('_', "-");
        let raise = |to: Option<f64>| match to {
            Some(to) => format!(
                "To raise the limit: craft-anything-cli {cli} --project \"{}\" --budget-usd {to}, then press Try again. Builds on a subscription or a model on your own computer don't count against it.",
                project.display()
            ),
            None => format!(
                "The limit can't be raised further. To remove it: craft-anything-cli {cli} --project \"{}\" --no-limit, then press Try again. Builds on a subscription or a model on your own computer don't count against it.",
                project.display()
            ),
        };
        match *self {
            Spend::Go => ToolError::internal("the spending limit stopped a build it allowed"),
            Spend::Reached { limit, billed } => ToolError::new(
                ErrorCode::OverLimit,
                format!("The build stopped at this project's {} spending limit: API keys have been billed {} for its builds.", usd(limit), usd(billed)),
            )
            .with_remediation(raise(raised(limit, billed))),
            Spend::UnknownTurn { limit } => ToolError::new(
                ErrorCode::OverLimit,
                format!(
                    "The build stopped: the builder's AI reported no price or no usage for its last turn, so what is left of this project's {} spending limit isn't known.",
                    usd(limit)
                ),
            )
            .with_remediation("Press Try again to carry on anyway (that turn isn't counted), or choose an AI whose price Craft Anything knows."),
            Spend::ProjectUnreadable => ToolError::new(
                ErrorCode::OverLimit,
                format!("The build stopped: {MANIFEST} can't be read, so this project's spending limit isn't known."),
            )
            .with_remediation(format!("Check that the project folder is there and its {MANIFEST} can be opened, then press Try again.")),
            Spend::Unreadable { limit } => ToolError::new(
                ErrorCode::OverLimit,
                format!(
                    "The build stopped: {USAGE_FILE} can't be read, so what API keys were billed against this project's {} spending limit isn't known.",
                    usd(limit)
                ),
            )
            .with_remediation(format!("Set it aside and start counting again with {USAGE_RESET_TOOL} (the project screen offers it too), then press Try again.")),
            Spend::Spent { limit, billed, held, unsure } => ToolError::new(
                ErrorCode::OverLimit,
                format!(
                    "The build stopped at this project's {} spending limit: less than a cent of it is left, with {} billed to API keys for its builds{}.",
                    usd(limit),
                    usd(billed),
                    held_words(held, unsure)
                ),
            )
            .with_remediation(raise(raised(limit, billed + held))),
            Spend::Next { limit, billed, held, unsure, next } => ToolError::new(
                ErrorCode::OverLimit,
                format!(
                    "The build stopped before a request that could pass this project's {} spending limit: it could cost up to {}, and API keys have been billed {} for its builds{}.",
                    usd(limit),
                    usd(next),
                    usd(billed),
                    held_words(held, unsure)
                ),
            )
            .with_remediation(raise(raised(limit, billed + held + next))),
            Spend::UnknownPrice { limit } => ToolError::new(
                ErrorCode::OverLimit,
                format!("The build stopped: no price is known for the builder's AI, so its requests can't be held to this project's {} spending limit.", usd(limit)),
            )
            .with_remediation("Set the model's price under [ai.prices] in config.toml, choose an AI whose price Craft Anything knows, or press Try again to carry on anyway."),
            Spend::AgentCap { limit, billed, cap } => ToolError::new(
                ErrorCode::OverLimit,
                format!(
                    "The build stopped at this project's {} spending limit: the builder ended its turn when it had spent {}, what was left of it, and API keys have been billed {} for its builds.",
                    usd(limit),
                    usd(cap),
                    usd(billed)
                ),
            )
            .with_remediation(raise(raised(limit, billed))),
            Spend::HoldsUnreadable { limit } => ToolError::new(
                ErrorCode::OverLimit,
                format!("The build stopped: {LEDGER_FILE} can't be read or changed, so what requests under way have reserved against this project's {} spending limit isn't known.", usd(limit)),
            )
            .with_remediation(format!("If no build of this project is running, remove {LEDGER_FILE} from the project folder, then press Try again.")),
        }
    }
}

/// ", besides $x reserved by requests under way", or nothing when none are; with what of it is for
/// requests whose cost isn't known (`unsure`), which counts at their most until the build ends.
fn held_words(held: f64, unsure: f64) -> String {
    match (held > 0.005, unsure > 0.005) {
        (false, _) => String::new(),
        (true, false) => format!(", besides {} reserved by requests under way", usd(held)),
        (true, true) => format!(
            ", besides {} reserved by requests under way; {} of it is for requests whose cost couldn't be recorded (cut off before it was known, or in a turn with no price), counted until this build ends",
            usd(held),
            usd(unsure)
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use craft_anything_engine::workspace::ProjectUsage;

    fn billed(usd: f64) -> UsageRead {
        UsageRead::Known(ProjectUsage { api_billed_usd: usd, cost_usd: usd, priced: true, ..ProjectUsage::default() })
    }

    /// #399: only what API keys were billed counts, at or past the limit; a subscription or
    /// local build is never stopped, and with no limit nothing stops.
    #[test]
    fn a_key_billed_build_stops_at_its_limit_and_nothing_else_does() {
        let key = SpendWatch { key_billed: true, ..SpendWatch::default() };
        let plan = SpendWatch::default();
        let ten = LimitRead::Known(Some(10.0));
        assert_eq!(before_turn(ten, billed(4.0), &key), Spend::Go, "under the limit");
        assert!(matches!(before_turn(ten, billed(10.0), &key), Spend::Reached { .. }), "at the limit");
        assert!(matches!(before_turn(ten, billed(12.0), &key), Spend::Reached { .. }), "past it");
        // A subscription's estimate is in cost_usd only, and a plan's build isn't held by the limit.
        let estimated = UsageRead::Known(ProjectUsage { cost_usd: 50.0, priced: true, ..ProjectUsage::default() });
        assert_eq!(before_turn(ten, estimated, &key), Spend::Go, "an estimate isn't money billed");
        assert_eq!(before_turn(ten, billed(50.0), &plan), Spend::Go, "a build not on a key is never stopped");
        assert_eq!(before_turn(LimitRead::Known(None), billed(50.0), &key), Spend::Go, "no limit");
        // A project record that can't be read stops a build on a key, never one that isn't.
        assert_eq!(before_turn(LimitRead::Unreadable, billed(0.0), &key), Spend::ProjectUnreadable);
        assert_eq!(before_turn(LimitRead::Unreadable, UsageRead::Unreadable, &plan), Spend::Go);
    }

    /// With a limit set, a cost that isn't known never counts as money left.
    #[test]
    fn an_unknown_cost_stops_a_key_billed_build() {
        let key = SpendWatch { key_billed: true, ..SpendWatch::default() };
        let ten = LimitRead::Known(Some(10.0));
        assert!(matches!(before_turn(ten, UsageRead::Unreadable, &key), Spend::Unreadable { .. }));
        let unpriced = SpendWatch { key_billed: true, unaccounted: true, ..SpendWatch::default() };
        assert!(matches!(before_turn(ten, billed(0.0), &unpriced), Spend::UnknownTurn { .. }));
        let done = |input, cost| AgentEvent::TurnDone {
            backend: "x".into(),
            input_tokens: input,
            output_tokens: 5,
            tokens_unknown: false,
            cost_usd: cost,
            cost_is_estimate: false,
        };
        assert!(!turn_unaccounted(&done(100, Some(0.01))), "a priced turn counts");
        assert!(turn_unaccounted(&done(100, None)), "no price");
        let silent = AgentEvent::TurnDone {
            backend: "x".into(),
            input_tokens: 0,
            output_tokens: 0,
            tokens_unknown: false,
            cost_usd: Some(0.0),
            cost_is_estimate: false,
        };
        assert!(turn_unaccounted(&silent), "no use reported");
    }

    /// A priced turn whose record couldn't be saved still counts: $9 saved, a $2 turn that
    /// couldn't be saved and a $0.50 one that was make $11.50 against a $10 limit, not $9.50.
    #[test]
    fn a_turn_whose_record_failed_still_counts_against_the_limit() {
        let failed = AgentEvent::TurnDone {
            backend: "x".into(),
            input_tokens: 100,
            output_tokens: 5,
            tokens_unknown: false,
            cost_usd: Some(2.0),
            cost_is_estimate: false,
        };
        assert!(!turn_unaccounted(&failed), "its cost is known");
        let watch = SpendWatch { key_billed: true, unsaved_billed_usd: billed_in(&failed), ..SpendWatch::default() };
        assert!(matches!(before_turn(LimitRead::Known(Some(10.0)), billed(9.5), &watch), Spend::Reached { .. }));
        assert_eq!(before_turn(LimitRead::Known(Some(10.0)), billed(9.5), &SpendWatch { key_billed: true, ..SpendWatch::default() }), Spend::Go);
    }

    /// R5.3: a coding agent on a key whose turn failed after spending about all of its cap, or
    /// saying its budget ran out, ended at the limit; a turn with no cap, or one that failed early
    /// for another reason, didn't.
    #[test]
    fn a_turn_that_ends_at_its_cap_is_told_from_other_failures() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws =
            craft_anything_engine::workspace::Workspace::create(dir.path(), "Capped", "Build", craft_anything_engine::workspace::TargetRef::None).unwrap();
        ws.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
        let mut watch = SpendWatch { agent_on_key: true, ..SpendWatch::default() };
        assert_eq!(watch.ended_at_cap(&ws.root, 5.0, "stopped"), None, "no cap was given");
        watch.cap = Some(Arc::new(AtomicU64::new(500)));
        assert!(matches!(watch.ended_at_cap(&ws.root, 4.99, "stopped"), Some(Spend::AgentCap { .. })), "spent it");
        // A cap of a few cents (or none left) isn't "spent" by a failure that cost nothing.
        let tiny = SpendWatch { agent_on_key: true, cap: Some(Arc::new(AtomicU64::new(0))), ..SpendWatch::default() };
        assert_eq!(tiny.ended_at_cap(&ws.root, 0.0, "Failed to authenticate"), None);
        assert!(watch.ended_at_cap(&ws.root, 0.2, "Reached the maximum budget").is_some(), "said so");
        assert_eq!(watch.ended_at_cap(&ws.root, 0.2, "Failed to authenticate"), None, "failed early for another reason");
        let (_, detail) = watch.ended_at_cap(&ws.root, 5.0, "").unwrap().card();
        assert!(detail.contains("what was left"), "{detail}");
        // Its estimate counts as billed, as no other figure is there.
        let done =
            AgentEvent::TurnDone { backend: "x".into(), input_tokens: 1, output_tokens: 1, tokens_unknown: false, cost_usd: Some(1.0), cost_is_estimate: true };
        assert!(billed_in(&watch.as_billed(&done)) > 0.0 && !turn_unaccounted(&watch.as_billed(&done)));
        assert_eq!(billed_in(&SpendWatch::default().as_billed(&done)), 0.0, "a plan's estimate isn't money billed");
    }

    #[test]
    fn a_busy_cap_read_cannot_turn_available_money_into_a_cached_zero() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws =
            craft_anything_engine::workspace::Workspace::create(dir.path(), "Busy cap", "Build", craft_anything_engine::workspace::TargetRef::None).unwrap();
        ws.set_person(|manifest| manifest.build_budget_usd = Some(5.0)).unwrap();
        let gate = super::super::ledger::SpendGate::for_project(ws.identity().unwrap());
        let cap = Arc::new(AtomicU64::new(NO_SPENDING_CAP));
        let mut agent = SpendWatch { agent_on_key: true, cap: Some(Arc::clone(&cap)), ..SpendWatch::default() };
        let copy = ws.reserve_exclusive().unwrap();
        assert_eq!(agent.set_cap(&ws.root, Some(&gate)).unwrap_err().code, ErrorCode::TimedOut);
        assert_eq!(cap.load(Ordering::SeqCst), NO_SPENDING_CAP, "a failed read cannot publish a synthetic exhausted cap");
        assert!(agent.cap_hold.is_none());
        drop(copy);
        agent.set_cap(&ws.root, Some(&gate)).unwrap();
        assert_eq!(agent.cap_usd(), Some(5.0));
        assert!(agent.used_up(&ws.root).is_none(), "the completed copy must not become an automatic over-budget decision");
    }

    /// R5.3: a coding agent on a key with less than a cent of the limit left isn't started, capped
    /// or not; what its turns couldn't save counts too, and the cap it is given is what is left.
    #[test]
    fn an_agent_with_less_than_a_cent_left_is_not_started() {
        let dir = tempfile::tempdir().unwrap();
        let mut ws =
            craft_anything_engine::workspace::Workspace::create(dir.path(), "Spent", "Build", craft_anything_engine::workspace::TargetRef::None).unwrap();
        ws.set_person(|m| m.build_budget_usd = Some(10.0)).unwrap();
        ProjectUsage::update(&ws.root, |u| u.add_turn(1, 1, Some(4.0), false)).unwrap();
        let mut agent = SpendWatch { agent_on_key: true, cap: Some(Arc::new(AtomicU64::new(NO_SPENDING_CAP))), ..SpendWatch::default() };
        let gate = super::super::ledger::SpendGate::new(&ws.root);
        agent.set_cap(&ws.root, Some(&gate)).unwrap();
        let roomy = agent.cap_usd().unwrap();
        assert!(roomy > 5.0 && agent.used_up(&ws.root).is_none(), "{roomy}");
        agent.unsaved_billed_usd = 3.0;
        agent.set_cap(&ws.root, Some(&gate)).unwrap();
        assert!(agent.cap_usd().unwrap() < roomy - 2.9, "a turn that couldn't be saved is off the cap, and an unused cap isn't held twice");
        // A turn that reports no cost keeps its whole cap held until the run ends.
        let silent =
            AgentEvent::TurnDone { backend: "x".into(), input_tokens: 0, output_tokens: 0, tokens_unknown: true, cost_usd: None, cost_is_estimate: false };
        agent.turn_reported(&silent);
        assert!(agent.last_try_cost_unknown);
        agent.set_cap(&ws.root, Some(&gate)).unwrap();
        assert!(agent.cap_usd().unwrap() < 0.01, "what the silent turn may have spent is still held");
        drop(gate);
        agent.unsaved_billed_usd = 5.995;
        agent.set_cap(&ws.root, None).unwrap();
        let uncapped = SpendWatch { agent_on_key: true, unsaved_billed_usd: 5.995, ..SpendWatch::default() };
        for watch in [&agent, &uncapped] {
            let spend = watch.used_up(&ws.root).expect("less than a cent left");
            assert!(matches!(spend, Spend::Spent { .. }));
            let (_, detail) = spend.card();
            assert!(detail.contains("next turn wasn't started") && detail.contains("raise the limit to"), "{detail}");
            assert!(spend.stopped(&ws.root).message.contains("less than a cent"));
        }
        assert!(SpendWatch { unsaved_billed_usd: 9.0, ..SpendWatch::default() }.used_up(&ws.root).is_none(), "only an agent on a key");
    }

    /// A held request's card and stop tell a request whose worst case passes the limit from one the
    /// limit is used up by: requests cut off before their cost was known are named.
    #[test]
    fn a_held_request_names_what_requests_of_unknown_cost_hold() {
        let plain = Spend::Next { limit: 5.0, billed: 1.0, held: 2.0, unsure: 0.0, next: 3.0 };
        let unsure = Spend::Next { limit: 5.0, billed: 1.0, held: 2.0, unsure: 1.5, next: 3.0 };
        let (_, a) = plain.card();
        let (_, b) = unsure.card();
        assert!(a.contains("could cost up to $3.00") && a.contains("reserved by requests under way") && !a.contains("cut off"), "{a}");
        assert!(b.contains("$1.50 of it is for requests whose cost couldn't be recorded"), "{b}");
        assert!(unsure.stopped(Path::new("p")).message.contains("cut off"));
        assert!(!b.contains("next turn"), "a request mid-turn isn't a turn not started");
    }

    /// A raise is written only over the limit the card was based on.
    #[test]
    fn a_raise_is_written_only_over_the_limit_the_card_showed() {
        assert!(raise_still_applies(10.0, Some(10.0)));
        assert!(!raise_still_applies(10.0, Some(4.0)), "lowered while the card waited");
        assert!(!raise_still_applies(10.0, None), "removed while the card waited");
    }

    /// A raise from the card clears what was billed, so the next turn isn't stopped at once. At
    /// the most the tool takes, no raise is promised, and the stop says how to remove the limit.
    #[test]
    fn a_raise_from_the_card_leaves_room() {
        for (limit, spent) in [(10.0, 10.0), (10.0, 31.5), (0.0, 0.0)] {
            let to = raised(limit, spent).unwrap();
            assert!(to > spent && to > limit, "{limit} {spent} → {to}");
        }
        let capped = Spend::Reached { limit: MAX_LIMIT, billed: MAX_LIMIT };
        assert_eq!(raised(MAX_LIMIT, MAX_LIMIT), None);
        let (_, detail) = capped.card();
        assert!(detail.contains("one more turn") && !detail.contains("raise the limit to"), "{detail}");
        let fix = capped.stopped(Path::new("p")).remediation.unwrap_or_default();
        assert!(fix.contains("--no-limit") && !fix.contains("--budget-usd"), "{fix}");
    }
}
