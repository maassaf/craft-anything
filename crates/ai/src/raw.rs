//! The raw agent stream (#547): what each agent was sent and what it sent back, in order and in
//! full (its messages, its tool calls with their JSON, the tool results it was given, and the
//! summaries that replaced older context), for someone who wants to see where a run's time and
//! tokens go without tailing logs.
//!
//! The record is kept in memory only and is never sent anywhere. It is capped (per entry, per
//! agent, and in the number of agents) and every text is redacted the way the journal redacts:
//! secret-named JSON fields by name ([`journal::redacted`]), and anything that looks like a
//! credential in text by its form ([`journal::scrubbed_line`]).
//!
//! Each agent has its own [`RawLog`]; [`RawStreams`] keeps one per agent, so the logs of agents
//! running at once never mix. Front ends hand it the events they already poll
//! ([`RawStreams::record`]) and the messages they send ([`RawStreams::record_sent`]), then read
//! the entries back: the GUI draws them, the CLI prints them.

use crate::AgentEvent;
use craft_anything_engine::journal;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::VecDeque;
use std::time::Instant;

/// Longest text kept in one entry (bytes). Longer text is cut, and the entry says so.
pub const ENTRY_BYTES: usize = 64 * 1024;
/// Most text kept for one agent (bytes). The oldest entries go first.
pub const AGENT_BYTES: usize = 2 * 1024 * 1024;
/// Most entries kept for one agent.
pub const AGENT_ENTRIES: usize = 4000;
/// Most agents kept at once. The one updated longest ago goes first.
pub const AGENTS: usize = 8;
/// How far back a tool's result looks for its call (entries).
const CALL_LOOKBACK: usize = 256;

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawKind {
    /// A message the agent was sent.
    Sent,
    /// Text the agent sent back.
    Received,
    /// A tool call the agent made, with its input as JSON.
    ToolCall,
    /// What a tool gave back: in full where the agent loop reports it, else its summary.
    ToolResult,
    /// A summary that replaced the oldest part of the conversation (a compaction).
    Summary,
    /// A status line, a permission asked, or a turn's token count.
    Note,
    Error,
}

/// The groups the Raw view filters by.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RawFilter {
    Messages,
    ToolCalls,
    Results,
}

impl RawKind {
    pub fn filter(self) -> RawFilter {
        match self {
            RawKind::ToolCall => RawFilter::ToolCalls,
            RawKind::ToolResult => RawFilter::Results,
            RawKind::Sent | RawKind::Received | RawKind::Summary | RawKind::Note | RawKind::Error => RawFilter::Messages,
        }
    }

    /// A short label for the entry's header.
    pub fn label(self) -> &'static str {
        match self {
            RawKind::Sent => "Sent",
            RawKind::Received => "Received",
            RawKind::ToolCall => "Tool call",
            RawKind::ToolResult => "Tool result",
            RawKind::Summary => "Summary",
            RawKind::Note => "Note",
            RawKind::Error => "Error",
        }
    }
}

/// One entry of an agent's raw record. Its text is already redacted and within [`ENTRY_BYTES`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct RawEntry {
    /// Numbers entries in the order they were recorded, from 0, per agent.
    pub seq: u64,
    /// Milliseconds since this agent's record began.
    pub at_ms: u64,
    pub kind: RawKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    /// Whether the tool succeeded, for a tool result once it's known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ok: Option<bool>,
    pub text: String,
    /// The text was longer than [`ENTRY_BYTES`] and only its start is kept.
    #[serde(default)]
    pub cut: bool,
}

/// Redact `text` the way the journal redacts: what looks like a credential is hidden. Text that
/// is JSON (a tool's result usually is) is redacted as JSON, so a secret inside a string value is
/// found even where compact JSON has no space before it.
pub fn scrub(text: &str) -> String {
    let start = text.trim_start();
    if (start.starts_with('{') || start.starts_with('['))
        && let Ok(v) = serde_json::from_str::<Value>(text)
    {
        let v = scrub_value(&journal::redacted(&v));
        let out = if text.contains('\n') { serde_json::to_string_pretty(&v) } else { serde_json::to_string(&v) };
        return out.unwrap_or_default();
    }
    journal::scrubbed_line(text)
}

/// `v` with every string value scrubbed as a line. Depth is bounded by what `serde_json` parses
/// (128 levels) and by the values the agent loop builds.
fn scrub_value(v: &Value) -> Value {
    match v {
        Value::String(s) => Value::String(journal::scrubbed_line(s)),
        Value::Array(a) => Value::Array(a.iter().map(scrub_value).collect()),
        Value::Object(m) => Value::Object(m.iter().map(|(k, val)| (k.clone(), scrub_value(val))).collect()),
        other => other.clone(),
    }
}

