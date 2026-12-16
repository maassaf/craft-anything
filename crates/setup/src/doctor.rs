//! `doctor`: read-only health checks for the install, app registrations, skills, engines and the
//! MCP server itself.

use crate::clients::{Client, Format, Host, SERVER_NAME, clients, entry_command, is_owned_entry};
use crate::config;
use crate::skill::{self, SkillState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CheckStatus {
    Ok,
    Warn,
    Fail,
    Info,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Check {
    pub name: String,
    pub status: CheckStatus,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub remediation: Option<String>,
}

impl Check {
    pub fn new(name: impl Into<String>, status: CheckStatus, message: impl Into<String>) -> Check {
        Check { name: name.into(), status, message: message.into(), remediation: None }
    }

    pub fn fix(mut self, r: impl Into<String>) -> Check {
        self.remediation = Some(r.into());
        self
    }
}

#[derive(Debug, Clone)]
pub struct DoctorRequest {
    /// Only these clients (ids); empty = every detected client.
    pub clients: Vec<String>,
    /// The CLI to check and self-test; defaults to this machine's `craft-anything-cli`.
    pub cli_path: Option<PathBuf>,
    /// Checks computed elsewhere (e.g. AI backend reachability from the CLI).
    pub extra: Vec<Check>,
    /// Spawn `<cli> mcp` and talk to it.
    pub self_test: bool,
    /// Look for optional analysis engines.
    pub engines: bool,
    /// Clients that Craft starts over ACP and gives its own server in each session (#2840): they
    /// are healthy without a static entry, and a static entry clashes with that server.
    pub session_server: Vec<String>,
}

impl Default for DoctorRequest {
    fn default() -> Self {
        DoctorRequest { clients: Vec::new(), cli_path: None, extra: Vec::new(), self_test: true, engines: true, session_server: Vec::new() }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct DoctorReport {
    /// False when any check failed.
    pub healthy: bool,
    pub checks: Vec<Check>,
}

/// The copies that are different files. A PATH folder that is a symlink to another one (`/bin` ->
/// `/usr/bin`) spells the same program twice, and that is not a second copy (#1550).
fn distinct_programs(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut seen = Vec::new();
    let mut out = Vec::new();
    for path in paths {
        let key = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
        if !seen.contains(&key) {
            seen.push(key);
            out.push(path);
        }
    }
    out
}

/// Runs the read-only checks: the CLI binary, each selected app's registration and skills, and,
/// when asked, the engines and an MCP self-test.
pub fn doctor(host: &Host, req: &DoctorRequest) -> DoctorReport {
    let mut checks = Vec::new();

    // The CLI binary.
    let cli = req.cli_path.clone().or_else(craft_anything_platform::self_cli_path);
    match &cli {
        Some(p) if p.is_file() => checks.push(Check::new("binary", CheckStatus::Ok, format!("craft-anything-cli is at {}", p.display()))),
        Some(p) => checks.push(Check::new("binary", CheckStatus::Fail, format!("{} does not exist.", p.display())).fix("Reinstall Craft Anything.")),
        None => checks.push(
            Check::new("binary", CheckStatus::Fail, "craft-anything-cli was not found.").fix("Install Craft Anything; the CLI ships next to the desktop app."),
        ),
    }
    let on_path = distinct_programs(craft_anything_platform::which_all("craft-anything-cli"));
    if on_path.len() > 1 {
        let list: Vec<String> = on_path.iter().map(|p| p.display().to_string()).collect();
        checks.push(
            Check::new("binary:duplicates", CheckStatus::Warn, format!("Several copies are on PATH: {}", list.join(", ")))
                .fix("Remove the copies you don't use so every app runs the same version."),
        );
    }

    // Registrations.
    let all = clients(host);
    let explicit = !req.clients.is_empty();
    let selected: Vec<_> = all.iter().filter(|c| if explicit { req.clients.iter().any(|id| c.is(id)) } else { c.detected() }).collect();
    let mut skill_dirs: Vec<PathBuf> = Vec::new();
    for c in &selected {
        let name = format!("registration:{}", c.id);
        if c.format == Format::Manual {
            checks.push(Check::new(name, CheckStatus::Info, format!("{} is set up by hand.", c.display)).fix(c.manual.unwrap_or_default()));
            continue;
        }
        if !skill_dirs.contains(&c.skills_dir) {
            skill_dirs.push(c.skills_dir.clone());
        }
        let setup_cmd = format!("craft-anything-cli setup --client {}", c.id);
        if req.session_server.iter().any(|id| c.is(id)) {
            checks.push(session_server_check(c, name, &setup_cmd));
            continue;
        }
        let text = match crate::plan::read_text(&c.config) {
            Ok(Some(t)) => t,
            Ok(None) => {
                let st = if explicit { CheckStatus::Fail } else { CheckStatus::Info };
                checks.push(Check::new(name, st, format!("{} is installed but not connected.", c.display)).fix(setup_cmd));
                continue;
            }
            Err(e) => {
                checks.push(Check::new(name, CheckStatus::Fail, e.reason(&c.config)).fix(e.fix(&c.config, &format!("run {setup_cmd}"))));
                continue;
            }
        };
        let check = match config::read_entry(c, &text) {
            Err(e) => Check::new(name, CheckStatus::Fail, format!("{} can't be parsed: {e}", c.config.display()))
                .fix(format!("Fix {} by hand; setup won't edit a file it can't read.", c.config.display())),
            Ok(None) => {
                Check::new(name, if explicit { CheckStatus::Fail } else { CheckStatus::Info }, format!("{} is installed but not connected.", c.display))
                    .fix(setup_cmd)
            }
            Ok(Some(e)) if !is_owned_entry(&e) => {
                Check::new(name, CheckStatus::Warn, format!("{} has a \"craft-anything\" entry that doesn't launch craft-anything-cli.", c.display))
                    .fix(format!("{setup_cmd} (replaces it)"))
            }
            Ok(Some(e)) => {
                let desired = cli.as_ref().map(|p| c.desired_entry(&[p.display().to_string(), "mcp".into()]));
                // The app starts a bare name from PATH, so look for it there (and in the usual
                // install folders), not in doctor's own folder.
                let program_ok = entry_command(&e).and_then(|v| v.into_iter().next()).is_some_and(|p| {
                    let path = Path::new(&p);
                    if path.components().count() == 1 { craft_anything_platform::which(&p).is_some() } else { path.is_file() }
                });
                if config::is_disabled(c, &text) {
                    Check::new(name, CheckStatus::Warn, format!("{} lists Craft Anything as disabled.", c.display)).fix(setup_cmd)
                } else if config::entry_turned_off(c, &text) {
                    Check::new(name, CheckStatus::Warn, format!("{} has Craft Anything turned off (enabled = false).", c.display))
                        .fix(format!("Set enabled = true (or remove it) under [mcp_servers.craft-anything] in {}.", c.config.display()))
                } else if !program_ok {
                    Check::new(name, CheckStatus::Fail, format!("{} points to a craft-anything-cli that no longer exists.", c.display)).fix(setup_cmd)
                } else if desired.as_ref().is_some_and(|d| c.entry_is_current(&e, d)) {
                    Check::new(name, CheckStatus::Ok, format!("{} is connected.", c.display))
                } else {
                    Check::new(name, CheckStatus::Warn, format!("{} is connected to a different copy or shape of the command.", c.display)).fix(setup_cmd)
                }
            }
        };
        checks.push(check);
    }

    // Skills.
    for d in &skill_dirs {
        let name = format!("skill:{}", d.display());
        checks.push(match skill::inspect(d) {
            SkillState::Current => Check::new(name, CheckStatus::Ok, "The Craft Anything skill is installed and current."),
            SkillState::Outdated => Check::new(name, CheckStatus::Warn, "The Craft Anything skill is out of date.").fix("craft-anything-cli setup --yes"),
            SkillState::Missing => Check::new(name, CheckStatus::Info, "The Craft Anything skill isn't installed here.").fix("craft-anything-cli setup --yes"),
            SkillState::Foreign => Check::new(name, CheckStatus::Warn, "Another skill uses the craft-anything folder name."),
        });
    }

    // Optional engines.
    if req.engines {
        let java_home = std::env::var_os("JAVA_HOME").map(PathBuf::from);
        checks.extend(engine_checks(&craft_anything_engine::Settings::load(), java_home.as_deref()));
    }

    // MCP self-test.
    if req.self_test
        && let Some(p) = cli.as_ref().filter(|p| p.is_file())
    {
        checks.push(mcp_self_test(&p.display().to_string(), &["mcp".to_string()], Duration::from_secs(20)));
    }

    checks.extend(req.extra.iter().cloned());
    let healthy = !checks.iter().any(|c| c.status == CheckStatus::Fail);
    DoctorReport { healthy, checks }
}

/// The registration check of a client that gets our server from Craft in each ACP session.
fn session_server_check(c: &Client, name: String, setup_cmd: &str) -> Check {
    let entry = match crate::plan::read_text(&c.config) {
        Ok(None) => None,
        Ok(Some(text)) => match config::read_entry(c, &text) {
            Ok(e) => e,
            Err(e) => {
                return Check::new(name, CheckStatus::Fail, format!("{} can't be parsed: {e}", c.config.display()))
                    .fix(format!("Fix {} by hand; setup won't edit a file it can't read.", c.config.display()));
            }
        },
        Err(e) => return Check::new(name, CheckStatus::Fail, e.reason(&c.config)).fix(e.fix(&c.config, &format!("run {setup_cmd}"))),
    };
    let Some(e) = entry else {
        return Check::new(name, CheckStatus::Ok, format!("Craft gives {} its own server in each ACP session.", c.display));
    };
    let clash = Check::new(
        name,
        CheckStatus::Warn,
        format!(
            "{} has a static \"{SERVER_NAME}\" entry beside the server Craft gives it in each ACP session. The static entry does not connect there, and the model calls it first.",
            c.display
        ),
    );
    if is_owned_entry(&e) {
        clash.fix(format!("{setup_cmd} (removes it)"))
    } else {
        clash.fix(format!("Remove the \"{SERVER_NAME}\" entry from {}.", c.config.display()))
    }
}

/// One check per optional engine; for Ghidra, the state from the one status verdict (usable,
/// kept legacy, incomplete, unsupported) and which Java it runs on, found the way its launcher
/// looks ([`java_in_use`]): that needn't be the Java on PATH that `engine:java` reports.
/// `inherited` is this program's `JAVA_HOME`.
///
/// [`java_in_use`]: craft_anything_engines::ghidra::get::java_in_use
fn engine_checks(settings: &craft_anything_engine::Settings, inherited: Option<&Path>) -> Vec<Check> {
    use craft_anything_engines::ghidra::get;
    let mut checks = Vec::new();
    for e in craft_anything_engines::ENGINES {
        let name = format!("engine:{}", e.id);
        if e.id == get::ID {
            checks.extend(ghidra_checks(settings, inherited));
            continue;
        }
        checks.push(match settings.engine_path(e.id) {
            Some(p) => Check::new(name, CheckStatus::Ok, format!("{}: {}", e.name, p.display())),
            None => Check::new(name, CheckStatus::Info, format!("{} not found (optional; {}).", e.name, e.needed_for)),
        });
    }
    checks
}

/// The two checks for Ghidra itself: one for the install (its state, where it was found) and one
/// for the Java it will run on.
fn ghidra_checks(settings: &craft_anything_engine::Settings, inherited: Option<&Path>) -> Vec<Check> {
    use craft_anything_engines::ghidra::get::{self, GhidraJava, GhidraState, java_in_use};
    let mut checks = Vec::new();
    let st = settings.ghidra_status();
    let version = get::VERSION;
    let name = "engine:ghidra";
    match &st.state {
        GhidraState::NotFound => checks.push(Check::new(
            name,
            CheckStatus::Info,
            format!("Ghidra not found (optional; {}).", craft_anything_engines::engine(get::ID).map(|e| e.needed_for).unwrap_or("Deep mode")),
        )),
        GhidraState::Incomplete => {
            let mut c = Check::new(
                name,
                CheckStatus::Warn,
                format!(
                    "Ghidra's install is incomplete: the folder{} has no headless launcher in it.",
                    st.install.as_ref().map(|i| format!(" ({})", i.launcher.display())).unwrap_or_default()
                ),
            );
            c = c.fix(format!("Reinstall Ghidra {version} from Settings → Engines, or choose its folder there."));
            checks.push(c);
        }
        GhidraState::UnsupportedVersion => checks.push(
            Check::new(
                name,
                CheckStatus::Fail,
                format!("The Ghidra here{} isn't supported any more.", st.install.as_ref().map(|i| format!(" ({})", i.launcher.display())).unwrap_or_default()),
            )
            .fix(format!("Install Ghidra {version} from Settings → Engines.")),
        ),
        state => {
            let install = st.install.as_ref();
            let version = install.and_then(|i| i.version_hint.as_ref()).map(|v| v.to_string()).unwrap_or_else(|| "unknown version".into());
            let source = install.map(|i| i.source.label()).unwrap_or_default();
            let status = match state {
                GhidraState::Ready => CheckStatus::Ok,
                GhidraState::Legacy => CheckStatus::Info,
                _ => CheckStatus::Warn,
            };
            let text = match state {
                GhidraState::Legacy => {
                    format!("Ghidra {version} is here ({source}) and still works; Ghidra {} can be installed from Settings → Engines.", get::VERSION)
                }
                _ => format!("Ghidra {version}: {}, from {source}.", install.map(|i| i.launcher.display().to_string()).unwrap_or_default()),
            };
            checks.push(Check::new(name, status, text));
        }
    }
    if let Some(launcher) = st.install.as_ref().map(|i| i.launcher.clone()) {
        let name = "engine:ghidra-java";
        let set = settings.ghidra_java();
        let fix = format!("Set Ghidra's Java folder in Settings → Engines, or install Java {} or newer.", get::JAVA_MAJOR);
        checks.push(match java_in_use(&launcher, set.as_deref(), inherited) {
            GhidraJava::Override(dir) => match set.filter(|s| *s != dir) {
                Some(s) => Check::new(
                    name,
                    CheckStatus::Warn,
                    format!(
                        "Ghidra runs on the Java in {}, from JAVA_HOME_OVERRIDE in its launch.properties, not the one set for it ({}).",
                        dir.display(),
                        s.display()
                    ),
                )
                .fix("Remove the JAVA_HOME_OVERRIDE line from Ghidra's support/launch.properties to use the Java set in Settings."),
                None => Check::new(name, CheckStatus::Ok, format!("Ghidra runs on the Java in {} (from its launch.properties).", dir.display())),
            },
            GhidraJava::Home { dir, configured: true } => Check::new(name, CheckStatus::Ok, format!("Ghidra runs on the Java in {}.", dir.display())),
            GhidraJava::Home { dir, configured: false } => {
                Check::new(name, CheckStatus::Info, format!("No Java is set for Ghidra, so it runs on JAVA_HOME ({}).", dir.display()))
            }
            GhidraJava::OnPath(p) => Check::new(name, CheckStatus::Info, format!("No Java is set for Ghidra, so it runs on {} from PATH.", p.display())),
            GhidraJava::TooOld { dir, found, needed } => Check::new(
                name,
                CheckStatus::Fail,
                format!("Ghidra runs on Java {found} ({}), which is too old: Ghidra {version} needs Java {needed}.", dir.display()),
            )
            .fix(format!("Install Java {needed} from Settings → Engines (Ghidra's setup brings it), or choose a newer Java folder there.")),
            GhidraJava::Unknown(dir) => Check::new(
                name,
                CheckStatus::Warn,
                format!("The Java in {} can't be read for its version, so it isn't known to be new enough for Ghidra.", dir.display()),
            )
            .fix(fix),
            GhidraJava::NotJava(dir) => {
                Check::new(name, CheckStatus::Warn, format!("The Java folder set for Ghidra ({}) has no bin/java.", dir.display())).fix(fix)
            }
            GhidraJava::Missing => Check::new(name, CheckStatus::Warn, "Ghidra is installed but no Java was found for it.").fix(fix),
        });
    }
    checks
}
/// Start an MCP server over stdio, send `initialize` + `initialized` + `tools/list`, close stdin,
/// and check the answers.
pub fn mcp_self_test(program: &str, args: &[String], timeout: Duration) -> Check {
    let name = "mcp:self-test";
    let reqs = [
        json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "craft-anything-doctor", "version": env!("CARGO_PKG_VERSION")}}}),
        json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"}),
    ];
    let mut input = String::new();
    for r in &reqs {
        input.push_str(&r.to_string());
        input.push('\n');
    }
    let out = match craft_anything_platform::Process::new(program)
        .args(args)
        .stdin_bytes(input.into_bytes())
        .timeout(timeout)
        .stdout_cap(32 * 1024 * 1024)
        .label("craft-anything-cli mcp")
        .run()
    {
        Ok(o) => o,
        Err(e) => {
            return Check::new(name, CheckStatus::Fail, format!("The MCP server didn't answer: {}", e.message))
                .fix(e.remediation.unwrap_or_else(|| "Run this in a terminal to see the error: craft-anything-cli mcp".into()));
        }
    };
    let mut init = None;
    let mut list = None;
    for line in out.stdout_text().lines() {
        let Ok(v) = serde_json::from_str::<Value>(line) else { continue };
        match v.get("id").and_then(Value::as_i64) {
            Some(1) => init = Some(v),
            Some(2) => list = Some(v),
            _ => {}
        }
    }
    let Some(init) = init else {
        return Check::new(name, CheckStatus::Fail, "The MCP server sent no reply to initialize.")
            .fix("Run this in a terminal to see the error: craft-anything-cli mcp");
    };
    let server = init["result"]["serverInfo"]["name"].as_str().unwrap_or_default();
    let protocol = init["result"]["protocolVersion"].as_str().unwrap_or_default();
    if server != "craft-anything" || protocol.is_empty() {
        return Check::new(name, CheckStatus::Fail, format!("Unexpected initialize reply (server {server:?}, protocol {protocol:?})."));
    }
    let tools: Vec<&str> =
        list.as_ref().and_then(|l| l["result"]["tools"].as_array()).map(|a| a.iter().filter_map(|t| t["name"].as_str()).collect()).unwrap_or_default();
    if tools.is_empty() {
        return Check::new(name, CheckStatus::Fail, "The MCP server listed no tools.");
    }
    // The session tool under any name a client may report it by.
    let registry = craft_anything_engine::registry::Registry::with_all_tools();
    let session = craft_anything_engine::tools::session_tools::SESSION_TOOL;
    if !tools.iter().any(|t| registry.canonical(t) == Some(session)) {
        return Check::new(name, CheckStatus::Fail, format!("The MCP server's tool list is missing {session}."));
    }
    Check::new(name, CheckStatus::Ok, format!("MCP server answered (protocol {protocol}, {} tools listed).", tools.len()))
}

