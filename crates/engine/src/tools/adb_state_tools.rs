//! What state an app is in on a device (`adb_app_state_show`): the activity on screen, the back
//! stack of each task, whether the app is running, and the permissions it asked for and holds.
//!
//! Read from `dumpsys activity activities`, `dumpsys package <pkg>` and `pidof <pkg>`. Activity
//! and permission names are the app's own, from inside it, so this runs only in Deep mode.

use super::adb_tools::{adb_for, dev_ev, ensure_online, serial_of};
use super::native_common::spec;
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_engines::adb;
use craft_anything_engines::android_state::{self, PermissionKind};
use craft_anything_evidence::{Coverage, CoverageStatus, ErrorCode, Limitation, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use std::time::Duration;

pub const STATE_TOOL: &str = "adb_app_state_show";

/// How long the device gets for one dumpsys.
const DUMP_TIMEOUT: Duration = Duration::from_secs(45);

pub fn specs() -> Vec<ToolSpec> {
    vec![spec(
        STATE_TOOL,
        "App state on device",
        "Say what state apps are in on a device: the activity on screen and taking input, every task's back stack (top first, as the back button walks it), and, for package (the app on screen when none is given), whether it is running (its process ids) and its permissions: those it asks for, and those the device holds for it, install and run-time, each granted or not. Read from dumpsys; changes nothing.",
        "See which screen of an app is open, what's behind it, and which permissions it has.",
        Toolset::Adb,
        Effects::MUTATES_SESSION | Effects::LAUNCHES_PROCESS | Effects::ACCESSES_NETWORK | Effects::CARRIES_TARGET_CONTENT,
        Requires::Engine("adb"),
        schema_of::<StateParams>,
        adb_app_state_show,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct StateParams {
    /// Device serial from adb_devices_find (e.g. emulator-5554).
    serial: String,
    /// The app to report on (e.g. com.example.app); the app on screen when left out.
    #[serde(default)]
    package: Option<String>,
}

fn adb_app_state_show(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let p: StateParams = parse_params(params)?;
    let serial = serial_of(&p.serial)?;
    let asked = p.package.as_deref().map(adb::validate_package).transpose()?.map(str::to_string);
    let adb = adb_for(ctx)?.timeout(DUMP_TIMEOUT).idle_timeout(DUMP_TIMEOUT);
    ensure_online(&adb, serial)?;

    let out = adb.shell(serial, "dumpsys activity activities")?;
    let text = out.stdout_text();
    if !out.success && text.trim().is_empty() {
        return Err(
            ToolError::new(ErrorCode::ProgramFailed, "The device did not list its activities.").with_remediation("Check the device is unlocked and try again.")
        );
    }
    let stack = android_state::parse_activities(&text);
    let mut lims = Vec::new();
    let mut partial = false;
    let activity_timed_out = text.contains("DUMP TIMEOUT") || out.stderr_text().contains("DUMP TIMEOUT");
    if !out.success {
        partial = true;
        lims.push(Limitation::new(
            "activity_dump_failed",
            format!("The device's activity listing exited with code {:?}; the foreground activity may be missing.", out.code),
        ));
    }
    if activity_timed_out {
        partial = true;
        lims.push(Limitation::new("activity_dump_timeout", "The device's activity listing timed out; the foreground activity may be missing."));
    }
    if out.stdout_truncated {
        partial = true;
        lims.push(Limitation::new(
            "activity_dump_truncated",
            "The device's activity listing exceeded the output capture limit; the foreground activity may be missing.",
        ));
    }
    if stack.tasks.is_empty() {
        lims.push(Limitation::new(
            "no_tasks_read",
            "No task was read from the device's listing; its format may differ from the Android versions this reads (checked on Android 17).",
        ));
    }
    if stack.truncated {
        partial = true;
        lims.push(Limitation::new(
            "truncated",
            format!("Lists were cut at {} tasks of {} activities.", android_state::MAX_TASKS, android_state::MAX_ACTIVITIES),
        ));
    }
    let activity_incomplete = !out.success || activity_timed_out || out.stdout_truncated || stack.truncated;

    let package = asked.clone().or_else(|| stack.resumed.as_ref().map(|r| r.package.clone()));
    let mut app = Value::Null;
    if let Some(pkg) = &package {
        // Checked again: a package taken from the device's own listing is still an outside value.
        let pkg = adb::validate_package(pkg)?;
        let (running, pids) = match adb.shell(serial, &format!("pidof {pkg}")) {
            Ok(o) => {
                let (r, p, err_msg) = interpret_pidof(&o);
                if let Some(msg) = err_msg {
                    partial = true;
                    lims.push(Limitation::new("pidof_failed", format!("Could not check whether {pkg} is running: {msg}")));
                }
                (r, p)
            }
            Err(err) => {
                partial = true;
                lims.push(Limitation::new("pidof_failed", format!("Could not check whether {pkg} is running: {}", err.message)));
                (None, Vec::new())
            }
        };
        let (perms, installed, dump_incomplete) = match adb.shell(serial, &format!("dumpsys package {pkg}")) {
            Ok(dump) => {
                let dump_text = dump.stdout_text();
                let dump_err = dump.stderr_text();
                let perms = android_state::parse_permissions(&dump_text, pkg);
                let timed_out = dump_text.contains("DUMP TIMEOUT") || dump_err.contains("DUMP TIMEOUT") || dump_text.contains("Can't find service: package");
                let has_listing = dump_text.lines().any(|l| matches!(l.trim(), "Packages:" | "Shared users:" | "Activity Resolver Table:" | "Dexopt state:"))
                    || dump_text.contains("Unable to find package:");
                if !dump.success || timed_out || dump.stdout_truncated || (!perms.found && !has_listing) {
                    let msg = if dump.stdout_truncated {
                        format!("The package listing for {pkg} exceeded the output capture limit; runtime permissions may be incomplete.")
                    } else {
                        format!("The device did not return a complete package listing for {pkg}.")
                    };
                    lims.push(Limitation::new("package_dump_failed", msg));
                    let found = perms.found;
                    (perms, if dump.stdout_truncated && found { Some(true) } else { None }, true)
                } else {
                    let found = perms.found;
                    if !found {
                        lims.push(Limitation::new("package_not_listed", format!("The device's package listing doesn't name {pkg}; it may not be installed.")));
                    }
                    (perms, Some(found), false)
                }
            }
            Err(err) => {
                lims.push(Limitation::new("package_dump_failed", format!("Could not read the package listing for {pkg}: {}", err.message)));
                (android_state::Permissions::default(), None, true)
            }
        };
        if dump_incomplete || perms.truncated {
            partial = true;
        }
        if perms.truncated {
            lims.push(Limitation::new("permissions_truncated", format!("Permissions were cut at {}.", android_state::MAX_PERMISSIONS)));
        }
        let permissions_complete = !dump_incomplete && !perms.truncated;
        let runtime_denied: Vec<Value> = perms
            .held
            .iter()
            .filter(|x| x.kind == PermissionKind::Runtime && x.granted == Some(false))
            .map(|x| json!({"permission": x.name, "user": x.user}))
            .collect();
        let granted: std::collections::BTreeSet<&str> = perms.held.iter().filter(|x| x.granted == Some(true)).map(|x| x.name.as_str()).collect();
        let granted_count = permissions_complete.then_some(granted.len());
        let on_screen = if stack.resumed.is_none() && activity_incomplete { None } else { Some(stack.resumed.as_ref().is_some_and(|r| r.package == pkg)) };
        app = json!({
            "package": pkg,
            "installed": installed,
            "running": running,
            "pids": pids,
            "on_screen": on_screen,
            "tasks": stack.tasks_of(pkg).map(|t| t.id).collect::<Vec<_>>(),
            "requested_permissions": perms.requested,
            "held_permissions": perms.held,
            "permissions_complete": permissions_complete,
            "granted_count": granted_count,
            "observed_granted_count": granted.len(),
            "runtime_denied": runtime_denied,
        });
    } else if activity_incomplete {
        lims.push(Limitation::new(
            "no_app",
            "No app was named and the activity listing was incomplete before identifying the foreground app, so the default package could not be determined.",
        ));
    } else {
        lims.push(Limitation::new("no_app", "No app was named and none is on screen, so no app's permissions were read."));
    }

    let summary = format_summary(&stack, &app, activity_incomplete);
    let mut coverage = Coverage::complete(stack.tasks.len() as u64);
    if partial {
        coverage.status = CoverageStatus::Partial;
    }
    let e = dev_ev(ctx, STATE_TOOL, serial, json!({"serial": serial, "package": asked}))
        .result(json!({"resumed": stack.resumed, "tasks": stack.tasks, "app": app}))
        .summary(summary)
        .limitations(lims)
        .coverage(coverage)
        .build()?;
    Ok(ToolOutput::evidence(e))
}

/// Distinguish a normal `pidof` no-match (`exit 1` with empty stdout/stderr) from an ADB or device
/// failure so a dropped connection never becomes `running: false`.
fn interpret_pidof(o: &craft_anything_platform::process::Output) -> (Option<bool>, Vec<u32>, Option<String>) {
    let stdout = o.stdout_text();
    let stderr = o.stderr_text();
    if o.success {
        let parsed: Vec<u32> = stdout.split_whitespace().filter_map(|w| w.parse().ok()).take(64).collect();
        if parsed.is_empty() && !stdout.trim().is_empty() {
            return (None, Vec::new(), Some("unexpected non-numeric pidof output".into()));
        }
        return (Some(!parsed.is_empty()), parsed, None);
    }
    if o.code == Some(1) && stdout.trim().is_empty() && stderr.trim().is_empty() && !o.stdout_truncated {
        return (Some(false), Vec::new(), None);
    }
    let detail = stderr.trim();
    let why = if !detail.is_empty() {
        detail.chars().take(200).collect()
    } else if !stdout.trim().is_empty() {
        stdout.trim().chars().take(200).collect()
    } else {
        format!("exit code {:?}", o.code)
    };
    (None, Vec::new(), Some(why))
}

fn format_summary(stack: &android_state::ActivityStack, app: &Value, activity_incomplete: bool) -> String {
    match (&stack.resumed, app) {
        (Some(r), Value::Object(a)) => {
            let pkg = a.get("package").and_then(Value::as_str).unwrap_or_default();
            let running = match a.get("running").and_then(Value::as_bool) {
                Some(true) => "running",
                Some(false) => "not running",
                None => "running state unknown",
            };
            let perms_text = match a.get("granted_count").and_then(Value::as_u64) {
                Some(n) => format!("{n} permission(s) granted"),
                None => match a.get("observed_granted_count").and_then(Value::as_u64).unwrap_or(0) {
                    0 => "permissions unknown (incomplete package listing)".into(),
                    n => format!("at least {n} permission(s) granted (incomplete package listing)"),
                },
            };
            format!("{} is on screen; {} task(s). {pkg}: {running}, {perms_text}.", r.class, stack.tasks.len())
        }
        (Some(r), _) => format!("{} is on screen; {} task(s).", r.class, stack.tasks.len()),
        (None, _) if activity_incomplete => format!("Foreground activity unknown (activity listing incomplete); {} task(s).", stack.tasks.len()),
        (None, _) => format!("No activity is on screen; {} task(s).", stack.tasks.len()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::tools::native_common::test_support::call_err;

    fn engine(deep: bool, with_adb: bool) -> (Engine, tempfile::TempDir) {
        let dir = tempfile::tempdir().unwrap();
        let mut s = crate::testing::session();
        s.settings.deep_mode = deep;
        if with_adb {
            let adb = dir.path().join("adb.exe");
            std::fs::write(&adb, b"stand-in").unwrap();
            s.settings.engines.tools.adb = Some(adb);
        }
        (Engine::new(s), dir)
    }

    #[test]
    fn it_runs_only_in_deep_mode() {
        let (e, _d) = engine(false, true);
        let err = call_err(&e, STATE_TOOL, json!({"serial": "emulator-5554"}));
        assert_ne!(err.code, ErrorCode::BadInput);
        assert!(crate::clean_room::TOOLS.iter().all(|t| *t != STATE_TOOL));
    }

    #[test]
    fn bad_input_is_refused_before_the_device_is_asked() {
        let (e, _d) = engine(true, true);
        for params in
            [json!({"serial": "a b"}), json!({"serial": "emulator-5554", "package": "x; reboot"}), json!({"serial": "emulator-5554", "pkg": "a"}), json!({})]
        {
            assert_eq!(call_err(&e, STATE_TOOL, params.clone()).code, ErrorCode::BadInput, "{params}");
        }
    }

    #[test]
    fn it_needs_adb() {
        let (e, _d) = engine(true, false);
        assert_eq!(call_err(&e, STATE_TOOL, json!({"serial": "emulator-5554"})).code, ErrorCode::EngineMissing);
    }

    #[test]
    fn summary_distinguishes_complete_and_incomplete_permission_inventories() {
        let stack = android_state::ActivityStack {
            resumed: Some(android_state::ActivityRef {
                component: "com.example.app/.Main".into(),
                package: "com.example.app".into(),
                class: "com.example.app.Main".into(),
                task: Some(1),
            }),
            tasks: vec![],
            truncated: false,
        };
        let incomplete_zero = json!({
            "package": "com.example.app",
            "running": true,
            "granted_count": null,
            "observed_granted_count": 0,
        });
        let s1 = format_summary(&stack, &incomplete_zero, false);
        assert!(s1.contains("permissions unknown"), "{s1}");
        assert!(!s1.contains("0 permission(s) granted"), "{s1}");

        let incomplete_partial = json!({
            "package": "com.example.app",
            "running": true,
            "granted_count": null,
            "observed_granted_count": 2,
        });
        let s2 = format_summary(&stack, &incomplete_partial, false);
        assert!(s2.contains("at least 2 permission(s) granted"), "{s2}");

        let complete = json!({
            "package": "com.example.app",
            "running": false,
            "granted_count": 0,
            "observed_granted_count": 0,
        });
        let s3 = format_summary(&stack, &complete, false);
        assert!(s3.contains("0 permission(s) granted"), "{s3}");

        let no_resumed = android_state::ActivityStack::default();
        let timed_out_summary = format_summary(&no_resumed, &Value::Null, true);
        assert!(timed_out_summary.contains("Foreground activity unknown"), "{timed_out_summary}");
        assert!(!timed_out_summary.contains("No activity is on screen"), "{timed_out_summary}");
        assert!(format_summary(&no_resumed, &Value::Null, false).contains("No activity is on screen"));
    }

    #[test]
    fn pidof_distinguishes_no_match_from_adb_failure() {
        let make = |code, success, stdout: &[u8], stderr: &[u8]| craft_anything_platform::process::Output {
            code,
            success,
            stdout: stdout.to_vec(),
            stderr: stderr.to_vec(),
            stdout_truncated: false,
            stderr_truncated: false,
            stdout_tail: Vec::new(),
            stderr_tail: Vec::new(),
            duration: std::time::Duration::ZERO,
        };

        let (running, pids, err) = interpret_pidof(&make(Some(0), true, b"1234 5678\n", b""));
        assert_eq!(running, Some(true));
        assert_eq!(pids, vec![1234, 5678]);
        assert!(err.is_none());

        let (running, pids, err) = interpret_pidof(&make(Some(1), false, b"", b""));
        assert_eq!(running, Some(false));
        assert!(pids.is_empty());
        assert!(err.is_none());

        let (running, pids, err) = interpret_pidof(&make(Some(1), false, b"", b"adb: device offline\n"));
        assert_eq!(running, None);
        assert!(pids.is_empty());
        assert!(err.is_some());

        let (running, pids, err) = interpret_pidof(&make(Some(127), false, b"", b""));
        assert_eq!(running, None);
        assert!(pids.is_empty());
        assert!(err.is_some());
    }
}
