//! What the AI has used: each project's building time, tokens and reported cost (saved by its
//! runs in `usage.json`, so they add up across restarts), and the session's total since the app
//! opened. An API key's cost comes from what it was charged; Claude Code gives its own estimate
//! at API prices, which isn't a bill (a subscription may cover it); other agents give tokens only.

use std::path::Path;
use std::time::{Duration, Instant};

use craft_anything_engine::workspace::{LimitStatus, LimitWindow, ProjectUsage, RunUsage};

use crate::i18n::{tr, trf};

/// A project's usage as the app shows it: what its runs saved, plus the time since the run going
/// now last saved (it saves at each agent turn and when it ends).
#[derive(Debug, Clone, Default)]
pub struct ProjectClock {
    pub saved: ProjectUsage,
    /// A run is working: since when its time isn't in `saved` yet.
    pub since: Option<Instant>,
    /// usage.json is there but couldn't be read: `saved` is empty and what was used isn't known.
    pub unreadable: bool,
}

impl ProjectClock {
    pub fn load(root: &Path) -> ProjectClock {
        let mut clock = ProjectClock::default();
        clock.read(root);
        clock
    }

    /// Read the record again, keeping a running build's clock going.
    pub(crate) fn read(&mut self, root: &Path) {
        let read = ProjectUsage::read(root);
        self.unreadable = read.is_unreadable();
        self.saved = read.known().unwrap_or_default();
    }

    /// The run saved its usage (an agent turn ended, or the run did): read it again.
    pub fn saved_again(&mut self, root: &Path, still_working: bool) {
        self.read(root);
        self.since = still_working.then(Instant::now);
    }

    pub fn working(&self) -> bool {
        self.since.is_some()
    }

    /// Building time so far, the run going now included.
    pub fn elapsed(&self) -> Duration {
        Duration::from_millis(self.saved.work_ms) + self.since.map_or(Duration::ZERO, |s| s.elapsed())
    }

    /// Whether there's anything to show: time, use, or a record that couldn't be read or was
    /// started again.
    pub fn shown(&self) -> bool {
        self.unreadable || self.saved.restarted || self.working() || !self.elapsed().is_zero()
    }

    /// "12m 05s", or "Unknown" when the record couldn't be read. A record started again counts
    /// only part of the time: "at least 12m 05s".
    pub fn time_words(&self) -> String {
        let elapsed = self.elapsed();
        match (self.unreadable, self.saved.restarted) {
            (true, _) => tr("Unknown"),
            (false, true) if elapsed.is_zero() => tr("Unknown"),
            (false, true) => trf("at least {n}", &[("n", &duration_words(elapsed))]),
            (false, false) => duration_words(elapsed),
        }
    }

    /// The cost row, if there's one to show. An unreadable record is an unknown cost, never $0,
    /// and one started again is a lower bound.
    pub fn cost(&self) -> Option<CostStat> {
        if self.unreadable {
            return Some(CostStat { label: "AI cost", value: tr("Unknown"), note: None });
        }
        if self.saved.restarted {
            // Rounded down: a lower bound rounded up could be more than was spent.
            let cents = (self.saved.cost_usd * 100.0 + 1e-9).floor() / 100.0;
            let value = if self.saved.priced { trf("at least {n}", &[("n", &format!("${cents:.2}"))]) } else { tr("Unknown") };
            return Some(CostStat { value, ..cost_stat(&self.saved) });
        }
        self.saved.priced.then(|| cost_stat(&self.saved))
    }

    /// What API keys were billed for the project's builds: "$1.20", or "at least $1.20" for a
    /// record started again (rounded down, as [`ProjectClock::cost`] does), or Unknown when the
    /// record can't be read, never $0.
    pub fn api_billed_words(&self) -> String {
        if self.unreadable {
            return tr("Unknown");
        }
        if self.saved.restarted {
            let cents = (self.saved.api_billed_usd * 100.0 + 1e-9).floor() / 100.0;
            return trf("at least {n}", &[("n", &format!("${cents:.2}"))]);
        }
        format!("${:.2}", self.saved.api_billed_usd)
    }

    /// The token count, if there's one to show. An unreadable record is an unknown count, never 0.
    pub fn tokens(&self) -> Option<String> {
        if self.unreadable {
            return Some(tr("Unknown"));
        }
        (self.saved.tokens() > 0 || self.saved.tokens_incomplete).then(|| token_total(&self.saved, false))
    }

