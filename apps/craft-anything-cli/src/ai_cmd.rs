//! `chat` and `ai list|detect|add|models|test`.

use crate::error::{KeyError, UsageError};
use crate::output::Format;
use crate::{Cli, Io, fail, make_engine_in, usage};
use clap::{Args, Subcommand};
use craft_anything_ai::raw::RawLog;
use craft_anything_ai::{AgentEvent, AiHub, BackendConfig, BackendEntry, BackendKind, BackendOptions, Effort};
use craft_anything_evidence::ToolError;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Args)]
pub struct ChatArgs {
    /// The question.
    pub question: String,
    /// File, app or folder to open first.
    #[arg(long)]
    pub target: Option<String>,
    /// Backend name (default: the lead backend).
    #[arg(long)]
    pub backend: Option<String>,
    /// Plain-words answers.
    #[arg(long)]
    pub beginner: bool,
    /// Print the raw stream instead of the answer: one JSON line per message, tool call, tool
    /// result, summary or note, in order, with secrets hidden and long texts cut.
    #[arg(long)]
    pub raw: bool,
}

#[derive(Debug, Subcommand)]
pub enum AiCommand {
    /// Configured backends.
    List,
    /// Look for keys, local servers, agent CLIs and SSH hosts.
    Detect,
    /// Add a backend.
    Add {
        name: String,
        /// anthropic, openai, openrouter, openai_compatible, agent_cli
        #[arg(long)]
        kind: String,
        #[arg(long)]
        model: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        ssh_host: Option<String>,
        /// The agent's program or path (on that SSH host, or on this computer), instead of its
        /// usual name. It is checked before the backend is saved.
        #[arg(long)]
        program: Option<String>,
        /// Read the API key from this environment variable (keys are never taken on the command line).
        #[arg(long)]
        key_env: Option<String>,
        /// Read the API key from stdin.
        #[arg(long)]
        key_stdin: bool,
        /// Talk to this agent app over ACP (`agent_cli` kind; the agent must speak it, e.g. devin).
        #[arg(long)]
        acp: bool,
    },
    /// Remove a backend.
    Remove { name: String },
    /// Show, replace or forget the key saved in the app for an API backend (the key is never printed).
    Key {
        name: String,
        /// Read the new key from this environment variable.
        #[arg(long, conflicts_with_all = ["key_stdin", "forget"])]
        key_env: Option<String>,
        /// Read the new key from stdin.
        #[arg(long, conflicts_with_all = ["key_env", "forget"])]
        key_stdin: bool,
        /// Forget the saved key; the backend stays and the environment key is used again.
        #[arg(long, conflicts_with_all = ["key_env", "key_stdin"])]
        forget: bool,
    },
    /// Turn a backend on again.
    On { name: String },
    /// Turn a backend off: nothing uses it, and it keeps its settings and key.
    Off { name: String },
    /// Set the program an agent app runs, when it's installed where it isn't found (leave the
    /// path out to find it by its usual name again).
    Program { name: String, path: Option<String> },
    /// Set the folder Claude Code keeps its sign-in, settings and sessions in (its
    /// CLAUDE_CONFIG_DIR), so this AI uses another account: a full path or one under `~/`, on the
    /// computer it runs on. Leave the path out for its usual folder.
    Folder { name: String, path: Option<String> },
    /// Set the model an AI uses (Claude Code, Codex: the model it's asked for); leave it out to list
    /// the ones it can use. `default` for Claude Code or Codex passes no model, so it uses the model
    /// its own settings name (which may be a custom model), rather than a built-in default.
    Model {
        name: String,
        model: Option<String>,
        /// OpenCode thinking variant; only those offered by the selected model are accepted.
        #[arg(long, value_parser = ["low", "medium", "high", "xhigh", "max"])]
        thinking: Option<String>,
        /// Use the agent's own default model (OpenCode's default; Claude Code's own settings).
        #[arg(long, conflicts_with_all = ["model", "thinking"])]
        default: bool,
    },
    /// Set how hard a backend thinks: low, medium, high, xhigh or max for the Claude API or Claude
    /// Code; none, minimal, low, medium, high or xhigh for an OpenAI-style API (Gemini: minimal
    /// to high), which is sent no
    /// level until one is set. `default` goes back to the usual; leave it out to see the choices.
    Effort { name: String, level: Option<String> },
    /// List the models a service or server offers, without adding it.
    Models {
        /// anthropic, openai, openrouter, gemini, openai_compatible
        #[arg(long)]
        kind: String,
        /// The server's address (needed for openai_compatible).
        #[arg(long)]
        base_url: Option<String>,
        /// Read the API key from this environment variable.
        #[arg(long)]
        key_env: Option<String>,
        /// Read the API key from stdin.
        #[arg(long)]
        key_stdin: bool,
    },
    /// Show or change an API backend's requests per minute. Zero removes the limit.
    RequestRate { name: String, requests_per_minute: Option<u32> },
    /// Show or choose the tools a builder on an API backend is offered: auto, lean (building only)
    /// or full (every tool). Auto gives a local model the lean list below a 64k window and every
    /// tool from there; a paid service always gets every tool.
    Tools { name: String, list: Option<String> },
    /// Send a tiny request and report latency. With a name it tests that saved backend; without
    /// one, `--kind` (and `--base-url` for openai_compatible) tests a service that isn't added.
    Test {
        name: Option<String>,
        #[arg(long)]
        kind: Option<String>,
        #[arg(long)]
        base_url: Option<String>,
        #[arg(long)]
        model: Option<String>,
        /// Read the API key from this environment variable.
        #[arg(long)]
        key_env: Option<String>,
        /// Read the API key from stdin.
        #[arg(long)]
        key_stdin: bool,
    },
    /// Choose the backend that builds (leave the name out to go back to automatic).
    Builder { name: Option<String> },
    /// Choose the backend that takes a game's own files out after the study, in Deep mode (an API
    /// backend such as one through OpenRouter; leave the name out to turn it off).
    Extractor { name: Option<String> },
}

