//! The person's installed MiniMax Code CLI (`mcode`), driven over ACP (`mcode acp`). Sign-in stays in
//! `mcode login`, or a provider the person added with `mcode provider add`; Craft Anything reads
//! neither.
//!
//! Why ACP: `mcode <message>` opens the interactive terminal interface, and `mcode exec` takes the
//! message in argv and hands a run no tool server. Over ACP the message travels in the session and
//! our server is handed over in `session/new`.
//!
//! What a live run showed (mcode 0.7.10, 2026-12-01): `initialize` lists no auth methods, and
//! `session/new` fails with ACP's `authRequired` (-32000) until someone signs in. Models come only
//! as the session's `model` config option (`m:minimax:MiniMax-M3:v:thinking`, thinking included),
//! set with `session/set_config_option`. Its `permissionMode` starts at `auto`, and a run read,
//! wrote and ran commands without `session/request_permission`, so access is held to a deep build.

use super::*;
use std::path::Path;

/// MiniMax Code's ACP-only adapter. `acp = false` or an SSH host fails closed: the plain runner
/// would open the interactive terminal interface, which has no approval channel back to us.
pub struct MiniMaxCode;

impl AgentAdapter for MiniMaxCode {
    fn ids(&self) -> &'static [&'static str] {
        // The program is `mcode`; a backend saved under that name is this agent too.
        &["minimax-code", "mcode"]
    }

    fn args(&self, _cx: &ArgsCx) -> Vec<String> {
        // The native runner refuses `requires_acp` before it asks for arguments.
        Vec::new()
    }

    fn requires_acp(&self) -> bool {
        true
    }

    fn has_model_catalog(&self) -> bool {
        true
    }

    fn model_catalog(
        &self,
        config: &BackendConfig,
        options: &BackendOptions,
        directory: Option<&Path>,
        stop: &Stop,
    ) -> Result<Vec<models::AgentModel>, ToolError> {
        let metadata = super::super::acp_model_metadata(config, options, directory, stop)?;
        Ok(catalogue(&metadata.config_options))
    }

    fn plain_fallback(&self) -> bool {
        false
    }

    /// Questions reach [`validate_access`](Self::validate_access), which refuses them with a reason.
    fn answers_questions(&self) -> bool {
        true
    }

    /// Only the options are checked here: the model goes to `session/set_config_option`.
    fn validate_model(&self, _config: &BackendConfig, options: &BackendOptions, _directory: Option<&Path>, stop: &Stop) -> Result<(), ToolError> {
        stop.check()?;
        self.validate_options(options)
    }

    /// Extra arguments would land before `acp`; none are passed, and
    /// [`validate_options`](Self::validate_options) refuses them.
    fn acp_options(&self, _options: &BackendOptions, _access: Access) -> Vec<String> {
        Vec::new()
    }

    /// Thinking is part of each model value (`m:minimax:MiniMax-M3:v:thinking`), and only the model
    /// is sent with `session/set_config_option`, so a separate saved thinking depth would be ignored.
    /// ACP startup checks this before the process starts.
    fn validate_options(&self, options: &BackendOptions) -> Result<(), ToolError> {
        if !options.args.is_empty() {
            return Err(ToolError::invalid("Extra MiniMax Code arguments could bypass Craft Anything's approval checks.")
                .with_remediation("Remove this backend's extra arguments. Set its program and model through the backend options instead."));
        }
        if options.cli_thinking.is_some() {
            return Err(ToolError::invalid("MiniMax Code has no separate thinking depth: thinking is part of its model variants.")
                .with_remediation("Choose a model variant instead, such as `m:minimax:MiniMax-M3:v:thinking`."));
        }
        Ok(())
    }

    fn model_in_use(&self, options: Option<&BackendOptions>) -> Option<String> {
        Some(chosen_model(options).unwrap_or_else(|| "MiniMax Code default".into()))
    }

    fn model_choices(&self, config: &BackendConfig, options: &BackendOptions) -> Result<Vec<String>, ToolError> {
        Ok(self.model_catalog(config, options, None, &Stop::default())?.into_iter().map(|model| model.id).collect())
    }

    fn check_tool_server(&self, stop: &CancelToken) -> Result<(), ToolError> {
        cli_can_start(craft_anything_platform::self_cli_path().as_deref(), stop)
    }

    /// MiniMax Code reads, edits and runs commands without asking in its default permission mode,
    /// so Clean room, deep chat and questions promise limits it can't be held to.
    fn validate_access(&self, access: Access) -> Result<(), ToolError> {
        match access {
            Access::Build => Ok(()),
            Access::Analyse | Access::CleanRoomAnalyse | Access::CleanRoomBuild | Access::CleanRoomQuestion | Access::Question => {
                Err(ToolError::invalid("MiniMax Code reads and edits without asking, so a Clean room run, a deep chat, or a question can't hold it back.")
                    .with_remediation("Use a deep build."))
            }
        }
    }

    fn acp_session_config(&self, options: &BackendOptions) -> Vec<(String, String)> {
        chosen_model(Some(options)).map(|model| ("model".to_string(), model)).into_iter().collect()
    }

    fn sign_in_fix(&self) -> Option<String> {
        Some("Sign in with `mcode login` in a terminal (or add a provider with `mcode provider add`), then try again.".into())
    }
}

