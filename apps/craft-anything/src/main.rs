//! The Craft Anything desktop app.
#![deny(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::unimplemented, clippy::todo, clippy::unreachable)]
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use craft_anything_ai::AiHub;
use craft_anything_engine::{Engine, Session, Settings};
use craft_anything_ui_egui::CraftApp;
use std::path::PathBuf;
use std::sync::Arc;

#[cfg(test)]
mod build_channel;
mod build_flavor;
#[cfg(any(windows, test))]
mod renderer;
mod start_guard;

/// The version this build reports: the prepared nightly identity, or the workspace version.
fn built_version() -> &'static str {
    env!("CRAFT_ANYTHING_BUILT_VERSION")
}

/// The Nightly identity line every nightly script checks: `CraftAnything <version> (nightly-v1)`.
fn nightly_version_line() -> String {
    format!("CraftAnything {}", build_flavor::version(build_flavor::BuildFlavor::NightlyV1, built_version()))
}

/// Whether a refusal may also open a native message box. Never on macOS (rfd's alert needs the
/// AppKit run loop this start has not reached).
fn refusal_dialog(flavor: build_flavor::BuildFlavor, desktop_session: bool, macos: bool) -> bool {
    build_flavor::needs_native_error(flavor, desktop_session) && !macos
}

fn report_launch_profile_error(error: &str) {
    eprintln!("Craft Anything launch profile: {error}");
    let desktop_session = cfg!(windows)
        || cfg!(target_os = "macos")
        || (cfg!(target_os = "linux") && ["DISPLAY", "WAYLAND_DISPLAY"].into_iter().any(|key| std::env::var_os(key).is_some_and(|v| !v.is_empty())));
    if refusal_dialog(build_flavor::COMPILED, desktop_session, cfg!(target_os = "macos")) {
        let _ = rfd::MessageDialog::new()
            .set_title("Craft Anything Nightly")
            .set_description(error)
            .set_level(rfd::MessageLevel::Error)
            .set_buttons(rfd::MessageButtons::Ok)
            .show();
    }
}

/// Select the immutable launch profile before logging, updates, or saved state, and answer
/// version queries before any of that: `None` means the query has been answered.
fn prepare_launch() -> Option<Vec<std::ffi::OsString>> {
    let argv: Vec<_> = std::env::args_os().skip(1).collect();
    // Standalone version probes also run in environments without a profile directory.
    if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 && argv.len() == 1 && argv.first().is_some_and(|arg| arg == "--version" || arg == "-V") {
        use std::io::Write as _;
        let _ = writeln!(std::io::stdout(), "{}", nightly_version_line());
        return None;
    }
    let spec = build_flavor::profile_spec();
    let launch = craft_nightly::prepare_launch(build_flavor::COMPILED, &spec, argv, &craft_nightly::StartupOptions::new()).unwrap_or_else(|error| {
        report_launch_profile_error(&error.to_string());
        std::process::exit(2)
    });
    if launch.is_version_query() {
        use std::io::Write as _;
        let line = if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 {
            nightly_version_line()
        } else {
            format!("craft-anything {}", env!("CARGO_PKG_VERSION"))
        };
        let _ = writeln!(std::io::stdout(), "{line}");
        return None;
    }
    if let Some(root) = launch.profile.root()
        && craft_anything_engine::settings::set_config_dir_override(root.to_path_buf()).is_err()
    {
        report_launch_profile_error("config directory override was already selected");
        std::process::exit(2);
    }
    Some(launch.passthrough_args)
}

/// Set when this start draws with the software renderer (WARP), as with
/// `CRAFT_ANYTHING_RENDERER=software`: the renderer chain chose it (see [`renderer`]), or the
/// environment picks the backend and the last start never opened its window.
#[cfg(windows)]
static RETRY_IN_SOFTWARE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(any(target_os = "linux", test))]
mod linux_gpu;

/// Find the first positional target, respecting the end-of-options boundary. The Launcher
/// can supply filenames that look like options after its delimiter.
fn startup_target(args: &[String]) -> Option<PathBuf> {
    let mut literal = false;
    for arg in args {
        if literal || !arg.starts_with('-') {
            return Some(PathBuf::from(arg));
        }
        if arg == "--" {
            literal = true;
        }
    }
    None
}