#[cfg(test)]
mod duplicate_copy_tests {
    use super::*;

    #[test]
    fn the_same_path_twice_is_one_copy() {
        let path = PathBuf::from("craft-anything-cli");
        assert_eq!(distinct_programs(vec![path.clone(), path.clone()]), [path]);
    }

    #[cfg(unix)]
    #[test]
    fn one_file_reached_through_a_symlinked_folder_is_not_a_second_copy() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("usr-bin");
        std::fs::create_dir(&real).unwrap();
        let name = "craft-anything-cli";
        let program = real.join(name);
        std::fs::write(&program, "").unwrap();
        let link = dir.path().join("bin");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        assert_eq!(distinct_programs(vec![link.join(name), program.clone()]), [link.join(name)]);
    }
}

#[cfg(test)]
mod engine_check_tests {
    use super::*;

    fn ghidra_java(checks: &[Check]) -> Option<&Check> {
        checks.iter().find(|c| c.name == "engine:ghidra-java")
    }

    fn jdk(at: &Path) -> PathBuf {
        std::fs::create_dir_all(at.join("bin")).unwrap();
        std::fs::write(at.join("bin").join(if cfg!(windows) { "java.exe" } else { "java" }), "").unwrap();
        // A version the doctor can read, the way a real JDK's release file says it.
        std::fs::write(at.join("release"), "JAVA_VERSION=\"25.0.1\"\n").unwrap();
        at.to_path_buf()
    }

