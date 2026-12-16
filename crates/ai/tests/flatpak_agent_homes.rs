//! The Flatpak lets the coding agents we start write their own folder under home, and nothing
//! else there (#2891). Every agent we know says where it keeps its state, and both manifests grant
//! exactly the home folders that list names.

use craft_anything_ai::cli_agents::KNOWN;

/// Where an agent keeps its sign-in, sessions and settings on Linux.
enum State {
    /// A folder directly under home, and the variable that moves it, if any.
    Home(&'static str, Option<&'static str>),
    /// Under the XDG folders, which a Flatpak points at the app's own writable ones.
    Xdg,
    /// Claude Code: started with `CLAUDE_CONFIG_DIR` in our data folder (#506).
    OurFolder,
    /// Not yet looked up: nothing is granted for it (a pending line in docs/ROADMAP.md).
    Unchecked,
}

const STATE: &[(&str, State)] = &[
    ("claude-code", State::OurFolder),
    ("codex", State::Home(".codex", Some("CODEX_HOME"))),
    ("copilot", State::Home(".copilot", Some("COPILOT_HOME"))),
    ("grok", State::Home(".grok", Some("GROK_HOME"))),
    ("gemini-cli", State::Home(".gemini", Some("GEMINI_CLI_HOME"))),
    ("antigravity", State::Home(".gemini", Some("ANTIGRAVITY_HOME"))),
    ("opencode", State::Xdg),
    ("hermes", State::Home(".hermes", Some("HERMES_HOME"))),
    ("qwen-code", State::Home(".qwen", Some("QWEN_HOME"))),
    ("goose", State::Xdg),
    ("maki", State::Unchecked),
    ("aider", State::Home(".aider", None)),
    ("dsh", State::Home(".dsh", Some("DSH_HOME"))),
    ("devin", State::Xdg),
    ("kimi-code", State::Home(".kimi-code", Some("KIMI_CODE_HOME"))),
    ("zcode", State::Home(".zcode", None)),
];

const MANIFESTS: [(&str, &str); 2] = [
    ("source", include_str!("../../../packaging/linux/flatpak/ai.storyteller.craft-anything.yml")),
    ("bundle", include_str!("../../../packaging/linux/flatpak/ai.storyteller.craft-anything.bundle.yml")),
];

fn finish_args(manifest: &str) -> Vec<&str> {
    manifest
        .split("finish-args:")
        .nth(1)
        .unwrap_or_default()
        .lines()
        .take_while(|line| line.is_empty() || line.starts_with(' ') || line.starts_with('#'))
        .filter_map(|line| line.trim().strip_prefix("- "))
        .map(|arg| arg.trim_matches(['\'', '"']))
        .collect()
}

fn home_folders() -> std::collections::BTreeSet<&'static str> {
    STATE
        .iter()
        .filter_map(|(_, s)| match s {
            State::Home(dir, _) => Some(*dir),
            _ => None,
        })
        .collect()
}

#[test]
fn every_known_agent_says_where_it_keeps_its_state() {
    for (id, _, name) in KNOWN {
        assert!(STATE.iter().any(|(a, _)| a == id), "{name} ({id}) is missing from STATE: where does it keep its state?");
    }
    for (id, _) in STATE {
        assert!(KNOWN.iter().any(|(k, _, _)| k == id), "{id} is in STATE but not a known agent");
    }
}

#[test]
fn the_flatpak_grants_each_agent_folder_and_keeps_the_rest_of_home_read_only() {
    let wanted: std::collections::BTreeSet<String> = home_folders().iter().map(|d| format!("--filesystem=~/{d}")).collect();
    for (which, manifest) in MANIFESTS {
        let args = finish_args(manifest);
        let granted: std::collections::BTreeSet<String> = args.iter().filter(|a| a.starts_with("--filesystem=~/")).map(|a| a.to_string()).collect();
        assert_eq!(granted, wanted, "the {which} manifest's home folders differ from the agents' folders");
        assert!(args.contains(&"--filesystem=home:ro"), "the {which} manifest no longer reads home");
        for broad in ["--filesystem=home", "--filesystem=home:rw", "--filesystem=host", "--filesystem=~", "--filesystem=~/"] {
            assert!(!args.contains(&broad), "the {which} manifest makes all of home writable: {broad}");
        }
        // Claude Code is redirected to our data folder, so its home folder isn't granted.
        assert!(!args.iter().any(|a| a.starts_with("--filesystem=~/.claude")), "the {which} manifest grants ~/.claude");
    }
    let [(_, source), (_, bundle)] = MANIFESTS;
    assert_eq!(finish_args(source), finish_args(bundle), "source and release permissions must agree");
}

#[test]
fn the_docs_name_each_variable_that_moves_a_granted_folder() {
    let docs = include_str!("../../../docs/releasing.md");
    for (id, state) in STATE {
        if let State::Home(_, Some(var)) = state {
            assert!(docs.contains(var), "docs/releasing.md doesn't say how to grant {id}'s folder when {var} moves it");
        }
    }
    assert!(docs.contains("flatpak override --user --filesystem="), "docs/releasing.md lost the override command");
}