/// Opens the window on the engine and AI hub (a path on the command line opens as the first
/// target); if the window can't start, says why and where its log is.
fn main() -> eframe::Result {
    // A build or game we start and leave running must not hold the output pipe of whatever
    // started us (a script, the Launcher) open (#207).
    #[cfg(windows)]
    craft_anything_platform::win_handles::keep_std_handles_out_of_children();
    let Some(launch_args) = prepare_launch() else {
        return Ok(());
    };
    let is_nightly = craft_nightly::current().is_some_and(craft_nightly::Profile::is_nightly);
    // A nightly build is updated by the Launcher only, so it never finishes a stable update helper.
    if !is_nightly && let Some(result) = craft_anything_ui_egui::updates::finish_helper() {
        let failed = result.is_err();
        if let Err(error) = result {
            eprintln!("Update failed: {error}");
        }
        std::process::exit(i32::from(failed));
    }
    #[cfg(windows)]
    let raw_args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<String> = launch_args.iter().map(|a| a.to_string_lossy().into_owned()).collect();
    if !is_nightly && args.iter().take_while(|a| *a != "--").any(|a| a == "--version" || a == "-V") {
        println!("craft-anything {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    // A path on the command line (or from "Open with…") opens as the first target.
    let open: Option<PathBuf> = startup_target(&args);
    // The window app has no console: what goes wrong before (or instead of) a window is kept in
    // desktop.log beside the settings, so a start that shows nothing leaves a trace.
    log_to_file();
    log::info!("starting {} (pid {})", if is_nightly { nightly_version_line() } else { env!("CARGO_PKG_VERSION").to_owned() }, std::process::id());
    // A driver that crashes natively leaves nothing behind but this mark (#74): the start after it
    // draws another way (on Windows, the next renderer, which is kept once it works).
    let config = craft_anything_engine::settings::config_dir();
    let last_start = start_guard::last_start(&config);
    if let Some(record) = &last_start {
        log::warn!("the last start never opened its window ({})", if record.is_empty() { "no record" } else { record });
    }
    // Read before the renderer is picked: it may be the person's choice (R5.2).
    let settings = Settings::load();
    // Windows: the way to draw this time, the next one when the last start failed (#794); its
    // start mark says what it draws with. Elsewhere the mark only says that a start failed.
    #[cfg(windows)]
    let (pick, recorded) = pick_renderer(&config, last_start.as_deref(), settings.renderer);
    #[cfg(not(windows))]
    start_guard::begin(&config, "");

    let mut session = Session::new(settings);
    let plugins = craft_anything_engine::plugins::install(&mut session);
    let mut layer_tools = craft_anything_ai::tools();
    layer_tools.extend(craft_anything_setup::tools::specs());
    let engine = Engine::shared_with(session, layer_tools, plugins);
    let hub = Arc::new(AiHub::new(engine.clone()));
    // Before the window opens, while no session lock is held (#1225).
    match hub.ensure_session_id() {
        Ok(true) => log::info!("made this installation's OpenCode Go session id"),
        Ok(false) => {}
        Err(e) => log::warn!("couldn't save the OpenCode Go session id: {e}"),
    }
    // Sessions a turn left unfinished when Craft Anything was killed mid-turn (#1115): they are
    // otherwise swept at the next agent turn or on uninstall, and the agent's own service can
    // resume one in the meantime. Off this thread: a delete over SSH can wait on a host that's
    // away, and a start must not wait for it.
    let startup_config = config.clone();
    // The built-in adapters alone: a fork's adapters register elsewhere, and records they own are
    // kept and cleaned at the next turn.
    if let Err(e) = std::thread::Builder::new().name("unfinished-sessions".into()).spawn(move || {
        let said =
            craft_anything_ai::cli_agents::unfinished::sweep_at_startup(&startup_config, &craft_anything_ai::cli_agents::adapters::AgentAdapters::built_in());
        for text in said {
            log::info!("{text}");
        }
    }) {
        log::warn!("couldn't start the unfinished-session sweep: {e}");
    }
    log::info!("engine and AI ready; opening the window");

    let window_title = if is_nightly { "Craft Anything Nightly" } else { "Craft Anything" };
    let app_id = if is_nightly { "ai.storyteller.craft-anything.nightly-v1" } else { "ai.storyteller.craft-anything" };
    let viewport = eframe::egui::ViewportBuilder::default()
        .with_title(window_title)
        .with_app_id(app_id)
        .with_inner_size([1360.0, 860.0])
        .with_min_inner_size([760.0, 520.0])
        .with_resizable(true)
        .with_drag_and_drop(true);
    // Our own title bar draws the window controls, moves and resizes the window. macOS keeps its
    // own buttons and frame instead, with the content reaching under a see-through title bar (#20).
    let viewport = if cfg!(target_os = "macos") {
        viewport.with_fullsize_content_view(true).with_titlebar_shown(false).with_title_shown(false)
    } else {
        viewport.with_decorations(false)
    };
    // On macOS a window icon replaces the Dock icon, and the bundle's own icon is the one padded to
    // Apple's icon grid (the full tile looked bigger than other apps', #102). An empty icon keeps
    // the bundle's; no icon at all would bring eframe's own.
    let icon_bytes: &[u8] = if build_flavor::COMPILED == build_flavor::BuildFlavor::NightlyV1 {
        include_bytes!("../../../assets/app-icon/craft-anything-nightly.png")
    } else {
        craft_anything_ui_egui::APP_ICON_PNG
    };
    let icon = if cfg!(target_os = "macos") { None } else { eframe::icon_data::from_png_bytes(icon_bytes).ok() };
    let viewport = viewport.with_icon(Arc::new(icon.unwrap_or_default()));
    // A portable copy or a chosen config dir keeps its window state beside its settings (#2893).
    let persistence_path = craft_nightly::current_root()
        .map(|root| root.join("app.ron"))
        .or_else(|| craft_anything_engine::settings::chosen_config_dir().map(|dir| dir.join("app.ron")));
    let mut options = eframe::NativeOptions { viewport, persistence_path, ..Default::default() };
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        // Drop unused indirect-call validation before `WGPU_*` overrides (see `instance_flags`).
        setup.instance_descriptor.flags = instance_flags(eframe::wgpu::InstanceFlags::from_build_config()).with_env();
        // egui-wgpu asks every GPU for textures of 8192 px at most, and the window's surface can't
        // be larger, so on a display wider than that (5120 points at 2x) the app aborted before
        // its window showed (#1639). Ask for what the GPU supports; never less than before.
        let base = Arc::clone(&setup.device_descriptor);
        setup.device_descriptor = Arc::new(move |adapter| {
            let mut descriptor = base(adapter);
            let limits = &mut descriptor.required_limits;
            limits.max_texture_dimension_2d = limits.max_texture_dimension_2d.max(adapter.limits().max_texture_dimension_2d);
            descriptor
        });
    }
    #[cfg(target_os = "linux")]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        // egui-wgpu's default is the discrete GPU; on a laptop whose integrated GPU drives the
        // panel, the window took 20 s to open and the whole desktop lagged (#571). Draw on the
        // GPU that drives the screen; `WGPU_ADAPTER_NAME` and `WGPU_POWER_PREF` still decide.
        setup.native_adapter_selector = Some(Arc::new(linux_gpu::pick_adapter));
    }
    #[cfg(windows)]
    if let eframe::egui_wgpu::WgpuSetup::CreateNew(setup) = &mut options.wgpu_options.wgpu_setup {
        // Starting GL loads the system's OpenGL driver before any adapter is picked, and some
        // Intel drivers crash in it (ig9icd64.dll, #196), so the window never opens. Similarly,
        // starting Vulkan loads Intel's Vulkan driver (igvk64.dll, #394) and crashes before any
        // window. DX12 (with WARP) covers all Windows systems; `WGPU_BACKEND` still asks for others.
        setup.instance_descriptor.backends = windows_backends(eframe::wgpu::Backends::from_env(), pick.renderer());
        setup.instance_descriptor.backend_options.dx12.shader_compiler = dx12_compiler(eframe::wgpu::Dx12Compiler::from_env());
        setup.native_adapter_selector = Some(Arc::new(pick_adapter));
    }
    // Set once the first frames have been shown. Before that, eframe 0.36's wgpu panics when it
    // can't configure the window's surface (no usable GPU, or no desktop: winget-pkgs validation
    // starts the app that way and rejected the panic, exit 101), instead of returning an error.
    let shown = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let shown_by_app = Arc::clone(&shown);
    // AssertUnwindSafe: after a caught panic nothing from this closure is used again. The event
    // loop isn't retried; the app only reports the failure (below) and exits.
    let run = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        eframe::run_native(
            window_title,
            options,
            Box::new(move |cc| {
                log::info!("window open");
                // Construct `CraftApp` first so it applies the saved interface language before
                // `setup_context` installs the font stack.
                let mut app = CraftApp::new(engine, hub);
                CraftApp::setup_context(&cc.egui_ctx);
                app.system_notices = true;
                #[cfg(windows)]
                if let renderer::Pick::Chain { set_aside: Some(s), .. } = pick {
                    use craft_anything_ui_egui::RendererSetAside as Said;
                    let why = match s.why {
                        renderer::Why::JustFailed => Said::JustFailed,
                        renderer::Why::Failed => Said::Failed,
                        renderer::Why::NotRecorded => Said::NotRecorded,
                    };
                    app.renderer_choice_set_aside(s.chosen.choice(), why);
                }
                if !is_nightly {
                    app.show_update_outcome_on_start();
                    app.check_for_updates_on_start();
                }
                // The window is built hidden and its first frame is drawn afterwards, where a graphics
                // driver may still crash: the mark stays until frames have been shown (#74).
                app.after_first_frames(move || {
                    start_guard::opened(&config);
                    shown_by_app.store(true, std::sync::atomic::Ordering::Relaxed);
                });
                app.load_prefs(cc.storage);
                app.install_menu_bar(&cc.egui_ctx);
                if let Some(p) = open {
                    app.open_path(p);
                }
                Ok(Box::new(app))
            }),
        )
    }));
    let run = start_result(run, shown.load(std::sync::atomic::Ordering::Relaxed));
    match &run {
        Ok(()) => log::info!("closed"),
        Err(e) => {
            log::error!("the window couldn't start: {e}");
            // A wgpu error before the window was shown, with another renderer still to try: start
            // again with it at once rather than ask the person to (#794). This can't loop: it is
            // done only when this start's mark holds what it drew with, so the next start reads
            // that very renderer as the one that failed and moves on from it; a choice is used only
            // by a start whose mark holds its record (`renderer::with_record`), a chain start's
            // record keeps the choice set aside, and the chain ends after OpenGL.
            #[cfg(windows)]
            if !shown.load(std::sync::atomic::Ordering::Relaxed)
                && recorded
                && let Some(next) = pick.relaunch_with(&e.to_string())
                && {
                    start_guard::release();
                    relaunch(&raw_args)
                }
            {
                log::warn!("starting again with {}", next.title());
                return run;
            }
            // Without a window the app would just vanish (#166): say why, and where the log is.
            let log = craft_anything_engine::settings::config_dir().join("desktop.log");
            #[cfg(windows)]
            let retry = next_start_note(pick, recorded, shown.load(std::sync::atomic::Ordering::Relaxed));
            #[cfg(not(windows))]
            let retry = String::new();
            let _ = rfd::MessageDialog::new()
                .set_level(rfd::MessageLevel::Error)
                .set_title("Craft Anything couldn't open its window")
                .set_description(format!(
                    "{e}\n\n{}{retry} What happened is written to {}; please attach it if you report this.",
                    graphics_advice(&e.to_string()),
                    log.display()
                ))
                .set_buttons(rfd::MessageButtons::Ok)
                .show();
        }
    }
    run
}