    /// The tooltip for these rows (`counts` as in [`explain`]).
    pub fn explain(&self, counts: &str) -> String {
        if self.unreadable {
            return tr("This project's usage record couldn't be read, so what its builds spent isn't known.");
        }
        let mut words = explain(&self.saved, counts);
        if self.saved.restarted {
            words.push('\n');
            words.push_str(&tr("Counted again since an unreadable usage record was set aside (usage.unreadable.json): earlier builds aren't included."));
        }
        words
    }
}

/// One row of the plan's usage limits, as the coding agent last reported them (#941).
#[derive(Debug, Clone, PartialEq)]
pub struct LimitRow {
    pub label: String,
    pub value: String,
}

/// What the project's last builder said about its plan's usage limits.
#[derive(Debug, Clone, PartialEq)]
pub enum PlanLimits {
    /// One row per window it reported, and when it last did, in words.
    Rows { rows: Vec<LimitRow>, reported: Option<String> },
    /// The agent of the last turn hasn't reported any: said in plain words.
    NotReported(String),
}

impl ProjectClock {
    /// The plan's usage limits to show beside time, tokens and cost, with `now` in Unix seconds.
    /// Nothing before a turn is recorded, or when the record can't be read.
    pub fn limits(&self, now: u64) -> Option<PlanLimits> {
        let plan = self.saved.plan.as_ref().filter(|_| !self.unreadable)?;
        if plan.windows.is_empty() {
            return Some(PlanLimits::NotReported(trf("{agent} hasn't reported its plan's usage limits, so they can't be shown.", &[("agent", &plan.agent)])));
        }
        let rows = plan.windows.iter().map(|w| LimitRow { label: window_label(&w.window), value: window_value(w, now) }).collect();
        let reported = plan.reported_at.map(|at| {
            let ago = duration_words(Duration::from_secs(now.saturating_sub(at)));
            trf("Reported by {agent} {ago} ago.", &[("agent", &plan.agent), ("ago", &ago)])
        });
        Some(PlanLimits::Rows { rows, reported })
    }
}

/// The name of a limit window, from the id the agent gives it.
fn window_label(id: &str) -> String {
    match id {
        "five_hour" => tr("5-hour limit"),
        "seven_day" => tr("Weekly limit"),
        "seven_day_opus" => tr("Weekly limit (Opus)"),
        "seven_day_sonnet" => tr("Weekly limit (Sonnet)"),
        "seven_day_overage_included" | "overage" => tr("Extra usage"),
        other => trf("Limit ({id})", &[("id", other)]),
    }
}

/// "82% used, resets in 3h 10m", "Used up, resets in 2h 05m", or the status alone when the agent
/// gave no figure. A reset already past says the figure is from before it.
fn window_value(w: &LimitWindow, now: u64) -> String {
    let used = match (w.used, w.status) {
        (_, LimitStatus::Rejected) => tr("Used up"),
        (Some(fraction), _) => trf("{n}% used", &[("n", &format!("{:.0}", fraction * 100.0))]),
        (None, LimitStatus::Warning) => tr("Near the limit"),
        (None, LimitStatus::Allowed) => tr("Within the limit"),
        (None, LimitStatus::Unknown) => tr("Unknown"),
    };
    match w.resets_at {
        Some(at) if at > now => trf("{used}, resets in {when}", &[("used", &used), ("when", &until_words(at - now))]),
        Some(_) => trf("{used} before it reset", &[("used", &used)]),
        None => used,
    }
}

/// "3d 4h", "3h 10m", "12m".
fn until_words(secs: u64) -> String {
    match secs {
        0..3600 => format!("{}m", secs.div_ceil(60)),
        3600..86_400 => format!("{}h {:02}m", secs / 3600, secs % 3600 / 60),
        _ => format!("{}d {}h", secs / 86_400, secs % 86_400 / 3600),
    }
}

/// "about $3.20".
pub fn cost_words(usd: f64) -> String {
    trf("about ${n}", &[("n", &format!("{usd:.2}"))])
}

/// Below this, a difference between two amounts is rounding, not money.
const NOT_MONEY: f64 = 0.005;

