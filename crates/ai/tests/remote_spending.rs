//! R5.3: a remote build asks the agent on the other computer what it is billed to, with the same
//! status check a local one uses. A fake `ssh` on the child's PATH proves the command, its folder
//! and the answer's parsing without a real host.

#![cfg(unix)]

use craft_anything_ai::cli_agents::AgentAdapters;
use craft_anything_ai::{BackendOptions, Billing};

const CHILD: &str = "CRAFT_TEST_REMOTE_SPENDING_CHILD";
const FOLDER: &str = "/remote/account";

#[test]
fn remote_sign_in_reads_through_ssh_and_keeps_the_chosen_folder() {
    if std::env::var_os(CHILD).is_some() {
        let options = BackendOptions { config_dir: std::env::var("CRAFT_TEST_REMOTE_FOLDER").ok(), ..Default::default() };
        let adapters = AgentAdapters::built_in();
        let claude = adapters.for_agent("claude-code").remote_sign_in("box", "claude", &options, None).expect("a Claude Code status through ssh");
        assert_eq!(claude.billing, Some(Billing::ApiKey));
        assert_eq!(claude.account.as_deref(), Some("someone@example.com"));
        let codex = adapters.for_agent("codex").remote_sign_in("box", "codex", &options, None).expect("a Codex status through ssh");
        assert_eq!(codex.billing, Some(Billing::ApiKey));
        let other = adapters.for_agent("codex").remote_sign_in("box-other", "codex", &options, None);
        assert!(other.is_none(), "another provider's status doesn't describe this build's billing");
        return;
    }

    use std::os::unix::fs::PermissionsExt as _;
    let dir = tempfile::tempdir().unwrap();
    let ssh = dir.path().join("ssh");
    std::fs::write(
        &ssh,
        r#"#!/bin/sh
case "$*" in
  *config.toml*)
    case "$*" in
      *box-other*) printf '%s\n' 'model_provider = "proxy"' ;;
      *) printf '%s\n' 'model_provider = "openai"' ;;
    esac
    ;;
  *"auth status --json"*)
    case "$*" in
      *"CLAUDE_CONFIG_DIR=$CRAFT_EXPECTED_FOLDER"*) ;;
      *) echo "the chosen folder did not reach the remote check: $*" >&2; exit 7 ;;
    esac
    printf '%s\n' 'warning: self-signed certificate' '{"loggedIn":true,"authMethod":"api_key","apiProvider":"firstParty","email":"someone@example.com"}'
    ;;
  *"login status"*)
    printf '%s\n' 'Logged in using an API key'
    ;;
  *)
    echo "unexpected remote command: $*" >&2
    exit 8
    ;;
esac
"#,
    )
    .unwrap();
    std::fs::set_permissions(&ssh, std::fs::Permissions::from_mode(0o755)).unwrap();
    let path = format!("{}:{}", dir.path().display(), std::env::var("PATH").unwrap_or_default());
    let child = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "remote_sign_in_reads_through_ssh_and_keeps_the_chosen_folder", "--nocapture"])
        .env("PATH", path)
        .env(CHILD, "1")
        .env("CRAFT_EXPECTED_FOLDER", FOLDER)
        .env("CRAFT_TEST_REMOTE_FOLDER", FOLDER)
        .output()
        .unwrap();
    assert!(
        child.status.success(),
        "the child test failed\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&child.stdout),
        String::from_utf8_lossy(&child.stderr)
    );
}