/// `input` as readable JSON, with secret-named fields and credential-looking text hidden.
pub fn scrub_json(input: &Value) -> String {
    serde_json::to_string_pretty(&scrub_value(&journal::redacted(input))).unwrap_or_default()
}

/// `text` cut to at most `max` bytes at a character boundary; true when it was cut.
fn cut_to(text: &mut String, max: usize) -> bool {
    if text.len() <= max {
        return false;
    }
    let mut end = max;
    while end > 0 && !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    true
}

/// Redacted and within [`ENTRY_BYTES`]. Text far over the limit is cut before it's scrubbed, so
/// scrubbing stays cheap; the final cut is well inside what was scrubbed, so a secret split by the
/// first cut never survives the second.
fn kept(text: &str) -> (String, bool) {
    let mut raw = text.to_string();
    let pre_cut = cut_to(&mut raw, ENTRY_BYTES.saturating_mul(2));
    let mut out = scrub(&raw);
    let cut = cut_to(&mut out, ENTRY_BYTES) || pre_cut;
    (out, cut)
}

/// One agent's raw record.
#[derive(Debug)]
pub struct RawLog {
    agent: String,
    began: Instant,
    entries: VecDeque<RawEntry>,
    bytes: usize,
    dropped: u64,
    next_seq: u64,
    /// The reply being streamed: its entry's number and its text as received (unredacted, never
    /// shown or kept beyond this), scrubbed into the entry once per batch of events.
    reply: Option<(u64, String, bool)>,
}

impl RawLog {
    pub fn new(agent: &str) -> Self {
        Self { agent: agent.to_string(), began: Instant::now(), entries: VecDeque::new(), bytes: 0, dropped: 0, next_seq: 0, reply: None }
    }

    pub fn agent(&self) -> &str {
        &self.agent
    }

    /// The entries kept, oldest first.
    pub fn entries(&self) -> impl DoubleEndedIterator<Item = &RawEntry> + ExactSizeIterator {
        self.entries.iter()
    }

    /// How many older entries were let go to stay within the caps.
    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    /// Bytes of text kept.
    pub fn bytes(&self) -> usize {
        self.bytes
    }

    /// The number of the reply still being streamed, whose text may still grow.
    pub fn open(&self) -> Option<u64> {
        self.reply.as_ref().map(|(seq, ..)| *seq)
    }

    /// A message the agent was sent.
    pub fn record_sent(&mut self, text: &str) {
        self.close_reply();
        self.push(RawKind::Sent, None, None, text);
    }

    /// Take in events polled from the agent's conversation, in order.
    pub fn record(&mut self, events: &[AgentEvent]) {
        let mut reply_grew = false;
        for e in events {
            match e {
                AgentEvent::TextDelta { text } => {
                    if self.reply.is_none() {
                        let seq = self.push(RawKind::Received, None, None, "");
                        self.reply = Some((seq, String::new(), false));
                    }
                    if let Some((_, buf, cut)) = self.reply.as_mut() {
                        buf.push_str(text);
                        *cut |= cut_to(buf, ENTRY_BYTES.saturating_mul(2));
                    }
                    reply_grew = true;
                }
                // A program's own stderr: for logs, not part of what the agent sends or receives.
                AgentEvent::Output { .. } => {}
                other => {
                    if reply_grew {
                        self.settle_reply();
                        reply_grew = false;
                    }
                    self.close_reply();
                    self.record_other(other);
                }
            }
        }
        if reply_grew {
            self.settle_reply();
        }
    }