/// The wgpu instance flags before `WGPU_*` environment overrides. Drops
/// `VALIDATION_INDIRECT_CALL` because egui-wgpu never issues indirect draws or dispatches, while
/// compiling wgpu's indirect-validation compute pipelines fails on older Intel Metal compilers
/// and loses the device before the window opens (#2752). Callers apply `.with_env()` afterwards
/// so `WGPU_VALIDATION_INDIRECT_CALL=1` still opts back in.
fn instance_flags(base: eframe::wgpu::InstanceFlags) -> eframe::wgpu::InstanceFlags {
    base.difference(eframe::wgpu::InstanceFlags::VALIDATION_INDIRECT_CALL)
}

/// The DX12 shader compiler. wgpu's own choice (`Auto`) takes a `dxcompiler.dll` it finds on the
/// PATH, and one without its `dxil.dll` makes unsigned shaders: on some drivers (an RTX 5060 Ti,
/// #522) the device is lost the moment the window opens. FXC comes with Windows and needs no extra
/// files; `WGPU_DX12_COMPILER` still asks for another.
#[cfg_attr(all(not(windows), not(test)), expect(dead_code, reason = "only Windows draws with DX12"))]
fn dx12_compiler(from_env: Option<eframe::wgpu::Dx12Compiler>) -> eframe::wgpu::Dx12Compiler {
    from_env.unwrap_or(eframe::wgpu::Dx12Compiler::Fxc)
}