fn hub(cli: &Cli) -> Result<AiHub, ToolError> {
    let hub = cli.context.hub(make_engine_in(&cli.context, cli.project.as_deref(), cli.deep_for_run())?);
    // Before any command runs, while no session lock is held (#1225).
    if let Err(e) = hub.ensure_session_id() {
        log::warn!("couldn't save the OpenCode Go session id: {e}");
    }
    Ok(hub)
}

/// Headless agent run: stream the answer to stdout, tool activity to stderr.
pub fn chat(io: &mut Io<'_>, cli: &Cli, a: &ChatArgs) -> i32 {
    let hub = match hub(cli) {
        Ok(h) => h,
        Err(e) => return fail(io, &e, cli.format()),
    };
    if let Some(t) = &a.target {
        let abs = match std::path::absolute(t) {
            Ok(p) => p,
            Err(e) => return fail(io, &ToolError::io(t, e), cli.format()),
        };
        if let Err(e) = hub.engine.call("core_target_open", json!({"path": abs}), crate::call_options(cli, &Default::default())) {
            return fail(io, &e, cli.format());
        }
    }
    let mut conv = match hub.start(a.backend.as_deref(), a.beginner) {
        Ok(c) => c,
        Err(e) => return fail(io, &e, cli.format()),
    };
    conv.send(&a.question);
    let mut raw = a.raw.then(|| RawOut::new(io, a.backend.as_deref().unwrap_or("agent"), &a.question));
    // The raw stream is the output: nothing else goes to stdout.
    let jsonl = cli.format() == Format::Jsonl && raw.is_none();
    let quiet = raw.is_some();
    let mut code = 0u8;
    let mut stopped = false;
    loop {
        if cli.context.interrupt.is_set() && !stopped {
            conv.stop();
            stopped = true;
        }
        let events = conv.poll();
        if events.is_empty() {
            if stopped && !conv.is_busy() {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
            continue;
        }
        if let Some(r) = raw.as_mut() {
            r.record(io, &events);
        }
        let mut done = false;
        for ev in events {
            if quiet {
                match &ev {
                    AgentEvent::ConsentNeeded { call_id, .. } => conv.answer_consent(call_id, cli.allow_run),
                    AgentEvent::Error { .. } => code = 1,
                    AgentEvent::TurnDone { .. } => done = true,
                    _ => {}
                }
                continue;
            }
            if jsonl {
                io.line(&serde_json::to_string(&ev).unwrap_or_default());
            }
            match &ev {
                AgentEvent::TextDelta { text } if !jsonl => io.raw(text),
                AgentEvent::Status { text } if !jsonl => errln!(io, "· {text}"),
                AgentEvent::ToolStarted { tool, .. } if !jsonl => errln!(io, "→ {tool}"),
                AgentEvent::ToolFinished { tool, ok, summary, evidence_id, .. } if !jsonl => {
                    let ev = evidence_id.as_deref().map(|e| format!(" [{e}]")).unwrap_or_default();
                    errln!(io, "{} {tool}: {summary}{ev}", if *ok { "✓" } else { "✗" });
                }
                AgentEvent::ConsentNeeded { call_id, title, explanation, .. } => {
                    if !jsonl {
                        errln!(
                            io,
                            "! {title} needs your OK: {explanation} ({})",
                            if cli.allow_run { "allowed by --allow-run" } else { "declined; re-run with --allow-run to allow" }
                        );
                    }
                    conv.answer_consent(call_id, cli.allow_run);
                }
                AgentEvent::Error { message, remediation, log } => {
                    code = 1;
                    if !jsonl {
                        errln!(io, "error: {message}");
                        if let Some(r) = remediation {
                            errln!(io, "fix: {r}");
                        }
                        if let Some(l) = log {
                            errln!(io, "log: {}", l.display());
                        }
                    }
                }
                AgentEvent::TurnDone { backend, input_tokens, output_tokens, tokens_unknown, cost_usd, cost_is_estimate } => {
                    if !jsonl {
                        let cost = cost_usd
                            .map(|c| if *cost_is_estimate { format!(", about ${c:.4} at API prices (an estimate, not a bill)") } else { format!(", ${c:.4}") })
                            .unwrap_or_default();
                        io.raw("\n");
                        let usage = if *tokens_unknown { "token count unknown".into() } else { format!("{input_tokens} in / {output_tokens} out") };
                        errln!(io, "[{backend}: {usage}{cost}]");
                    }
                    done = true;
                }
                _ => {}
            }
        }
        if done {
            break;
        }
    }
    if let Some(r) = raw.as_mut() {
        r.finish(io);
    }
    if stopped { 130 } else { i32::from(code) }
}

/// `chat --raw`: the agent's raw record, printed one settled entry at a time.
struct RawOut {
    log: RawLog,
    /// The first entry not printed yet.
    next: u64,
}

impl RawOut {
    fn new(io: &mut Io<'_>, agent: &str, question: &str) -> Self {
        let mut log = RawLog::new(agent);
        log.record_sent(question);
        let mut r = Self { log, next: 0 };
        r.print(io, false);
        r
    }

    fn record(&mut self, io: &mut Io<'_>, events: &[AgentEvent]) {
        self.log.record(events);
        self.print(io, false);
    }

    /// Print what's left, the reply still open included.
    fn finish(&mut self, io: &mut Io<'_>) {
        self.print(io, true);
    }

    fn print(&mut self, io: &mut Io<'_>, all: bool) {
        let open = if all { None } else { self.log.open() };
        // Entries let go to stay within the caps before they were printed are skipped.
        let mut next = self.next;
        for e in self.log.entries().filter(|e| e.seq >= self.next) {
            if Some(e.seq) == open {
                break;
            }
            io.line(&serde_json::to_string(e).unwrap_or_default());
            next = e.seq.saturating_add(1);
        }
        self.next = next;
    }
}

fn read_key(context: &crate::Context, key_env: &Option<String>, key_stdin: bool) -> Result<Option<String>, KeyError> {
    if let Some(var) = key_env {
        return std::env::var(var).map(Some).map_err(|_| KeyError::EnvNotSet(var.clone()));
    }
    if key_stdin {
        let s = context.read_to_string(64 * 1024).map_err(KeyError::Stdin)?;
        let k = s.trim().to_string();
        return if k.is_empty() { Err(KeyError::EmptyStdin) } else { Ok(Some(k)) };
    }
    Ok(None)
}

fn parse_kind(kind: &str) -> Option<BackendKind> {
    serde_json::from_value(json!(kind)).ok()
}

/// Dispatch AI configuration, discovery and model-selection commands through the shared hub.
/// Render results in the requested format and return an exit status for success or failure.
pub fn ai(io: &mut Io<'_>, cli: &Cli, c: &AiCommand, f: Format) -> i32 {
    let hub = match hub(cli) {
        Ok(h) => h,
        Err(e) => return fail(io, &e, f),
    };
    match c {
        AiCommand::List => {
            let v: Vec<Value> = hub
                .backends()
                .into_iter()
                .map(|b| {
                    let has_key = hub.has_key(&b.name);
                    let mut v = serde_json::to_value(&b).unwrap_or(Value::Null);
                    if let Some(m) = v.as_object_mut() {
                        m.insert("key_stored".into(), json!(has_key));
                    }
                    v
                })
                .collect();
            io.emit(&Value::Array(v), f);
            0
        }
        AiCommand::Detect => {
            let report = cli.context.detect_report(&hub);
            io.emit(&serde_json::to_value(report.found).unwrap_or(Value::Null), f);
            // On stderr, so the list on stdout stays what scripts read.
            for hint in hub.detect_hints() {
                errln!(io, "note: {} {}", hint.message(), hint.remediation());
            }
            for left_out in report.left_out {
                errln!(io, "note: {} The list may be incomplete. Run the command again.", left_out.message());
            }
            0
        }
        AiCommand::Add { name, kind, model, base_url, ssh_host, program, key_env, key_stdin, acp } => {
            let kind: BackendKind = match serde_json::from_value(json!(kind)) {
                Ok(k) => k,
                Err(_) => return usage(io, UsageError::AiKind),
            };
            let key = match read_key(&cli.context, key_env, *key_stdin) {
                Ok(k) => k,
                Err(e) => return usage(io, e),
            };
            // A server by its address with no model named: asked for its models, and one that can chat is used.
            if let (BackendKind::OpenaiCompatible, Some(address), None) = (kind, base_url, model) {
                return match hub.add_server(name, address, None, key) {
                    Ok(model) => {
                        io.emit(&json!({"added": {"name": name, "kind": kind, "model": model, "base_url": address}}), f);
                        0
                    }
                    Err(e) => fail(io, &e, f),
                };
            }
            let model = model.clone().or_else(|| kind.suggested_models().first().map(|m| m.to_string())).unwrap_or_default();
            let cfg = BackendConfig { name: name.clone(), kind, model, base_url: base_url.clone(), ssh_host: ssh_host.clone(), enabled: true };
            let entry =
                BackendEntry { config: cfg.clone(), options: BackendOptions { acp: acp.then_some(true), command: program.clone(), ..Default::default() } };
            match hub.add_backend_with(entry, key) {
                Ok(()) => {
                    io.emit(&json!({"added": cfg}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Remove { name } => match hub.remove_backend(name) {
            Ok(removed) => {
                io.emit(&json!({"removed": removed, "name": name}), f);
                if removed { 0 } else { 1 }
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Key { name, key_env, key_stdin, forget } => {
            if *forget {
                return match hub.remove_backend_key(name) {
                    Ok(()) => {
                        io.emit(&json!({"name": name, "key_saved": false, "changed": "forgotten"}), f);
                        0
                    }
                    Err(e) => fail(io, &e, f),
                };
            }
            if key_env.is_some() || *key_stdin {
                let key = match read_key(&cli.context, key_env, *key_stdin) {
                    Ok(Some(k)) => k,
                    Ok(None) => return usage(io, UsageError::KeyNeeded),
                    Err(e) => return usage(io, e),
                };
                return match hub.set_backend_key(name, &key) {
                    Ok(()) => {
                        io.emit(&json!({"name": name, "key_saved": true, "changed": "replaced"}), f);
                        0
                    }
                    Err(e) => fail(io, &e, f),
                };
            }
            match hub.saved_backend_key(name) {
                Ok(saved) => {
                    io.emit(&json!({"name": name, "key_saved": saved}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::On { name } | AiCommand::Off { name } => {
            let on = matches!(c, AiCommand::On { .. });
            match hub.set_enabled(name, on) {
                Ok(found) => {
                    io.emit(&json!({"name": name, "enabled": on, "found": found}), f);
                    if found { 0 } else { 1 }
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Model { name, model, thinking, default } if *default || thinking.is_some() => {
            let depth = thinking.as_deref().and_then(craft_anything_ai::Effort::parse);
            let model = if *default { None } else { model.clone().or_else(|| hub.options().get(name).and_then(|o| o.cli_model.clone())) };
            // Claude Code keeps no live catalogue, so `--default` is its "no --model" choice:
            // `set_model` clears the override directly instead of a catalogue selection.
            let claude_code = *default
                && hub.backends().iter().any(|b| {
                    b.name == *name && b.kind == BackendKind::AgentCli && craft_anything_ai::cli_agents::adapter_for(&b.model).ids().contains(&"claude-code")
                });
            if claude_code {
                return match hub.set_model(name, craft_anything_ai::anthropic::CLAUDE_CODE_DEFAULT) {
                    Ok(found) => {
                        io.emit(&json!({"name": name, "model": craft_anything_ai::anthropic::CLAUDE_CODE_DEFAULT, "found": found}), f);
                        if found { 0 } else { 1 }
                    }
                    Err(e) => fail(io, &e, f),
                };
            }
            match hub.set_agent_model(name, model.as_deref(), depth) {
                Ok(found) => {
                    io.emit(&json!({"name": name, "model": model, "thinking": depth, "found": found}), f);
                    if found { 0 } else { 1 }
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Model { name, model: None, .. }
            if hub.model_context(name).is_ok_and(|c| {
                c.backend.config.kind == BackendKind::AgentCli && craft_anything_ai::cli_agents::adapter_for(&c.backend.config.model).has_model_catalog()
            }) =>
        {
            match hub.model_context(name).and_then(|c| hub.agent_models(&c)) {
                Ok(models) => {
                    io.emit(&json!({"name": name, "models": models}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Model { name, model: None, .. } => match hub.model_choices(name) {
            Ok(models) => {
                io.emit(&json!({"name": name, "models": models}), f);
                0
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Model { name, model: Some(model), .. } => match hub.set_model(name, model) {
            Ok(found) => {
                io.emit(&json!({"name": name, "model": model.trim(), "found": found}), f);
                if found { 0 } else { 1 }
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Effort { name, level: None } => {
            let Some(b) = hub.backends().into_iter().find(|b| b.name == *name) else {
                return fail(io, &ToolError::invalid(format!("No AI backend named {name:?}")).with_remediation("See `craft-anything-cli ai list`."), f);
            };
            let options = hub.options();
            match craft_anything_ai::effort_levels(&b) {
                [] => fail(
                    io,
                    &ToolError::invalid(format!("{name} doesn't take an effort level."))
                        .with_remediation("Effort is for the Claude API, Claude Code and OpenAI-style APIs."),
                    f,
                ),
                levels => {
                    let effort = craft_anything_ai::effort_in_use(&b, options.get(name)).map_or("default", Effort::as_str);
                    let levels: Vec<&str> = levels.iter().map(|e| e.as_str()).collect();
                    io.emit(&json!({"name": name, "effort": effort, "levels": levels}), f);
                    0
                }
            }
        }
        AiCommand::Effort { name, level: Some(level) } => {
            let effort = match level.trim() {
                "default" => None,
                l => match Effort::parse(l) {
                    Some(e) => Some(e),
                    None => {
                        let e = ToolError::invalid(format!("{l:?} isn't an effort level."))
                            .with_remediation("Use none, minimal, low, medium, high, xhigh, max or default.");
                        return fail(io, &e, f);
                    }
                },
            };
            match hub.set_effort(name, effort) {
                Ok(found) => {
                    io.emit(&json!({"name": name, "effort": effort.map(Effort::as_str), "found": found}), f);
                    if found { 0 } else { 1 }
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::RequestRate { name, requests_per_minute } => {
            let result = match requests_per_minute {
                Some(rate) => hub.set_requests_per_minute(name, *rate),
                None => hub.requests_per_minute(name),
            };
            match result {
                Ok(rate) => {
                    io.emit(&json!({"name": name, "requests_per_minute": rate}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Tools { name, list } => {
            let result = match list.as_deref() {
                Some(text) => match craft_anything_ai::ToolList::parse(text) {
                    Some(list) => hub.set_tool_list(name, list).and_then(|_| hub.tool_list(name)),
                    None => Err(ToolError::invalid(format!("{text:?} isn't a tool list.")).with_remediation("Use auto, lean or full.")),
                },
                None => hub.tool_list(name),
            };
            match result {
                Ok((list, by_window)) => {
                    // What Auto works out to here, so the choice can be made beside it.
                    let auto = if by_window { "lean below a 64k window, full from there" } else { "full" };
                    io.emit(&json!({"name": name, "tools": list.as_str(), "auto": auto}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Program { name, path } => match hub.set_command(name, path.as_deref()) {
            Ok(found) => {
                io.emit(&json!({"name": name, "program": path, "found": found}), f);
                if found { 0 } else { 1 }
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Folder { name, path } => match hub.set_config_dir(name, path.as_deref()) {
            Ok(found) => {
                io.emit(&json!({"name": name, "folder": path, "found": found}), f);
                if found { 0 } else { 1 }
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Builder { name } => match hub.set_role(craft_anything_ai::Role::Builder, name.as_deref()) {
            Ok(()) => {
                io.emit(&json!({"builder": name}), f);
                0
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Extractor { name } => match hub.set_role(craft_anything_ai::Role::Extractor, name.as_deref()) {
            Ok(()) => {
                io.emit(&json!({"extractor": name}), f);
                0
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Models { kind, base_url, key_env, key_stdin } => {
            let Some(kind) = parse_kind(kind) else { return usage(io, UsageError::AiServiceKind) };
            let key = match read_key(&cli.context, key_env, *key_stdin) {
                Ok(k) => k,
                Err(e) => return usage(io, e),
            };
            match hub.list_model_details_at(kind, base_url.as_deref(), key) {
                Ok(details) => {
                    // `models` stays the plain ids; `details` adds what the service said about
                    // each (OpenRouter: free, tool calls, context window).
                    let models: Vec<&str> = details.iter().map(|m| m.id.as_str()).collect();
                    io.emit(&json!({"kind": kind, "models": models, "details": details}), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
        AiCommand::Test { name: Some(name), .. } => match hub.test_backend(name) {
            Ok(r) => {
                io.emit(&serde_json::to_value(r).unwrap_or(Value::Null), f);
                0
            }
            Err(e) => fail(io, &e, f),
        },
        AiCommand::Test { name: None, kind, base_url, model, key_env, key_stdin } => {
            let Some(kind) = kind.as_deref().and_then(parse_kind) else {
                return usage(io, UsageError::AiTestNeedsNameOrKind);
            };
            if kind == BackendKind::OpenaiCompatible && base_url.is_none() {
                return usage(io, UsageError::BaseUrlNeeded);
            }
            let key = match read_key(&cli.context, key_env, *key_stdin) {
                Ok(k) => k,
                Err(e) => return usage(io, e),
            };
            let model = model.clone().or_else(|| kind.suggested_models().first().map(|m| m.to_string())).unwrap_or_default();
            let cfg = BackendConfig { name: "Untitled".into(), kind, model, base_url: base_url.clone(), ssh_host: None, enabled: true };
            match hub.test_config(&cfg, key) {
                Ok(r) => {
                    io.emit(&serde_json::to_value(r).unwrap_or(Value::Null), f);
                    0
                }
                Err(e) => fail(io, &e, f),
            }
        }
    }
}

/// AI reachability checks for `doctor` (bounded; each configured backend once).
pub fn doctor_checks(context: &crate::Context) -> Vec<craft_anything_setup::Check> {
    use craft_anything_setup::{Check, CheckStatus};
    let Ok(engine) = make_engine_in(context, None, None) else { return Vec::new() };
    let hub = context.hub(engine);
    let results = hub.check_reachability();
    if results.is_empty() {
        return vec![Check::new("ai", CheckStatus::Info, "No AI backend is set up (optional).").fix("Run `craft-anything-cli ai detect`, then `ai add`.")];
    }
    results
        .into_iter()
        .map(|(name, r)| match r {
            Ok(ms) => Check::new(format!("ai:{name}"), CheckStatus::Ok, format!("{name} answered in {ms} ms.")),
            Err(why) => Check::new(format!("ai:{name}"), CheckStatus::Warn, format!("{name} isn't reachable: {why}"))
                .fix(format!("Run `craft-anything-cli ai test {name}` for details.")),
        })
        .collect()
}