    fn record_other(&mut self, e: &AgentEvent) {
        match e {
            // Plan usage is shown with the project's usage, not in the raw stream.
            AgentEvent::TextDelta { .. } | AgentEvent::Output { .. } | AgentEvent::PlanUsage { .. } => {}
            AgentEvent::Status { text } => {
                self.push(RawKind::Note, None, None, text);
            }
            AgentEvent::PlanUpdated { steps } => {
                self.push(RawKind::Note, None, None, &scrub_json(&serde_json::json!({"checklist": steps})));
            }
            AgentEvent::ToolStarted { call_id, tool, input } => {
                let text = scrub_json(input);
                self.push(RawKind::ToolCall, Some(tool.clone()), Some(call_id.clone()), &text);
            }
            AgentEvent::Raw { kind, call_id, text } => {
                let tool = call_id.as_ref().and_then(|id| self.call_tool(id));
                self.push(*kind, tool, call_id.clone(), text);
            }
            AgentEvent::ToolFinished { call_id, tool, ok, summary, .. } => {
                // The full result came first: mark it, rather than adding the summary after it.
                let full = self.entries.iter_mut().rev().take(CALL_LOOKBACK).find(|x| x.kind == RawKind::ToolResult && x.call_id.as_ref() == Some(call_id));
                match full {
                    Some(entry) => entry.ok = Some(*ok),
                    None => {
                        let seq = self.push(RawKind::ToolResult, Some(tool.clone()), Some(call_id.clone()), summary);
                        if let Some(entry) = self.entries.back_mut().filter(|x| x.seq == seq) {
                            entry.ok = Some(*ok);
                        }
                    }
                }
            }
            AgentEvent::ConsentNeeded { tool, title, .. } => {
                self.push(RawKind::Note, Some(tool.clone()), None, &format!("Asked permission: {title}"));
            }
            AgentEvent::TurnDone { backend, input_tokens, output_tokens, tokens_unknown, .. } => {
                let usage = if *tokens_unknown { "token count unknown".to_string() } else { format!("{input_tokens} tokens in, {output_tokens} out") };
                self.push(RawKind::Note, None, None, &format!("{backend}: turn done ({usage})"));
            }
            AgentEvent::Error { message, remediation, .. } => {
                let text = match remediation {
                    Some(r) => format!("{message}\n{r}"),
                    None => message.clone(),
                };
                self.push(RawKind::Error, None, None, &text);
            }
        }
    }

    /// The tool a call was made to, from its call entry.
    fn call_tool(&self, call_id: &str) -> Option<String> {
        self.entries
            .iter()
            .rev()
            .take(CALL_LOOKBACK)
            .find(|x| x.kind == RawKind::ToolCall && x.call_id.as_deref() == Some(call_id))
            .and_then(|x| x.tool.clone())
    }

    /// Scrub the streamed reply into its entry.
    fn settle_reply(&mut self) {
        let Some((seq, buf, pre_cut)) = self.reply.as_ref() else { return };
        let (text, cut) = kept(buf);
        let cut = cut || *pre_cut;
        let seq = *seq;
        if let Some(entry) = self.entries.iter_mut().rev().find(|x| x.seq == seq) {
            self.bytes = self.bytes.saturating_sub(entry.text.len()).saturating_add(text.len());
            entry.text = text;
            entry.cut = cut;
        }
        self.trim();
    }

    fn close_reply(&mut self) {
        self.reply = None;
    }

    /// Add an entry; returns its number.
    fn push(&mut self, kind: RawKind, tool: Option<String>, call_id: Option<String>, text: &str) -> u64 {
        let (text, cut) = kept(text);
        let seq = self.next_seq;
        self.next_seq = self.next_seq.saturating_add(1);
        let at_ms = u64::try_from(self.began.elapsed().as_millis()).unwrap_or(u64::MAX);
        self.bytes = self.bytes.saturating_add(text.len());
        self.entries.push_back(RawEntry { seq, at_ms, kind, tool, call_id, ok: None, text, cut });
        self.trim();
        seq
    }

    /// Let the oldest entries go until the record is within its caps. The newest always stays.
    fn trim(&mut self) {
        while self.entries.len() > 1 && (self.bytes > AGENT_BYTES || self.entries.len() > AGENT_ENTRIES) {
            let Some(old) = self.entries.pop_front() else { break };
            self.bytes = self.bytes.saturating_sub(old.text.len());
            self.dropped = self.dropped.saturating_add(1);
            if self.open() == Some(old.seq) {
                self.reply = None;
            }
        }
    }
}

/// One raw record per agent, so agents running at once each keep their own.
#[derive(Debug, Default)]
pub struct RawStreams {
    /// In the order the agents first appeared, each with when it was last updated.
    logs: Vec<(u64, RawLog)>,
    clock: u64,
}

impl RawStreams {
    /// The record for `agent`, started if there is none. Past [`AGENTS`], the record updated
    /// longest ago goes.
    fn log_mut(&mut self, agent: &str) -> Option<&mut RawLog> {
        self.clock = self.clock.saturating_add(1);
        let now = self.clock;
        if !self.logs.iter().any(|(_, l)| l.agent == agent) {
            if self.logs.len() >= AGENTS
                && let Some(oldest) = self.logs.iter().enumerate().min_by_key(|(_, (t, _))| *t).map(|(i, _)| i)
            {
                self.logs.remove(oldest);
            }
            self.logs.push((now, RawLog::new(agent)));
        }
        let slot = self.logs.iter_mut().find(|(_, l)| l.agent == agent)?;
        slot.0 = now;
        Some(&mut slot.1)
    }