/// Whether the software renderer (WARP) is asked for: `CRAFT_ANYTHING_RENDERER=software`.
#[cfg_attr(all(not(windows), not(test)), expect(dead_code, reason = "only Windows picks its own graphics adapter"))]
fn wants_software(setting: Option<&str>) -> bool {
    setting.is_some_and(|s| s.trim().eq_ignore_ascii_case("software"))
}

/// What the error dialog says the next start will do. Only a start whose window was never shown
/// leaves its mark, so only then does the next start move on to another renderer; after the window
/// was shown the next start draws as this one did, and the dialog says nothing about it. Nor does it
/// when this start's mark doesn't hold what it drew with (`recorded`): the next start can't know
/// about this one. A renderer chosen in Settings that failed is named, as the next start sets it
/// aside.
#[cfg(windows)]
fn next_start_note(pick: renderer::Pick, recorded: bool, shown: bool) -> String {
    match (pick, pick.after_failure()) {
        (_, Some(_)) if shown || !recorded => String::new(),
        (renderer::Pick::Chosen { renderer: chosen, .. }, Some(next)) => format!(
            " The window couldn't open with {}, the renderer chosen in Settings, so the next start will draw with {}, as Automatic would.",
            chosen.title(),
            next.title()
        ),
        (_, Some(next)) => format!(" The next start will draw with {}.", next.title()),
        (_, None) => String::new(),
    }
}

/// The result of a run that may have panicked. A panic before the window's first frames were shown
/// becomes an error, which the start-failure dialog then reports (alongside `eframe::Error::Wgpu`,
/// which `egui-wgpu` returns when a surface cannot be configured). It can also be any other bug
/// in the app's first moments, so the text says "internal error" and doesn't blame the graphics. A
/// panic after the window was up is resumed, ending the app as a panic always did.
fn start_result(run: std::thread::Result<eframe::Result>, shown: bool) -> eframe::Result {
    match run {
        Ok(run) => run,
        Err(payload) if !shown => {
            Err(eframe::Error::AppCreation(format!("internal error before the window was shown: {}", panic_text(payload.as_ref())).into()))
        }
        Err(payload) => std::panic::resume_unwind(payload),
    }
}

/// The message a panic carried (`panic!` with a literal or a formatted string), or a generic one.
fn panic_text(payload: &(dyn std::any::Any + Send)) -> String {
    match (payload.downcast_ref::<&str>(), payload.downcast_ref::<String>()) {
        (Some(text), _) => (*text).to_string(),
        (None, Some(text)) => text.clone(),
        (None, None) => "an unknown panic".to_string(),
    }
}

