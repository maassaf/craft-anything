//! #941: the plan's usage limits a coding agent reports during a builder turn are saved with the
//! turn in usage.json, so the app, the CLI and MCP (`project_show`) all see them.

use super::empty_turn::{project, say, stand_in};
use super::*;
use craft_anything_engine::workspace::LimitStatus;

/// A Claude Code turn with the `rate_limit_event` it sends when its plan's limits change, in the
/// shape of Claude Code 2.1.332's message schema.
const LIMITED_TURN: &str = concat!(
    r#"{"type":"rate_limit_event","rate_limit_info":{"status":"allowed_warning","rateLimitType":"five_hour","utilization":0.82,"resetsAt":4102444800,"unifiedWindows":{"five_hour":{"utilization":0.8,"resetsAt":4102444800},"seven_day":{"utilization":0.4,"resetsAt":4102900000,"status":"allowed"}}},"session_id":"s1"}"#,
    "\n",
    r#"{"type":"assistant","session_id":"s1","message":{"content":[{"type":"text","text":"Built it."}]}}"#,
    "\n",
    r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"result":"Built it.","session_id":"s1","usage":{"input_tokens":120,"output_tokens":30}}"#,
);

fn recorded_turn(ws: &mut Workspace, body: &str) -> ProjectUsage {
    let mut cli = stand_in(ws, body);
    let mut worker = check_worker(ws, false);
    worker.usage = Some(UsageClock { root: ws.root.clone(), since: Instant::now(), started: false, pending_turns: Vec::new() });
    let mut fingerprints = AppFingerprintCache::default();
    worker.builder_turn(ws, &mut cli, "Make the buttons blue", false, None, &mut fingerprints).unwrap();
    ProjectUsage::read(&ws.root).known().unwrap()
}

#[test]
fn a_builder_turn_saves_the_plan_limits_its_agent_reported() {
    let (_dir, mut ws) = project();
    let usage = recorded_turn(&mut ws, &say(LIMITED_TURN));
    let plan = usage.plan.expect("the turn's limits are saved");
    assert_eq!(plan.agent, "Scripted CLI");
    let five = plan.windows.iter().find(|w| w.window == "five_hour").unwrap();
    // The top level is the window the event is about: its status and figure win.
    assert_eq!((five.status, five.used, five.resets_at), (LimitStatus::Warning, Some(0.82), Some(4_102_444_800)));
    let week = plan.windows.iter().find(|w| w.window == "seven_day").unwrap();
    assert_eq!((week.status, week.used), (LimitStatus::Allowed, Some(0.4)));
    assert!(plan.reported_at.is_some());
    assert_eq!(usage.input_tokens, 120, "the turn's tokens are saved with it");
}

/// A turn whose agent says nothing about limits still records whose turn it was, so the app can
/// say that agent doesn't report them rather than showing nothing.
#[test]
fn a_turn_that_reports_no_limits_says_so() {
    let (_dir, mut ws) = project();
    let worked = concat!(
        r#"{"type":"assistant","session_id":"s1","message":{"content":[{"type":"text","text":"Built it."}]}}"#,
        "\n",
        r#"{"type":"result","subtype":"success","is_error":false,"num_turns":2,"result":"Built it.","session_id":"s1","usage":{"input_tokens":120,"output_tokens":30}}"#,
    );
    let plan = recorded_turn(&mut ws, &say(worked)).plan.expect("the turn is recorded");
    assert_eq!(plan.agent, "Scripted CLI");
    assert!(plan.windows.is_empty() && plan.reported_at.is_none());
}