    /// A message `agent` was sent.
    pub fn record_sent(&mut self, agent: &str, text: &str) {
        if let Some(log) = self.log_mut(agent) {
            log.record_sent(text);
        }
    }

    /// Events polled from `agent`'s conversation, in order.
    pub fn record(&mut self, agent: &str, events: &[AgentEvent]) {
        if !events.is_empty()
            && let Some(log) = self.log_mut(agent)
        {
            log.record(events);
        }
    }

    pub fn get(&self, agent: &str) -> Option<&RawLog> {
        self.logs.iter().map(|(_, l)| l).find(|l| l.agent == agent)
    }

    /// The agents with a record, in the order they first appeared.
    pub fn agents(&self) -> impl Iterator<Item = &str> {
        self.logs.iter().map(|(_, l)| l.agent.as_str())
    }

    pub fn is_empty(&self) -> bool {
        self.logs.is_empty()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn delta(t: &str) -> AgentEvent {
        AgentEvent::TextDelta { text: t.into() }
    }

    fn texts(log: &RawLog) -> Vec<(RawKind, String)> {
        log.entries().map(|e| (e.kind, e.text.clone())).collect()
    }

    #[test]
    fn records_messages_calls_and_results_in_order() {
        let mut log = RawLog::new("Claude");
        log.record_sent("What does main do?");
        log.record(&[
            delta("Let me "),
            delta("look."),
            AgentEvent::ToolStarted { call_id: "c1".into(), tool: "native_function_pseudocode".into(), input: json!({"function": "main"}) },
            AgentEvent::Raw { kind: RawKind::ToolResult, call_id: Some("c1".into()), text: "int main() { return 0; }".into() },
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                tool: "native_function_pseudocode".into(),
                ok: true,
                summary: "1 function".into(),
                evidence_id: None,
            },
            delta("It returns 0."),
        ]);
        let got = texts(&log);
        assert_eq!(got.len(), 5, "{got:?}");
        assert_eq!(got[0], (RawKind::Sent, "What does main do?".into()));
        assert_eq!(got[1], (RawKind::Received, "Let me look.".into()));
        assert_eq!(got[2].0, RawKind::ToolCall);
        assert!(got[2].1.contains("\"function\": \"main\""), "{}", got[2].1);
        // The full result is kept once, marked with the outcome; the summary isn't added after it.
        assert_eq!(got[3], (RawKind::ToolResult, "int main() { return 0; }".into()));
        let result = log.entries().nth(3).cloned();
        assert_eq!(result.as_ref().and_then(|r| r.ok), Some(true));
        assert_eq!(result.and_then(|r| r.tool), Some("native_function_pseudocode".into()));
        assert_eq!(got[4], (RawKind::Received, "It returns 0.".into()));
    }

    #[test]
    fn a_result_without_its_full_text_keeps_the_summary() {
        let mut log = RawLog::new("Codex");
        log.record(&[
            AgentEvent::ToolStarted { call_id: "c1".into(), tool: "Bash".into(), input: json!({"command": "ls"}) },
            AgentEvent::ToolFinished { call_id: "c1".into(), tool: "Bash".into(), ok: false, summary: "exit 2".into(), evidence_id: None },
        ]);
        let last = log.entries().last().cloned();
        assert_eq!(last.as_ref().map(|e| (e.kind, e.text.as_str(), e.ok)), Some((RawKind::ToolResult, "exit 2", Some(false))));
    }

