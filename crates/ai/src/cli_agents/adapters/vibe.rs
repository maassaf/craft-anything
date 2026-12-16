//! Mistral Vibe (`vibe -p`). Programmatic mode: `-p` with no text reads the message from stdin,
//! `--prompt-file PATH` takes it from a file, `--output streaming` writes one JSON value per
//! line, `--auto-approve` lets a builder run unattended, `--resume <uuid>` continues a saved
//! session, and `--max-price <usd>` caps what a run may spend.
//!
//! Vibe reads MCP servers from its `config.toml` files (user `~/.vibe/config.toml`, project
//! `.vibe/config.toml`), where `craft-anything-cli setup` registers ours; a `-p` run's own
//! arguments name no server, so a build relies on that registration (checked before it starts).

use super::*;

pub struct Vibe;

impl AgentAdapter for Vibe {
    fn ids(&self) -> &'static [&'static str] {
        &["vibe", "mistral-vibe"]
    }

    fn args(&self, cx: &ArgsCx) -> Vec<String> {
        let mut a = vec!["--output".into(), "streaming".into()];
        // A builder works unattended: without --auto-approve, a tool call that would ask for
        // approval is denied — which is what a question wants, so only a builder gets the flag.
        if cx.builder {
            a.push("--auto-approve".into());
        }
        if let Some(m) = &cx.options.cli_model {
            a.extend(["--model".into(), m.clone()]);
        }
        if let Some(t) = cx.options.cli_thinking {
            a.extend(["--thinking".into(), t.as_str().into()]);
        }
        a.extend(cx.options.args.iter().cloned());
        if let Some(r) = cx.resume {
            a.extend(["--resume".into(), r.into()]);
        }
        // The message: from a file when the runner wrote one (local runs), else `-p` reads it
        // from stdin (also over SSH, where no file is written).
        match cx.message_file {
            Some(f) => a.extend(["--prompt-file".into(), f.display().to_string()]),
            None => a.push("-p".into()),
        }
        a
    }

    /// `-p` with no text reads the message from stdin, so a long one can't pass Windows'
    /// command-line limit (os error 206, #402).
    fn prompt_on_stdin(&self) -> bool {
        true
    }

    /// `--prompt-file` takes the message from a file when the runner wrote one.
    fn reads_message_file(&self) -> bool {
        true
    }

    fn stdin_text(&self, preamble: &str, prompt: &str) -> String {
        format!("{preamble}{prompt}")
    }

    fn required_flags(&self) -> (&'static [&'static str], &'static [&'static str]) {
        (&["--help"], &["--prompt", "--output", "--auto-approve", "--resume"])
    }

    /// `vibe <prompt>` without `-p` opens the interactive app, so a failed flag check must not
    /// fall back to the plain adapter (#199).
    fn plain_fallback(&self) -> bool {
        false
    }

    fn missing_flags_error(&self) -> Option<(&'static str, &'static str)> {
        Some((
            "This Vibe's `--help` doesn't list --prompt/--output, so it is too old for scripted runs.",
            "Update Vibe (`pip install -U mistral-vibe`, or `uv tool upgrade mistral-vibe`) and try again.",
        ))
    }

    /// `--resume <uuid>` continues a saved session.
    fn resumes(&self) -> bool {
        true
    }

    /// A question runs without `--auto-approve`, so a tool call that would ask is denied, and
    /// with no `--resume`, so the builder's session is left unchanged.
    fn answers_questions(&self) -> bool {
        true
    }

    /// The run's cost cap (R5.3): `--max-price` stops the run once it has spent this much.
    fn budget_args(&self, usd: f64) -> Option<Vec<String>> {
        Some(vec!["--max-price".into(), format!("{usd:.2}")])
    }

    /// The tool server comes from the person's own `~/.vibe/config.toml` (written by `setup`), so
    /// what a build needs from this computer is the helper that file names.
    fn check_tool_server(&self, stop: &CancelToken) -> Result<(), ToolError> {
        cli_can_start(craft_anything_platform::self_cli_path().as_deref(), stop)
    }

    /// `~/.vibe` (or `$VIBE_HOME`) holds Vibe's sign-in, settings and sessions.
    fn folder_var(&self) -> Option<&'static str> {
        Some("VIBE_HOME")
    }

    /// One JSON value per line from `--output streaming`. The exact schema is still to be checked
    /// against a live run; this reads the shapes Vibe documents (messages with `content` parts,
    /// `tool_call`/`tool_result`, a closing `result`, and a `usage` object) and ignores the rest.
    fn parse(&self, p: &mut StreamParser, v: &Value) -> Vec<AgentEvent> {
        let mut events = Vec::new();
        if p.run_session.is_none() {
            for key in ["session_id", "sessionId"] {
                if let Some(id) = v.get(key).and_then(Value::as_str).filter(|s| !s.is_empty()) {
                    p.run_session = Some(id.to_string());
                    break;
                }
            }
        }
        match v.get("type").and_then(Value::as_str) {
            Some("text") => {
                if let Some(t) = v.get("text").and_then(Value::as_str) {
                    events.push(AgentEvent::TextDelta { text: t.to_string() });
                }
            }
            Some("tool_call") | Some("tool_use") => {
                let id = v.get("id").and_then(Value::as_str).unwrap_or_default().to_string();
                let name = v.get("name").or_else(|| v.get("function").and_then(|f| f.get("name"))).and_then(Value::as_str).unwrap_or_default();
                let input = v.get("input").or_else(|| v.get("arguments")).cloned().unwrap_or(Value::Null);
                if !id.is_empty() && !p.tool_names.contains_key(&id) {
                    events.push(p.started(&id, name, input));
                }
            }
            Some("tool_result") | Some("tool_use_result") => {
                let id = v.get("tool_call_id").or_else(|| v.get("id")).and_then(Value::as_str).unwrap_or_default();
                let ok = v.get("is_error").and_then(Value::as_bool) != Some(true);
                let content = v.get("content").cloned().unwrap_or(Value::Null);
                events.push(p.finished(&id, ok, &content_text(&content)));
            }
            Some("result") | Some("done") | Some("turn_end") => p.saw_result = true,
            _ => {}
        }
        // A plain message: an assistant text, or a content list of the parts above.
        if let Some(text) = v.get("content").and_then(Value::as_str)
            && v.get("role").and_then(Value::as_str) == Some("assistant")
        {
            events.push(AgentEvent::TextDelta { text: text.to_string() });
        }
        if let Some(parts) = v.get("content").and_then(Value::as_array) {
            for part in parts {
                events.extend(self.parse(p, part));
            }
        }
        // Usage and cost, wherever this line carries them.
        if let Some(u) = v.get("usage") {
            let inp = u.get("input_tokens").or_else(|| u.get("prompt_tokens")).and_then(Value::as_u64).unwrap_or(0);
            let out = u.get("output_tokens").or_else(|| u.get("completion_tokens")).and_then(Value::as_u64).unwrap_or(0);
            if inp + out > 0 {
                p.usage_reported = true;
                p.input_tokens = p.input_tokens.saturating_add(inp);
                p.output_tokens = p.output_tokens.saturating_add(out);
            }
            if let Some(c) = u.get("cost_usd").or_else(|| u.get("cost")).and_then(Value::as_f64).filter(|c| c.is_finite() && *c >= 0.0) {
                p.cost_usd = Some(p.cost_usd.unwrap_or(0.0) + c);
            }
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(builder: bool, options: &BackendOptions, resume: Option<&str>, message_file: Option<&Path>) -> Vec<String> {
        let mcp = McpCommand { command: "craft-anything-cli".into(), args: vec!["mcp".into()], notes: None };
        Vibe.args(&ArgsCx {
            options,
            prompt: "make a game",
            preamble: "PRE ",
            mcp: &mcp,
            resume,
            builder,
            reads_checked: false,
            question: false,
            message_file,
            run_dir: None,
        })
    }

    #[test]
    fn programmatic_mode_reads_the_message_from_stdin_or_a_file() {
        assert_eq!(args(false, &BackendOptions::default(), None, None), ["--output", "streaming", "-p"]);
        let builder = BackendOptions {
            cli_model: Some("devstral-latest".into()),
            cli_thinking: Some(crate::Effort::High),
            args: vec!["--max-turns".into(), "50".into()],
            ..Default::default()
        };
        assert_eq!(
            args(true, &builder, Some("0192f4c2-1234-7abc-8def-0123456789ab"), None),
            [
                "--output",
                "streaming",
                "--auto-approve",
                "--model",
                "devstral-latest",
                "--thinking",
                "high",
                "--max-turns",
                "50",
                "--resume",
                "0192f4c2-1234-7abc-8def-0123456789ab",
                "-p"
            ]
        );
        let file = Path::new("C:\\temp\\craft-anything-message-1.txt");
        assert_eq!(args(false, &BackendOptions::default(), None, Some(file)).last().map(String::as_str), Some("C:\\temp\\craft-anything-message-1.txt"));
        assert!(Vibe.prompt_on_stdin() && Vibe.reads_message_file());
        assert_eq!(Vibe.stdin_text("PRE ", "make a game"), "PRE make a game");
        assert!(Vibe.resumes() && Vibe.answers_questions());
        assert_eq!(Vibe.budget_args(1.5), Some(vec!["--max-price".to_string(), "1.50".to_string()]));
        assert_eq!(Vibe.required_flags(), (&["--help"][..], &["--prompt", "--output", "--auto-approve", "--resume"][..]));
        assert!(!Vibe.plain_fallback());
        assert_eq!(Vibe.folder_var(), Some("VIBE_HOME"));
        assert!(AgentAdapters::built_in().for_agent("vibe").ids().contains(&"vibe"), "registered, not the plain adapter");
        assert!(AgentAdapters::built_in().for_agent("mistral-vibe").ids().contains(&"vibe"), "its alias too");
    }

    #[test]
    fn streaming_lines_become_events_and_usage() {
        let mut p = StreamParser::new(Arc::new(Vibe));
        let lines = [
            json!({"type": "session", "session_id": "0192f4c2-1234-7abc-8def-0123456789ab"}),
            json!({"role": "assistant", "content": [{"type": "text", "text": "Built a page"}]}),
            json!({"type": "tool_call", "id": "call_1", "name": "mcp__craft-anything__web_site_open", "input": {"url": "https://example.com"}}),
            json!({"type": "tool_result", "tool_call_id": "call_1", "content": "ok"}),
            json!({"type": "result", "usage": {"input_tokens": 10, "output_tokens": 5, "cost_usd": 0.01}}),
        ];
        let events: Vec<_> = lines.iter().flat_map(|v| p.line(&v.to_string())).collect();
        assert_eq!(p.run_session.as_deref(), Some("0192f4c2-1234-7abc-8def-0123456789ab"));
        assert!(
            matches!(events.as_slice(), [AgentEvent::TextDelta { text }, AgentEvent::ToolStarted { .. }, AgentEvent::ToolFinished { ok: true, .. }] if text == "Built a page")
        );
        assert_eq!((p.input_tokens, p.output_tokens), (10, 5));
        assert_eq!(p.cost_usd, Some(0.01));
        assert!(p.saw_result);
    }
}