    #[test]
    fn doctor_names_the_java_ghidra_runs_on() {
        let dir = tempfile::tempdir().unwrap();
        let mut s = craft_anything_engine::Settings::default();
        s.engines.store_dir = Some(dir.path().join("engines"));
        s.engines.only_configured = true;
        assert!(ghidra_java(&engine_checks(&s, None)).is_none(), "nothing to say without Ghidra");

        let ghidra = dir.path().join("ghidra");
        std::fs::create_dir_all(ghidra.join("support")).unwrap();
        std::fs::write(ghidra.join("support").join(if cfg!(windows) { "analyzeHeadless.bat" } else { "analyzeHeadless" }), "").unwrap();
        s.engines.ghidra.install_dir = Some(ghidra.clone());

        // A folder set as Ghidra's Java that has no java in it is a warning, not a working Java.
        let empty = dir.path().join("empty-jdk");
        std::fs::create_dir_all(empty.join("bin")).unwrap();
        s.engines.ghidra.java_home = Some(empty.clone());
        let c = engine_checks(&s, None);
        let check = ghidra_java(&c).expect("a check once Ghidra is found");
        assert_eq!(check.status, CheckStatus::Warn, "{check:?}");
        assert!(check.message.contains("has no bin/java"), "{}", check.message);

        // The Java set for it.
        let set = jdk(&dir.path().join("jdk-25"));
        s.engines.ghidra.java_home = Some(set.clone());
        let c = engine_checks(&s, None);
        let check = ghidra_java(&c).unwrap();
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.message.contains(&set.display().to_string()), "{}", check.message);
        // The other Java tools run on it too, so engine:java finds it.
        assert!(c.iter().any(|x| x.name == "engine:java" && x.status == CheckStatus::Ok), "{c:?}");

