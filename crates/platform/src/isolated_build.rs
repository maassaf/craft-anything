//! One offline build check on Windows ARM64. The host chooses the runner and the policy;
//! neither the project nor the command can add a grant. See https://learn.microsoft.com/windows/apps/develop/mxc/policy

use crate::{
    Cancel, Output, Process,
    fs::{read_file_capped, read_open_file_capped},
};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use craft_anything_evidence::{ErrorCode, ToolError};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::os::windows::fs::{MetadataExt as _, OpenOptionsExt as _};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

// Microsoft-signed wxc-exec 1.2.0 (ARM64) and the OpenJS Windows ARM64 release of Node 24.22.3.
const RUNNER_HASH: &str = "e068714a4de7d7e1a865cad18b523641e4bd11d383e9bafdd5196b0a094987ac";
const NODE_HASH: &str = "172e320db179ce416fc012b96b9917dacfb442beb081de57c4deaed7b5a24644";

fn unavailable(reason: &str) -> ToolError {
    ToolError::new(ErrorCode::FeatureMissing, format!("The isolated build check is unavailable: {reason}"))
}

fn stage_verified(from: &Path, dest: &Path, expected: &str, max: u64) -> Result<(), ToolError> {
    let bytes = read_file_capped(from, max)?;
    if hex::encode(Sha256::digest(&bytes)) != expected {
        return Err(unavailable(&format!("{} does not match the supported executable.", from.display())));
    }
    // Launch the bytes we verified, not a second lookup beside an operator-supplied path.
    fs::write(dest, bytes).map_err(|e| ToolError::io(dest.display(), e))
}

fn stage_inputs(app: &Path, input: &Path) -> Result<(), ToolError> {
    const OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    const BACKUP_SEMANTICS: u32 = 0x0200_0000;
    const REPARSE_POINT: u32 = 0x400;
    // Hold the directory against renames and inspect opened handles, not a previous path lookup.
    let mut options = fs::OpenOptions::new();
    options.read(true).share_mode(1).custom_flags(OPEN_REPARSE_POINT | BACKUP_SEMANTICS);
    let dir = options.open(app).map_err(|e| ToolError::io(app.display(), e))?;
    let meta = dir.metadata().map_err(|e| ToolError::io(app.display(), e))?;
    if !meta.is_dir() || meta.file_attributes() & REPARSE_POINT != 0 {
        return Err(ToolError::invalid("The isolated build needs an app/ folder that is not a link."));
    }
    // Only the files this check accepts, never a whole project, credentials or dependency caches.
    for name in ["package.json", "index.html", "build.js", "build.mjs", "build.cjs"] {
        let path = app.join(name);
        let mut file = match options.open(&path) {
            Err(e) if name != "package.json" && e.kind() == std::io::ErrorKind::NotFound => continue,
            other => other.map_err(|e| ToolError::io(path.display(), e))?,
        };
        let meta = file.metadata().map_err(|e| ToolError::io(path.display(), e))?;
        if !meta.is_file() || meta.file_attributes() & REPARSE_POINT != 0 {
            return Err(ToolError::invalid(format!("The isolated build needs a regular, unlinked {name}.")));
        }
        let bytes = read_open_file_capped(&mut file, &path, &meta, 16 * 1024 * 1024)?;
        fs::write(input.join(name), bytes).map_err(|e| ToolError::io(name, e))?;
    }
    Ok(())
}

