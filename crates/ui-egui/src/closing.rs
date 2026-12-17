//! What closing the main window does. On macOS the app keeps running in the Dock, as Mac apps do:
//! the close button hides the app, and a click on its Dock icon shows the window again. Quit (the
//! menu item, Command-Q) and a restart still end the app.

/// Set when the app itself asked to end, so the close that follows isn't kept from ending it.
const QUITTING: &str = "closing-quitting";

/// End the app: close the main window, and don't keep running without it.
pub fn quit(ctx: &egui::Context) {
    ctx.data_mut(|d| d.insert_temp(egui::Id::unique(QUITTING), true));
    ctx.send_viewport_cmd(egui::ViewportCommand::Close);
}

/// When the main window was asked to close and the app wasn't asked to quit, `hide` the app and
/// keep it running. If `hide` fails, the window closes and the app ends as before. Call in the
/// main window's frame.
#[cfg(any(target_os = "macos", test))]
pub fn keep_running(ctx: &egui::Context, hide: impl FnOnce() -> bool) {
    let quitting = ctx.data(|d| d.get_temp::<bool>(egui::Id::unique(QUITTING))).unwrap_or(false);
    if quitting || !ctx.input(|i| i.viewport().close_requested()) {
        return;
    }
    if hide() {
        ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
    }
}

#[cfg(test)]
mod tests {
    use super::{keep_running, quit};

    /// One frame of the main window; `close` asks it to close, as its close button does.
    fn frame(ctx: &egui::Context, close: bool, run: impl FnMut(&mut egui::Ui)) -> bool {
        let mut input = egui::RawInput::default();
        if close {
            input.viewports.entry(egui::ViewportId::ROOT).or_default().events.push(egui::ViewportEvent::Close);
        }
        let mut output = ctx.run_ui(input, run);
        output.textures_delta.clear();
        output.viewport_output.values().any(|v| v.commands.contains(&egui::ViewportCommand::CancelClose))
    }

    #[test]
    fn the_close_button_hides_the_app_and_keeps_it_running() {
        let ctx = egui::Context::default();
        let mut hidden = 0;
        let cancelled = frame(&ctx, true, |ui| {
            keep_running(ui.ctx(), || {
                hidden += 1;
                true
            })
        });
        assert!(cancelled, "the app keeps running");
        assert_eq!(hidden, 1);
    }

    #[test]
    fn quit_ends_the_app() {
        let ctx = egui::Context::default();
        frame(&ctx, false, |ui| quit(ui.ctx()));
        let mut hidden = false;
        let cancelled = frame(&ctx, true, |ui| {
            keep_running(ui.ctx(), || {
                hidden = true;
                true
            })
        });
        assert!(!cancelled && !hidden, "Quit isn't turned into a hide");
    }
}