/// What to try when the window can't start. A lost graphics device on Windows gets the way to the
/// software renderer; on macOS that setting does nothing (only Windows picks its adapter), so it
/// gets the update advice and the report path. Anything else gets the usual driver advice.
fn graphics_advice(error: &str) -> &'static str {
    if error.to_lowercase().contains("device is lost") {
        if cfg!(target_os = "macos") {
            "The Mac's graphics stopped while the window opened. Install the latest macOS update, then try again. If it keeps happening, please report it with the log file (Craft Anything issue #742 covers the Metal shader case)."
        } else {
            "The graphics driver stopped while the window opened. Update it, then try again. If it keeps happening, set the environment variable CRAFT_ANYTHING_RENDERER=software to draw without the graphics card (slower), and start the app again."
        }
    } else {
        "Updating your graphics driver often fixes this."
    }
}

/// Windows: the adapter that draws the window. GL is the last resort, Windows' own software
/// renderer (WARP) included: in a VMware VM, GL is the way to the virtual GPU and drew a black
/// window (#27). The fastest device wins, and between same-class devices DX12 comes before Vulkan
/// (#33). `WGPU_BACKEND` still narrows the choice.
#[cfg(windows)]
fn pick_adapter(adapters: &[eframe::wgpu::Adapter], surface: Option<&eframe::wgpu::Surface<'_>>) -> Result<eframe::wgpu::Adapter, String> {
    let software = wants_software(std::env::var("CRAFT_ANYTHING_RENDERER").ok().as_deref()) || RETRY_IN_SOFTWARE.load(std::sync::atomic::Ordering::Relaxed);
    let picked = adapters.iter().filter(|a| surface.is_none_or(|s| a.is_surface_supported(s))).min_by_key(|a| {
        let info = a.get_info();
        // Asked for software: WARP first, and the usual order among the rest.
        (software && info.device_type != eframe::wgpu::DeviceType::Cpu, adapter_rank(info.backend, info.device_type))
    });
    match picked {
        Some(a) => {
            log::info!("drawing with {:?}", a.get_info());
            Ok(a.clone())
        }
        None => Err(format!("None of the {} graphics adapters found can draw this window.", adapters.len())),
    }
}

/// Windows: the graphics backends to start. `WGPU_BACKEND` decides when set; otherwise DX12
/// only (#196, #394). Vulkan and GL load third-party driver DLLs (igvk64.dll, ig9icd64.dll) before
/// an adapter is chosen, which crash on some Intel systems. DX12 (with WARP) covers all Windows
/// installations; `WGPU_BACKEND=vulkan` or `gl` still asks for them explicitly.
/// After a start that failed, the renderer chain may have moved on to Vulkan or GL (#794): it is
/// only reached once DX12 has failed.
#[cfg(windows)]
fn windows_backends(from_env: Option<eframe::wgpu::Backends>, renderer: Option<renderer::Renderer>) -> eframe::wgpu::Backends {
    from_env.or(renderer.map(renderer::Renderer::backends)).unwrap_or(eframe::wgpu::Backends::DX12)
}

/// Windows: the renderer for this start (see [`renderer`]): the environment's, then the one chosen
/// in Settings (`choice`), then the chain's, which is remembered so a renderer that worked is kept.
/// What the start draws with goes in its start mark ([`start_guard::begin`]): a start that dies
/// leaves it, and the next one reads from `last_start` what failed, so it moves on from that very
/// renderer. A choice is used only when the mark holds it. With `WGPU_BACKEND` or
/// `CRAFT_ANYTHING_RENDERER` set, a failed start only brings WARP, as before. Also says whether the
/// mark holds this start's record: only then may a failed start relaunch or promise what the next
/// start does.
#[cfg(windows)]
fn pick_renderer(config: &std::path::Path, last_start: Option<&str>, choice: craft_anything_engine::settings::RendererChoice) -> (renderer::Pick, bool) {
    use renderer::{Pick, Used, Why};
    use std::sync::atomic::Ordering;
    let set = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
    let version = built_version();
    let last = last_start.map(|text| Used::read(text, version));
    let failed_choice = renderer::failed_choice(config, version);
    let remembered = renderer::remembered(config, version);
    let environment = set("WGPU_BACKEND") || set("CRAFT_ANYTHING_RENDERER");
    let wanted = renderer::decide(environment, renderer::Renderer::chosen(choice), failed_choice, remembered, last);
    let recorded = start_guard::begin(config, &wanted.used().record(version));
    let pick = renderer::with_record(wanted, recorded, remembered, last);
    if let Some(kept) = pick.failed_choice(failed_choice) {
        renderer::set_failed_choice(config, version, kept);
    }
    match pick {
        Pick::Environment => {
            if last.is_some() {
                log::warn!("drawing without the graphics card this time");
                RETRY_IN_SOFTWARE.store(true, Ordering::Relaxed);
            }
        }
        Pick::Chosen { renderer: chosen, .. } => {
            RETRY_IN_SOFTWARE.store(chosen.software(), Ordering::Relaxed);
            log::info!("drawing with {} ({}), as chosen in Settings", chosen.title(), chosen.name());
        }
        Pick::Chain { renderer: current, set_aside } => {
            renderer::remember(config, version, current);
            RETRY_IN_SOFTWARE.store(current.software(), Ordering::Relaxed);
            if let Some(s) = set_aside {
                let why = if s.why == Why::NotRecorded { "is set aside, as the start mark couldn't be written" } else { "never opened the window" };
                log::warn!("drawing with {} ({}): {} ({}), chosen in Settings, {why}", current.title(), current.name(), s.chosen.title(), s.chosen.name());
            } else if last.is_some() {
                log::warn!("drawing with {} ({}), after a start that never opened its window", current.title(), current.name());
            } else if current != renderer::Renderer::Dx12 {
                log::info!("drawing with {} ({}), which opened the window last time", current.title(), current.name());
            }
        }
    }
    if !recorded {
        log::warn!("the start mark couldn't be written: if this start fails, the next one can't tell");
    }
    (pick, recorded)
}

