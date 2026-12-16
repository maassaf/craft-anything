//! Exercise the real exit-save path in a child whose global config directory is isolated.

use craft_anything_ai::{AiConfig, AiHub, BackendConfig, BackendEntry, BackendKind, BackendOptions, Effort, KeyStore};
use craft_anything_engine::{Engine, Mode, Session, Settings};
use craft_anything_platform::process::Process;
use craft_anything_ui_egui::CraftApp;
use eframe::App;
use std::{sync::Arc, time::Duration};

/// Closing with pending app edits must preserve an AI selection committed since the app snapshot.
#[test]
fn exit_save_preserves_latest_ai_and_pending_app_settings() {
    const CHILD: &str = "CRAFT_ANYTHING_EXIT_SAVE_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        for busy in ["false", "true"] {
            let dir = tempfile::tempdir().unwrap();
            Process::new(std::env::current_exe().unwrap())
                .args(["--exact", "exit_save_preserves_latest_ai_and_pending_app_settings", "--nocapture"])
                .env(CHILD, dir.path())
                .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
                .env("CRAFT_ANYTHING_EXIT_SAVE_BUSY", busy)
                .timeout(Duration::from_secs(30))
                .run_checked()
                .unwrap();
        }
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    assert_eq!(Settings::path(), dir.join("config.toml"));
    let engine = Arc::new(Engine::new(Session::isolated(&dir)));
    let hub = Arc::new(AiHub::with_stores(engine.clone(), Settings::path(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut entry = BackendEntry {
        config: BackendConfig { name: "OpenCode".into(), kind: BackendKind::AgentCli, model: "opencode".into(), base_url: None, ssh_host: None, enabled: true },
        options: BackendOptions { cli_model: Some("test/old".into()), cli_thinking: Some(Effort::Low), ..Default::default() },
    };
    hub.add_backend_with(entry.clone(), None).unwrap();
    let mut app = CraftApp::new(engine.clone(), hub.clone());
    app.settings.mode = Mode::Experienced;
    app.settings.language = "de".into();
    app.settings_changed();

    // Commit the newer selection through the hub, leaving the app's AI snapshot stale.
    entry.options.cli_model = Some("test/new".into());
    entry.options.cli_thinking = Some(Effort::Max);
    hub.add_backend_with(entry.clone(), None).unwrap();
    let mut latest_ai = engine.session().settings.ai.clone();
    assert_ne!(app.settings.ai, latest_ai);
    if std::env::var("CRAFT_ANYTHING_EXIT_SAVE_BUSY").as_deref() == Ok("true") {
        // A long tool holds the session until after shutdown returns, then commits newer AI data.
        entry.options.cli_model = Some("test/final".into());
        let mut config = AiConfig::from_table(&latest_ai).unwrap();
        config.upsert(entry.clone());
        latest_ai = config.to_table().unwrap();
        let (ready_tx, ready_rx) = std::sync::mpsc::channel();
        let (release_tx, release_rx) = std::sync::mpsc::channel();
        let worker_engine = engine.clone();
        let committed = latest_ai.clone();
        let worker = std::thread::spawn(move || {
            let mut session = worker_engine.session();
            session.label("Test running tool");
            ready_tx.send(()).unwrap();
            let _ = release_rx.recv_timeout(Duration::from_secs(5));
            session.settings.ai = committed;
            session.settings.save().unwrap();
        });
        ready_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        let start = std::time::Instant::now();
        app.on_exit();
        assert!(start.elapsed() < Duration::from_secs(1), "shutdown must not wait for the tool");
        assert!(Settings::path().with_extension("pending.toml").exists());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        let saved = Settings::load();
        assert_eq!(saved.ai, latest_ai, "startup keeps even an AI commit made after shutdown returned");
        assert_eq!(saved.mode, Mode::Experienced);
        assert_eq!(saved.language, "de");
        assert!(!Settings::path().with_extension("pending.toml").exists());
        assert_eq!(Settings::load(), saved, "recovery is durable and runs only once");
        return;
    }
    // A sidecar left by an earlier failed recovery must not undo this successful full save.
    let stale = Settings { language: "fr".into(), mode: Mode::Beginner, ..app.settings.clone() };
    stale.defer_save_to(&Settings::path()).unwrap();
    app.on_exit();
    assert!(!Settings::path().with_extension("pending.toml").exists());
    Settings::discard_pending(&Settings::path()).unwrap(); // Already absent is also success.

    let saved = Settings::load();
    assert_eq!(AiConfig::from_table(&saved.ai).unwrap().get("OpenCode"), Some(&entry));
    assert_eq!(saved.mode, Mode::Experienced);
    assert_eq!(saved.language, "de");
    assert_eq!(app.settings.ai, latest_ai);
    let session = engine.session();
    assert_eq!(session.settings.ai, latest_ai);
    assert_eq!(session.settings.mode, saved.mode);
    assert_eq!(session.settings.language, saved.language);
}

/// #2727: an external `settings_set` write reaches `CraftApp.settings` on refresh and is not
/// overwritten when a later UI edit saves settings.
#[test]
fn external_settings_change_is_not_clobbered_by_later_ui_save() {
    use craft_anything_engine::{CallOptions, Caller};
    const CHILD: &str = "CRAFT_ANYTHING_EXTERNAL_SETTINGS_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "external_settings_change_is_not_clobbered_by_later_ui_save", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    assert_eq!(Settings::path(), dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.engines.tools.chromium = Some("/nowhere/old-chromium".into());
    s.settings.save_to(&s.settings_path()).unwrap();
    s.refresh_settings_stamp();
    let engine = Arc::new(Engine::new(s));
    let hub = Arc::new(AiHub::with_stores(engine.clone(), Settings::path(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;

    // External process (builder's MCP server) changes chromium in config.toml.
    let mut mcp_session = Session::isolated(&dir);
    mcp_session.settings = Settings::load_from(&mcp_session.settings_path());
    mcp_session.refresh_settings_stamp();
    Engine::new(mcp_session)
        .call("settings_set", serde_json::json!({"key": "engines.tools.chromium", "value": "/nowhere/new-chromium-browser"}), CallOptions::new(Caller::Mcp))
        .unwrap();

    // Periodic UI refresh syncs the external change into `CraftApp.settings`.
    app.mark_dirty();
    app.tick(&eframe::egui::Context::default());
    assert_eq!(app.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));

    // A later unrelated UI edit + exit save preserves the external chromium path.
    app.settings.language = "fr".into();
    app.settings_changed();
    app.on_exit();

    let saved = Settings::load();
    assert_eq!(saved.language, "fr");
    assert_eq!(saved.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
}

fn wait_for_debounced_save(app: &mut CraftApp, ctx: &eframe::egui::Context) -> Result<(), String> {
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    loop {
        app.tick(ctx);
        if let Some(outcome) = app.jobs.list.iter().rev().find(|j| j.title == "Save settings").and_then(|j| j.outcome.clone()) {
            return outcome;
        }
        assert!(std::time::Instant::now() < deadline, "debounced save did not finish within 5s");
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn external_mcp_set(dir: &std::path::Path, key: &str, value: serde_json::Value) {
    use craft_anything_engine::{CallOptions, Caller};
    let mut mcp_session = Session::isolated(dir);
    mcp_session.settings = Settings::load_from(&mcp_session.settings_path());
    mcp_session.refresh_settings_stamp();
    Engine::new(mcp_session).call("settings_set", serde_json::json!({"key": key, "value": value}), CallOptions::new(Caller::Mcp)).unwrap();
}

/// #2756: a pending UI edit of field A must survive an external change to field B on disk and an
/// engine `sync_settings` reload during the debounce window, so both edits reach disk and stay in
/// the session and UI.
#[test]
fn pending_ui_edit_survives_engine_reload_and_debounced_save() {
    const CHILD: &str = "CRAFT_ANYTHING_PENDING_UI_DEBOUNCED_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "pending_ui_edit_survives_engine_reload_and_debounced_save", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    assert_eq!(Settings::path(), dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.engines.tools.chromium = Some("/nowhere/old-chromium".into());
    s.settings.save_to(&s.settings_path()).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), Settings::path(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let ctx = eframe::egui::Context::default();

    // User edits language in Settings; flush_settings copies it to session and starts the 600ms debounce.
    app.settings.language = "fr".into();
    app.settings_changed();
    app.tick(&ctx);

    // Within the debounce window, an external MCP process changes chromium on disk.
    external_mcp_set(&dir, "engines.tools.chromium", serde_json::json!("/nowhere/new-chromium-browser"));

    // A per-run engine triggers Engine::sync_settings before the debounced save runs.
    let run = engine.for_a_run(|| Session::isolated(&dir));
    run.reload_settings_if_changed();
    assert_eq!(engine.session().settings.language, "fr", "engine reload must keep pending UI edit");
    assert_eq!(engine.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
    assert_eq!(run.session().settings.language, "fr");
    assert_eq!(run.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));

    // Let the debounced save finish and let refresh_view adopt the merged settings.
    wait_for_debounced_save(&mut app, &ctx).unwrap();
    app.mark_dirty();
    app.tick(&ctx);

    let saved = Settings::load();
    assert_eq!(saved.language, "fr", "disk must keep the pending UI edit");
    assert_eq!(saved.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")), "disk must keep the external edit");
    let app_session = engine.session();
    assert_eq!(app_session.settings.language, "fr");
    assert_eq!(app_session.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
    assert_eq!(app.settings.language, "fr");
    assert_eq!(app.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
}

/// #2756: the exit save path preserves both pending UI edits (flushed and dirty) and an external
/// change on disk, even when an engine reload landed before exit.
#[test]
fn pending_ui_edit_survives_engine_reload_and_exit_save() {
    const CHILD: &str = "CRAFT_ANYTHING_PENDING_UI_EXIT_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "pending_ui_edit_survives_engine_reload_and_exit_save", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    assert_eq!(Settings::path(), dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.engines.tools.chromium = Some("/nowhere/old-chromium".into());
    s.settings.save_to(&s.settings_path()).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), Settings::path(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let ctx = eframe::egui::Context::default();

    app.settings.language = "fr".into();
    app.settings_changed();
    app.tick(&ctx);

    external_mcp_set(&dir, "engines.tools.chromium", serde_json::json!("/nowhere/new-chromium-browser"));

    let run = engine.for_a_run(|| Session::isolated(&dir));
    run.reload_settings_if_changed();
    assert_eq!(engine.session().settings.language, "fr");
    assert_eq!(engine.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));

    // A second UI edit made right before closing (still dirty, not yet flushed by tick) also survives.
    app.settings.theme = "studio".into();
    app.settings_changed();
    app.on_exit();

    let saved = Settings::load();
    assert_eq!(saved.language, "fr");
    assert_eq!(saved.theme, "studio");
    assert_eq!(saved.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
    let app_session = engine.session();
    assert_eq!(app_session.settings.language, "fr");
    assert_eq!(app_session.settings.theme, "studio");
    assert_eq!(app_session.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
    assert_eq!(app.settings.language, "fr");
    assert_eq!(app.settings.theme, "studio");
    assert_eq!(app.settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
}

/// #2756: a pending UI edit never overwrites a malformed `config.toml` on disk, on either the
/// debounced save or the exit save path.
#[test]
fn pending_ui_edit_does_not_overwrite_malformed_config_toml() {
    const CHILD: &str = "CRAFT_ANYTHING_PENDING_UI_MALFORMED_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "pending_ui_edit_does_not_overwrite_malformed_config_toml", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = Settings::path();
    assert_eq!(path, dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.save_to(&path).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), path.clone(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let ctx = eframe::egui::Context::default();

    app.settings.language = "fr".into();
    app.settings_changed();
    app.tick(&ctx);

    let broken = b"not valid toml = = = [broken";
    std::fs::write(&path, broken).unwrap();
    engine.reload_settings_if_changed();
    assert_eq!(engine.session().settings.language, "fr");

    // Debounced save refuses to overwrite the malformed file.
    assert!(wait_for_debounced_save(&mut app, &ctx).is_err(), "saving over malformed config.toml must fail");
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert!(!path.with_extension("pending.toml").exists());

    // Exit save also refuses to overwrite the malformed file or leave a sidecar over it.
    app.settings.theme = "studio".into();
    app.settings_changed();
    app.on_exit();
    assert_eq!(std::fs::read(&path).unwrap(), broken);
    assert!(!path.with_extension("pending.toml").exists());
}

/// #2756: when the UI has a pending edit to field A and an external writer also changes field A on
/// disk before the save lands, the user's pending UI edit wins on reload and on save.
#[test]
fn pending_ui_edit_wins_over_external_change_to_same_field() {
    const CHILD: &str = "CRAFT_ANYTHING_PENDING_UI_SAME_FIELD_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "pending_ui_edit_wins_over_external_change_to_same_field", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    assert_eq!(Settings::path(), dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.language = "en".into();
    s.settings.save_to(&s.settings_path()).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), Settings::path(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let ctx = eframe::egui::Context::default();

    app.settings.language = "fr".into();
    app.settings_changed();
    app.tick(&ctx);

    // External process edits the exact same field (`language`) and an unrelated field (`chromium`).
    external_mcp_set(&dir, "language", serde_json::json!("de"));
    external_mcp_set(&dir, "engines.tools.chromium", serde_json::json!("/nowhere/new-chromium-browser"));

    let run = engine.for_a_run(|| Session::isolated(&dir));
    run.reload_settings_if_changed();
    assert_eq!(engine.session().settings.language, "fr", "user's pending UI edit wins over external change to same field");
    assert_eq!(run.session().settings.language, "fr");
    assert_eq!(engine.session().settings.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));

    wait_for_debounced_save(&mut app, &ctx).unwrap();
    app.mark_dirty();
    app.tick(&ctx);

    let saved = Settings::load();
    assert_eq!(saved.language, "fr", "user's pending UI edit wins on disk");
    assert_eq!(saved.engines.tools.chromium, Some(std::path::PathBuf::from("/nowhere/new-chromium-browser")));
    assert_eq!(engine.session().settings.language, "fr");
    assert_eq!(app.settings.language, "fr");
}

/// After a debounced merge-save fails (e.g. because `config.toml` was temporarily malformed), the
/// app keeps tracking unsaved edits so repairing the file and closing without another UI edit
/// still persists the pending edits on exit.
#[test]
fn exit_save_persists_pending_edits_after_failed_debounced_save_and_repair() {
    const CHILD: &str = "CRAFT_ANYTHING_EXIT_AFTER_FAILED_SAVE_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "exit_save_persists_pending_edits_after_failed_debounced_save_and_repair", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = Settings::path();
    assert_eq!(path, dir.join("config.toml"));
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.language = "en".into();
    s.settings.save_to(&path).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), path.clone(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let ctx = eframe::egui::Context::default();

    app.settings.language = "fr".into();
    app.settings_changed();
    app.tick(&ctx);

    // Break config.toml during the debounce window so the merge-save fails.
    std::fs::write(&path, b"not valid toml = = = [broken").unwrap();
    assert!(wait_for_debounced_save(&mut app, &ctx).is_err());

    // Repair config.toml externally and close the app without making another UI edit.
    let repaired = Settings { language: "en".into(), theme: "studio".into(), ..Settings::default() };
    repaired.save_to(&path).unwrap();

    app.on_exit();

    let saved = Settings::load();
    assert_eq!(saved.language, "fr", "pending UI edit must persist on exit after repairing config.toml");
    assert_eq!(saved.theme, "studio", "unrelated fields from repaired config.toml are preserved");
}

/// On a recoverable I/O error at exit (e.g. a valid `config.toml` temporarily held by another
/// program), pending edits are durably deferred to `config.pending.toml` for startup recovery;
/// malformed or newer-version files still refuse writes and sidecars.
#[test]
fn exit_save_defers_on_recoverable_io_error_and_refuses_newer_version() {
    const CHILD: &str = "CRAFT_ANYTHING_EXIT_DEFER_IO_TEST";
    let Some(dir) = std::env::var_os(CHILD) else {
        let dir = tempfile::tempdir().unwrap();
        Process::new(std::env::current_exe().unwrap())
            .args(["--exact", "exit_save_defers_on_recoverable_io_error_and_refuses_newer_version", "--nocapture"])
            .env(CHILD, dir.path())
            .env("CRAFT_ANYTHING_CONFIG_DIR", dir.path())
            .timeout(Duration::from_secs(30))
            .run_checked()
            .unwrap();
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    let path = Settings::path();
    let pending_path = path.with_extension("pending.toml");
    assert_eq!(path, dir.join("config.toml"));

    // Part 1: newer-version config.toml on disk refuses writes and sidecars on exit.
    let mut s = Session::isolated(&dir);
    s.settings.engines.only_configured = true;
    s.settings.save_to(&path).unwrap();
    s.refresh_settings_stamp();
    let engine = Engine::shared(s, Vec::new());
    let hub = Arc::new(AiHub::with_stores(engine.clone(), path.clone(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app = CraftApp::new(engine.clone(), hub);
    app.headless = true;
    let newer = "version = 99\nlanguage = \"ja\"\nfuture_flag = true\n";
    std::fs::write(&path, newer).unwrap();
    app.settings.language = "fr".into();
    app.settings_changed();
    app.on_exit();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
    assert!(!pending_path.exists(), "newer-version config.toml must not get a deferred sidecar");

    // Part 2: recoverable I/O error on a valid config.toml defers durably for startup recovery.
    let initial = Settings { language: "en".into(), theme: "system".into(), ..Settings::default() };
    initial.save_to(&path).unwrap();
    let mut s2 = Session::isolated(&dir);
    s2.settings = Settings::load_from(&path);
    s2.settings.engines.only_configured = true;
    s2.refresh_settings_stamp();
    let engine2 = Engine::shared(s2, Vec::new());
    let hub2 = Arc::new(AiHub::with_stores(engine2.clone(), path.clone(), KeyStore::file_only(dir.join("keys.toml"))));
    let mut app2 = CraftApp::new(engine2, hub2);
    app2.headless = true;

    // External writer updates theme on disk while UI edits language.
    let mut external = Settings::load_from(&path);
    external.theme = "studio".into();
    external.save_to(&path).unwrap();
    app2.settings.language = "fr".into();
    app2.settings_changed();

    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // Readable (`FILE_SHARE_READ`) so merge-read succeeds, but replacing `config.toml` fails.
        let held = std::fs::OpenOptions::new().read(true).share_mode(1).open(&path).unwrap();
        app2.on_exit();
        assert!(pending_path.exists(), "recoverable replace error at exit must write pending sidecar");
        drop(held);
        let recovered = Settings::load();
        assert_eq!(recovered.language, "fr");
        assert_eq!(recovered.theme, "studio", "external disk edit survives merged deferral");
        assert!(!pending_path.exists());

        // Exclusive lock (`share_mode(0)`): even reading `config.toml` fails at exit, matching the
        // Unix `0o000` read-error path. External edits must still survive deferred recovery.
        let mut s3 = Session::isolated(&dir);
        s3.settings = Settings::load_from(&path);
        s3.settings.engines.only_configured = true;
        s3.refresh_settings_stamp();
        let engine3 = Engine::shared(s3, Vec::new());
        let hub3 = Arc::new(AiHub::with_stores(engine3.clone(), path.clone(), KeyStore::file_only(dir.join("keys.toml"))));
        let mut app3 = CraftApp::new(engine3, hub3);
        app3.headless = true;

        let mut external2 = Settings::load_from(&path);
        external2.theme = "studio-light".into();
        external2.save_to(&path).unwrap();
        app3.settings.language = "de".into();
        app3.settings_changed();

        let held_excl = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        app3.on_exit();
        assert!(pending_path.exists(), "recoverable read error at exit must write pending sidecar");
        drop(held_excl);
        let recovered2 = Settings::load();
        assert_eq!(recovered2.language, "de");
        assert_eq!(recovered2.theme, "studio-light", "external disk edit survives read-error deferral");
        assert!(!pending_path.exists());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::read(&path).is_ok() {
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
            return; // Run as root: file remains readable.
        }
        app2.on_exit();
        assert!(pending_path.exists(), "recoverable I/O error at exit must write pending sidecar");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        let recovered = Settings::load();
        assert_eq!(recovered.language, "fr");
        assert_eq!(recovered.theme, "studio", "external disk edit survives deferred recovery");
        assert!(!pending_path.exists());
    }
}