    #[test]
    fn secrets_are_hidden_in_every_kind_of_entry() {
        let key = "sk-test-abcdefghijklmnopqrstuvwxyz0123456789";
        let mut log = RawLog::new("Claude");
        log.record_sent(&format!("use the key {key} please"));
        log.record(&[
            AgentEvent::ToolStarted {
                call_id: "c1".into(),
                tool: "web_request".into(),
                input: json!({"api_key": "plain-value-123", "url": "https://example.com/?token=abc123def", "headers": {"Authorization": "Bearer abc"}}),
            },
            AgentEvent::Raw { kind: RawKind::ToolResult, call_id: Some("c1".into()), text: format!("password: hunter2\nkey {key}") },
            AgentEvent::Raw { kind: RawKind::Summary, call_id: None, text: format!("Earlier we used {key}.") },
            AgentEvent::Error { message: format!("refused {key}"), remediation: None, log: None },
        ]);
        // A secret inside compact JSON, with no space before it.
        log.record(&[AgentEvent::Raw { kind: RawKind::ToolResult, call_id: None, text: r#"{"a":"x","note":"password: swordfish"}"#.into() }]);
        // A key split across two deltas is still hidden.
        let (a, b) = key.split_at(12);
        log.record(&[delta("the key is "), delta(a), delta(b), delta(" ok")]);
        let all: String = log.entries().map(|e| e.text.clone()).collect::<Vec<_>>().join("\n");
        for secret in [key, "plain-value-123", "abc123def", "hunter2", "Bearer abc", "swordfish"] {
            assert!(!all.contains(secret), "{secret} survived in:\n{all}");
        }
        // What isn't secret stays readable.
        assert!(all.contains("use the key"), "{all}");
        assert!(all.contains("https://example.com/?token="), "{all}");
        assert!(all.contains("Earlier we used"), "{all}");
    }

    #[test]
    fn a_long_entry_is_cut_and_says_so() {
        let mut log = RawLog::new("Claude");
        log.record(&[AgentEvent::Raw { kind: RawKind::ToolResult, call_id: None, text: "é".repeat(ENTRY_BYTES) }]);
        let e = log.entries().last().cloned();
        let e = e.as_ref();
        assert!(e.is_some_and(|e| e.cut && e.text.len() <= ENTRY_BYTES && !e.text.is_empty()));
        // A streamed reply is cut the same way, however many deltas it arrives in.
        let chunk = "x".repeat(4096);
        let many: Vec<AgentEvent> = (0..64).map(|_| delta(&chunk)).collect();
        log.record(&many);
        let reply = log.entries().last().cloned();
        assert!(reply.is_some_and(|r| r.kind == RawKind::Received && r.cut && r.text.len() <= ENTRY_BYTES));
    }

    #[test]
    fn an_agent_keeps_within_its_caps_dropping_the_oldest() {
        let mut log = RawLog::new("Claude");
        let big = "y".repeat(ENTRY_BYTES / 2);
        let n = AGENT_BYTES / big.len() * 3;
        for i in 0..n {
            log.record_sent(&format!("{i} {big}"));
        }
        assert!(log.bytes() <= AGENT_BYTES, "{} bytes", log.bytes());
        assert!(log.dropped() > 0);
        assert_eq!(log.entries().len() as u64 + log.dropped(), n as u64);
        // The newest stays; the first went.
        assert!(log.entries().last().is_some_and(|e| e.text.starts_with(&format!("{} ", n - 1))));
        assert!(log.entries().next().is_some_and(|e| !e.text.starts_with("0 ")));
        let mut small = RawLog::new("x");
        for i in 0..AGENT_ENTRIES + 10 {
            small.record(&[AgentEvent::Status { text: i.to_string() }]);
        }
        assert_eq!(small.entries().len(), AGENT_ENTRIES);
        assert_eq!(small.dropped(), 10);
    }

    #[test]
    fn agents_running_at_once_keep_separate_records() {
        let mut s = RawStreams::default();
        s.record_sent("builder: snake", "build it");
        s.record_sent("builder: notes", "make notes");
        // Their replies arrive interleaved; neither stream joins the other's.
        s.record("builder: snake", &[delta("Snake ")]);
        s.record("builder: notes", &[delta("Notes ")]);
        s.record("builder: snake", &[delta("game.")]);
        s.record("builder: notes", &[delta("app.")]);
        let snake = s.get("builder: snake").map(texts).unwrap_or_default();
        let notes = s.get("builder: notes").map(texts).unwrap_or_default();
        assert_eq!(snake, vec![(RawKind::Sent, "build it".into()), (RawKind::Received, "Snake game.".into())]);
        assert_eq!(notes, vec![(RawKind::Sent, "make notes".into()), (RawKind::Received, "Notes app.".into())]);
        assert_eq!(s.agents().collect::<Vec<_>>(), vec!["builder: snake", "builder: notes"]);
    }

    #[test]
    fn past_the_agent_cap_the_one_updated_longest_ago_goes() {
        let mut s = RawStreams::default();
        for i in 0..AGENTS {
            s.record_sent(&format!("a{i}"), "hi");
        }
        // a0 is updated again, so a1 is now the oldest.
        s.record_sent("a0", "again");
        s.record_sent("new", "hi");
        assert_eq!(s.agents().count(), AGENTS);
        assert!(s.get("a0").is_some());
        assert!(s.get("a1").is_none());
        assert!(s.get("new").is_some());
    }
}