        // None set: the JAVA_HOME this program has.
        s.engines.ghidra.java_home = None;
        let inherited = jdk(&dir.path().join("jdk-inherited"));
        let check = ghidra_java(&engine_checks(&s, Some(&inherited))).cloned().unwrap();
        assert_eq!(check.status, CheckStatus::Info);
        assert!(check.message.contains("JAVA_HOME") && check.message.contains(&inherited.display().to_string()), "{}", check.message);

        // JAVA_HOME_OVERRIDE in launch.properties wins over the rest, and doctor says so when it
        // isn't the Java set for Ghidra.
        let over = jdk(&dir.path().join("jdk-override"));
        let props = ghidra.join("support").join("launch.properties");
        std::fs::write(
            &props,
            format!(
                "VMARGS=-Xshare:off
JAVA_HOME_OVERRIDE={}
",
                over.display()
            ),
        )
        .unwrap();
        let check = ghidra_java(&engine_checks(&s, Some(&inherited))).cloned().unwrap();
        assert_eq!(check.status, CheckStatus::Ok, "{check:?}");
        assert!(check.message.contains(&over.display().to_string()), "{}", check.message);
        s.engines.ghidra.java_home = Some(set.clone());
        let check = ghidra_java(&engine_checks(&s, None)).cloned().unwrap();
        assert_eq!(check.status, CheckStatus::Warn, "{check:?}");
        assert!(check.message.contains(&over.display().to_string()) && check.message.contains(&set.display().to_string()), "{}", check.message);
        // Spaces around `=` are allowed, as in any properties file.
        std::fs::write(&props, format!("JAVA_HOME_OVERRIDE = {}\n", over.display())).unwrap();
        let check = ghidra_java(&engine_checks(&s, None)).cloned().unwrap();
        assert!(check.message.contains(&over.display().to_string()), "{}", check.message);
        // An override that names no Java is ignored, as Ghidra's launcher does.
        std::fs::write(
            &props,
            "JAVA_HOME_OVERRIDE=/nowhere
",
        )
        .unwrap();
        let check = ghidra_java(&engine_checks(&s, None)).cloned().unwrap();
        assert_eq!(check.status, CheckStatus::Ok);
        assert!(check.message.contains(&set.display().to_string()), "{}", check.message);
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    fn sh(script: &str) -> Check {
        mcp_self_test("sh", &["-c".to_string(), script.to_string()], Duration::from_secs(5))
    }

    #[test]
    fn self_test_against_fake_servers() {
        let good = r#"cat >/dev/null; echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"2025-06-18","serverInfo":{"name":"craft-anything","version":"0"}}}'; echo '{"jsonrpc":"2.0","id":2,"result":{"tools":[{"name":"core_session_show"}]}}'"#;
        assert_eq!(sh(good).status, CheckStatus::Ok);
        let wrong = r#"echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"x","serverInfo":{"name":"other"}}}'"#;
        assert_eq!(sh(wrong).status, CheckStatus::Fail);
        assert_eq!(sh("echo nonsense").status, CheckStatus::Fail);
        let no_tools = r#"echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":"1","serverInfo":{"name":"craft-anything"}}}'"#;
        assert_eq!(sh(no_tools).status, CheckStatus::Fail);
        let hang = mcp_self_test("sleep", &["30".to_string()], Duration::from_millis(300));
        assert_eq!(hang.status, CheckStatus::Fail);
        assert_eq!(mcp_self_test("/no/such/craft-anything-cli", &[], Duration::from_secs(1)).status, CheckStatus::Fail);
    }
}
