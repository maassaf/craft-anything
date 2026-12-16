//! Xcode, the iOS simulators and their runtimes, as this computer has them.
//!
//! Building, signing and running an iOS app needs a Mac with Xcode. On any other system nothing is
//! started: [`check`] answers that plainly and names what still works. On macOS it asks three
//! programs (`xcode-select -p`, `xcodebuild -version`, `xcrun simctl list --json`) through a
//! [`Runner`], so the reading of their output is pure functions tested here with text in the
//! shape those programs print, and the rest is tested with a stand-in runner.
//!
//! Output is not trusted: it is read up to [`MAX_OUTPUT`] bytes, lists are capped at [`MAX_ITEMS`]
//! with their totals kept, and text from a program is shortened to [`MAX_TEXT`] characters.

use craft_anything_evidence::ErrorCode;
use craft_anything_platform::process::Process;
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use std::time::Duration;

/// Most simulators and most runtimes kept in a report; the totals say how many there were.
pub const MAX_ITEMS: usize = 200;
/// Most bytes of a program's output that are read.
pub const MAX_OUTPUT: usize = 8 * 1024 * 1024;
/// Longest text kept from any one field of a program's output.
pub const MAX_TEXT: usize = 200;

/// The operating systems this module tells apart, by `std::env::consts::OS`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Host {
    Macos,
    Windows,
    Linux,
    Other,
}

impl Host {
    pub fn from_os(os: &str) -> Host {
        match os {
            "macos" => Host::Macos,
            "windows" => Host::Windows,
            "linux" => Host::Linux,
            _ => Host::Other,
        }
    }
}

/// Where this answer stands, decided on what was seen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Status {
    /// Not a Mac: nothing was started.
    NotSupportedHere,
    /// A Mac with a full Xcode that reported its version.
    Ready,
    /// A Mac with only the command-line tools: no simulators, no iOS SDK.
    CommandLineToolsOnly,
    /// A Mac with no developer tools selected.
    NotInstalled,
}

/// `xcodebuild -version`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct XcodeVersion {
    pub version: String,
    pub build: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Runtime {
    pub name: String,
    pub version: String,
    pub identifier: String,
    pub available: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Simulator {
    pub name: String,
    pub udid: String,
    /// `Booted`, `Shutdown`, … as `simctl` prints it.
    pub state: String,
    pub available: bool,
    /// The identifier of the runtime it belongs to (the key it was listed under).
    pub runtime: String,
}

/// What `simctl list --json` said.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct Simctl {
    pub runtimes: Vec<Runtime>,
    pub simulators: Vec<Simulator>,
    /// Every runtime and simulator listed, before the cap.
    pub runtimes_total: usize,
    pub simulators_total: usize,
    pub simulators_booted: usize,
    pub simulators_available: usize,
    /// Entries that had no usable name or id and were left out.
    pub skipped: usize,
    pub truncated: bool,
}

/// One program that did not give an answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Problem {
    pub program: String,
    /// `not_installed`, `failed` or `unreadable`.
    pub kind: &'static str,
    pub message: String,
    pub remediation: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct XcodeReport {
    pub host: Host,
    /// Whether this system can build and run iOS apps at all.
    pub supported: bool,
    pub status: Status,
    /// One plain sentence for a person.
    pub statement: String,
    pub developer_dir: Option<String>,
    pub xcode: Option<XcodeVersion>,
    pub simctl: Option<Simctl>,
    pub problems: Vec<Problem>,
    /// What still works on this computer.
    pub still_works_here: Vec<String>,
}

/// The answer of one program.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RunResult {
    /// The program is not there.
    Missing,
    /// It ran and failed, or could not be run: the reason, in words.
    Failed(String),
    /// It ran and printed this (standard output, as text).
    Output(String),
}

/// How the three programs are run; stand-ins in tests.
pub trait Runner {
    fn run(&self, program: &str, args: &[&str], wall: Duration) -> RunResult;
}

