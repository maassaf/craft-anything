//! Xcode, iOS simulators and their runtimes, as this computer has them.
//!
//! `engines_xcode_check` inspects the host's Xcode setup (`craft_anything_engines::xcode`): on
//! Windows and Linux it runs nothing and states plainly that building, signing and running iOS
//! apps needs a Mac with Xcode (while naming what still works here, such as `apple_ipa_show`).
//! On macOS it runs `xcode-select -p`, `xcodebuild -version` and `xcrun simctl list --json`
//! through `craft_anything_platform::process`. Touches no target, so it runs in Clean room.

use super::native_common::spec;
use crate::tool::{Ctx, Effects, Requires, ToolOutput, ToolSpec, Toolset, parse_params, schema_of};
use craft_anything_engines::xcode::{self, Status, SystemRunner, XcodeReport};
use craft_anything_evidence::{Authority, Confidence, Coverage, CoverageStatus, Environment, EvidenceBuilder, Limitation, Location, Subject, ToolError};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

/// The tool's id, for code that needs to name it.
pub const XCODE_CHECK_TOOL: &str = "engines_xcode_check";

pub fn specs() -> Vec<ToolSpec> {
    vec![spec(
        XCODE_CHECK_TOOL,
        "Xcode and iOS simulators",
        "Check whether this computer can build and run iOS apps: on macOS, inspect the selected developer folder (xcode-select -p), Xcode version (xcodebuild -version), and available iOS simulators and runtimes (xcrun simctl list --json). On Windows and Linux, runs nothing and states plainly that building and running iOS apps needs a Mac with Xcode, while naming what still works here.",
        "See whether this computer has Xcode and iOS simulators.",
        Toolset::Setup,
        Effects::MUTATES_SESSION,
        Requires::Nothing,
        schema_of::<XcodeCheckParams>,
        engines_xcode_check,
    )]
}

#[derive(Debug, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct XcodeCheckParams {}

fn engines_xcode_check(ctx: &mut Ctx<'_>, params: Value) -> Result<ToolOutput, ToolError> {
    let _p: XcodeCheckParams = parse_params(params)?;
    let report = xcode::check(std::env::consts::OS, &SystemRunner);
    report_to_output(ctx.session.clean_room(), report)
}

