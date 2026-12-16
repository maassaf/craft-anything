//! Antigravity (`agy`), driven over ACP (`agy acp`).
//!
//! Why ACP and not `agy -p`: `agy -p` (`--output-format stream-json -p`) violates Google's
//! consumer Terms of Service when wrapped inside third-party agent loops (#929), and has no
//! channel for Craft Anything's MCP server or per-action approval prompts. Over ACP (`agy acp`),
//! messages travel in the session, our MCP server is passed in `session/new`, `mode` is pinned to
//! `"default"` so edits and commands ask via `session/request_permission`, and any `cli_model`
//! override is applied through `session/set_config_option`.

use super::*;

/// Antigravity's ACP-only adapter (`agy acp`). `acp = false` or an SSH host fails closed rather
/// than falling back to `agy -p` or an interactive terminal.
pub struct Antigravity;

impl AgentAdapter for Antigravity {
    fn ids(&self) -> &'static [&'static str] {
        &["antigravity", "agy"]
    }

    fn args(&self, _cx: &ArgsCx) -> Vec<String> {
        // The native runner refuses `requires_acp` before asking for arguments.
        Vec::new()
    }

    fn requires_acp(&self) -> bool {
        true
    }

    fn plain_fallback(&self) -> bool {
        false
    }

    fn answers_questions(&self) -> bool {
        false
    }

    fn required_flags(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&["--help"], &["acp"])
    }

    fn resumes(&self) -> bool {
        true
    }

    fn check_tool_server(&self, stop: &CancelToken) -> Result<(), ToolError> {
        cli_can_start(craft_anything_platform::self_cli_path().as_deref(), stop)
    }

    fn acp_options(&self, _options: &BackendOptions, _access: Access) -> Vec<String> {
        Vec::new()
    }

    fn acp_session_config(&self, options: &BackendOptions) -> Vec<(String, String)> {
        // Pin ACP mode to "default" so edits and commands go through `session/request_permission`
        // even if the user's saved Antigravity settings default to `accept-edits` or `auto`.
        let mut config = vec![("mode".to_string(), "default".to_string())];
        if let Some(model) = options.cli_model.as_deref().map(str::trim).filter(|m| !m.is_empty()) {
            config.push(("model".to_string(), model.to_string()));
        }
        config
    }

    fn validate_options(&self, options: &BackendOptions) -> Result<(), ToolError> {
        if options.args.is_empty() {
            Ok(())
        } else {
            Err(ToolError::invalid("Extra Antigravity arguments could bypass Craft Anything's approval checks.")
                .with_remediation("Remove this backend's extra arguments. Set its program and model through the backend options instead."))
        }
    }

    fn validate_access(&self, access: Access) -> Result<(), ToolError> {
        match access {
            Access::Build => Ok(()),
            Access::Analyse | Access::CleanRoomAnalyse | Access::CleanRoomBuild | Access::CleanRoomQuestion | Access::Question => Err(ToolError::invalid(
                "Antigravity ACP runs in Deep build mode only; Clean room, deep chat, and questions cannot restrict its built-in file tools.",
            )
            .with_remediation("Use a deep build with Antigravity.")),
        }
    }

    fn sign_in_fix(&self) -> Option<String> {
        Some(
            "Sign in with `agy login` (or `agy acp --login` on older ACP releases) in a terminal, then try again. Antigravity keeps the sign-in; Craft Anything never sees it."
                .into(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn antigravity_is_acp_only_and_registered() {
        let registry = AgentAdapters::built_in();
        let adapter = registry.for_agent("antigravity");
        assert!(adapter.ids().contains(&"antigravity"));
        assert!(registry.for_agent("agy").ids().contains(&"antigravity"));
        assert!(adapter.requires_acp() && !adapter.plain_fallback() && !adapter.answers_questions() && adapter.resumes());
        assert_eq!(adapter.required_flags(), (&["--help"][..], &["acp"][..]));
        assert!(!adapter.acp_mcp_stdio_type());
    }

    #[test]
    fn antigravity_pins_default_mode_and_applies_cli_model_in_session_config() {
        assert_eq!(Antigravity.acp_session_config(&BackendOptions::default()), vec![("mode".to_string(), "default".to_string())]);
        let with_model = BackendOptions { cli_model: Some("gemini-4-hydrogen".into()), ..Default::default() };
        assert_eq!(
            Antigravity.acp_session_config(&with_model),
            vec![("mode".to_string(), "default".to_string()), ("model".to_string(), "gemini-4-hydrogen".to_string())]
        );
    }

    #[test]
    fn antigravity_refuses_extra_args_and_non_build_access() {
        let with_args = BackendOptions { args: vec!["--dangerously-skip-permissions".into()], ..Default::default() };
        assert!(Antigravity.validate_options(&with_args).is_err());
        assert!(Antigravity.validate_options(&BackendOptions::default()).is_ok());
        assert!(Antigravity.validate_access(Access::Build).is_ok());
        assert!(Antigravity.validate_access(Access::CleanRoomBuild).is_err());
        assert!(Antigravity.validate_access(Access::Question).is_err());
    }
}