/// Runs the programs through `craft_anything_platform::process`: closed stdin, a deadline and a
/// capped output.
pub struct SystemRunner;

impl Runner for SystemRunner {
    fn run(&self, program: &str, args: &[&str], wall: Duration) -> RunResult {
        let run = Process::new(program).args(args).timeout(wall).stdout_cap(MAX_OUTPUT).stderr_cap(64 * 1024).run();
        match run {
            Err(e) if e.code == ErrorCode::EngineMissing => RunResult::Missing,
            Err(e) => RunResult::Failed(e.message),
            Ok(out) if out.stdout_truncated => RunResult::Failed(format!("{program} printed more than {} MiB.", MAX_OUTPUT / (1024 * 1024))),
            Ok(out) if !out.success => {
                let said = shorten(out.stderr_text().lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim());
                RunResult::Failed(if said.is_empty() { format!("{program} exited with an error.") } else { said })
            }
            Ok(out) => RunResult::Output(out.stdout_text()),
        }
    }
}

fn shorten(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(MAX_TEXT).collect()
}

/// `xcode-select -p`: one line, the developer folder.
pub fn parse_xcode_select(text: &str) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let line = shorten(line);
    if line.is_empty() { None } else { Some(line) }
}

/// `xcodebuild -version`: `Xcode 16.2` then `Build version 16C5032a`.
pub fn parse_xcodebuild_version(text: &str) -> Option<XcodeVersion> {
    let mut version = None;
    let mut build = None;
    for line in text.lines().take(20) {
        let line = line.trim();
        if let Some(rest) = line.strip_prefix("Xcode ") {
            if version.is_none() {
                let v = shorten(rest.trim());
                if !v.is_empty() {
                    version = Some(v);
                }
            }
        } else if let Some(rest) = line.strip_prefix("Build version ")
            && build.is_none()
        {
            let b = shorten(rest.trim());
            if !b.is_empty() {
                build = Some(b);
            }
        }
    }
    version.map(|version| XcodeVersion { version, build })
}

fn text_of(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(shorten).filter(|s| !s.is_empty())
}

/// `isAvailable` (newer Xcode) or `availability` as `(available)` (older).
fn available(v: &Value) -> bool {
    match v.get("isAvailable").and_then(Value::as_bool) {
        Some(b) => b,
        None => v.get("availability").and_then(Value::as_str).is_some_and(|a| a.starts_with("(available")),
    }
}

/// `xcrun simctl list --json`: `runtimes` is a list, `devices` is keyed by runtime identifier.
/// Anything that is not that shape is an error with a reason; an entry without what it needs is
/// counted in `skipped`.
pub fn parse_simctl(text: &str) -> Result<Simctl, String> {
    if text.len() > MAX_OUTPUT {
        return Err(format!("simctl printed more than {} MiB.", MAX_OUTPUT / (1024 * 1024)));
    }
    let root: Value = serde_json::from_str(text).map_err(|_| "simctl did not print JSON.".to_string())?;
    let obj = root.as_object().ok_or_else(|| "simctl printed JSON that is not an object.".to_string())?;
    if !obj.contains_key("devices") && !obj.contains_key("runtimes") {
        return Err("simctl's JSON has neither `devices` nor `runtimes`.".to_string());
    }
    let mut out = Simctl::default();

    let mut runtimes = Vec::new();
    if let Some(list) = obj.get("runtimes").and_then(Value::as_array) {
        for r in list {
            match (text_of(r, "name"), text_of(r, "identifier")) {
                (Some(name), Some(identifier)) => {
                    out.runtimes_total += 1;
                    if runtimes.len() < MAX_ITEMS {
                        runtimes.push(Runtime { name, version: text_of(r, "version").unwrap_or_default(), identifier, available: available(r) });
                    }
                }
                _ => out.skipped += 1,
            }
        }
    }
    runtimes.sort_by(|a, b| a.identifier.cmp(&b.identifier));

    // Keyed by runtime identifier so the order does not depend on the order printed.
    let mut sims: BTreeMap<(String, String, String), Simulator> = BTreeMap::new();
    if let Some(groups) = obj.get("devices").and_then(Value::as_object) {
        for (runtime, list) in groups {
            let Some(list) = list.as_array() else {
                out.skipped += 1;
                continue;
            };
            let runtime = shorten(runtime);
            for d in list {
                match (text_of(d, "name"), text_of(d, "udid")) {
                    (Some(name), Some(udid)) => {
                        out.simulators_total += 1;
                        let state = text_of(d, "state").unwrap_or_default();
                        let ok = available(d);
                        if state == "Booted" {
                            out.simulators_booted += 1;
                        }
                        if ok {
                            out.simulators_available += 1;
                        }
                        if sims.len() < MAX_ITEMS {
                            sims.insert(
                                (runtime.clone(), name.clone(), udid.clone()),
                                Simulator { name, udid, state, available: ok, runtime: runtime.clone() },
                            );
                        }
                    }
                    _ => out.skipped += 1,
                }
            }
        }
    }
    out.truncated = out.runtimes_total > runtimes.len() || out.simulators_total > sims.len();
    out.runtimes = runtimes;
    out.simulators = sims.into_values().collect();
    Ok(out)
}