fn report_to_output(clean_room: bool, report: XcodeReport) -> Result<ToolOutput, ToolError> {
    let mut lims = Vec::new();
    if !report.supported {
        lims.push(Limitation::new("not_macos", report.statement.clone()));
    }
    for problem in &report.problems {
        lims.push(Limitation::new(problem.kind, format!("{}: {}", problem.program, problem.message)));
    }
    if report.simctl.as_ref().is_some_and(|s| s.truncated) {
        lims.push(Limitation::new("truncated", format!("More than {} simulators or runtimes were listed; totals are complete.", xcode::MAX_ITEMS)));
    }

    let mut locations = Vec::new();
    if let Some(dir) = &report.developer_dir {
        locations.push(Location::new("path", dir).with_label("Xcode developer folder"));
    }
    if let Some(simctl) = &report.simctl {
        locations.extend(simctl.simulators.iter().take(64).map(|d| Location::new("device", &d.udid).with_label(&d.name)));
    }

    let examined = (report.simctl.as_ref().map(|s| s.simulators.len() + s.runtimes.len()).unwrap_or(0) + usize::from(report.xcode.is_some())) as u64;
    let total = (report.simctl.as_ref().map(|s| s.simulators_total + s.runtimes_total).unwrap_or(0) + usize::from(report.xcode.is_some())) as u64;
    let partial = !report.supported || !report.problems.is_empty() || report.simctl.as_ref().is_some_and(|s| s.truncated);
    let coverage = if partial {
        Coverage { status: CoverageStatus::Partial, examined: Some(examined), total: (total > 0).then_some(total), next_offset: None }
    } else {
        Coverage::complete(examined)
    };

    let env = Environment {
        clean_room,
        engine: "builtin".into(),
        engine_version: report.xcode.as_ref().map(|x| x.version.clone()),
        host: craft_anything_evidence::host_triple(),
        language_id: None,
    };
    let can_build = report.supported && report.status == Status::Ready;
    let can_simulate = can_build && report.simctl.as_ref().is_some_and(|s| s.simulators_available > 0);
    let summary = report.statement.clone();
    let e = EvidenceBuilder::new(XCODE_CHECK_TOOL, Subject { kind: "engine".into(), sha256: None, name: Some("xcode".into()) }, env)
        .params(json!({}))
        .authority(Authority::OurRun)
        .confidence(Confidence::Observed)
        .result(json!({
            "can_build": can_build,
            "can_simulate": can_simulate,
            "report": report,
        }))
        .summary(summary)
        .limitations(lims)
        .locations(locations)
        .coverage(coverage)
        .build()?;
    Ok(ToolOutput::evidence(e))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Engine;
    use crate::tools::native_common::test_support::call;
    use craft_anything_engines::xcode::{RunResult, Runner};
    use std::time::Duration;

    struct Fake {
        select: RunResult,
        version: RunResult,
        sims: RunResult,
    }

    impl Runner for Fake {
        fn run(&self, program: &str, _: &[&str], _: Duration) -> RunResult {
            match program {
                "xcode-select" => self.select.clone(),
                "xcodebuild" => self.version.clone(),
                _ => self.sims.clone(),
            }
        }
    }

    #[test]
    fn tool_runs_in_clean_room_and_reports_honestly_on_host() {
        let engine = Engine::new(crate::testing::session());
        let ev = call(&engine, XCODE_CHECK_TOOL, json!({}));
        let res = &ev["result"];
        if cfg!(target_os = "macos") {
            assert_eq!(res["report"]["supported"], true);
        } else {
            assert_eq!(res["report"]["supported"], false);
            assert_eq!(res["can_build"], false);
            assert_eq!(res["can_simulate"], false);
            let summary = ev["summary"].as_str().unwrap_or_default();
            assert!(summary.contains("needs a Mac with Xcode"), "{summary}");
            assert!(ev["limitations"].as_array().is_some_and(|l| l.iter().any(|x| x["code"] == "not_macos")));
        }
    }

    #[test]
    fn macos_ready_report_becomes_complete_evidence() {
        let fake = Fake {
            select: RunResult::Output("/Applications/Xcode.app/Contents/Developer\n".into()),
            version: RunResult::Output("Xcode 16.2\nBuild version 16C5032a\n".into()),
            sims: RunResult::Output(
                r#"{"runtimes":[{"name":"iOS 17.5","identifier":"com.apple.CoreSimulator.SimRuntime.iOS-17-5","version":"17.5","isAvailable":true}],"devices":{"com.apple.CoreSimulator.SimRuntime.iOS-17-5":[{"name":"iPhone 15","udid":"AAAA-1","state":"Shutdown","isAvailable":true}]}}"#
                    .into(),
            ),
        };
        let ToolOutput::Evidence(ev) = report_to_output(true, xcode::check("macos", &fake)).unwrap() else {
            panic!("expected evidence");
        };
        assert_eq!(ev.result["can_build"], true);
        assert_eq!(ev.result["can_simulate"], true);
        assert!(ev.limitations.is_empty());
        assert_eq!(ev.coverage.status, CoverageStatus::Complete);
        assert_eq!(ev.locations.len(), 2);
    }

    #[test]
    fn windows_report_is_partial_and_discloses_unsupported_host() {
        let fake = Fake { select: RunResult::Missing, version: RunResult::Missing, sims: RunResult::Missing };
        let ToolOutput::Evidence(ev) = report_to_output(true, xcode::check("windows", &fake)).unwrap() else {
            panic!("expected evidence");
        };
        assert_eq!(ev.result["can_build"], false);
        assert_eq!(ev.result["can_simulate"], false);
        assert_eq!(ev.coverage.status, CoverageStatus::Partial);
        assert!(ev.limitations.iter().any(|l| l.code == "not_macos"));
        assert!(ev.summary.contains("Windows"));
    }
}