/// Starts the app again with the same arguments; whether it started.
#[cfg(windows)]
fn relaunch(args: &[String]) -> bool {
    let started = std::env::current_exe()
        .map_err(|e| e.to_string())
        .and_then(|exe| craft_anything_platform::process::Launch::new(&exe).args(args).label("Craft Anything").start().map_err(|e| e.to_string()));
    if let Err(e) = &started {
        log::warn!("couldn't start again: {e}");
    }
    started.is_ok()
}

/// Lower is better: GL last, fastest device first, DX12 before Vulkan only between same-class devices
/// (#33).
#[cfg(windows)]
fn adapter_rank(backend: eframe::wgpu::Backend, device: eframe::wgpu::DeviceType) -> (bool, u8, u8) {
    use eframe::wgpu::DeviceType;
    let is_gl = backend == eframe::wgpu::Backend::Gl;
    let speed = match device {
        DeviceType::DiscreteGpu => 0,
        DeviceType::IntegratedGpu => 1,
        DeviceType::VirtualGpu => 2,
        DeviceType::Cpu => 3,
        DeviceType::Other => 4,
    };
    let dx12_before_vulkan = match backend {
        eframe::wgpu::Backend::Dx12 => 0,
        eframe::wgpu::Backend::Vulkan => 1,
        _ => 2,
    };
    (is_gl, speed, dx12_before_vulkan)
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use eframe::wgpu::{Backend as B, DeviceType as T};

    /// #27: a VMware VM offers its virtual GPU over GL and WARP over DX12; GL drew a black window.
    /// #33: a start that shows nothing is looked at through `desktop.log`; between same-class
    /// devices DX12 comes before Vulkan, and GL stays the last resort.
    #[test]
    fn dx12_comes_before_vulkan_and_gl_is_the_last_resort() {
        let best = |c: &[(B, T)]| c.iter().enumerate().min_by_key(|(_, (b, t))| adapter_rank(*b, *t)).map(|(i, _)| i);
        assert_eq!(best(&[(B::Gl, T::Other), (B::Dx12, T::Cpu)]), Some(1), "VMware: WARP, not GL");
        assert_eq!(best(&[(B::Gl, T::IntegratedGpu), (B::Dx12, T::Cpu)]), Some(1));
        assert_eq!(best(&[(B::Vulkan, T::DiscreteGpu), (B::Dx12, T::IntegratedGpu)]), Some(0), "fastest GPU first");
        assert_eq!(best(&[(B::Dx12, T::IntegratedGpu), (B::Vulkan, T::IntegratedGpu)]), Some(0), "DX12 before Vulkan between same-class devices");
        assert_eq!(best(&[(B::Dx12, T::Cpu), (B::Vulkan, T::DiscreteGpu)]), Some(1), "WARP does not beat a real Vulkan device");
        assert_eq!(best(&[(B::Dx12, T::IntegratedGpu), (B::Vulkan, T::DiscreteGpu), (B::Dx12, T::Cpu)]), Some(1), "fastest GPU first");
        assert_eq!(best(&[(B::Gl, T::Other)]), Some(0), "GL when it's all there is");
    }

    /// #196: an Intel OpenGL driver crashed the app as wgpu started GL, before any window.
    /// #394: an Intel Vulkan driver (igvk64.dll) crashed the app as wgpu started Vulkan.
    #[test]
    fn gl_and_vulkan_are_only_started_when_asked_for() {
        use eframe::wgpu::Backends;
        use renderer::Renderer;
        assert_eq!(windows_backends(None, None), Backends::DX12);
        assert_eq!(windows_backends(None, Some(Renderer::Dx12)), Backends::DX12);
        assert_eq!(windows_backends(None, Some(Renderer::Warp)), Backends::DX12, "WARP is a DX12 adapter");
        assert_eq!(windows_backends(Some(Backends::GL), None), Backends::GL, "WGPU_BACKEND=gl still works");
        assert_eq!(windows_backends(Some(Backends::VULKAN), None), Backends::VULKAN, "WGPU_BACKEND=vulkan still works");
        // #794: once DX12 and WARP failed, the chain reaches them without the variable.
        assert_eq!(windows_backends(None, Some(Renderer::Vulkan)), Backends::VULKAN);
        assert_eq!(windows_backends(None, Some(Renderer::Gl)), Backends::GL);
        assert_eq!(windows_backends(Some(Backends::DX12), Some(Renderer::Gl)), Backends::DX12, "the variable wins");
    }
}