const WHAT_STILL_WORKS: &str =
    "Reading an .ipa works here: `apple_ipa_show` lists its Info.plist, entitlements, provisioning profile and frameworks without Xcode.";

fn not_a_mac(host: Host) -> XcodeReport {
    let system = match host {
        Host::Windows => "Windows",
        Host::Linux => "Linux",
        _ => "this system",
    };
    XcodeReport {
        host,
        supported: false,
        status: Status::NotSupportedHere,
        statement: format!("Building, signing and running iOS apps needs a Mac with Xcode, and this computer runs {system}. Nothing was started."),
        developer_dir: None,
        xcode: None,
        simctl: None,
        problems: Vec::new(),
        still_works_here: vec![WHAT_STILL_WORKS.to_string()],
    }
}

const GET_XCODE: &str =
    "Install Xcode from the Mac App Store, open it once so it finishes setting up, then run `sudo xcode-select -s /Applications/Xcode.app/Contents/Developer`.";

fn problem(program: &str, result: &RunResult, remediation: &str) -> Option<Problem> {
    match result {
        RunResult::Output(_) => None,
        RunResult::Missing => Some(Problem {
            program: program.into(),
            kind: "not_installed",
            message: format!("{program} is not installed or not on the PATH."),
            remediation: Some(remediation.into()),
        }),
        RunResult::Failed(why) => Some(Problem { program: program.into(), kind: "failed", message: shorten(why), remediation: Some(remediation.into()) }),
    }
}