/// The model the backend names, trimmed; `None` keeps MiniMax Code's own default.
fn chosen_model(options: Option<&BackendOptions>) -> Option<String> {
    options.and_then(|options| options.cli_model.as_deref()).map(str::trim).filter(|model| !model.is_empty()).map(str::to_string)
}

/// The choices of the session's `model` option, in its order. Thinking is part of each value, so
/// none is offered separately.
fn catalogue(config_options: &[Value]) -> Vec<models::AgentModel> {
    let choices = config_options.iter().find(|option| option["id"] == "model").and_then(|option| option["options"].as_array());
    choices
        .into_iter()
        .flatten()
        .filter_map(|choice| {
            let id = choice["value"].as_str().filter(|id| !id.is_empty())?;
            Some(models::AgentModel { id: id.to_string(), name: choice["name"].as_str().unwrap_or(id).to_string(), thinking: Vec::new() })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn minimax_code_is_acp_only_and_registered() {
        let registry = AgentAdapters::built_in();
        let adapter = registry.for_agent("minimax-code");
        assert!(adapter.ids().contains(&"minimax-code"), "registered, not the plain adapter");
        assert!(registry.for_agent("mcode").ids().contains(&"minimax-code"), "the program's name finds it too");
        assert!(adapter.requires_acp() && !adapter.plain_fallback() && adapter.answers_questions());
        assert_eq!(super::super::acp::acp_args("minimax-code"), Some(&["acp"][..]));
        assert_eq!(super::super::acp::acp_args("mcode"), Some(&["acp"][..]), "a backend saved as `mcode` starts over ACP too");
        // The model goes by session option, never as a flag before `acp`.
        assert!(super::super::acp::model_args("minimax-code", Some("m:minimax:MiniMax-M3:v:")).is_empty());
        assert_eq!(super::super::program_for("minimax-code"), "mcode");
    }

    #[test]
    fn only_a_deep_build_is_allowed() {
        assert!(MiniMaxCode.validate_access(Access::Build).is_ok());
        for access in [Access::Analyse, Access::CleanRoomAnalyse, Access::CleanRoomBuild, Access::CleanRoomQuestion, Access::Question] {
            let error = MiniMaxCode.validate_access(access).expect_err("only a deep build");
            assert!(error.remediation.as_deref().is_some_and(|fix| fix.contains("deep build")));
        }
    }

    #[test]
    fn the_catalogue_is_the_sessions_model_option() {
        let options = [
            json!({"id": "permissionMode", "options": [{"value": "auto", "name": "Auto"}]}),
            json!({"id": "model", "options": [
                {"value": "m:minimax:MiniMax-M3:v:", "name": "M3"},
                {"value": "m:minimax:MiniMax-M3:v:thinking", "name": "M3 · thinking"},
                {"value": "", "name": "No id"},
            ]}),
        ];
        let ids: Vec<String> = catalogue(&options).into_iter().map(|m| m.id).collect();
        assert_eq!(ids, ["m:minimax:MiniMax-M3:v:", "m:minimax:MiniMax-M3:v:thinking"]);
        assert!(catalogue(&[]).is_empty());
    }

    #[test]
    fn a_separate_thinking_selection_is_refused() {
        let config = BackendConfig { name: "MiniMax Code".into(), kind: crate::BackendKind::AgentCli, model: "minimax-code".into(), base_url: None, ssh_host: None, enabled: true };
        let model = BackendOptions { cli_model: Some("m:minimax:MiniMax-M3:v:thinking".into()), ..Default::default() };
        assert!(MiniMaxCode.validate_model(&config, &model, None, &Stop::default()).is_ok());
        let thinking = BackendOptions { cli_thinking: Some(crate::Effort::High), ..model.clone() };
        let error = MiniMaxCode.validate_model(&config, &thinking, None, &Stop::default()).expect_err("thinking is a model variant");
        assert!(error.remediation.as_deref().is_some_and(|fix| fix.contains("model variant")));

        assert!(MiniMaxCode.validate_options(&model).is_ok(), "a model variant alone is accepted");
        assert!(MiniMaxCode.validate_options(&thinking).is_err(), "saved thinking is refused for ACP startup");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("mcode");
            // Records that it was started, then exits.
            std::fs::write(&program, "#!/bin/sh\nprintf started > \"$(dirname \"$0\")/started\"\n").unwrap();
            std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
            let started = dir.path().join("started");
            let thinking = BackendOptions {
                command: Some(program.display().to_string()),
                cli_model: Some("m:minimax:MiniMax-M3:v:thinking".into()),
                cli_thinking: Some(crate::Effort::High),
                ..Default::default()
            };
            let mut spec = CliSpec::new(config, thinking, false, None);
            spec.deep = true;
            spec.project = Some(dir.path().to_path_buf());
            spec.builder = Some(super::super::super::Builder { investigation: None, inbox: dir.path().to_path_buf() });
            let mut c = super::super::super::acp_for(&spec).expect("MiniMax Code goes over ACP");
            c.send("Build the page.");
            let events = finish(&mut c);
            assert!(events.iter().any(|e| matches!(e, AgentEvent::Error { message, .. } if message.contains("no separate thinking depth"))), "{events:?}");
            assert!(!started.exists(), "refused before mcode starts");

            spec.options.cli_thinking = None;
            let mut c = super::super::super::acp_for(&spec).expect("MiniMax Code goes over ACP");
            c.send("Build the page.");
            finish(&mut c);
            assert!(started.exists(), "a model variant with cli_thinking None still starts mcode");
        }
    }

    #[test]
    fn nothing_before_acp_and_saved_extra_arguments_are_refused() {
        let defaults = BackendOptions::default();
        assert!(MiniMaxCode.acp_options(&defaults, Access::Build).is_empty());
        let options = BackendOptions { cli_model: Some("m:minimax:MiniMax-M3:v:".into()), args: vec!["--yolo".into()], ..Default::default() };
        // Saved extra arguments are refused and never copied in front of `acp`.
        let refused = MiniMaxCode.validate_options(&options).expect_err("extra arguments are refused");
        assert!(refused.message.contains("approval"), "{}", refused.message);
        assert!(MiniMaxCode.acp_options(&options, Access::Build).is_empty());
    }

    fn finish(c: &mut dyn Conversation) -> Vec<AgentEvent> {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        let mut all = Vec::new();
        while !all.iter().any(|e| matches!(e, AgentEvent::TurnDone { .. })) {
            assert!(std::time::Instant::now() < deadline, "no TurnDone: {all:?}");
            all.extend(c.poll());
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        all
    }

    /// A stand-in `mcode acp` answering the way 0.7.10 does: no auth methods, models only as the
    /// `model` config option, then the turn. A deep build sends nothing but `acp` in argv, our
    /// server in `session/new`, and the chosen model before the prompt.
    #[cfg(unix)]
    #[test]
    fn a_deep_build_runs_mcode_acp_with_our_server_and_the_model_before_the_prompt() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let inbox = dir.path().join("inbox");
        std::fs::create_dir_all(&inbox).unwrap();
        let program = dir.path().join("mcode");
        let script = r#"#!/bin/sh
d=$(dirname "$0")
printf '%s\n' "$@" > "$d/argv"
IFS= read -r line; printf '%s\n' "$line" >> "$d/requests"
echo '{"jsonrpc":"2.0","id":1,"result":{"protocolVersion":1,"agentCapabilities":{"loadSession":true}}}'
IFS= read -r line; printf '%s\n' "$line" >> "$d/requests"
echo '{"jsonrpc":"2.0","id":2,"result":{"sessionId":"m-1","configOptions":[{"id":"model","currentValue":"m:minimax:MiniMax-M3:v:thinking","options":[{"value":"m:minimax:MiniMax-M3:v:","name":"M3"}]}]}}'
IFS= read -r line; printf '%s\n' "$line" >> "$d/requests"
echo '{"jsonrpc":"2.0","id":3,"result":{"configOptions":[{"id":"model","currentValue":"m:minimax:MiniMax-M3:v:"}]}}'
IFS= read -r line; printf '%s\n' "$line" >> "$d/requests"
echo '{"jsonrpc":"2.0","method":"session/update","params":{"sessionId":"m-1","update":{"sessionUpdate":"agent_message_chunk","content":{"type":"text","text":"Built it."}}}}'
echo '{"jsonrpc":"2.0","id":4,"result":{"stopReason":"end_turn"}}'
"#;
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let config = BackendConfig {
            name: "MiniMax Code".into(),
            kind: crate::BackendKind::AgentCli,
            model: "minimax-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        };
        let options = BackendOptions { command: Some(program.display().to_string()), cli_model: Some("m:minimax:MiniMax-M3:v:".into()), ..Default::default() };
        let mut spec = CliSpec::new(config, options, false, None);
        spec.deep = true;
        spec.project = Some(dir.path().to_path_buf());
        spec.builder = Some(super::super::super::Builder { investigation: None, inbox });
        let mut c = super::super::super::acp_for(&spec).expect("MiniMax Code goes over ACP by default");
        c.send("Build the page.");
        let events = finish(&mut c);
        assert!(!events.iter().any(|e| matches!(e, AgentEvent::Error { .. })), "{events:?}");
        assert!(events.iter().any(|e| matches!(e, AgentEvent::TextDelta { text } if text == "Built it.")), "{events:?}");

        assert_eq!(std::fs::read_to_string(dir.path().join("argv")).unwrap(), "acp\n");
        let requests: Vec<Value> = std::fs::read_to_string(dir.path().join("requests")).unwrap().lines().map(|l| serde_json::from_str(l).unwrap()).collect();
        let methods: Vec<&str> = requests.iter().map(|r| r["method"].as_str().unwrap_or_default()).collect();
        assert_eq!(methods, ["initialize", "session/new", "session/set_config_option", "session/prompt"]);
        assert_eq!(requests[1]["params"]["mcpServers"][0]["name"], MCP_NAME);
        assert_eq!(requests[2]["params"], json!({"sessionId": "m-1", "configId": "model", "value": "m:minimax:MiniMax-M3:v:"}));
    }
}