/// Run `node --run build` on a disposable, read-only snapshot. No host shell or uncontained retry.
pub fn check(runner: &Path, app: &Path, limit: Duration, cancel: Cancel) -> Result<Output, ToolError> {
    let start = Instant::now();
    if cancel() {
        return Err(ToolError::cancelled());
    }
    if !runner.is_absolute() {
        return Err(unavailable("Set CRAFT_ANYTHING_ISOLATED_BUILD to the absolute path of wxc-exec.exe."));
    }
    let system = std::env::var("SystemRoot").map_err(|_| unavailable("Missing SystemRoot."))?;
    let programs = std::env::var_os("ProgramFiles").map(PathBuf::from).ok_or_else(|| unavailable("Missing ProgramFiles."))?;
    let temp = tempfile::Builder::new().prefix("craft-check-").tempdir().map_err(|e| ToolError::io("Creating the isolated build folder", e))?;
    let root = temp.path();
    if !root.is_absolute() || root.to_str().is_none() || !Path::new(&system).is_absolute() {
        return Err(unavailable("The system and temporary folders must have absolute Unicode paths."));
    }
    let input = root.join("app");
    let output = root.join("out");
    let scratch = root.join("tmp");
    let cache = root.join("cache");
    let tools = root.join("tools");
    for path in [&input, &output, &scratch, &cache, &tools] {
        fs::create_dir(path).map_err(|e| ToolError::io(path.display(), e))?;
    }
    let exe = root.join("wxc-exec.exe");
    let node = tools.join("node.exe");
    stage_verified(runner, &exe, RUNNER_HASH, 16 * 1024 * 1024)?;
    stage_verified(&programs.join(r"nodejs\node.exe"), &node, NODE_HASH, 128 * 1024 * 1024)?;
    stage_inputs(app, &input)?;

    let cmd = format!(r"{system}\System32\cmd.exe");
    let config = json!({
        "version": "1.0.0",
        "containment": "processcontainer",
        "fallback": {"allowDaclMutation": false},
        "lifecycle": {"destroyOnExit": true, "preservePolicy": false},
        "process": {
            "commandLine": format!("\"{}\" --run build", node.display()),
            "cwd": input,
            "inheritDefaultEnv": false,
            "timeout": limit.as_millis(),
            "env": [
                format!("SystemRoot={system}"), format!("ComSpec={cmd}"),
                format!(r"PATH={};{system}\System32", tools.display()),
                format!("LOCALAPPDATA={}", cache.display()),
                format!("TEMP={}", scratch.display()), format!("TMP={}", scratch.display()),
                format!("CRAFT_BUILD_OUT={}", output.display())
            ]
        },
        "filesystem": {"readonlyPaths": [input, tools, cmd], "readwritePaths": [output, scratch, cache]},
        "network": {"egress": {"default": "deny"}, "ingress": {"default": "deny", "hostLoopback": "deny"}},
        // Node imports USER32 at startup. Allow its own windows, not interaction with the desktop.
        "ui": {"disable": false, "clipboard": "none", "injection": false},
        "processContainer": {"ui": {"isolation": "container", "desktopSystemControl": false, "systemSettings": "none", "ime": false}}
    });
    let encoded = STANDARD.encode(config.to_string());
    let run = |probe: bool| {
        if cancel() {
            return Err(ToolError::cancelled());
        }
        let remaining = limit.saturating_sub(start.elapsed());
        if remaining.is_zero() {
            return Err(ToolError::new(ErrorCode::TimedOut, "The build command timed out.").with_details(json!({"deadline":"wall"})));
        }
        let process = Process::new(&exe)
            .cwd(root)
            .env_clear()
            .env("SystemRoot", &system)
            .env("TEMP", root)
            .env("TMP", root)
            .timeout(remaining)
            .cancel(cancel.clone())
            .stdout_cap(4 * 1024 * 1024)
            .stderr_cap(4 * 1024 * 1024)
            .label("the isolated build check");
        let process = if probe { process.arg("--probe") } else { process };
        process.arg("--config-base64").arg(&encoded).run()
    };
    let probe = run(true)?;
    if !probe.success {
        return Err(unavailable(&probe.end_text()));
    }
    let support: Value = serde_json::from_slice(&probe.stdout).map_err(|_| unavailable("Could not read the isolation check."))?;
    let ui = &support["probes"]["uiCapabilities"];
    let required = [
        "canBlockClipboardRead",
        "canBlockClipboardWrite",
        "canBlockInputInjection",
        "canBlockInputMethodChanges",
        "canBlockExternalUiObjects",
        "canBlockGlobalUiNamespace",
        "canBlockDesktopSwitching",
        "canBlockLogoffOrShutdown",
        "canBlockSystemParameterChanges",
        "canBlockDisplaySettingsChanges",
    ];
    if support["tier"] != "base-container"
        || support["needsDaclAugmentation"] != false
        || support["warnings"] != json!([])
        || required.iter().any(|&key| ui[key] != true)
    {
        return Err(unavailable("This host cannot provide the required isolation without fallback or warnings."));
    }
    let result = run(false)?;
    temp.close().map_err(|e| ToolError::new(ErrorCode::CleanupFailed, format!("Could not remove the isolated build folder: {e}")))?;
    if result.code == Some(-1) {
        return Err(ToolError::new(ErrorCode::ProgramFailed, format!("The isolated build check failed: {}", result.end_text())));
    }
    Ok(result)
}