/// Kept small: started afresh once it passes this size.
const LOG_MAX: u64 = 512 * 1024;

/// Warnings and errors from everything, plus our own progress, appended to `desktop.log`; and
/// panics, which would otherwise vanish with the window.
fn log_to_file() {
    use std::io::Write as _;
    struct FileLog(craft_anything_platform::sync::Mutex<Option<std::fs::File>>);
    impl log::Log for FileLog {
        fn enabled(&self, m: &log::Metadata<'_>) -> bool {
            m.level() <= log::Level::Warn || (m.level() <= log::Level::Info && m.target().starts_with("craft_anything"))
        }
        fn log(&self, r: &log::Record<'_>) {
            if !self.enabled(r.metadata()) {
                return;
            }
            let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
            if let Ok(mut f) = self.0.lock()
                && let Some(f) = f.as_mut()
            {
                let _ = writeln!(f, "{at} [{}] {}: {}", r.level(), r.target(), r.args());
            }
        }
        fn flush(&self) {}
    }
    let dir = craft_anything_engine::settings::config_dir();
    let path = dir.join("desktop.log");
    let _ = std::fs::create_dir_all(&dir);
    let fresh = std::fs::metadata(&path).is_ok_and(|m| m.len() > LOG_MAX);
    let file = std::fs::OpenOptions::new().create(true).append(!fresh).write(true).truncate(fresh).open(&path).ok();
    if log::set_logger(Box::leak(Box::new(FileLog(craft_anything_platform::sync::Mutex::new(file))))).is_ok() {
        log::set_max_level(log::LevelFilter::Info);
    }
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        log::error!("panic: {info}");
        default_hook(info);
    }));
    craft_anything_platform::sync::start_watchdog(craft_anything_engine::settings::config_dir().join("logs"));
}

#[cfg(test)]
mod graphics_tests {
    use super::*;
    use eframe::wgpu::Dx12Compiler;

    #[test]
    fn startup_target_preserves_option_looking_filenames_after_a_delimiter() {
        let target = |words: &[&str]| startup_target(&words.iter().map(|word| (*word).to_owned()).collect::<Vec<_>>());
        assert_eq!(target(&["--", "--report.txt"]), Some(PathBuf::from("--report.txt")));
        assert_eq!(target(&["report.txt", "--", "-V"]), Some(PathBuf::from("report.txt")));
        assert_eq!(target(&["--", "--"]), Some(PathBuf::from("--")));
        assert_eq!(target(&["--"]), None);
        assert_eq!(target(&["--other", "report.txt"]), Some(PathBuf::from("report.txt")));
    }

    /// A panic before the window showed becomes the error the start-failure dialog shows: wgpu's
    /// own message when there is one (`panic!` with a literal or a formatted string).
    #[test]
    fn a_start_panic_keeps_its_message() {
        let literal: Box<dyn std::any::Any + Send> = Box::new("wgpu error: Validation Error");
        let formatted: Box<dyn std::any::Any + Send> = Box::new(String::from("In Surface::configure: Invalid surface"));
        let other: Box<dyn std::any::Any + Send> = Box::new(7_u8);
        assert_eq!(panic_text(literal.as_ref()), "wgpu error: Validation Error");
        assert_eq!(panic_text(formatted.as_ref()), "In Surface::configure: Invalid surface");
        assert_eq!(panic_text(other.as_ref()), "an unknown panic");
    }

    /// A run that ended normally, or with an error, comes back as it was.
    #[test]
    fn a_run_without_a_panic_is_passed_through() {
        assert!(start_result(Ok(Ok(())), false).is_ok());
        let error = start_result(Ok(Err(eframe::Error::AppCreation("no adapter".into()))), true);
        assert!(matches!(error, Err(eframe::Error::AppCreation(e)) if e.to_string() == "no adapter"));
    }

    /// A panic before the window showed becomes the start error the dialog reports, with the
    /// panic's message and without blaming the graphics.
    #[test]
    fn a_panic_before_the_window_showed_becomes_a_start_error() {
        let run: std::thread::Result<eframe::Result> = Err(Box::new("In Surface::configure: Invalid surface"));
        let Err(eframe::Error::AppCreation(e)) = start_result(run, false) else {
            panic!("expected a start error");
        };
        assert_eq!(e.to_string(), "internal error before the window was shown: In Surface::configure: Invalid surface");
    }