/// Approximate asset price, retaining the asset table's sub-cent precision rule.
pub fn asset_cost_words(usd: f64) -> String {
    if usd > 0.0 && usd < NOT_MONEY { tr("under $0.01") } else { cost_words(usd) }
}

/// How to show a project's cost. A coding agent's figure is an estimate and is called one: it's
/// never shown as if it were what the person paid.
#[derive(Debug, Clone, PartialEq)]
pub struct CostStat {
    /// Translated when drawn.
    pub label: &'static str,
    pub value: String,
    /// Shown under the number. Translated when drawn.
    pub note: Option<&'static str>,
}

pub fn cost_stat(u: &ProjectUsage) -> CostStat {
    let estimated = u.estimated_usd();
    if estimated < NOT_MONEY {
        return CostStat { label: "AI cost", value: cost_words(u.cost_usd), note: None };
    }
    if u.api_billed_usd < NOT_MONEY {
        return CostStat { label: "AI cost (estimate)", value: cost_words(u.cost_usd), note: Some(ESTIMATE_NOTE) };
    }
    CostStat { label: "AI cost (part estimate)", value: cost_words(u.cost_usd), note: Some(ESTIMATE_NOTE) }
}

/// The cost in few words, for the title bar.
pub fn cost_short(u: &ProjectUsage) -> String {
    if u.estimated_usd() < NOT_MONEY { cost_words(u.cost_usd) } else { trf("{cost} (estimate)", &[("cost", &cost_words(u.cost_usd))]) }
}

const ESTIMATE_NOTE: &str = "The coding agent's estimate at API prices, not your bill. A subscription isn't charged this.";

/// "830", "12k", "1.2M".
pub fn tokens_short(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{}k", n / 1_000),
        _ => format!("{:.1}M", n as f64 / 1_000_000.0),
    }
}

/// "830 tokens", "12k tokens", "1.2M tokens".
pub fn tokens_words(n: u64) -> String {
    trf("{n} tokens", &[("n", &tokens_short(n))])
}

/// Use a lower bound for a partial count, and say when the count is entirely unknown.
fn reported_tokens(n: u64, incomplete: bool, units: bool) -> String {
    if n == 0 && incomplete {
        return tr("Unknown");
    }
    // A partial count is a lower bound: truncate before the millions formatter rounds.
    let count = match (incomplete, n) {
        (true, 1_000_000..) => format!("{}.{}M+", n / 1_000_000, n / 100_000 % 10),
        (true, _) => format!("{}+", tokens_short(n)),
        (false, _) => tokens_short(n),
    };
    if units { trf("{n} tokens", &[("n", &count)]) } else { count }
}

pub fn token_total(u: &ProjectUsage, units: bool) -> String {
    reported_tokens(u.tokens(), u.tokens_incomplete, units)
}

/// What one run's turns used, for the line beside Try again. Its cost is shown only when every
/// turn reported its own: a resumed agent's turn may not have one (`claude_cost`), and a total
/// missing some turns would read as the whole run's.
#[derive(Debug, Clone, Default)]
pub struct RunTally {
    run: RunUsage,
    /// The saved attempt this live tally belongs to; `None` for a tally read from disk, which
    /// must not be preferred over a newer saved record.
    attempt: Option<u64>,
}

impl RunTally {
    pub fn add_turn(&mut self, input: u64, output: u64, tokens_unknown: bool, cost_usd: Option<f64>, estimate: bool) {
        self.run.add_turn(input, output, tokens_unknown, cost_usd, estimate);
    }

    /// Add a live turn and remember the saved attempt the run's usage was at when it arrived.
    pub fn add_turn_at(&mut self, input: u64, output: u64, tokens_unknown: bool, cost_usd: Option<f64>, estimate: bool, attempt: Option<u64>) {
        self.add_turn(input, output, tokens_unknown, cost_usd, estimate);
        self.attempt = attempt;
    }

    /// The line for a run whose tally was saved in usage.json, after an app restart.
    pub fn from_saved(run: &RunUsage) -> Self {
        Self { run: run.clone(), attempt: None }
    }

    /// The saved attempt this live tally belongs to; `None` for one read from disk.
    pub fn attempt(&self) -> Option<u64> {
        self.attempt
    }

    /// Agent turns in this tally (the builder's and any extractor's), to tell a record with newer
    /// saves from an older live one.
    pub fn turns(&self) -> u32 {
        self.run.turns
    }