/// Ask this computer about Xcode. `os` is `std::env::consts::OS`; only `macos` starts anything.
pub fn check(os: &str, runner: &dyn Runner) -> XcodeReport {
    let host = Host::from_os(os);
    if host != Host::Macos {
        return not_a_mac(host);
    }
    let quick = Duration::from_secs(20);
    let select = runner.run("xcode-select", &["-p"], quick);
    let version = runner.run("xcodebuild", &["-version"], quick);
    let sims = runner.run("xcrun", &["simctl", "list", "--json"], Duration::from_secs(60));

    let mut problems = Vec::new();
    let developer_dir = match &select {
        RunResult::Output(t) => parse_xcode_select(t),
        _ => None,
    };
    problems.extend(problem("xcode-select", &select, "Run `xcode-select --install` for the command-line tools, or install Xcode."));
    let xcode = match &version {
        RunResult::Output(t) => {
            let parsed = parse_xcodebuild_version(t);
            if parsed.is_none() {
                problems.push(Problem {
                    program: "xcodebuild".into(),
                    kind: "unreadable",
                    message: "xcodebuild -version printed nothing that names a version.".into(),
                    remediation: None,
                });
            }
            parsed
        }
        other => {
            problems.extend(problem("xcodebuild", other, GET_XCODE));
            None
        }
    };
    let simctl = match &sims {
        RunResult::Output(t) => match parse_simctl(t) {
            Ok(s) => Some(s),
            Err(why) => {
                problems.push(Problem { program: "xcrun simctl".into(), kind: "unreadable", message: why, remediation: None });
                None
            }
        },
        other => {
            problems.extend(problem("xcrun simctl", other, GET_XCODE));
            None
        }
    };

    let only_tools = developer_dir.as_deref().is_some_and(|d| d.contains("CommandLineTools"));
    let status = if xcode.is_some() {
        Status::Ready
    } else if only_tools {
        Status::CommandLineToolsOnly
    } else {
        Status::NotInstalled
    };
    let statement = match (&status, &xcode, &simctl) {
        (Status::Ready, Some(x), Some(s)) => format!(
            "Xcode {} is installed: {} simulator(s) ({} available, {} booted) and {} runtime(s).",
            x.version, s.simulators_total, s.simulators_available, s.simulators_booted, s.runtimes_total
        ),
        (Status::Ready, Some(x), None) => format!("Xcode {} is installed, but the simulators could not be listed.", x.version),
        (Status::CommandLineToolsOnly, ..) => "Only the command-line tools are selected: building and running iOS apps needs the full Xcode.".to_string(),
        _ => "Xcode was not found: building and running iOS apps needs it.".to_string(),
    };
    XcodeReport { host, supported: true, status, statement, developer_dir, xcode, simctl, problems, still_works_here: vec![WHAT_STILL_WORKS.to_string()] }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    const SIMCTL: &str = r#"{
      "devicetypes": [{"name": "iPhone 15", "identifier": "com.apple.CoreSimulator.SimDeviceType.iPhone-15"}],
      "runtimes": [
        {"bundlePath": "/x", "buildversion": "21F79", "platform": "iOS", "isInternal": false, "isAvailable": true,
         "name": "iOS 17.5", "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-17-5", "version": "17.5"},
        {"isAvailable": false, "name": "iOS 16.0", "identifier": "com.apple.CoreSimulator.SimRuntime.iOS-16-0", "version": "16.0"},
        {"name": "no id"}
      ],
      "devices": {
        "com.apple.CoreSimulator.SimRuntime.iOS-17-5": [
          {"udid": "AAAA-1", "isAvailable": true, "state": "Booted", "name": "iPhone 15"},
          {"udid": "AAAA-2", "isAvailable": true, "state": "Shutdown", "name": "iPad Air"},
          {"state": "Shutdown", "name": "no udid"}
        ],
        "com.apple.CoreSimulator.SimRuntime.iOS-16-0": [
          {"udid": "BBBB-1", "availability": "(available)", "state": "Shutdown", "name": "iPhone 14"},
          {"udid": "BBBB-2", "availability": "(unavailable, runtime profile not found)", "state": "Shutdown", "name": "iPhone 13"}
        ],
        "bad": "not a list"
      },
      "pairs": {}
    }"#;

    #[test]
    fn simctl_json_is_read_with_totals() {
        let s = parse_simctl(SIMCTL).unwrap();
        assert_eq!((s.runtimes_total, s.runtimes.len()), (2, 2));
        assert_eq!(s.runtimes[0].identifier, "com.apple.CoreSimulator.SimRuntime.iOS-16-0");
        assert!(!s.runtimes[0].available && s.runtimes[1].available);
        assert_eq!(s.runtimes[1].version, "17.5");
        assert_eq!((s.simulators_total, s.simulators.len(), s.simulators_booted, s.simulators_available), (4, 4, 1, 3));
        assert_eq!(s.skipped, 3, "a runtime with no id, a device with no udid and a group that is not a list");
        assert!(!s.truncated);
        let booted = s.simulators.iter().find(|d| d.state == "Booted").unwrap();
        assert_eq!((booted.name.as_str(), booted.udid.as_str()), ("iPhone 15", "AAAA-1"));
        assert_eq!(booted.runtime, "com.apple.CoreSimulator.SimRuntime.iOS-17-5");
        // Older Xcode's `availability` text is read too.
        assert!(s.simulators.iter().any(|d| d.name == "iPhone 14" && d.available));
        assert!(s.simulators.iter().any(|d| d.name == "iPhone 13" && !d.available));
    }

    #[test]
    fn simctl_hostile_input_is_an_error_not_a_panic() {
        for bad in ["", "not json", "[]", "42", "{}", r#"{"devices": 5}"#, "{\"devices\":{\"a\":[null,1,\"x\",{}]}}"] {
            let r = parse_simctl(bad);
            match bad {
                r#"{"devices": 5}"# | "{\"devices\":{\"a\":[null,1,\"x\",{}]}}" => {
                    let s = r.unwrap();
                    assert_eq!(s.simulators_total, 0, "{bad}");
                }
                _ => assert!(r.is_err(), "{bad:?}"),
            }
        }
        let huge = format!("{{\"devices\":{{}},\"pad\":\"{}\"}}", "x".repeat(MAX_OUTPUT));
        assert!(parse_simctl(&huge).unwrap_err().contains("more than"));
    }

    #[test]
    fn simctl_lists_are_capped_and_totals_kept() {
        let devices: Vec<String> = (0..MAX_ITEMS + 50).map(|i| format!(r#"{{"udid":"U{i}","name":"d{i}","state":"Booted","isAvailable":true}}"#)).collect();
        let runtimes: Vec<String> = (0..MAX_ITEMS + 5).map(|i| format!(r#"{{"name":"r{i}","identifier":"id{i}","version":"1"}}"#)).collect();
        let text = format!(r#"{{"runtimes":[{}],"devices":{{"rt":[{}]}}}}"#, runtimes.join(","), devices.join(","));
        let s = parse_simctl(&text).unwrap();
        assert_eq!((s.simulators.len(), s.simulators_total, s.simulators_booted), (MAX_ITEMS, MAX_ITEMS + 50, MAX_ITEMS + 50));
        assert_eq!((s.runtimes.len(), s.runtimes_total), (MAX_ITEMS, MAX_ITEMS + 5));
        assert!(s.truncated);
    }

    #[test]
    fn long_and_control_text_is_shortened() {
        let name = format!("a\\u0007{}", "b".repeat(1000));
        let text = format!(r#"{{"devices":{{"rt":[{{"udid":"U","name":"{name}"}}]}}}}"#);
        let s = parse_simctl(&text).unwrap();
        assert_eq!(s.simulators[0].name.chars().count(), MAX_TEXT);
        assert!(!s.simulators[0].name.contains('\u{7}'));
    }

    #[test]
    fn xcode_select_and_xcodebuild_are_read() {
        assert_eq!(parse_xcode_select("/Applications/Xcode.app/Contents/Developer\n").as_deref(), Some("/Applications/Xcode.app/Contents/Developer"));
        assert_eq!(parse_xcode_select("\n  \n"), None);
        assert_eq!(parse_xcode_select(""), None);
        let v = parse_xcodebuild_version("Xcode 16.2\nBuild version 16C5032a\n").unwrap();
        assert_eq!((v.version.as_str(), v.build.as_deref()), ("16.2", Some("16C5032a")));
        // A build line alone is not a version; a version alone is enough.
        assert_eq!(parse_xcodebuild_version("Build version 1\n"), None);
        assert_eq!(parse_xcodebuild_version("Xcode 15\n").unwrap().build, None);
        assert_eq!(parse_xcodebuild_version("xcode-select: error: tool 'xcodebuild' requires Xcode"), None);
        assert_eq!(parse_xcodebuild_version(&"\u{0}".repeat(100)), None);
    }

    /// Answers by program name; remembers every call.
    struct Fake {
        select: RunResult,
        version: RunResult,
        sims: RunResult,
        calls: RefCell<Vec<String>>,
    }

    impl Runner for Fake {
        fn run(&self, program: &str, args: &[&str], _: Duration) -> RunResult {
            self.calls.borrow_mut().push(format!("{program} {}", args.join(" ")));
            match program {
                "xcode-select" => self.select.clone(),
                "xcodebuild" => self.version.clone(),
                _ => self.sims.clone(),
            }
        }
    }

    fn fake(select: RunResult, version: RunResult, sims: RunResult) -> Fake {
        Fake { select, version, sims, calls: RefCell::new(Vec::new()) }
    }

    #[test]
    fn windows_and_linux_start_nothing_and_say_why() {
        for os in ["windows", "linux", "freebsd"] {
            let f = fake(RunResult::Missing, RunResult::Missing, RunResult::Missing);
            let r = check(os, &f);
            assert!(f.calls.borrow().is_empty(), "{os} started a program");
            assert!(!r.supported && r.status == Status::NotSupportedHere);
            assert!(r.statement.contains("needs a Mac with Xcode"), "{}", r.statement);
            assert!(r.still_works_here[0].contains("apple_ipa_show"));
            assert!(r.problems.is_empty() && r.simctl.is_none() && r.xcode.is_none());
        }
        assert_eq!(check("windows", &fake(RunResult::Missing, RunResult::Missing, RunResult::Missing)).host, Host::Windows);
    }

    #[test]
    fn a_mac_with_xcode_reports_version_and_simulators() {
        let f = fake(
            RunResult::Output("/Applications/Xcode.app/Contents/Developer\n".into()),
            RunResult::Output("Xcode 16.2\nBuild version 16C5032a\n".into()),
            RunResult::Output(SIMCTL.into()),
        );
        let r = check("macos", &f);
        assert!(r.supported && r.status == Status::Ready && r.problems.is_empty());
        assert_eq!(f.calls.borrow().as_slice(), ["xcode-select -p", "xcodebuild -version", "xcrun simctl list --json"]);
        assert_eq!(r.xcode.as_ref().unwrap().version, "16.2");
        assert!(r.statement.contains("4 simulator(s) (3 available, 1 booted) and 2 runtime(s)"), "{}", r.statement);
    }

    #[test]
    fn a_mac_with_only_command_line_tools_says_so() {
        let f = fake(
            RunResult::Output("/Library/Developer/CommandLineTools\n".into()),
            RunResult::Failed("xcode-select: error: tool 'xcodebuild' requires Xcode".into()),
            RunResult::Failed("unable to find utility \"simctl\"".into()),
        );
        let r = check("macos", &f);
        assert!(r.supported && r.status == Status::CommandLineToolsOnly);
        assert_eq!(r.problems.len(), 2);
        assert!(r.problems.iter().all(|p| p.kind == "failed" && p.remediation.is_some()));
    }

    #[test]
    fn missing_programs_are_typed_not_errors() {
        let r = check("macos", &fake(RunResult::Missing, RunResult::Missing, RunResult::Missing));
        assert!(r.supported && r.status == Status::NotInstalled);
        assert_eq!(r.problems.len(), 3);
        assert!(r.problems.iter().all(|p| p.kind == "not_installed" && p.remediation.as_deref().is_some_and(|m| !m.is_empty())));
    }

    #[test]
    fn unreadable_output_is_a_problem_beside_what_was_read() {
        let f = fake(
            RunResult::Output("/Applications/Xcode.app/Contents/Developer".into()),
            RunResult::Output("Xcode 16\n".into()),
            RunResult::Output("garbage".into()),
        );
        let r = check("macos", &f);
        assert_eq!(r.status, Status::Ready);
        assert!(r.simctl.is_none());
        assert_eq!(r.problems.len(), 1);
        assert_eq!(r.problems[0].kind, "unreadable");
        assert!(r.statement.contains("simulators could not be listed"));
    }

    #[test]
    fn the_system_runner_reports_a_missing_program_as_missing() {
        assert_eq!(SystemRunner.run("craft-anything-no-such-program-xyz", &[], Duration::from_secs(5)), RunResult::Missing);
    }
}