    /// A panic after the window was up isn't turned into a start error: it is resumed, with its
    /// own payload, as if nothing had caught it.
    #[test]
    fn a_panic_after_the_window_showed_is_resumed() {
        let resumed = std::panic::catch_unwind(|| {
            let run: std::thread::Result<eframe::Result> = Err(Box::new("a bug in a frame"));
            let _ = start_result(run, true);
        });
        let payload = resumed.expect_err("the panic must be resumed");
        assert_eq!(panic_text(payload.as_ref()), "a bug in a frame");
    }

    /// #522: wgpu's `Auto` found a `dxcompiler.dll` without `dxil.dll`, and the device was lost on
    /// an RTX 5060 Ti. FXC is the default; the environment variable still decides when set.
    #[test]
    fn dx12_draws_with_the_compiler_windows_ships_unless_asked_otherwise() {
        assert!(matches!(dx12_compiler(None), Dx12Compiler::Fxc));
        assert!(matches!(dx12_compiler(Some(Dx12Compiler::StaticDxc)), Dx12Compiler::StaticDxc));
    }

    /// #2752: egui-wgpu issues no indirect draws or dispatches, so indirect-call validation is
    /// dropped from the default instance flags while preserving other flags (like `VALIDATION`
    /// and `DEBUG`).
    #[test]
    fn default_instance_flags_drop_indirect_call_validation_and_keep_other_flags() {
        use eframe::wgpu::InstanceFlags;
        let flags = instance_flags(InstanceFlags::from_build_config());
        assert!(!flags.contains(InstanceFlags::VALIDATION_INDIRECT_CALL));
        let debug = instance_flags(InstanceFlags::VALIDATION | InstanceFlags::DEBUG | InstanceFlags::VALIDATION_INDIRECT_CALL);
        assert!(debug.contains(InstanceFlags::VALIDATION));
        assert!(debug.contains(InstanceFlags::DEBUG));
        assert!(!debug.contains(InstanceFlags::VALIDATION_INDIRECT_CALL));
    }

    #[cfg(windows)]
    #[test]
    fn a_lost_device_says_how_to_draw_without_the_graphics_card() {
        assert!(graphics_advice("WGPU error: Parent device is lost").contains("CRAFT_ANYTHING_RENDERER=software"));
        assert!(!graphics_advice("No adapter").contains("software"));
        assert!(wants_software(Some(" Software ")) && !wants_software(Some("gpu")) && !wants_software(None));
    }

    /// #742: on macOS `CRAFT_ANYTHING_RENDERER` does nothing, so the advice must not name it.
    #[cfg(target_os = "macos")]
    #[test]
    fn a_lost_device_on_a_mac_does_not_point_at_the_windows_only_setting() {
        let advice = graphics_advice("WGPU error: Parent device is lost");
        assert!(!advice.contains("CRAFT_ANYTHING_RENDERER"), "{advice}");
        assert!(advice.contains("#742"));
        assert!(!graphics_advice("No adapter").contains("CRAFT_ANYTHING_RENDERER"));
    }

    #[cfg(not(windows))]
    #[test]
    fn wants_software_reads_the_setting() {
        assert!(wants_software(Some(" Software ")) && !wants_software(Some("gpu")) && !wants_software(None));
    }

    /// #909 review: only a start whose window never showed moves on to another renderer, so only
    /// then does the dialog say the next start will draw differently.
    #[cfg(windows)]
    #[test]
    fn the_dialog_promises_another_renderer_only_before_the_window_was_shown() {
        use renderer::{Renderer, decide};
        let chain = decide(false, None, None, Some(Renderer::Dx12), None);
        assert_eq!(next_start_note(chain, true, false), " The next start will draw with Windows' software renderer.");
        assert_eq!(next_start_note(chain, true, true), "");
        assert_eq!(next_start_note(renderer::Pick::Environment, true, false), "", "a renderer from the environment is never changed");
        // R5.2: a chosen renderer that failed is named, with what the next start does instead.
        let chosen = decide(false, Some(Renderer::Gl), None, None, None);
        let note = next_start_note(chosen, true, false);
        assert!(note.contains("OpenGL") && note.contains("Settings") && note.contains("DirectX 12"), "{note}");
        assert_eq!(next_start_note(chosen, true, true), "");
        // A start whose mark doesn't hold its record promises nothing: the next start can't know it.
        assert_eq!(next_start_note(chain, false, false), "");
    }

    #[test]
    fn nightly_version_line_and_refusal_dialog_follow_channel_and_platform() {
        assert_eq!(built_version(), env!("CRAFT_ANYTHING_BUILT_VERSION"));
        assert!(nightly_version_line().starts_with("CraftAnything "));
        assert!(nightly_version_line().ends_with(" (nightly-v1)"));
        assert!(refusal_dialog(build_flavor::BuildFlavor::NightlyV1, true, false));
        assert!(!refusal_dialog(build_flavor::BuildFlavor::NightlyV1, true, true));
        assert!(!refusal_dialog(build_flavor::BuildFlavor::NightlyV1, false, false));
        assert!(!refusal_dialog(build_flavor::BuildFlavor::Stable, true, false));
    }
}