    /// "This run used 12k tokens, about $0.40 (estimate).", or nothing before its first turn ends.
    pub fn words(&self) -> Option<String> {
        if self.run.turns == 0 {
            return None;
        }
        if self.run.tokens() == 0 && self.run.tokens_incomplete {
            return Some(tr("This run's builder didn't report how many tokens it used."));
        }
        let used = self.run.as_project_usage();
        let tokens = token_total(&used, true);
        Some(if self.run.unpriced {
            trf("This run used {tokens}. Its cost isn't known: not every turn reported its own.", &[("tokens", &tokens)])
        } else {
            trf("This run used {tokens}, {cost}.", &[("tokens", &tokens), ("cost", &cost_short(&used))])
        })
    }
}

/// "45s", "12m 05s", "1h 04m".
pub fn duration_words(d: Duration) -> String {
    let s = d.as_secs();
    match s {
        0..60 => format!("{s}s"),
        60..3600 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, (s % 3600) / 60),
    }
}

/// The tooltip for usage: what each number is, and what it counts (`counts`, e.g. "Every build
/// of this project." or "Since Craft Anything opened.").
pub fn explain(u: &ProjectUsage, counts: &str) -> String {
    let input = reported_tokens(u.input_tokens, u.tokens_incomplete, true);
    let output = reported_tokens(u.output_tokens, u.tokens_incomplete, true);
    let mut lines = vec![trf("{in} in, {out} out.", &[("in", &input), ("out", &output)])];
    if u.priced && u.estimated_usd() >= NOT_MONEY {
        lines.push(tr(ESTIMATE_NOTE));
        if u.api_billed_usd >= NOT_MONEY {
            lines.push(trf("Of this, {cost} was charged to an API key.", &[("cost", &cost_words(u.api_billed_usd))]));
        }
    }
    lines.push(tr(counts));
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_projects_clock_adds_the_running_time_to_what_was_saved() {
        let dir = tempfile::tempdir().unwrap();
        let mut c = ProjectClock::load(dir.path());
        assert!(!c.working() && c.elapsed().is_zero());
        ProjectUsage::update(dir.path(), |u| u.work_ms = 725_000).unwrap();
        c.saved_again(dir.path(), true);
        assert!(c.working() && c.elapsed() >= Duration::from_secs(725));
        c.saved_again(dir.path(), false);
        assert_eq!(c.elapsed(), Duration::from_secs(725));
    }

    /// An unreadable usage.json shows as unknown, never as $0 or 0 tokens.
    #[test]
    fn an_unreadable_usage_record_is_unknown_not_zero() {
        let dir = tempfile::tempdir().unwrap();
        let c = ProjectClock::load(dir.path());
        assert!(!c.unreadable && !c.shown() && c.cost().is_none() && c.tokens().is_none(), "no file: nothing to show");

        std::fs::write(dir.path().join(craft_anything_engine::workspace::USAGE_FILE), b"{ not json").unwrap();
        let mut c = ProjectClock::load(dir.path());
        assert!(c.unreadable && c.shown());
        let cost = c.cost().unwrap();
        assert_eq!((cost.label, cost.value.as_str()), ("AI cost", "Unknown"));
        assert_eq!(c.tokens().as_deref(), Some("Unknown"));
        assert_eq!(c.time_words(), "Unknown");
        assert!(c.explain("x").contains("couldn't be read"));
        for shown in [cost.value, c.tokens().unwrap(), c.time_words(), c.explain("x")] {
            assert!(!shown.contains('$') && !shown.contains('0'), "no amount stands in for it: {shown}");
        }

        // Fixed: read again, it's known.
        ProjectUsage::update(dir.path(), |_| {}).unwrap_err();
        std::fs::write(dir.path().join(craft_anything_engine::workspace::USAGE_FILE), br#"{"version":1,"cost_usd":1.5,"priced":true}"#).unwrap();
        c.saved_again(dir.path(), false);
        assert!(!c.unreadable);
        assert_eq!(c.cost().unwrap().value, "about $1.50");
    }

    /// R5.3: once an unreadable record is set aside, its figures are lower bounds, never the whole.
    #[test]
    fn a_record_counted_again_shows_lower_bounds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join(craft_anything_engine::workspace::USAGE_FILE), b"{ not json").unwrap();
        let mut c = ProjectClock::load(dir.path());
        ProjectUsage::reset(dir.path()).unwrap();
        c.saved_again(dir.path(), false);
        assert!(!c.unreadable && c.shown(), "still shown before the next build");
        assert_eq!((c.time_words(), c.cost().unwrap().value, c.tokens()), ("Unknown".to_string(), "Unknown".to_string(), Some("Unknown".to_string())));

        ProjectUsage::update(dir.path(), |u| {
            u.work_ms = 725_000;
            u.add_turn(17, 0, Some(0.4), false);
        })
        .unwrap();
        c.saved_again(dir.path(), false);
        assert_eq!(c.time_words(), "at least 12m 05s");
        assert_eq!(c.cost().unwrap(), CostStat { label: "AI cost", value: "at least $0.40".into(), note: None });
        ProjectUsage::update(dir.path(), |u| u.add_turn(0, 0, Some(0.006), false)).unwrap();
        c.saved_again(dir.path(), false);
        assert_eq!(c.cost().unwrap().value, "at least $0.40", "a lower bound isn't rounded up");
        assert_eq!(c.tokens().as_deref(), Some("17+"));
        assert!(c.explain("x").contains("earlier builds aren't included"), "{}", c.explain("x"));
    }

    #[test]
    fn a_coding_agents_cost_is_called_an_estimate_and_a_keys_is_not() {
        let mut agent = ProjectUsage::default();
        agent.add_turn(10, 10, Some(3.12), true);
        let stat = cost_stat(&agent);
        assert_eq!((stat.label, stat.value.as_str()), ("AI cost (estimate)", "about $3.12"));
        assert!(stat.note.unwrap().contains("not your bill"));
        assert_eq!(cost_short(&agent), "about $3.12 (estimate)");
        assert!(explain(&agent, "x").contains("not your bill"));

        let mut key = ProjectUsage::default();
        key.add_turn(10, 10, Some(1.5), false);
        assert_eq!(cost_stat(&key), CostStat { label: "AI cost", value: "about $1.50".into(), note: None });
        assert_eq!(cost_short(&key), "about $1.50");
        assert!(!explain(&key, "x").contains("estimate"));

        // Both in one project: the total, said to be partly an estimate, and the charged part.
        key.add_turn(10, 10, Some(2.0), true);
        assert_eq!(cost_stat(&key).label, "AI cost (part estimate)");
        assert_eq!(cost_stat(&key).value, "about $3.50");
        assert!(explain(&key, "x").contains("about $1.50 was charged"));
    }

    #[test]
    fn a_saved_cost_from_before_the_split_counts_as_an_estimate() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join(craft_anything_engine::workspace::USAGE_FILE),
            r#"{"version":1,"work_ms":5,"input_tokens":1,"output_tokens":1,"cost_usd":3.12,"priced":true}"#,
        )
        .unwrap();
        assert_eq!(cost_stat(&ProjectUsage::read(dir.path()).known().unwrap()).label, "AI cost (estimate)");
    }

    #[test]
    fn an_unreported_turn_is_visible_and_reported_counts_are_lower_bounds() {
        let dir = tempfile::tempdir().unwrap();
        ProjectUsage::update(dir.path(), |u| u.tokens_incomplete = true).unwrap();
        let mut usage = ProjectUsage::read(dir.path()).known().unwrap();
        assert!(usage.used_anything());
        assert_eq!(token_total(&usage, true), "Unknown");
        assert!(explain(&usage, "x").starts_with("Unknown in, Unknown out."));
        usage.add_turn(17, 0, None, false);
        assert_eq!(token_total(&usage, true), "17+ tokens");
        assert_eq!(token_total(&usage, false), "17+");
        assert_eq!(reported_tokens(999, true, false), "999+");
        assert_eq!(reported_tokens(12_999, true, false), "12k+");
        assert_eq!(reported_tokens(1_000_000, true, false), "1.0M+");
        assert_eq!(reported_tokens(1_980_000, true, false), "1.9M+");
        assert!(explain(&usage, "x").starts_with("17+ tokens in, Unknown out."));
    }

    #[test]
    fn a_runs_cost_is_shown_only_when_every_turn_reported_its_own() {
        assert!(RunTally::default().words().is_none(), "no turn ended: nothing to say");

        let mut priced = RunTally::default();
        priced.add_turn(9_000, 3_000, false, Some(0.25), false);
        priced.add_turn(9_000, 3_000, false, Some(0.25), false);
        let words = priced.words().unwrap();
        assert!(words.contains("24k tokens") && words.contains("$0.50"), "{words}");

        // An agent's figure is called an estimate, as on the project screen.
        let mut estimate = RunTally::default();
        estimate.add_turn(10, 10, false, Some(1.0), true);
        assert!(estimate.words().unwrap().contains("(estimate)"));

        for unpriced in [None, Some(f64::NAN), Some(-1.0)] {
            let mut tally = priced.clone();
            tally.add_turn(9_000, 3_000, false, unpriced, false);
            let words = tally.words().unwrap();
            assert!(words.contains("36k tokens") && words.contains("isn't known") && !words.contains('$'), "{unpriced:?}: {words}");
        }

        let mut partial = priced.clone();
        partial.add_turn(0, 0, true, None, false);
        assert!(partial.words().unwrap().contains("24k+ tokens"), "an unreported turn makes the count a lower bound");

        let mut unknown = RunTally::default();
        unknown.add_turn(0, 0, true, None, false);
        let words = unknown.words().unwrap();
        assert!(words.contains("didn't report") && !words.contains('0'), "{words}");
    }

    /// #941: the plan's limits are shown as the builder last reported them; an agent that reported
    /// none is said to, and an unreadable record shows none rather than stale or made-up figures.
    #[test]
    fn plan_limits_show_what_the_agent_reported_or_say_it_did_not() {
        use craft_anything_engine::workspace::PlanUsage;
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(ProjectClock::load(dir.path()).limits(1_000), None, "no turn yet: nothing to say");

        let w = |window: &str, status, used, resets_at| LimitWindow { window: window.into(), status, used, resets_at };
        let windows = [
            w("five_hour", LimitStatus::Warning, Some(0.824), Some(1_000 + 3 * 3600 + 600)),
            w("seven_day", LimitStatus::Rejected, Some(1.0), Some(1_000 + 2 * 86_400 + 3600)),
            w("seven_day_opus", LimitStatus::Allowed, None, Some(500)),
            w("new_window", LimitStatus::Unknown, None, None),
        ];
        ProjectUsage::update(dir.path(), |u| u.plan = Some(PlanUsage::record(None, "Claude Code", &windows, 1_000 - 125))).unwrap();
        let Some(PlanLimits::Rows { rows, reported }) = ProjectClock::load(dir.path()).limits(1_000) else { panic!() };
        let shown: Vec<(&str, &str)> = rows.iter().map(|r| (r.label.as_str(), r.value.as_str())).collect();
        assert_eq!(
            shown,
            [
                ("5-hour limit", "82% used, resets in 3h 10m"),
                ("Weekly limit", "Used up, resets in 2d 1h"),
                ("Weekly limit (Opus)", "Within the limit before it reset"),
                ("Limit (new_window)", "Unknown"),
            ]
        );
        assert_eq!(reported.as_deref(), Some("Reported by Claude Code 2m 05s ago."));

        ProjectUsage::update(dir.path(), |u| u.plan = Some(PlanUsage::record(u.plan.take(), "Codex", &[], 1_000))).unwrap();
        let said = ProjectClock::load(dir.path()).limits(1_000);
        assert!(matches!(&said, Some(PlanLimits::NotReported(words)) if words.starts_with("Codex hasn't reported")), "{said:?}");

        std::fs::write(dir.path().join(craft_anything_engine::workspace::USAGE_FILE), b"{ not json").unwrap();
        assert_eq!(ProjectClock::load(dir.path()).limits(1_000), None);
    }

    #[test]
    fn plain_words_for_numbers() {
        assert_eq!(asset_cost_words(0.0031), "under $0.01");
        assert_eq!(asset_cost_words(0.65), "about $0.65");
        assert_eq!(tokens_words(830), "830 tokens");
        assert_eq!(tokens_short(1_180_000), "1.2M");
        assert_eq!(cost_words(3.21), "about $3.21");
        assert_eq!(duration_words(Duration::from_secs(45)), "45s");
        assert_eq!(duration_words(Duration::from_secs(725)), "12m 05s");
        assert_eq!(duration_words(Duration::from_secs(3840)), "1h 04m");
    }
}
