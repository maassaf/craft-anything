//! Settings: General (mode, theme, language), Engines (Ghidra, tool paths), AI, Builds (when a
//! build is good enough, generated art), Plugins (MCP servers), Safety.

use crate::i18n::{LANGUAGES, tr, trf};
use crate::model_pick::{self, Ask, Slot};
use crate::state::SettingsTab;
use crate::theme::{self, ThemeKind, Tokens};
use crate::{CraftApp, Pick, ServerForm, icons, widgets};
use craft_anything_ai::{BackendConfig, BackendKind, BackendOptions, Billing, Detected};
use craft_anything_engine::Mode;
use egui::{RichText, Ui, Vec2};
use std::path::PathBuf;

// TextEdit width includes the compact frame: 8 points per side plus its border.
const FRAME: f32 = 18.0;

/// Draws the Settings modal and the content for its selected tab.
pub fn show(app: &mut CraftApp, ctx: &egui::Context) {
    if !app.state.settings_open {
        return;
    }
    let t = Tokens::get(ctx);
    let mut open = true;
    let frame = egui::Frame::new().fill(t.card).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).stroke(egui::Stroke::new(1.0, t.card_border));
    let available = ctx.content_rect().size() - Vec2::splat(2.0 * theme::space::SM) - frame.total_margin().sum();
    // A modal (dimmed backdrop, Esc or a click outside closes) with a full-size close button;
    // egui's window close box is 14 px.
    let resp = egui::Modal::new(egui::Id::unique("settings-window")).frame(frame).show(ctx, |ui| {
        let width = (ctx.content_rect().width() - 2.0 * theme::space::XXL).min(860.0).min(available.x).max(0.0);
        ui.set_width(width);
        ui.set_max_height(available.y.max(0.0));
        ui.horizontal(|ui| {
            ui.label(theme::heading(tr("Settings"), theme::SECTION));
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if icons::button(ui, "x", theme::ControlSize::Medium, false, "Close").clicked() {
                    open = false;
                }
            });
        });
        ui.add_space(theme::space::MD);
        if width < theme::breakpoint::SETTINGS_RAIL {
            // A rail would leave too little room for a control at high zoom. The same named,
            // focusable tabs scroll horizontally instead, without reducing the type size.
            egui::ScrollArea::horizontal().id_salt("settings-tabs-horizontal").auto_shrink([false, true]).show(ui, |ui| {
                ui.horizontal(|ui| tabs(app, ui, true, 0.0));
            });
            ui.add_space(theme::space::SM);
            let h = page_height(ctx).min(ui.available_height()).max(0.0);
            page(app, ui, h);
        } else {
            let h = page_height(ctx).min(ui.available_height()).max(0.0);
            ui.horizontal_top(|ui| {
                ui.set_max_height(h);
                ui.vertical(|ui| {
                    ui.set_width(theme::SETTINGS_RAIL_W);
                    egui::ScrollArea::vertical().id_salt("settings-tabs-vertical").auto_shrink([false, false]).min_scrolled_height(h).max_height(h).show(
                        ui,
                        |ui| {
                            tabs(app, ui, false, h);
                        },
                    );
                });
                ui.add_space(theme::space::SM);
                ui.separator();
                ui.add_space(theme::space::LG);
                ui.vertical(|ui| page(app, ui, h));
            });
        }
    });
    if !open || resp.should_close() {
        app.state.settings_open = false;
    }
}

fn tabs(app: &mut CraftApp, ui: &mut Ui, horizontal: bool, height: f32) {
    let t = Tokens::get(ui.ctx());
    let id = egui::Id::unique("shown-settings-tab");
    let shown = (app.state.settings_tab, horizontal, ui.ctx().content_rect().size());
    let changed = ui.data_mut(|d| {
        let previous = d.get_temp::<(SettingsTab, bool, Vec2)>(id);
        d.insert_temp(id, shown);
        previous != Some(shown)
    });
    let (mut selected_rect, mut focused_rect) = (None, None);
    for (tab, icon, title) in [
        (SettingsTab::General, "settings", "General"),
        (SettingsTab::Engines, "cpu", "Engines"),
        (SettingsTab::Ai, "bot", "AI"),
        (SettingsTab::Builds, "hammer", "Builds"),
        (SettingsTab::Plugins, "puzzle", "Plugins"),
        (SettingsTab::Safety, "shield", "Safety"),
        (SettingsTab::About, "info", "About"),
    ] {
        if !horizontal && tab == SettingsTab::About {
            ui.add_space((height - ui.min_rect().height() - ui.spacing().item_spacing.y - TAB_H).max(theme::space::SM));
        }
        let id = egui::Id::unique(("settings-tab", title));
        let title = tr(title);
        let galley = ui.painter().layout_no_wrap(title.clone(), theme::medium(theme::BODY), if app.state.settings_tab == tab { t.text } else { t.text_dim });
        let w = if horizontal { galley.size().x + theme::icon::MD + 3.0 * theme::space::MD } else { ui.available_width() };
        let on = app.state.settings_tab == tab;
        let (_, rect) = ui.allocate_space(Vec2::new(w, TAB_H));
        let r = ui.interact(rect, id, egui::Sense::click());
        r.widget_info(|| egui::WidgetInfo::selected(egui::Role::Button, true, on, &title));
        if on {
            ui.painter().rect_filled(rect, t.radius, t.accent_soft);
        } else if r.hovered() {
            ui.painter().rect_filled(rect, t.radius, t.hover);
        }
        icons::paint(
            ui,
            egui::Rect::from_center_size(egui::pos2(rect.left() + theme::space::MD + theme::icon::MD / 2.0, rect.center().y), Vec2::splat(theme::icon::MD)),
            icon,
            theme::icon::MD,
            if on { t.accent_ink } else { t.icon },
        );
        ui.painter().galley(
            egui::pos2(rect.left() + theme::space::MD + theme::icon::MD + theme::space::SM, rect.center().y - galley.size().y / 2.0),
            galley,
            t.text,
        );
        widgets::focus_ring(ui, &r, rect);
        if on && changed {
            selected_rect = Some(rect);
        }
        if r.gained_focus() || (r.has_focus() && changed) {
            focused_rect = Some(rect);
        }
        if r.clicked() {
            app.state.settings_tab = tab;
            if tab == SettingsTab::Ai && app.detected.is_none() {
                app.detect_backends();
            }
        }
    }
    // egui keeps only the last scroll request. Include both tabs when they fit; otherwise
    // keep keyboard focus visible (the selected tab is still reachable by scrolling).
    let target = match (selected_rect, focused_rect) {
        (Some(selected), Some(focused)) => {
            let both = selected.union(focused);
            let fits = if horizontal { both.width() <= ui.clip_rect().width() } else { both.height() <= ui.clip_rect().height() };
            Some(if fits { both } else { focused })
        }
        (_, Some(focused)) => Some(focused),
        (selected, None) => selected,
    };
    if let Some(rect) = target {
        ui.scroll_to_rect(rect, Some(egui::Align::Center));
    }
}

fn page(app: &mut CraftApp, ui: &mut Ui, h: f32) {
    // The page moves between responsive parents; its widgets keep the same UI identity.
    ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique("settings-page-layout")), |ui| page_content(app, ui, h));
}

fn page_content(app: &mut CraftApp, ui: &mut Ui, h: f32) {
    let t = Tokens::get(ui.ctx());
    let w = ui.available_width();
    ui.set_width(w);
    let content_w = (w - ui.spacing().scroll.allocated_width() - theme::SETTINGS_CONTENT_INSET).max(0.0);
    // A new save error starts in view, even if the person was editing near the page's end.
    let page_id = egui::Id::unique("settings-page").with((app.toast_error_revision, app.state.toasts.iter().rfind(|(_, error)| *error).map(|(text, _)| text)));
    // Fixed bounds across tabs, with the header outside the scrolling page.
    egui::ScrollArea::vertical().id_salt(page_id).auto_shrink([false, false]).min_scrolled_height(h).max_height(h).max_width(w).show(ui, |ui| {
        ui.set_max_width(content_w);
        // Save errors belong inside the bounded page too: a long error must not push Close out.
        if let Some(i) = app.state.toasts.iter().rposition(|(_, error)| *error) {
            let text = app.state.toasts[i].0.clone();
            controls(ui, |ui| {
                icons::show(ui, "triangle-alert", theme::icon::MD, t.danger);
                ui.add(egui::Label::new(RichText::new(text).color(t.danger)).wrap());
                if icons::button(ui, "x", theme::ControlSize::Small, false, "Dismiss").clicked() {
                    app.state.toasts.remove(i);
                }
            });
            ui.add_space(theme::space::SM);
        }
        match app.state.settings_tab {
            SettingsTab::General => general(app, ui),
            SettingsTab::Engines => engines(app, ui),
            SettingsTab::Ai => ai(app, ui),
            SettingsTab::Builds => builds(app, ui),
            SettingsTab::Plugins => plugins(app, ui),
            SettingsTab::Safety => safety(app, ui),
            SettingsTab::About => about(ui),
        }
    });
}

/// Nested controls (notably dropdowns) measure a child UI before their parent can wrap it.
/// Stack them in a narrow page so their combined widths cannot widen the dialog.
fn controls<R>(ui: &mut Ui, add: impl FnOnce(&mut Ui) -> R) -> egui::InnerResponse<R> {
    if ui.available_width() < theme::breakpoint::SETTINGS_CONTROLS { ui.vertical(add) } else { ui.horizontal_wrapped(add) }
}

/// Preferred width for a Settings row with one control, when there is room for it.
pub(crate) const CONTROL_W: f32 = 200.0;

fn one_control(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    one_control_with_subtitle(ui, title, &tr(sub), add);
}

fn one_control_with_subtitle(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    row_with_subtitle(ui, title, sub, |ui| {
        let width = CONTROL_W.min(ui.available_width().max(0.0));
        ui.spacing_mut().interact_size.x = width;
        ui.spacing_mut().combo_width = width;
        add(ui);
    });
}

pub(crate) fn row(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    row_with_subtitle(ui, title, &tr(sub), add);
}

fn row_label_key() -> egui::Id {
    egui::Id::unique("settings-current-row-label")
}

fn label_from_row(resp: egui::Response, ui: &Ui) -> egui::Response {
    match ui.data(|d| d.get_temp::<Option<egui::Id>>(row_label_key())).flatten() {
        Some(id) => resp.labelled_by(id),
        None => resp,
    }
}

fn row_with_subtitle(ui: &mut Ui, title: &str, sub: &str, add: impl FnOnce(&mut Ui)) {
    let t = Tokens::get(ui.ctx());
    let narrow = ui.available_width() < theme::breakpoint::SETTINGS_LABELS;
    // The narrow branch adds a controls container. Its descendants must keep their draft,
    // keyboard focus and cursor when moving back to the horizontal row.
    let add = |ui: &mut Ui| {
        ui.scope_builder(egui::UiBuilder::new().scope_id(egui::Id::unique(("settings-row-controls", title))), add);
    };
    let labels = |ui: &mut Ui| -> egui::Id {
        ui.set_width(if narrow { ui.available_width() } else { theme::SETTINGS_LABEL_W });
        let title = RichText::new(tr(title)).font(theme::medium(theme::BODY));
        // A label in a left-to-right layout doesn't wrap by default: a long translated title
        // would widen the column and push the controls right (#2857). It wraps in the column.
        let label_id = if narrow {
            ui.add(egui::Label::new(title).wrap()).id
        } else {
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), widgets::control_height()), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                ui.add(egui::Label::new(title).wrap()).id
            })
            .inner
        };
        if !sub.is_empty() {
            ui.add(egui::Label::new(RichText::new(sub).color(t.text_faint).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION)))).wrap());
        }
        label_id
    };
    if narrow {
        ui.vertical(|ui| {
            let id = ui.vertical(labels).inner;
            ui.data_mut(|d| d.insert_temp(row_label_key(), Some(id)));
            controls(ui, add);
            ui.data_mut(|d| d.remove::<Option<egui::Id>>(row_label_key()));
        });
    } else {
        ui.horizontal_top(|ui| {
            let id = ui.vertical(labels).inner;
            ui.add_space(theme::space::LG);
            // The title and a standard control share a line. Keep the same scope ID as on narrow rows.
            let h = widgets::control_height();
            ui.data_mut(|d| d.insert_temp(row_label_key(), Some(id)));
            ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), h), egui::Layout::left_to_right(egui::Align::Center), add);
            ui.data_mut(|d| d.remove::<Option<egui::Id>>(row_label_key()));
        });
    }
    ui.add_space(theme::space::MD);
}

/// A tab's row in Settings' list.
const TAB_H: f32 = 34.0;

/// How tall a tab's page is: as tall as the window allows, so a tab's settings aren't cut off at
/// the fold.
fn page_height(ctx: &egui::Context) -> f32 {
    (ctx.content_rect().height() - 220.0).clamp(280.0, 560.0)
}

/// The app's name and version, on every system (only macOS has an About in its menu bar). The
/// version can be selected, or copied with the button beside it, which the keyboard reaches too
/// (egui leaves selectable labels out of Tab), for a report.
fn about(ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    ui.label(theme::heading("Craft Anything", theme::SECTION));
    ui.add_space(theme::space::XS);
    let version = format!("{} {}", tr("Version"), env!("CARGO_PKG_VERSION"));
    ui.horizontal(|ui| {
        ui.add(egui::Label::new(RichText::new(&version).color(t.text_dim).size(theme::BODY)).selectable(true));
        if icons::button(ui, "copy", theme::ControlSize::Small, false, "Copy the version").clicked() {
            ui.ctx().copy_text(version.clone());
        }
    });
}

fn general(app: &mut CraftApp, ui: &mut Ui) {
    // Both modes draw text at one size: zoom is the way to make it bigger, said under the title so
    // the switch stays alone in its slot and the title lines up with it.
    let sub = format!(
        "{} {}",
        tr("Simple: say what you want and it's handled for you. Advanced: every tool, the evidence and the logs."),
        tr("Text bigger or smaller: Ctrl/⌘ + and Ctrl/⌘ −. Ctrl/⌘ 0 resets it.")
    );
    one_control_with_subtitle(ui, "Mode", &sub, |ui| {
        let sel = usize::from(app.settings.mode == Mode::Experienced);
        if let Some(i) = widgets::segmented(ui, &["Simple", "Advanced"], sel, theme::ControlSize::Medium) {
            app.set_mode(if i == 0 { Mode::Beginner } else { Mode::Experienced });
        }
    });
    let dir = app.settings.projects_dir();
    one_control(ui, "New projects go in", &dir.display().to_string(), |ui| {
        if widgets::secondary(ui, Some("folder-open"), "Change…").clicked() {
            app.pick(crate::Pick::ProjectsDir);
        }
    });
    one_control(
        ui,
        "Also list projects from",
        "Folders of projects, and projects started in a folder you picked. Removing one only takes it off the list.",
        |ui| {
            if widgets::secondary(ui, Some("plus"), "Add a folder…").clicked() {
                app.pick(crate::Pick::ExtraProjectsDir);
            }
        },
    );
    let mut remove = None;
    for f in &app.settings.project_folders {
        ui.horizontal(|ui| {
            ui.add_space(theme::space::MD);
            crate::icons::show(ui, "folder", theme::icon::SM, Tokens::get(ui.ctx()).text_faint);
            ui.add(egui::Label::new(RichText::new(f.display().to_string()).font(theme::mono(theme::CODE))).truncate());
            if crate::icons::button(ui, "x", theme::ControlSize::Small, false, &trf("Stop listing {folder}", &[("folder", &f.display().to_string())])).clicked()
            {
                remove = Some(f.clone());
            }
        });
    }
    if let Some(f) = remove {
        app.remove_project_folder(&f);
    }
    one_control(ui, "When a folder you pick has files", "Whether they're the app to edit in place, or material the app starts from beside them.", |ui| {
        let current = crate::folders::EXISTING_CHOICES.iter().find(|(_, v)| *v == app.settings.existing_files).map_or("Ask each time", |(l, _)| *l);
        let r = widgets::combo(ui, widgets::dropdown("existing-files"), ui.spacing().combo_width, tr(current), |ui| {
            for (label, value) in crate::folders::EXISTING_CHOICES {
                if widgets::menu_item(ui, app.settings.existing_files == value, tr(label)).clicked() {
                    app.settings.existing_files = value;
                    app.settings_changed();
                }
            }
        });
        label_from_row(r.response, ui);
    });
    row(ui, "Theme", "", |ui| {
        // System first: it's the default, and the other two are what it picks between.
        let sel =
            if theme::follows_system(&app.settings.theme) { 0 } else { 1 + usize::from(ThemeKind::from_id(&app.settings.theme) == ThemeKind::StudioLight) };
        if let Some(i) = widgets::segmented(ui, &["System", "Studio", "Studio Light"], sel, theme::ControlSize::Medium) {
            app.settings.theme = match i.checked_sub(1).and_then(|k| ThemeKind::ALL.get(k)) {
                Some(k) => k.id().into(),
                None => theme::SYSTEM.into(),
            };
            app.settings_changed();
        }
    });
    // A choice of one isn't a choice: the row appears once there's a second language.
    if LANGUAGES.len() > 1 {
        language(app, ui);
    }
    // Keep the Language dropdown in its original position above the new scale row.
    row(ui, "UI scale", "", |ui| {
        const STEP: f64 = 10.0;
        let percent = |scale: f32| (scale * 100.0).round() as u32;
        let mut value = percent(crate::bounded_zoom(ui.ctx().zoom_factor()));
        let range = percent(*crate::ZOOM_RANGE.start())..=percent(*crate::ZOOM_RANGE.end());
        let (lo, hi) = (f64::from(*range.start()), f64::from(*range.end()));
        controls(ui, |ui| {
            // The built-in slider's value editor can take over its response ID when focused.
            // Give the track and the editable percentage their own stable names.
            let track = ui.add(egui::Slider::new(&mut value, range.clone()).step_by(STEP).show_value(false));
            let track = widgets::named(track, "UI scale");
            // Keep the slider's gentler pointer sensitivity without reducing keyboard and AT steps.
            let speed = if ui.input(|i| i.pointer.primary_down()) { (hi - lo) / f64::from(track.rect.width().max(1.0)) } else { STEP };
            let input = egui::DragValue::from_get_set(|next| {
                if let Some(next) = next.filter(|n| n.is_finite()) {
                    value = (lo + ((next.clamp(lo, hi) - lo) / STEP).round() * STEP) as u32;
                }
                f64::from(value)
            })
            .range(range)
            .speed(speed)
            .max_decimals(0)
            .suffix("%");
            let input = widgets::named(ui.add(input), "UI scale percentage");
            if track.changed() || input.changed() {
                app.set_ui_scale(ui.ctx(), value as f32 / 100.0);
            }
            if widgets::secondary(ui, Some("refresh-cw"), "Reset UI scale").clicked() {
                app.set_ui_scale(ui.ctx(), 1.0);
            }
        });
    });
    // Only Windows picks its renderer; elsewhere the setting is kept but changes nothing.
    if cfg!(windows) {
        renderer(app, ui);
    }
    row(
        ui,
        "Raw agent stream",
        "Adds a Raw tab to the Advanced console: everything each AI is sent and sends back, as it happens, with secrets hidden. It's kept in memory on this computer and never sent anywhere.",
        |ui| {
            widgets::toggle(ui, &mut app.state.show_raw, "Show the Raw tab");
        },
    );
    #[cfg(not(target_arch = "wasm32"))]
    one_control_with_subtitle(
        ui,
        "Check for a new version",
        &tr(
            "When the app opens, check quietly for a newer Craft Anything and say so on Home. The check uses the ArtCraft release catalog or GitHub. These servers can see your public IP address and other connection metadata. No answer is fine.",
        ),
        |ui| {
            if widgets::toggle(ui, &mut app.settings.check_for_updates, "Check quietly").changed() {
                app.settings_changed();
            }
        },
    );
    one_control(ui, "Show the welcome again", "Runs the first-run steps next time.", |ui| {
        if widgets::secondary(ui, Some("refresh-cw"), "Reset").clicked() {
            app.settings.first_run_done = false;
            app.state.first_run = crate::state::FirstRunStep::Welcome;
            app.state.settings_open = false;
            app.settings_changed();
        }
    });
}

/// How the window draws (R5.2), read at the next start. A choice this start set aside (a start with
/// it never opened the window, or its mark couldn't be saved) is said under it.
fn renderer(app: &mut CraftApp, ui: &mut Ui) {
    use craft_anything_engine::settings::RendererChoice;
    let label = |choice: RendererChoice| if choice == RendererChoice::Automatic { tr("Automatic (recommended)") } else { tr(choice.title()) };
    let mut sub =
        tr("Takes effect the next time Craft Anything starts. Change this only if the window flickers, stays blank or keeps the processor busy while idle.");
    if let Some((chosen, why)) = app.renderer_set_aside.filter(|(c, _)| *c == app.settings.renderer) {
        let renderer = label(chosen);
        let said = if why == crate::RendererSetAside::NotRecorded {
            trf(
                "Your choice of {renderer} was set aside at this start: Craft Anything couldn't save a note beside its settings, which it needs in case the window doesn't open.",
                &[("renderer", &renderer)],
            )
        } else {
            trf(
                "{renderer} couldn't open the window, so it draws as Automatic would until you choose another one and start Craft Anything again.",
                &[("renderer", &renderer)],
            )
        };
        sub = format!("{said} {sub}");
    }
    one_control_with_subtitle(ui, "Draw the window with", &sub, |ui| {
        let r = widgets::combo(ui, widgets::dropdown("renderer"), ui.spacing().combo_width, label(app.settings.renderer), |ui| {
            for choice in RendererChoice::ALL {
                if widgets::menu_item(ui, app.settings.renderer == choice, label(choice)).clicked() && app.settings.renderer != choice {
                    app.settings.renderer = choice;
                    app.settings_changed();
                }
            }
        });
        label_from_row(r.response, ui);
    });
}

fn language(app: &mut CraftApp, ui: &mut Ui) {
    one_control(ui, "Language", "", |ui| {
        let selected = (!app.settings.language.trim().is_empty()).then(|| crate::i18n::language_from_tag(&app.settings.language).unwrap_or("en"));
        let current = LANGUAGES.iter().find(|l| Some(l.code) == selected).map(|l| l.name).unwrap_or("System");
        let r = widgets::combo(ui, widgets::dropdown("lang"), ui.spacing().combo_width, tr(current), |ui| {
            if widgets::menu_item(ui, app.settings.language.trim().is_empty(), tr("System")).clicked() {
                app.settings.language.clear();
                crate::i18n::set_language("");
                crate::theme::install_fonts(ui.ctx());
                app.settings_changed();
            }
            for l in LANGUAGES {
                if widgets::menu_item(ui, selected == Some(l.code), l.name).clicked() {
                    app.settings.language = l.code.into();
                    crate::i18n::set_language(l.code);
                    crate::theme::install_fonts(ui.ctx());
                    app.settings_changed();
                }
            }
        });
        label_from_row(r.response, ui);
    });
}

/// A path setting; `name` is what a screen reader calls it.
fn path_field(ui: &mut Ui, value: &mut Option<PathBuf>, name: &str, hint: &str) -> bool {
    // While typing, the text as typed: the path kept is trimmed, and showing that instead would
    // drop the space typed in "C:\Program Files" before the next letter.
    let typed = ui.next_auto_id().with("typed");
    let shown = value.as_ref().map(|p| p.display().to_string()).unwrap_or_default();
    let mut s = ui.data(|d| d.get_temp::<String>(typed)).unwrap_or(shown);
    let r = ui.add(
        widgets::field(ui, &mut s, hint)
            // Up to 240, leaving room for a Choose… button after it, so a row never widens the window (#68).
            .desired_width((ui.available_width() - 34.0).clamp(120.0, 240.0))
            .font(theme::mono(theme::CODE)),
    );
    widgets::named(r.clone(), &tr(name));
    if r.has_focus() {
        ui.data_mut(|d| d.insert_temp(typed, s.clone()));
    } else {
        ui.data_mut(|d| d.remove::<String>(typed));
    }
    if r.changed() {
        *value = if s.trim().is_empty() { None } else { Some(PathBuf::from(s.trim())) };
        return true;
    }
    false
}

fn engines(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    one_control(
        ui,
        "Clean room / Deep",
        "Clean room never reads the original's code, files or page source: it works from what you can see. Deep reads them with every tool, and with Ghidra when it's installed. Every finding records which was used.",
        |ui| {
            let sel = usize::from(app.settings.deep_mode);
            if let Some(i) = widgets::segmented(ui, &["Clean room", "Deep"], sel, theme::ControlSize::Medium) {
                app.set_deep(i == 1);
            }
        },
    );
    ui.add_space(theme::space::MD);
    row(ui, "Ghidra", "Adds its decompiler to Deep mode. Craft Anything can download and set it up for you.", |ui| {
        crate::engine_ui::ghidra_status(app, ui);
    });
    row(
        ui,
        "Memory for Ghidra",
        "More memory makes Ghidra's first look at a big program faster; leave some for the rest of the computer. Used from the next time Ghidra starts.",
        |ui| crate::engine_ui::ghidra_memory_setting(app, ui),
    );
    ui.label(RichText::new(crate::engine_ui::ghidra_memory_guide()).color(t.text_faint).size(theme::CAPTION));
    ui.add_space(theme::space::SM);
    row(ui, "Ghidra folder", "Leave empty to use the one Craft Anything sets up.", |ui| {
        if path_field(ui, &mut app.settings.engines.ghidra.install_dir, "Ghidra folder", "managed") {
            app.settings_changed();
        }
        if icons::button(ui, "folder-open", theme::ControlSize::Small, false, "Choose…").clicked() {
            app.pick(Pick::GhidraDir);
        }
    });
    row(ui, "Java runtime", "Only for Ghidra. Empty = managed.", |ui| {
        if path_field(ui, &mut app.settings.engines.ghidra.java_home, "Java runtime", "managed") {
            app.settings_changed();
        }
    });
    ui.add_space(theme::space::MD);
    crate::engine_ui::settings_section(app, ui);
    ui.add_space(theme::space::MD);
    widgets::caption(ui, "Your own tool installs (optional)");
    ui.label(RichText::new(tr("Leave a path empty to use the managed install. We never need environment variables.")).color(t.text_faint).size(theme::CAPTION));
    ui.add_space(theme::space::SM);
    let mut changed = false;
    egui::Grid::new("tool-paths").num_columns(2).spacing([12.0, 6.0]).show(ui, |ui| {
        // Names and purposes come from the engine table; the override list matches it (tested).
        for (id, v) in app.settings.engines.tools.entries_mut() {
            let (name, needed_for) = craft_anything_engines::engine(id).map(|e| (e.name, e.needed_for)).unwrap_or((id, ""));
            ui.label(RichText::new(tr(name)).size(theme::CAPTION)).on_hover_text(format!("{}\n{id}", tr(needed_for)));
            changed |= path_field(ui, v, name, "managed");
            ui.end_row();
        }
    });
    if changed {
        app.settings_changed();
    }
}

/// How an AI is paid for (a plan's sign-in, an API key or a server of the person's own) and, when
/// a coding agent's own check named one, the account it's signed in to (#170). From memory only:
/// the saved settings and the last check's result.
fn billing_line(ui: &mut Ui, t: &Tokens, b: &BackendConfig, checked: Option<&(Billing, Option<String>)>) {
    let billing = checked.map_or_else(|| craft_anything_ai::billing_of(b), |(billing, _)| *billing);
    let (label, explanation) = billing_words(billing, tr);
    let account = checked.and_then(|(_, account)| account.as_deref());
    let text = match account {
        Some(account) => {
            // Outside `format!`, so `cargo xtask i18n-coverage` sees the lookup.
            let account = trf("Account: {account}", &[("account", account)]);
            format!("{label} · {account}")
        }
        None => label,
    };
    ui.add(egui::Label::new(RichText::new(text).color(t.text_dim).size(theme::CAPTION)).truncate()).on_hover_text(explanation);
}

/// The words for a billing kind, through `tr`: its name and what it means for cost. The
/// translator is a parameter so a test can read the keys themselves, whatever the language.
fn billing_words(billing: Billing, tr: impl Fn(&str) -> String) -> (String, String) {
    match billing {
        Billing::Subscription => (tr("Subscription sign-in"), tr("Uses your plan's limits; requests aren't billed to an API key.")),
        Billing::ApiKey => (tr("API key"), tr("Each request is billed to the key's account.")),
        Billing::OwnServer => (tr("Your own server"), tr("Runs on a server you control; no account is billed.")),
        Billing::AgentSignIn => (tr("The app's own sign-in"), tr("Uses whatever the app is signed in with: a plan or a key. Check it to find out which.")),
    }
}

/// Keep both selectors in place while their model-specific choices load or fail. Loading is
/// scheduled after drawing, and a failed lookup stays visible until explicitly retried.
fn model_options_loading(ui: &mut Ui, backend: &str) {
    ui.add_enabled_ui(false, |ui| {
        controls(ui, |ui| {
            let label = ui.label(tr("Context window"));
            widgets::dropdown(("model-context", backend)).selected_text(tr("Default")).show_ui(ui, |_| {}).response.labelled_by(label.id);
        });
    });
}

/// Draw AI settings and model pickers, preserving drafts during contention and invalidating confirmed context changes.
/// Connection checks are delegated to the shared worker API.
fn ai(app: &mut CraftApp, ui: &mut Ui) {
    if app.agent_model_picker.as_ref().is_some_and(|p| app.hub.model_context(&p.context.backend.config.name).is_ok_and(|current| current != p.context)) {
        app.agent_model_picker = None;
    }
    let t = Tokens::get(ui.ctx());
    crate::engine_ui::assets_settings(app, ui);
    ui.add_space(theme::space::LG);
    widgets::caption(ui, "Your brains");
    ui.add_space(theme::space::XS);
    if app.state.screen == crate::state::Screen::Project
        && let Some(workspace) = &app.workspace
    {
        let builder = app.resolve_builder(workspace.manifest.builder.as_deref());
        let label = builder.map_or_else(|| tr("No builder available for a new run."), |name| trf("Builder for a new run: {name}", &[("name", &name)]));
        ui.label(RichText::new(label).color(t.text_dim));
        ui.add_space(theme::space::XS);
    }
    if app.backends.is_empty() {
        ui.label(RichText::new(tr("No AI is set up yet. The built-in engines still work; an AI adds plain-words answers.")).color(t.text_dim));
    }
    let (mut pick, mut builds, mut extracts, mut toggle, mut remove) = (None, None, None, None, None);
    let (mut choose_program, mut usual_program, mut use_program) = (None, None, None);
    let mut check_agent = None;
    let mut save_folder = None;
    let mut test = None;
    // Taken out while the rows borrow the app, and put back after them.
    let mut folder_drafts = std::mem::take(&mut app.folder_inputs);
    let mut key_drafts = std::mem::take(&mut app.backend_key_inputs);
    let (mut pick_model, mut chosen_model, mut close_picker) = (None, None, false);
    let mut chosen_effort = None;
    let mut save_request_rate = None;
    let mut chosen_tools = None;
    let (mut pick_agent_model, mut chosen_agent_model, mut remote_program) = (None, None, None);
    let (mut tune_models, mut save_tuning) = (Vec::new(), None);
    // A saved API key being replaced or forgotten (the keychain work happens off this frame).
    let (mut save_key, mut forget_key) = (None, None);
    // The AI whose Remove was pressed once: asked again before its key is deleted.
    let confirm_id = egui::Id::unique("remove-ai");
    let confirming: Option<String> = ui.data(|d| d.get_temp(confirm_id));
    for b in &app.backends {
        widgets::panel(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // One left edge for the whole card. The header: the name (shortened, full text on
            // hover), and at its end whether it's the one in use and the way to remove it.
            widgets::control_line(ui, |ui| {
                icons::show(ui, "bot", theme::icon::LG, if b.enabled { t.accent } else { t.text_faint });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if confirming.as_ref() != Some(&b.name)
                        && icons::button(ui, "trash-2", theme::ControlSize::Small, false, &trf("Remove {name}", &[("name", &b.name)])).clicked()
                    {
                        ui.data_mut(|d| d.insert_temp(confirm_id, b.name.clone()));
                    }
                    if app.state.backend.as_ref() == Some(&b.name) {
                        widgets::status_chip(ui, &tr("Chat AI"), t.on_accent, t.accent);
                    }
                    ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                        ui.add(egui::Label::new(RichText::new(&b.name).font(theme::semibold(theme::BODY))).truncate());
                    });
                });
            });
            {
                {
                    let model_in_use = craft_anything_ai::model_in_use(b, app.backend_options.get(&b.name));
                    let live_catalog = b.kind == BackendKind::AgentCli && craft_anything_ai::cli_agents::adapter_for(&b.model).has_model_catalog();
                    // An API's model has its own line below; an agent app is named by its `model`.
                    let what = if model_in_use.is_some() && b.kind != BackendKind::AgentCli { String::new() } else { format!(" · {}", b.model) };
                    let ssh = b.ssh_host.as_ref().map(|h| format!(" · ssh {h}")).unwrap_or_default();
                    ui.add(egui::Label::new(RichText::new(format!("{}{what}{ssh}", kind_label(b))).color(t.text_faint).size(theme::CAPTION)).truncate());
                    billing_line(ui, &t, b, app.agent_sign_ins.get(&b.name));
                    // An agent app on this computer: which program runs it, for one installed
                    // where it isn't looked for (#53).
                    if b.kind == BackendKind::AgentCli && b.ssh_host.as_deref().is_none_or(|h| h.trim().is_empty()) {
                        let program = app.backend_options.get(&b.name).and_then(|o| o.command.as_ref());
                        controls(ui, |ui| {
                            // The links at the caption's size, so the line reads as one.
                            ui.style_mut().override_font_id = Some(egui::FontId::proportional(theme::CAPTION));
                            let text = program.map_or_else(|| tr("Program: found automatically"), |p| trf("Program: {path}", &[("path", p)]));
                            ui.add(egui::Label::new(RichText::new(text).color(t.text_faint).size(theme::CAPTION)).truncate());
                            if widgets::link(ui, "Choose…").clicked() {
                                choose_program = Some(b.name.clone());
                            }
                            if program.is_some() && widgets::link(ui, "Find it automatically").clicked() {
                                usual_program = Some(b.name.clone());
                            }
                        });
                        // The saved program is gone (an update moved it): say what runs instead,
                        // and offer to save that one when it's a file of its own (#721).
                        if let Some(instead) = app.program_replaced.get(&b.name) {
                            controls(ui, |ui| {
                                ui.style_mut().override_font_id = Some(egui::FontId::proportional(theme::CAPTION));
                                let text = trf("It isn't there any more, so {program} runs in its place.", &[("program", instead)]);
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(text).color(t.warning).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION))),
                                    )
                                    .wrap(),
                                );
                                let path = std::path::Path::new(instead);
                                if path.parent().is_some_and(|p| !p.as_os_str().is_empty()) && widgets::link(ui, "Use it").clicked() {
                                    use_program = Some((b.name.clone(), instead.clone()));
                                }
                            });
                        }
                    }
                    // The folder it keeps its sign-in in (Claude Code's CLAUDE_CONFIG_DIR), typed
                    // so `~/` and hidden folders work, here or over SSH: another folder is another
                    // account. Saved on Enter or when the field is left; empty is its usual one.
                    if craft_anything_ai::folder_var(b).is_some() {
                        let saved = app.backend_options.get(&b.name).and_then(|o| o.config_dir.clone()).unwrap_or_default();
                        let id = egui::Id::unique(("agent-folder", &b.name));
                        // What was typed stays until it's saved (or refused, so it can be fixed).
                        if folder_drafts.get(&b.name).is_some_and(|d| d.trim() == saved) && !ui.memory(|m| m.has_focus(id)) {
                            folder_drafts.remove(&b.name);
                        }
                        let mut text = folder_drafts.get(&b.name).cloned().unwrap_or_else(|| saved.clone());
                        ui.add_space(theme::space::XS);
                        let label = ui.label(RichText::new(tr("Claude Code folder (CLAUDE_CONFIG_DIR)")).size(theme::CAPTION).color(t.text_dim));
                        ui.label(
                            RichText::new(tr("Its own sign-in, settings and conversations: another folder is another account. Empty: its usual folder."))
                                .color(t.text_faint)
                                .size(theme::CAPTION),
                        );
                        let r = ui.add(widgets::field(ui, &mut text, "~/.claude").id(id).desired_width(260.0)).labelled_by(label.id);
                        if r.changed() {
                            folder_drafts.insert(b.name.clone(), text.clone());
                        }
                        if r.lost_focus() && text.trim() != saved {
                            save_folder = Some((b.name.clone(), text.trim().to_string()));
                        }
                        ui.add_space(theme::space::XS);
                    }
                    // How hard it thinks: every Claude level for Claude, OpenAI's for the OpenAI-style APIs.
                    let effort = craft_anything_ai::effort_in_use(b, app.backend_options.get(&b.name));
                    let effort_levels = craft_anything_ai::effort_levels(b);
                    if b.kind == BackendKind::AgentCli && b.ssh_host.as_deref().is_some_and(|h| !h.trim().is_empty()) {
                        let id = egui::Id::unique(("remote-agent-program", &b.name));
                        let mut program = ui
                            .data_mut(|d| d.get_temp::<String>(id))
                            .unwrap_or_else(|| app.backend_options.get(&b.name).and_then(|o| o.command.clone()).unwrap_or_default());
                        controls(ui, |ui| {
                            ui.label(tr("Remote program"));
                            ui.add(widgets::field(ui, &mut program, &b.model).desired_width(200.0));
                            if widgets::link(ui, "Apply").clicked() {
                                remote_program = Some((b.name.clone(), program.clone()));
                            }
                        });
                        ui.data_mut(|d| d.insert_temp(id, program));
                    }
                    // Which model it uses, and the ones it can be set to (#123).
                    if live_catalog {
                        let options = app.backend_options.get(&b.name);
                        let current = options
                            .and_then(|o| o.cli_model.as_deref())
                            .map(str::to_string)
                            .unwrap_or_else(|| if b.model == "opencode" { tr("OpenCode default") } else { tr("Model default") });
                        ui.label(trf("Model: {model}", &[("model", &current)]));
                        let thinking = options.and_then(|o| o.cli_thinking).map(|d| d.title().to_string()).unwrap_or_else(|| tr("Model default"));
                        ui.label(format!("{}: {thinking}", tr("Thinking depth")));
                        if let Some(picker) = app.agent_model_picker.as_mut().filter(|p| p.context.backend.config.name == b.name) {
                            let previous = picker.model.clone();
                            let apply = crate::builders::agent_model_picker(ui, picker);
                            if picker.model != previous && craft_anything_ai::cli_agents::adapter_for(&b.model).model_catalog_depends_on_selection() {
                                pick_agent_model = Some(b.name.clone());
                            } else if apply {
                                chosen_agent_model = Some((b.name.clone(), picker.model.clone(), picker.thinking));
                            }
                            ui.horizontal(|ui| {
                                if widgets::link(ui, "Reload models").clicked() {
                                    pick_agent_model = Some(b.name.clone());
                                }
                                if widgets::link(ui, "Cancel").clicked() {
                                    close_picker = true;
                                }
                            });
                        } else if widgets::link(ui, "Change…").clicked() {
                            pick_agent_model = Some(b.name.clone());
                        }
                    } else if let Some(current) = model_in_use {
                        controls(ui, |ui| {
                            ui.add(
                                egui::Label::new(RichText::new(trf("Model: {model}", &[("model", &current)])).color(t.text_faint).size(theme::CAPTION))
                                    .truncate(),
                            );
                            match app.model_picker.as_ref().filter(|(n, _)| *n == b.name) {
                                None => {
                                    if widgets::caption_link(ui, "Change…").clicked() {
                                        pick_model = Some(b.name.clone());
                                    }
                                }
                                Some((_, None)) => {
                                    ui.add(crate::widgets::Spinner::new().size(theme::CAPTION).color(t.accent));
                                    ui.label(RichText::new(tr("Asking for its models…")).color(t.text_faint).size(theme::CAPTION));
                                }
                                Some((_, Some(models))) => {
                                    // Claude Code or Codex with no choice saved passes no model, so it
                                    // uses the one its own settings name: `default` is what's shown. An
                                    // API backend's model is its saved `config.model`.
                                    let own_default =
                                        b.kind == BackendKind::AgentCli && craft_anything_ai::cli_agents::adapter_for(&b.model).offers_own_default();
                                    let picked = app.backend_options.get(&b.name).and_then(|o| o.cli_model.clone()).unwrap_or_else(|| {
                                        if own_default { craft_anything_ai::anthropic::CLAUDE_CODE_DEFAULT.to_string() } else { b.model.clone() }
                                    });
                                    let shown = |m: &str| {
                                        if m == craft_anything_ai::anthropic::CLAUDE_CODE_DEFAULT {
                                            tr("Default (its own settings)").to_string()
                                        } else {
                                            m.to_string()
                                        }
                                    };
                                    let r = widgets::dropdown(("model", &b.name))
                                        .width(ui.available_size_before_wrap().x)
                                        .selected_text(shown(&picked))
                                        .truncate()
                                        .show_ui(ui, |ui| {
                                            for m in models {
                                                if widgets::menu_item_truncated(ui, *m == picked, shown(m)).on_hover_text(m).clicked() && *m != picked {
                                                    chosen_model = Some((b.name.clone(), m.clone()));
                                                }
                                            }
                                        });
                                    r.response.on_hover_text(&picked);
                                    if widgets::caption_link(ui, "Cancel").clicked() {
                                        close_picker = true;
                                    }
                                }
                            }
                            if !effort_levels.is_empty() {
                                let label = ui.label(RichText::new(tr("Effort:")).color(t.text_faint).size(theme::CAPTION));
                                let shown = effort.map_or("default", craft_anything_ai::Effort::as_str);
                                widgets::dropdown(("effort", &b.name))
                                    .selected_text(shown)
                                    .show_ui(ui, |ui| {
                                        // Claude always has a level; an OpenAI-style API is sent none until one is chosen.
                                        let unset = (effort_levels != craft_anything_ai::Effort::ALL).then_some(None);
                                        for e in unset.into_iter().chain(effort_levels.iter().map(|&e| Some(e))) {
                                            if widgets::menu_item(ui, e == effort, e.map_or("default", craft_anything_ai::Effort::as_str)).clicked()
                                                && e != effort
                                            {
                                                chosen_effort = Some((b.name.clone(), e));
                                            }
                                        }
                                    })
                                    .response
                                    .labelled_by(label.id);
                            }
                        });
                    }
                    if craft_anything_ai::model_options::supported(b) {
                        if let Some(draft) = app.model_tuning.get_mut(&b.name) {
                            if let Some(choices) = &draft.choices {
                                let mut changed = false;
                                ui.add_enabled_ui(!draft.saving, |ui| {
                                    controls(ui, |ui| {
                                        let ctx_label = ui.label(tr("Context window"));
                                        let label = draft
                                            .context
                                            .and_then(|value| choices.context.iter().find(|choice| choice.value == value))
                                            .map(|choice| tr(&choice.label))
                                            .unwrap_or_else(|| tr("Default"));
                                        widgets::dropdown(("model-context", &b.name))
                                            .selected_text(label)
                                            .show_ui(ui, |ui| {
                                                changed |= widgets::menu_choice(ui, &mut draft.context, None, tr("Default"));
                                                for choice in &choices.context {
                                                    changed |= widgets::menu_choice(ui, &mut draft.context, Some(choice.value), tr(&choice.label));
                                                }
                                            })
                                            .response
                                            .labelled_by(ctx_label.id);
                                    });
                                });
                                if changed {
                                    save_tuning = Some(draft.params());
                                }
                            } else {
                                model_options_loading(ui, &b.name);
                                if let Some(error) = &draft.error {
                                    ui.add(egui::Label::new(RichText::new(error).color(t.danger)).wrap());
                                    if icons::button(ui, "refresh-cw", theme::ControlSize::Small, false, "Load model options").clicked() {
                                        tune_models.push(b.name.clone());
                                    }
                                } else {
                                    ui.add(crate::widgets::Spinner::new().size(theme::CAPTION).color(t.accent));
                                }
                            }
                        } else {
                            model_options_loading(ui, &b.name);
                            tune_models.push(b.name.clone());
                        }
                    }
                }
            }
            if b.kind != BackendKind::AgentCli {
                let list = app.backend_options.get(&b.name).and_then(|o| o.tools).unwrap_or_default();
                // What Auto works out to for this AI, beside the choice (R5.4).
                let auto = if craft_anything_ai::runs_here(b) {
                    tr("Auto: building tools only below a 64k window, every tool from there.")
                } else {
                    tr("Auto: every tool, as this AI is a paid service.")
                };
                // One change at a time: jobs finish in any order, so a second change's refresh could land before the
                // first's and Settings would show the older choice. The row waits for the saving job, as the rate does.
                let job_id = egui::Id::unique(("settings-tool-list-job", &b.name));
                let pending_job = ui.data(|data| data.get_temp::<u64>(job_id));
                let pending = app.jobs.running().any(|job| Some(job.id) == pending_job);
                if !pending && pending_job.is_some() {
                    ui.data_mut(|data| data.remove::<u64>(job_id));
                }
                ui.add_enabled_ui(!pending, |ui| {
                    controls(ui, |ui| {
                        let label = ui.label(tr("Builder's tools"));
                        widgets::dropdown(("tool-list", &b.name))
                            .selected_text(list.as_str())
                            .show_ui(ui, |ui| {
                                for l in craft_anything_ai::ToolList::ALL {
                                    if widgets::menu_item(ui, l == list, l.as_str()).clicked() && l != list {
                                        chosen_tools = Some((b.name.clone(), l, job_id));
                                    }
                                }
                            })
                            .response
                            .labelled_by(label.id);
                        ui.label(RichText::new(auto).color(t.text_faint).size(theme::CAPTION));
                    });
                });
                let saved = app.backend_options.get(&b.name).and_then(|o| o.requests_per_minute).unwrap_or_default();
                // Drafts and pending jobs belong to this backend, independently of the
                // responsive parent UI or a new error's scroll-area identity.
                let id = egui::Id::unique(("settings-request-rate", &b.name));
                let saved_text = if saved == 0 { String::new() } else { saved.to_string() };
                let (mut text, pending_job) = ui.data(|data| data.get_temp::<(String, Option<u64>)>(id)).unwrap_or((saved_text.clone(), None));
                let pending = app.jobs.running().any(|job| Some(job.id) == pending_job);
                ui.add_enabled_ui(!pending, |ui| {
                    controls(ui, |ui| {
                        let label = ui.label(tr("Requests per minute"));
                        ui.add(egui::TextEdit::singleline(&mut text).id(id.with("input")).hint_text("0").desired_width(90.0))
                            .labelled_by(label.id)
                            .on_hover_text(tr("Set to 0 for no limit."));
                        let rate = if text.trim().is_empty() { Some(0) } else { text.trim().parse::<u32>().ok() };
                        let changed_rate = rate.filter(|rate| *rate != saved);
                        let apply = widgets::primary_icon(ui, None, "Apply", changed_rate.is_some());
                        if apply.clicked()
                            && let Some(rate) = changed_rate
                        {
                            save_request_rate = Some((b.name.clone(), rate, id));
                        }
                        if rate.is_none() {
                            ui.label(RichText::new(tr("Enter a whole number, or 0 for no limit.")).color(t.danger));
                        }
                    });
                });
                if pending || text != saved_text {
                    ui.data_mut(|data| data.insert_temp(id, (text, pending_job)));
                } else {
                    ui.data_mut(|data| data.remove::<(String, Option<u64>)>(id));
                }
            }
            // A key saved in the app silently wins over the environment's, so it can be replaced
            // here without removing the AI (#1358). Every API backend can need one; agent apps
            // sign in their own way. The field stays even when a key is saved, so a replacement
            // doesn't need Forget first.
            if b.kind != BackendKind::AgentCli {
                // A save or forget for this backend is still running: no later action may be
                // submitted until it finishes, so workers can't overtake one another. Other
                // backends keep their controls.
                ui.add_space(theme::space::SM);
                ui.add_enabled_ui(!app.backend_key_pending.contains(&b.name), |ui| {
                    let saved = app.backend_keys.as_ref().and_then(|keys| keys.get(&b.name).copied()) == Some(true);
                    let key = key_drafts.entry(b.name.clone()).or_default();
                    controls(ui, |ui| {
                        let width = ui.available_width().clamp(0.0, 260.0);
                        let r = ui.add(widgets::field(ui, key, "API key (stored in your system keychain)").password(true).desired_width(width));
                        widgets::named(r, &trf("{name} key", &[("name", &b.name)]));
                        let k = key.trim().to_string();
                        if widgets::primary_icon(ui, None, "Save", !k.is_empty()).clicked() && !k.is_empty() {
                            // Keep the draft until the save succeeds; a failure must not lose it.
                            save_key = Some((b.name.clone(), k));
                        }
                        if saved {
                            widgets::pill(ui, "Key saved", t.success, t.raised);
                            if widgets::ghost(ui, None, "Forget the key").clicked() {
                                forget_key = Some(b.name.clone());
                            }
                        }
                    });
                });
            }
            ui.add_space(theme::space::MD);
            controls(ui, |ui| {
                if app.state.backend.as_ref() != Some(&b.name) && widgets::secondary(ui, None, "Use for chat").clicked() {
                    pick = Some(b.name.clone());
                }
                // Who builds: the chosen one says so (click to go back to automatic).
                if app.builder.as_ref() == Some(&b.name) {
                    if widgets::secondary(ui, Some("hammer"), "Builds").on_hover_text(tr("Builds use this one. Click to choose automatically again.")).clicked()
                    {
                        builds = Some(None);
                    }
                } else if b.enabled && widgets::secondary(ui, None, "Build with this").clicked() {
                    builds = Some(Some(b.name.clone()));
                }
                // Who takes a game's files out in Deep mode (an API backend, such as one through OpenRouter).
                if b.kind != BackendKind::AgentCli {
                    if app.extractor.as_ref() == Some(&b.name) {
                        if widgets::secondary(ui, Some("package"), "Extracts")
                            .on_hover_text(tr("In Deep mode this one takes a game's own files out after the study. Click to stop."))
                            .clicked()
                        {
                            extracts = Some(None);
                        }
                    } else if b.enabled && widgets::secondary(ui, None, "Extract with this").clicked() {
                        extracts = Some(Some(b.name.clone()));
                    }
                }
                // A local coding agent's Check asks it whether it's signed in; it stands in for Test.
                let local_agent = b.kind == BackendKind::AgentCli && b.ssh_host.as_deref().is_none_or(|host| host.trim().is_empty());
                if local_agent {
                    let pending = app.agent_connections.get(&b.name) == Some(&None);
                    ui.add_enabled_ui(!pending, |ui| {
                        if widgets::secondary(ui, None, if pending { "Checking" } else { "Check" }).clicked() {
                            check_agent = Some(b.name.clone());
                        }
                    });
                }
                // Off: kept with its key, but nothing uses it.
                let (label, tip) = if b.enabled {
                    ("Turn off", "Nothing uses it until it's on again; it keeps its key.")
                } else {
                    ("Turn on", "Builds and answers may use it again.")
                };
                if widgets::secondary(ui, None, label).on_hover_text(tr(tip)).clicked() {
                    toggle = Some((b.name.clone(), !b.enabled));
                }
                if !local_agent {
                    if matches!(app.row_tests.get(&b.name), Some(model_pick::RowTest::Running)) {
                        ui.add_enabled_ui(false, |ui| widgets::secondary(ui, None, "Testing…"));
                    } else if widgets::secondary(ui, None, "Test").clicked() {
                        test = Some(b.name.clone());
                    }
                }
                if confirming.as_ref() == Some(&b.name) {
                    // A key save or forget for this backend is still running: the save could
                    // write the key back after the backend and its key are gone.
                    ui.add_enabled_ui(!app.backend_key_pending.contains(&b.name), |ui| {
                        if widgets::danger(ui, Some("trash-2"), "Remove it and its key").clicked() {
                            remove = Some(b.name.clone());
                        }
                    });
                    if widgets::ghost(ui, None, "Keep it").clicked() {
                        ui.data_mut(|d| d.remove::<String>(confirm_id));
                    }
                }
            });
            match app.row_tests.get(&b.name) {
                Some(model_pick::RowTest::Answered(r)) => {
                    ui.add(egui::Label::new(RichText::new(model_pick::row_test_words(r)).color(t.success).size(theme::CAPTION)).truncate());
                }
                Some(model_pick::RowTest::Failed(e)) => {
                    ui.add(egui::Label::new(RichText::new(e).color(t.danger).size(theme::CAPTION)).truncate()).on_hover_text(e);
                }
                _ => {}
            }
            if !b.enabled {
                ui.label(RichText::new(tr("Off")).color(t.text_faint).size(theme::CAPTION));
            }
            if let Some(Some(result)) = app.agent_connections.get(&b.name) {
                let (message, color) = match result {
                    Ok(message) => (message, t.text_dim),
                    Err(message) => (message, t.danger),
                };
                ui.label(RichText::new(message).color(color).size(theme::CAPTION));
            }
        });
        ui.add_space(theme::space::SM);
    }
    key_drafts.retain(|name, _| app.backends.iter().any(|backend| &backend.name == name));
    app.backend_key_inputs = key_drafts;
    app.folder_inputs = folder_drafts;
    if let Some((name, rate, id)) = save_request_rate {
        let job = app.set_requests_per_minute(&name, rate);
        let text = if rate == 0 { String::new() } else { rate.to_string() };
        ui.data_mut(|data| data.insert_temp(id, (text, Some(job))));
    }
    if let Some((name, list, id)) = chosen_tools {
        let job = app.set_tool_list(&name, list);
        ui.data_mut(|data| data.insert_temp(id, job));
    }
    if let Some((name, key)) = save_key {
        app.save_backend_key(name, key);
    }
    if let Some(name) = forget_key {
        app.remove_backend_key(name);
    }
    if let Some((name, on)) = toggle {
        app.set_backend_enabled(&name, on);
    }
    if let Some(name) = check_agent {
        app.check_agent_connection(name);
    }
    if let Some(name) = test {
        app.test_backend(&name);
    }
    if let Some(name) = choose_program {
        app.picking_program_for = Some(name);
        app.pick(Pick::AgentProgram);
    }
    if let Some(name) = usual_program {
        app.set_agent_program(&name, None);
    }
    if let Some((name, program)) = use_program {
        app.set_agent_program(&name, Some(program));
    }
    if let Some((name, folder)) = save_folder {
        app.set_agent_folder(&name, Some(folder));
    }
    if let Some(name) = pick_model {
        app.pick_model(&name);
    }
    if let Some((name, program)) = remote_program {
        app.set_agent_program(&name, Some(program));
    }
    if let Some(name) = pick_agent_model {
        app.reload_agent_model(&name);
    }
    if let Some((name, model, thinking)) = chosen_agent_model {
        app.set_agent_model(&name, model, thinking);
    }
    if let Some((name, model)) = chosen_model {
        app.set_model(&name, &model);
    }
    if let Some((name, effort)) = chosen_effort {
        app.set_effort(&name, effort);
    }
    if close_picker {
        app.model_picker = None;
        app.agent_model_picker = None;
    }
    for name in tune_models {
        app.pick_model_options(&name);
    }
    if let Some(params) = save_tuning {
        app.set_model_options(params);
    }
    if let Some(name) = remove {
        ui.data_mut(|d| d.remove::<String>(confirm_id));
        app.remove_backend(&name);
    }
    if let Some(p) = pick {
        app.choose_backend(Some(p));
    }
    if let Some(b) = builds {
        app.set_role(craft_anything_ai::Role::Builder, b);
    }
    if let Some(e) = extracts {
        app.set_role(craft_anything_ai::Role::Extractor, e);
    }
    ui.add_space(theme::space::SM);
    let detected = app.detected.clone().unwrap_or_default();
    widgets::caption(ui, "Found on this computer");
    let tab = ui
        .horizontal_wrapped(|ui| {
            let tab = crate::detect_tabs::buttons(ui, &mut app.state.detect_tab, &detected, &app.detect_left_out);
            if app.detecting {
                ui.add(crate::widgets::Spinner::new().color(t.accent));
            } else if widgets::secondary(ui, Some("radar"), "Detect").clicked() {
                app.detect_backends();
            }
            tab
        })
        .inner;
    crate::detect_tabs::blurb(ui, tab);
    ui.add_space(theme::space::XS);
    if tab == crate::detect_tabs::DetectTab::Custom {
        server_form(app, ui);
        return;
    }
    if !app.detecting {
        crate::detect_tabs::left_out_line(ui, &app.detect_left_out, tab);
    }
    if detected.is_empty() && !app.detecting {
        ui.label(
            RichText::new(tr("Nothing found yet. We look for coding agents (Claude Code, Codex, Gemini CLI: many need no API key once you sign in), API keys and local model servers (llama.cpp, LM Studio). One on another port or computer can be added on the Custom endpoint tab."))
                .color(t.text_faint),
        );
    }
    let shown = detected.iter().filter(|d| crate::detect_tabs::tab_of(d) == tab).count();
    if shown == 0 && !detected.is_empty() && !app.detecting {
        ui.label(RichText::new(tr("Nothing of this kind was found.")).color(t.text_faint));
    }
    for d in detected.into_iter().filter(|d| crate::detect_tabs::tab_of(d) == tab) {
        let configured = app.backends.iter().any(|b| b.name == d.suggestion.name);
        let ssh = d.suggestion.ssh_host.as_deref().map(str::trim).filter(|h| !h.is_empty());
        let saved = app.backend_options.get(&d.suggestion.name);
        let options = add_options(&d.suggestion, configured, saved, app.state.remote_commands.get(&d.suggestion.name).map(String::as_str));
        widgets::panel(&t).show(ui, |ui| {
            ui.set_width(ui.available_width());
            // The buttons first, in the top right corner, then the name and reason wrapped in the
            // width they leave: a label in a horizontal row doesn't wrap, so a long reason ran on
            // under the Add button.
            // Child uis (not scopes, which would move the cursor down after each), then one advance.
            let top = ui.available_rect_before_wrap();
            let mut right_ui = ui.new_child(egui::UiBuilder::new().max_rect(top).layout(egui::Layout::right_to_left(egui::Align::Min)));
            if configured {
                widgets::pill(&mut right_ui, "Added", t.success, t.raised);
                // Claude Code once more, to give it another account's folder.
                if craft_anything_ai::folder_var(&d.suggestion).is_some()
                    && widgets::link(&mut right_ui, "Add another").on_hover_text(tr("Add it again, to choose another account's folder for it.")).clicked()
                {
                    let taken = |n: &String| app.backends.iter().any(|b| &b.name == n);
                    if let Some(name) = (2..100).map(|i| format!("{} {i}", d.suggestion.name)).find(|n| !taken(n)) {
                        app.add_backend_with_options(craft_anything_ai::BackendConfig { name, ..d.suggestion.clone() }, options.clone(), None);
                    }
                }
            } else if !d.needs_key && widgets::primary(&mut right_ui, "Add").clicked() {
                app.add_backend_with_options(d.suggestion.clone(), options.clone(), None);
            }
            let right = right_ui.min_rect();
            // Nothing on the right (a key to paste below instead): the text takes the whole width.
            let text_right = if right.width() > 0.0 { right.left() - ui.spacing().item_spacing.x } else { top.right() };
            let mut left_ui =
                ui.new_child(egui::UiBuilder::new().max_rect(top.with_max_x(text_right.max(top.left()))).layout(egui::Layout::top_down(egui::Align::Min)));
            left_ui.add(egui::Label::new(RichText::new(&d.suggestion.name).font(theme::medium(theme::SMALL))).wrap());
            left_ui.add(
                egui::Label::new(RichText::new(&d.reason).color(t.text_faint).size(theme::CAPTION).line_height(Some(theme::leading(theme::CAPTION)))).wrap(),
            );
            ui.advance_cursor_after_rect(left_ui.min_rect().union(right));
            // A host from ~/.ssh/config may run the agent under another name or path: give it
            // before adding, so the check runs that command instead of the usual one.
            if let Some(host) = ssh
                && d.suggestion.kind == BackendKind::AgentCli
            {
                ui.add_space(theme::space::XS);
                let usual = craft_anything_ai::cli_agents::program_for(&d.suggestion.model);
                let saved = app.backend_options.get(&d.suggestion.name).and_then(|options| options.command.clone());
                let command = app.state.remote_commands.entry(d.suggestion.name.clone()).or_insert_with(|| saved.unwrap_or_default());
                ui.add(
                    egui::TextEdit::singleline(command)
                        .hint_text(trf("{program} (or its path on {host})", &[("program", &usual), ("host", host)]))
                        .desired_width(320.0)
                        .frame(widgets::text_field_frame(&t)),
                );
            }
            // Hosted API providers accept a pasted key even when the environment already has one,
            // so a different key can be stored without editing environment variables (#1358).
            if crate::detect_tabs::can_paste_key(&d) && !configured {
                let width = (ui.available_width() - FRAME).clamp(0.0, 260.0);
                key_controls(
                    app,
                    ui,
                    &d,
                    KeyCard {
                        hint: "API key (stored in your system keychain)",
                        width,
                        first_run: false,
                        connect: if d.needs_key { "Add" } else { "Add with key" },
                    },
                );
            }
        });
        ui.add_space(theme::space::SM);
    }

    ui.add_space(theme::space::SM);
    add_agent_by_program(app, ui);
}

/// What a row of Settings → AI says an AI is: its kind, and for a custom endpoint where it is.
fn kind_label(b: &BackendConfig) -> String {
    let kind = tr(b.kind.label());
    let host = b.base_url.as_deref().and_then(|u| u.split_once("://")).and_then(|(_, rest)| rest.split('/').next()).filter(|h| !h.is_empty());
    match (b.kind, host) {
        (BackendKind::OpenaiCompatible, Some(host)) => format!("{kind} · {host}"),
        _ => kind,
    }
}

/// How a card that asks for a key looks: its field, and the button that adds it.
pub(crate) struct KeyCard {
    pub first_run: bool,
    pub hint: &'static str,
    pub width: f32,
    pub connect: &'static str,
}

/// The key field of a card, then (once a key has been pasted) the models it offers, then the button
/// that adds the AI with the one chosen. First run and Settings share it.
pub(crate) fn key_controls(app: &mut CraftApp, ui: &mut Ui, d: &Detected, card: KeyCard) {
    let name = d.suggestion.name.clone();
    let key = {
        let key = app.key_inputs.entry(name.clone()).or_default();
        let salt = if card.first_run { "first-run-detected-key" } else { "detected-key" };
        let width = card.width.min(ui.available_width().max(0.0));
        let r = ui.add(widgets::field(ui, key, card.hint).id_salt((salt, &name)).password(true).desired_width(width));
        widgets::named(r, &trf("{name} key", &[("name", &name)]));
        key.trim().to_string()
    };
    let ask = model_pick::key_looks_real(&key).then(|| Ask { kind: d.suggestion.kind, base_url: d.suggestion.base_url.clone(), key: key.clone() });
    let listing = ask.is_some();
    let slot = Slot::Card(name.clone());
    model_pick::drive(app, ui, &slot, ask, &d.suggestion.model, model_pick::Start::Chat);
    ui.add_space(theme::space::XS);
    let mut connect = false;
    let height = widgets::control_height();
    // Keep the model picker and button centred; stack them if a narrow card cannot fit both.
    let size = theme::ControlSize::Medium;
    let button_width = widgets::label_galley(ui, &tr(card.connect), size.text(), Tokens::get(ui.ctx()).text).size().x + 2.0 * size.pad_x();
    let gap = ui.spacing().item_spacing.x;
    let narrow = listing && ui.available_width() < button_width + gap + 80.0;
    let actions = |ui: &mut Ui| {
        connect = widgets::primary_icon(ui, None, card.connect, !key.is_empty()).clicked() && !key.is_empty();
        if listing {
            let width = (ui.available_width() - gap).max(1.0);
            ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                model_pick::model_picker(ui, ("card-model", &name), model_pick::choice_mut(app, &slot), width);
            });
        }
    };
    if narrow {
        ui.vertical(actions);
    } else {
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), height), egui::Layout::right_to_left(egui::Align::Center), actions);
    }
    if listing {
        model_pick::status_line(ui, model_pick::choice_mut(app, &slot), None);
    }
    if connect {
        let mut config = d.suggestion.clone();
        let chosen = model_pick::choice_mut(app, &slot).chosen().to_string();
        if !chosen.is_empty() {
            config.model = chosen;
        }
        // The key goes to the keychain; the app keeps no copy of it.
        app.key_inputs.remove(&name);
        app.card_models.remove(&name);
        app.add_backend(config, Some(key));
    }
}

/// The AI the form describes, and the key typed for it. `None` when its service is unknown.
pub(crate) fn form_config(form: &ServerForm) -> Option<(BackendConfig, Option<String>)> {
    let services = craft_anything_ai::providers::services();
    let s = services.get(form.service)?;
    let typed = form.name.trim();
    let name = if typed.is_empty() && !s.needs_address { s.name.to_string() } else { typed.to_string() };
    let base_url = if s.needs_address { Some(form.address.trim().trim_end_matches('/').to_string()) } else { s.base_url.map(str::to_string) };
    let model = Some(form.choice.chosen()).filter(|m| !m.is_empty()).unwrap_or(s.default_model).to_string();
    let model = if s.needs_address && form.choice.chosen().is_empty() { String::new() } else { model };
    let key = Some(form.key.trim().to_string()).filter(|k| !k.is_empty());
    Some((BackendConfig { name, kind: s.kind, model, base_url, ssh_host: None, enabled: true }, key))
}

/// A fingerprint of what a test was for, so its answer isn't shown for a form that has changed since.
pub(crate) fn form_signature(form: &ServerForm) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    (form.service, form.address.trim(), form.key.trim(), form.choice.chosen()).hash(&mut h);
    h.finish()
}

fn form_address(address: &str) -> &str {
    address.trim().trim_end_matches('/')
}

/// What the form asks the service for its models with, once there is enough to ask.
fn form_ask(form: &ServerForm, service: &craft_anything_ai::providers::Service) -> Option<Ask> {
    let key = form.key.trim().to_string();
    if service.needs_address {
        let address = form_address(&form.address);
        let web = address.split_once("://").is_some_and(|(scheme, rest)| matches!(scheme, "http" | "https") && !rest.is_empty());
        // The key goes only to the address it was typed or tested with.
        let key = if form_address(&form.key_address) == address { key } else { String::new() };
        return web.then(|| Ask { kind: service.kind, base_url: Some(address.to_string()), key });
    }
    // A hosted service is asked only once the key looks whole, as on the key cards: a pause while
    // typing never sends part of a key.
    model_pick::key_looks_real(&key).then(|| Ask { kind: service.kind, base_url: service.base_url.map(str::to_string), key })
}

/// A field label painted in the form's left column (painted, so a screen reader gets each field's
/// own name from the field, not a second copy from here).
/// `add` gets the width the control gets (all rows share it: from the field column to the form's
/// right edge) and returns the control's rect, which the label is centred on.
fn form_row(ui: &mut Ui, label_w: f32, label: &str, add: impl FnOnce(&mut Ui, f32) -> egui::Rect) {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        let left = ui.cursor().left();
        ui.add_space(label_w);
        let rect = add(ui, ui.available_width());
        let g = widgets::label_galley(ui, &tr(label), theme::CAPTION, t.text_dim);
        ui.painter().galley_with_override_text_color(egui::pos2(left, rect.center().y - g.size().y / 2.0), g, t.text_dim);
    });
}

/// An AI that "Look for AI" can't find: a server on this network, another computer's, or a hosted
/// service with its key. Models are looked for once the address or key is typed; nothing is saved
/// until Add. The first run's AI step shows it too, on its Custom endpoint tab.
pub(crate) fn server_form(app: &mut CraftApp, ui: &mut Ui) {
    // Left-aligned wherever it is shown (the first run's column centres what it holds).
    ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| server_form_body(app, ui));
}

fn server_form_body(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let services = craft_anything_ai::providers::services();
    ui.add_space(theme::space::SM);
    widgets::caption(ui, "Custom LLM endpoint");
    ui.label(
        RichText::new(tr("Any engine that speaks the OpenAI API, such as llama.cpp, or a hosted service with its key."))
            .color(t.text_faint)
            .size(theme::CAPTION),
    );
    ui.add_space(theme::space::SM);
    let service_at = app.server_form.service.min(services.len().saturating_sub(1));
    let Some(service) = services.get(service_at) else { return };
    // One left edge: the label column is as wide as the widest translated label.
    let label_w = ["Service", "Name", "Address", "API key", "Model"]
        .iter()
        .map(|l| widgets::label_galley(ui, &tr(l), theme::CAPTION, t.text_dim).size().x)
        .fold(0.0_f32, f32::max)
        .ceil()
        + 12.0;
    let field = |ui: &mut Ui, w: f32, text: &mut String, hint: &str, name: &str, secret: bool| {
        let r = ui.add(widgets::field(ui, text, hint).password(secret).desired_width(w));
        widgets::named(r, name).rect
    };
    let form = &mut app.server_form;
    form_row(ui, label_w, "Service", |ui, w| {
        let r = widgets::combo(ui, egui::ComboBox::from_id_salt("endpoint-service"), w, service.name, |ui| {
            for (i, s) in services.iter().enumerate() {
                if ui.selectable_label(i == service_at, s.name).clicked() && i != service_at {
                    // The name follows the service unless the person typed their own.
                    if form.name.trim().is_empty() || form.name.trim() == service.name {
                        form.name = if s.needs_address { String::new() } else { s.name.to_string() };
                    }
                    form.service = i;
                    form.test = None;
                    // The old service's list, pick and key would otherwise go to the new one's address
                    // (the key with the next model listing, unasked).
                    form.choice = Default::default();
                    form.key.clear();
                }
            }
        });
        widgets::named(r.response, "Service").rect
    });
    form_row(ui, label_w, "Name", |ui, w| field(ui, w, &mut form.name, "e.g. Home server", "AI name", false));
    if service.needs_address {
        form_row(ui, label_w, "Address", |ui, w| field(ui, w, &mut form.address, "e.g. http://192.168.1.20:8080/v1", "Server address", false));
    }
    let key_before = form.key.clone();
    form_row(ui, label_w, "API key", |ui, w| field(ui, w, &mut form.key, "if it needs one", "API key", true));
    if form.key != key_before {
        form.key_address = form.address.clone();
    }
    let ask = form_ask(form, service);
    // Test needs only what the listing needs; Add also needs a name.
    let can_test = ask.is_some();
    let default_model = service.default_model;
    // Taken out while the form's other fields are drawn, and put back after.
    let mut choice = std::mem::take(&mut form.choice);
    form_row(ui, label_w, "Model", |ui, w| model_pick::model_picker(ui, "endpoint", &mut choice, w));
    form.choice = choice;
    // An own server picks its chat model itself (the one it has loaded) unless the person names one.
    let start = if service.needs_address { model_pick::Start::Automatic } else { model_pick::Start::Chat };
    model_pick::drive(app, ui, &Slot::Form, ask, default_model, start);
    let form = &mut app.server_form;
    // The status line keeps its height: nothing moves when text appears.
    let signature = form_signature(form);
    let line = form.test.as_ref().filter(|t| t.signature == signature).map(|t| t.line.clone());
    let ready = !form.name.trim().is_empty() || !service.needs_address;
    let ready = ready && if service.needs_address { !form.address.trim().is_empty() } else { !form.key.trim().is_empty() };
    // One server at a time: pressing Add again while it's asked would only start a second wait.
    let addable = ready && form.connecting.is_none();
    let (mut add, mut test) = (false, false);
    ui.add_space(theme::space::XS);
    // One fixed-height row: the status on the left from the field column, the buttons on the right.
    let gap = ui.spacing().item_spacing.x;
    ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 34.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
        let added = widgets::primary_icon(ui, Some("plus"), "Add", addable);
        add = added.clicked() && addable;
        test = ui.add_enabled_ui(can_test, |ui| widgets::secondary(ui, Some("activity"), "Test")).inner.clicked() && can_test;
        let width = ui.available_width() - label_w - gap;
        model_pick::status_line_w(ui, &form.choice, line.as_ref(), width, false);
    });
    // A server still starting or loading a model may take up to a minute to answer: say it's being
    // asked and for how long, so the form doesn't look like nothing happened (#1429).
    let mut stop = None;
    if let Some((job, name, started)) = &form.connecting {
        let seconds = started.elapsed().as_secs().to_string();
        ui.horizontal(|ui| {
            // From the field column, like the status line above it.
            ui.add_space(label_w + gap - ui.spacing().item_spacing.x);
            ui.add(widgets::Spinner::new().size(theme::CAPTION).color(t.accent));
            ui.label(
                RichText::new(trf("Connecting to {name}… {seconds} s", &[("name", name), ("seconds", &seconds)])).color(t.text_faint).size(theme::CAPTION),
            );
            // Waiting out the minute isn't the only way: what was typed stays to fix and add again.
            if widgets::secondary(ui, Some("x"), "Stop").clicked() {
                stop = Some(*job);
            }
        });
        // The seconds count on even when the spinner is out of view.
        ui.ctx().request_repaint_after(std::time::Duration::from_secs(1));
    }
    if let Some(job) = stop {
        app.jobs.cancel(job);
    }
    if add {
        app.add_server();
    }
    if test {
        // Testing sends the key to this address, so the listing may use it there too.
        app.server_form.key_address = app.server_form.address.clone();
        app.test_endpoint();
    }
}

/// A number field; true when it changed.
/// A number box drawn like the other controls: control height and font, and one width, so a
/// column of them lines up.
pub(crate) fn number<T: egui::emath::Numeric>(ui: &mut Ui, value: &mut T, range: std::ops::RangeInclusive<T>, prefix: &str, suffix: &str) -> bool {
    let h = widgets::control_height();
    ui.scope(|ui| {
        ui.style_mut().text_styles.insert(egui::TextStyle::Button, theme::medium(widgets::CONTROL_TEXT));
        ui.spacing_mut().interact_size = Vec2::new(NUMBER_W, h);
        label_from_row(ui.add(egui::DragValue::new(value).range(range).prefix(prefix).suffix(suffix)), ui).changed()
    })
    .inner
}

/// How wide a [`number`] box is.
const NUMBER_W: f32 = 80.0;

fn builds(app: &mut CraftApp, ui: &mut Ui) {
    let mut changed = false;
    let b = &mut app.settings.build;
    row(ui, "Good enough", "How alike a rebuild must look to the original before refining stops.", |ui| {
        changed |= number(ui, &mut b.good_enough, 50.0..=100.0, "", " %");
    });
    row(ui, "Refining rounds", "At most this many rounds of fixes after the first build.", |ui| {
        changed |= number(ui, &mut b.max_rounds, 0..=20, "", "");
    });
    row(ui, "Website pages", "Other pages of a website studied and compared besides the one you gave.", |ui| {
        changed |= number(ui, &mut b.max_pages, 0..=craft_anything_ai::rebuild::kinds::website::MAX_ROUTES, "", "");
    });
    row(ui, "Match my pictures", "Apps and games: keep refining until they look this alike to your pictures. Off, the likeness is only reported.", |ui| {
        let mut on = b.picture_good_enough.is_some();
        if widgets::toggle(ui, &mut on, "Use as a goal").changed() {
            b.picture_good_enough = on.then_some(80.0);
            changed = true;
        }
        if let Some(v) = &mut b.picture_good_enough {
            changed |= number(ui, v, 30.0..=100.0, "", " %");
        }
    });
    row(
        ui,
        "Accessibility floor",
        "Websites: every page must give its controls a name, its pictures an alt attribute and say its language, even where the original doesn't. A floor, not an accessibility audit.",
        |ui| {
            changed |= widgets::toggle(ui, &mut b.a11y_floor, "Hold to the floor").changed();
        },
    );
    row(ui, "Builds at once", "How many projects may build at the same time. More wait their turn.", |ui| {
        changed |= number(ui, &mut b.parallel, 1..=8, "", "");
    });
    row(
        ui,
        "Command time limit",
        "A builder's command that asks for no time limit stops after 20 minutes, or this limit if it is lower; it may ask for up to this, at most 8 hours (480 minutes). New and existing projects use it unless the project sets its own.",
        |ui| {
            let minutes = format!(" {}", tr("min"));
            changed |= number(ui, &mut b.command_limit_minutes, craft_anything_engine::settings::COMMAND_LIMIT_MINUTES, "", &minutes);
        },
    );
    row(
        ui,
        "Spending limit for new projects",
        "A build stops and asks once API keys were billed this much for it. Only builds billed to an API key count. A coding agent on an API key is checked between its turns, so one turn may go over; one run over SSH isn't checked. Each project keeps its own once created.",
        |ui| {
            let mut on = b.spending_limit_usd.is_some();
            if widgets::toggle(ui, &mut on, "Stop at a limit").changed() {
                b.spending_limit_usd = on.then_some(craft_anything_engine::workspace::BUILD_BUDGET_USD);
                changed = true;
            }
            match &mut b.spending_limit_usd {
                Some(v) => changed |= number(ui, v, 0.0..=10_000.0, "$", ""),
                None => {
                    ui.label(RichText::new(tr("No limit")).color(Tokens::get(ui.ctx()).text_dim));
                }
            }
        },
    );
    row(
        ui,
        "Show the limits before a new project's first build",
        "A card names the limits a new project will use, and its build starts when you pick Start. Off, the build's feed names them instead.",
        |ui| {
            changed |= widgets::toggle(ui, &mut b.limits_before_first_build, "Show the card").changed();
        },
    );
    ui.add_space(theme::space::SM);
    if let Some(bytes) = app.pinned_copy_bytes {
        row(ui, "Pinned builds", "Size", |ui| {
            ui.label(craft_anything_engine::evidence::human_bytes(bytes));
        });
    }
    widgets::caption(ui, "Generated art (games)");
    let a = &mut app.settings.assets;
    row(
        ui,
        "Budget for a new project",
        "What a new game may spend on generated pictures and 3D models before you're asked. Each project keeps its own.",
        |ui| {
            changed |= number(ui, &mut a.budget_usd, 0.0..=10_000.0, "$", "");
        },
    );
    let table = craft_anything_engines::assets::Catalogue::built_in();
    one_control(ui, "Picture model", "What pictures and textures are made with.", |ui| {
        let current = table.image_model(a.image_model.as_deref()).or_else(|_| table.image_model(None)).map(|m| m.name.clone()).unwrap_or_default();
        let r = widgets::dropdown("image-model").selected_text(current).show_ui(ui, |ui| {
            for m in table.images() {
                let cost = m.cost(craft_anything_engines::assets::Shape::Square);
                let label = if cost > 0.0 {
                    format!("{} · {} {}", m.name, crate::usage::asset_cost_words(cost), tr("a picture"))
                } else {
                    format!("{} · {}", m.name, tr("on your server"))
                };
                let on = a.image_model.as_deref() == Some(m.id.as_str());
                if widgets::menu_item(ui, on, label).on_hover_text(&m.licence).clicked() && !on {
                    a.image_model = Some(m.id.clone());
                    changed = true;
                }
            }
        });
        label_from_row(r.response, ui);
    });
    if table.image_model(app.settings.assets.image_model.as_deref()).is_ok_and(|m| m.id == craft_anything_engines::assets::comfyui::ID) {
        changed |= comfy_rows(app, ui);
    }
    if changed {
        app.settings_changed();
    }
}

/// The picture model is ComfyUI: where the server is, which checkpoint, an optional workflow, and
/// a Test. Fields share the label column and width. Test also lists available checkpoints.
/// Returns true when a setting changed.
fn comfy_rows(app: &mut CraftApp, ui: &mut Ui) -> bool {
    let t = Tokens::get(ui.ctx());
    let mut changed = false;
    let label_w = ["Address", "Checkpoint", "Workflow"]
        .iter()
        .map(|l| widgets::label_galley(ui, &tr(l), theme::CAPTION, t.text_dim).size().x)
        .fold(0.0_f32, f32::max)
        .ceil()
        + 12.0;
    ui.add_space(theme::space::SM);
    ui.scope(|ui| {
        ui.set_max_width(480.0);
        let field = |ui: &mut Ui, w: f32, text: &mut String, hint: &str, name: &str| {
            let r = ui.add(widgets::field(ui, text, hint).desired_width(w));
            (widgets::named(r.clone(), name).rect, r.changed())
        };
        let address = &mut app.settings.assets.comfyui.address;
        form_row(ui, label_w, "Address", |ui, w| {
            let (rect, edited) = field(ui, w, address, "e.g. http://192.168.1.20:8188", "ComfyUI address");
            changed |= edited;
            rect
        });
        let address = &app.settings.assets.comfyui.address;
        model_pick::bind_comfy_address(&mut app.comfy_form, address);
        let can_test = craft_anything_engines::assets::comfyui::clean_address(address).is_ok();
        // The saved checkpoint is what the picker starts on, before any list has come.
        let saved = app.settings.assets.comfyui.checkpoint.clone();
        let choice = &mut app.comfy_form.choice;
        if choice.typed_model.is_empty() && choice.picked.is_empty() && !saved.is_empty() {
            choice.typed_model.clone_from(&saved);
            choice.picked = saved.clone();
        }
        let mut choice = std::mem::take(&mut app.comfy_form.choice);
        form_row(ui, label_w, "Checkpoint", |ui, w| model_pick::model_picker(ui, "comfy-checkpoint", &mut choice, w));
        app.comfy_form.choice = choice;
        let c = &mut app.settings.assets.comfyui;
        let mut workflow = c.workflow.clone().unwrap_or_default();
        form_row(ui, label_w, "Workflow", |ui, w| {
            let (rect, edited) = field(ui, w, &mut workflow, "API-format workflow JSON, optional", "ComfyUI workflow");
            if edited {
                c.workflow = (!workflow.trim().is_empty()).then_some(workflow);
                changed = true;
            }
            rect
        });
        let picked = app.comfy_form.choice.chosen().to_string();
        if picked != app.settings.assets.comfyui.checkpoint {
            app.settings.assets.comfyui.checkpoint = picked;
            changed = true;
        }
        let signature = model_pick::comfy_signature(&app.settings.assets.comfyui.address);
        let line = app.comfy_form.test.as_ref().filter(|x| x.signature == signature).map(|x| x.line.clone());
        let mut test = false;
        ui.add_space(theme::space::XS);
        let gap = ui.spacing().item_spacing.x;
        ui.allocate_ui_with_layout(Vec2::new(ui.available_width(), 30.0), egui::Layout::right_to_left(egui::Align::Center), |ui| {
            // Greyed out until the address looks like a web address, as on the AI form.
            test = ui.add_enabled_ui(can_test, |ui| widgets::secondary(ui, Some("activity"), "Test")).inner.clicked() && can_test;
            let width = ui.available_width() - label_w - gap;
            model_pick::status_line_w(ui, &app.comfy_form.choice, line.as_ref(), width, true);
        });
        if test {
            app.test_comfyui();
        }
        ui.label(RichText::new(tr("No key needed; pictures are made on your server.")).color(t.text_faint).size(theme::CAPTION));
    });
    changed
}

/// Plugins: external MCP servers (`[[plugins.mcp]]`) and WASM components (`[[plugins.wasm]]`),
/// listed, turned on or off, added and removed.
fn plugins(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    ui.add(
        egui::Label::new(
            RichText::new(tr(
                "Plugins add tools Craft Anything offers as its own: MCP servers (a command or an address; read their tools after adding) or WebAssembly components (a .wasm file, which can't touch your files or the network).",
            ))
            .color(t.text_faint)
            .size(theme::CAPTION),
        )
        .wrap(),
    );
    ui.add_space(theme::space::MD);
    let plugins = app.settings.plugins.mcp.clone();
    let wasm = app.settings.plugins.wasm.clone();
    if plugins.is_empty() && wasm.is_empty() {
        ui.label(RichText::new(tr("No plugins yet.")).color(t.text_faint));
    }
    let mut changed = false;
    for (i, p) in plugins.iter().enumerate() {
        widgets::panel(&t).show(ui, |ui| {
            controls(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width().min(300.0));
                    ui.label(RichText::new(p.display_name()).font(theme::medium(theme::SMALL)));
                    ui.label(RichText::new(p.place()).font(theme::mono(theme::CAPTION)).color(t.text_faint));
                    if let Some(problem) = p.problem() {
                        ui.label(RichText::new(problem).color(t.warning).size(theme::CAPTION));
                    }
                    if !p.consent {
                        ui.label(RichText::new(tr("Runs its tools without asking")).color(t.warning).size(theme::CAPTION));
                    }
                });
                if widgets::toggle(ui, &mut app.settings.plugins.mcp[i].enabled, "On").changed() {
                    changed = true;
                }
                if icons::button(ui, "refresh-cw", theme::ControlSize::Small, false, "Read its tools").clicked() {
                    app.act("plugins_refresh", serde_json::json!({"id": p.id}), tr("Read the plugin's tools"));
                }
                if icons::button(ui, "trash-2", theme::ControlSize::Small, false, "Remove").clicked() {
                    app.act("plugins_remove", serde_json::json!({"id": p.id}), tr("Remove a plugin"));
                }
            });
        });
        ui.add_space(theme::space::SM);
    }
    for (i, p) in wasm.iter().enumerate() {
        widgets::panel(&t).show(ui, |ui| {
            controls(ui, |ui| {
                ui.vertical(|ui| {
                    ui.set_width(ui.available_width().min(300.0));
                    ui.label(RichText::new(p.display_name()).font(theme::medium(theme::SMALL)));
                    ui.label(RichText::new(p.path.display().to_string()).font(theme::mono(theme::CAPTION)).color(t.text_faint));
                    if let Some(problem) = p.problem() {
                        ui.label(RichText::new(problem).color(t.warning).size(theme::CAPTION));
                    }
                });
                if widgets::toggle(ui, &mut app.settings.plugins.wasm[i].enabled, "On").changed() {
                    changed = true;
                }
                if icons::button(ui, "trash-2", theme::ControlSize::Small, false, "Remove").clicked() {
                    app.act("plugins_remove", serde_json::json!({"id": p.id}), tr("Remove a plugin"));
                }
            });
        });
        ui.add_space(theme::space::SM);
    }
    if changed {
        app.settings_changed();
    }
    if !plugins.is_empty() || !wasm.is_empty() {
        ui.label(RichText::new(tr("Turning a plugin on or off takes effect from the next start.")).color(t.text_faint).size(theme::CAPTION));
    }
    ui.add_space(theme::space::LG);
    widgets::caption(ui, "Add a plugin");
    ui.add_space(theme::space::XS);
    let form = &mut app.state.plugin_form;
    controls(ui, |ui| {
        let id = ui.add(widgets::field(ui, &mut form.id, "id, e.g. docs").desired_width(120.0));
        widgets::named(id, "Plugin id");
        let place = ui.add(widgets::field(ui, &mut form.place, "command, https:// address or .wasm file").desired_width(200.0));
        widgets::named(place, "Plugin command or address");
        let args = ui.add(widgets::field(ui, &mut form.args, "arguments (optional)").desired_width(160.0));
        widgets::named(args, "Plugin arguments");
    });
    if app.state.plugin_form.args_refused() {
        ui.add_space(theme::space::XS);
        ui.label(
            RichText::new(tr(
                r#"Arguments in square brackets must be a list of quoted words, like ["--port", "8080"]. Or leave out the brackets and separate them with spaces."#,
            ))
            .color(t.warning)
            .size(theme::CAPTION),
        );
    }
    ui.add_space(theme::space::SM);
    let (params, test) = (app.state.plugin_form.params(), app.state.plugin_form.test_params());
    ui.horizontal(|ui| {
        // The form is emptied once the plugin is added, so a refused one can be fixed (#2153).
        if widgets::primary_icon(ui, Some("plus"), "Add", params.is_some()).clicked()
            && let Some(params) = params
        {
            app.act("plugins_add", params, tr("Add a plugin"));
        }
        let tested = ui.add(widgets::Button::new(widgets::ButtonKind::Secondary, "Test").icon(Some("cable")).enabled(test.is_some()));
        if tested.on_hover_text(tr("Starts it and reads its tools, without adding it.")).clicked()
            && let Some(test) = test
        {
            app.act("plugins_test", test, tr("Test a plugin"));
        }
    });
    ui.label(RichText::new(tr("Plugins added here always ask before each call.")).color(t.text_faint).size(theme::CAPTION));
}

fn safety(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    row(
        ui,
        "Ask before running anything",
        "Tools that run code from a target or change a phone always ask first, unless you allowed them for a project.",
        |ui| {
            if widgets::toggle(ui, &mut app.settings.ask_before_running, "Ask first").changed() {
                app.settings_changed();
            }
        },
    );
    if !app.settings.ask_before_running {
        ui.horizontal(|ui| {
            icons::show(ui, "triangle-alert", theme::icon::MD, t.warning);
            ui.label(RichText::new(tr("Tools may now run code from what you open without asking. Turn this back on unless you're sure.")).color(t.warning));
        });
    }
    row(
        ui,
        "Auto mode",
        "Builds keep going without stopping to ask you before an action. The builder still never deletes outside its project, changes system settings or publishes anything, and stays within each project's asset budget.",
        |ui| {
            if widgets::toggle(ui, &mut app.settings.auto_mode, "Keep going without asking").changed() {
                app.settings_changed();
            }
        },
    );
    one_control(
        ui,
        "The builder's questions",
        "When the builder needs a choice made: show it to you and wait, or let it decide and say what it chose. Each project can choose for itself under its prompt box.",
        |ui| {
            use craft_anything_engine::workspace::Questions;
            let sel = usize::from(app.settings.questions() == Questions::Decide);
            if let Some(i) = widgets::segmented(ui, &["Ask me", "Decide yourself"], sel, theme::ControlSize::Medium) {
                app.settings.questions = Some(if i == 0 { Questions::Ask } else { Questions::Decide });
                app.settings_changed();
            }
        },
    );
    row(
        ui,
        "Study apps by running them",
        "When you rebuild an app or game, start it once to picture its window and compare the rebuild with it. It runs that program.",
        |ui| {
            if widgets::toggle(ui, &mut app.settings.runtime_study, "Run to study").changed() {
                app.settings_changed();
            }
        },
    );
    if let Some(p) = app.view.project.clone() {
        ui.add_space(theme::space::SM);
        widgets::caption(ui, &format!("{} {}", tr("Allowed in"), p));
        if app.view.project_allows.is_empty() {
            ui.label(RichText::new(tr("Nothing allowed yet.")).color(t.text_faint));
        }
        for tool in app.view.project_allows.clone() {
            ui.label(RichText::new(tool).font(theme::mono(theme::CODE)));
        }
    }
}

/// What to tell the person at startup when their settings couldn't be loaded: `why` names the
/// file, and the rest says what that means until it's fixed. `None` when they loaded. English for
/// now: the wording needs a native speaker's check before it joins the catalogs.
pub(crate) fn not_loaded_warning(settings: &craft_anything_engine::Settings) -> Option<String> {
    let why = settings.not_loaded.as_deref()?;
    Some(format!("{why}. Until that's fixed, Craft Anything uses its default settings and won't save over it."))
}

/// What a settings save that failed says: a line in the person's language first, then what the
/// engine said and what to do about it. The engine's message is English; its remediation is the
/// part that tells the person how to get their settings saved again, so it is never left out.
pub(crate) fn settings_not_saved(e: &craft_anything_engine::evidence::ToolError) -> String {
    let mut said = format!("{} {}", tr("Couldn't save your settings."), e.message);
    if let Some(fix) = e.remediation.as_deref().filter(|f| !f.trim().is_empty()) {
        said.push(' ');
        said.push_str(fix);
    }
    said
}

/// The options a suggestion is added with. An SSH agent uses the command typed for it (else its
/// usual program); another account of a configured one keeps that backend's saved options, and a
/// command typed for it wins. Other suggestions have no options of their own.
fn add_options(config: &craft_anything_ai::BackendConfig, configured: bool, saved: Option<&BackendOptions>, command: Option<&str>) -> BackendOptions {
    let command = command.map(str::trim).filter(|c| !c.is_empty()).map(str::to_string);
    if configured {
        let mut options = saved.cloned().unwrap_or_default();
        if let Some(command) = command {
            options.command = Some(command);
        }
        return options;
    }
    let ssh = config.ssh_host.as_deref().is_some_and(|h| !h.trim().is_empty());
    if config.kind == BackendKind::AgentCli && ssh { BackendOptions { command, ..Default::default() } } else { BackendOptions::default() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Done, builders::AgentModelPicker, demo, jobs::Finished};
    use craft_anything_ai::{BackendConfig, BackendKind};

    /// The command typed for an SSH agent is what gets added and checked; another account keeps the
    /// configured command, and a local agent has none.
    #[test]
    fn an_ssh_agent_adds_with_the_command_typed_for_it() {
        let ssh = BackendConfig {
            name: "Claude on box".into(),
            kind: BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: Some("box".into()),
            enabled: true,
        };
        assert_eq!(add_options(&ssh, false, None, Some(" /opt/claude ")).command.as_deref(), Some("/opt/claude"));
        assert!(add_options(&ssh, false, None, None).command.is_none());
        assert!(add_options(&ssh, false, None, Some("  ")).command.is_none(), "blank is the usual program");
        let saved = BackendOptions { command: Some("/saved/claude".into()), ..Default::default() };
        assert_eq!(add_options(&ssh, true, Some(&saved), None).command.as_deref(), Some("/saved/claude"), "another account keeps the command");
        assert_eq!(add_options(&ssh, true, Some(&saved), Some("/typed")).command.as_deref(), Some("/typed"), "a typed one wins");
        let local = BackendConfig { ssh_host: None, ..ssh.clone() };
        assert!(add_options(&local, false, None, Some("/x")).command.is_none(), "a local agent has no remote command");
    }

    /// A hosted service's models are listed only once its key looks whole, never on part of one.
    #[test]
    fn a_hosted_service_is_never_asked_with_part_of_a_key() {
        let services = craft_anything_ai::providers::services();
        let hosted = services.iter().find(|s| !s.needs_address).expect("a hosted service");
        let ask = |key: &str| form_ask(&ServerForm { key: key.into(), ..Default::default() }, hosted);
        assert!(ask("").is_none() && ask("sk-or").is_none(), "part of a key");
        assert_eq!(ask(" sk-test-0000 ").map(|a| a.key), Some("sk-test-0000".to_string()));
    }

    /// On a server of the person's own, the key is listed with only at the address it was typed
    /// or tested with: editing the address afterwards never sends it to the new host.
    #[test]
    fn an_own_servers_key_stays_with_its_address() {
        let services = craft_anything_ai::providers::services();
        let own = services.iter().find(|s| s.needs_address).expect("your own server");
        let form = |address: &str, key_address: &str| ServerForm {
            address: address.into(),
            key: "sk-test-0000".into(),
            key_address: key_address.into(),
            ..Default::default()
        };
        let key = |f: ServerForm| form_ask(&f, own).map(|a| a.key);
        assert_eq!(key(form("http://10.0.0.20:8080/v1", "http://10.0.0.20:8080/v1/")).as_deref(), Some("sk-test-0000"));
        assert_eq!(key(form("http://10.0.0.2", "http://10.0.0.20:8080/v1")).as_deref(), Some(""), "a half-typed host");
        assert_eq!(key(form("http://other-host/v1", "")).as_deref(), Some(""), "typed before any address");
    }

    /// Settings that couldn't be loaded say so where the person is looking, with the file's name.
    #[test]
    fn settings_that_didnt_load_are_said_at_startup() {
        let loaded = craft_anything_engine::Settings::default();
        assert_eq!(not_loaded_warning(&loaded), None);
        let why = r"C:\Users\me\AppData\Roaming\Craft Anything\config.toml couldn't be read (access denied)";
        let standing_in = craft_anything_engine::Settings { not_loaded: Some(why.into()), ..Default::default() };
        let said = not_loaded_warning(&standing_in).unwrap();
        assert!(said.contains("config.toml") && said.contains("access denied"), "{said}");
        assert!(said.contains("won't save over it"), "{said}");
    }

    /// A list of AIs read before a role save ended can arrive after the read that followed it (#1290's
    /// review): it mustn't put back the builder from before the save, which Make would then build with.
    #[test]
    fn a_list_read_before_a_role_save_does_not_undo_it() {
        use craft_anything_ai::Role;
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, true));
        let agent = BackendConfig {
            name: "Claude Code".into(),
            kind: BackendKind::AgentCli,
            model: "claude-code".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        };
        app.hub.add_backend(agent, None).unwrap();
        app.builder = None;
        // A read started now sees no builder chosen; its result is held back until the end.
        let early = app.jobs.spawn("read", false, |_| Ok(Done::Nothing));
        let stale = crate::backends(&app.hub);
        // A role save that stored the builder and then failed (as a batch can, part way).
        app.set_role(Role::Builder, Some("Claude Code".into()));
        let save = app.roles_job.expect("a save runs");
        app.hub.set_role(Role::Builder, Some("Claude Code")).unwrap();
        app.handle_done(Finished { job: save, result: Err("couldn't save the extractor".into()) });
        // The read after the failure shows what was saved.
        let after = app.jobs.next_id() - 1;
        assert!(after > save, "a read was started after the failed save");
        app.handle_done(Finished { job: after, result: Ok(crate::backends(&app.hub)) });
        assert_eq!(app.builder.as_deref(), Some("Claude Code"));
        // The early read lands last: it doesn't undo the save.
        app.handle_done(Finished { job: early, result: Ok(stale) });
        assert_eq!(app.builder.as_deref(), Some("Claude Code"), "an older read can't replace the saved builder");
    }

    /// A role save's own list can be older than one already shown (a read numbered after it ended
    /// first). Dropping that list mustn't drop the save's end too: the next choice still goes out.
    #[test]
    fn a_role_save_whose_list_is_older_than_the_one_shown_still_saves_the_next_choice() {
        use craft_anything_ai::Role;
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.set_role(Role::Builder, None);
        let save = app.roles_job.expect("a save runs");
        app.set_role(Role::Extractor, None);
        assert!(app.roles_saving());
        let snapshot = |read| {
            Done::Backends(crate::BackendSnapshot {
                read,
                backends: Vec::new(),
                builder: None,
                extractor: None,
                options: Default::default(),
                replaced: Default::default(),
                missing_key: Default::default(),
            })
        };
        app.handle_done(Finished { job: save + 1000, result: Ok(snapshot(u64::MAX - 1)) });
        app.handle_done(Finished { job: save, result: Ok(snapshot(1)) });
        let next = app.roles_job.expect("the waiting choice is being saved");
        assert_ne!(next, save);
    }

    /// A refused save was shown as the engine's English message alone, without what to do: it
    /// leads with a translated line now, and keeps the remediation.
    #[test]
    fn a_refused_settings_save_says_so_with_what_to_do() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::create_dir(&path).unwrap(); // Something in config.toml's place that can't be read.
        let standing_in = craft_anything_engine::Settings::load_from(&path);
        let e = standing_in.save_to(&path).unwrap_err();
        let fix = e.remediation.clone().unwrap();
        let said = settings_not_saved(&e);
        assert!(said.starts_with(&tr("Couldn't save your settings.")), "{said}");
        assert!(said.contains(&e.message) && said.ends_with(&fix), "{said}");
        // No remediation: the line and the message, with nothing dangling after them.
        let bare = craft_anything_engine::evidence::ToolError::invalid("disk full");
        assert_eq!(settings_not_saved(&bare), format!("{} disk full", tr("Couldn't save your settings.")));
        // Korean, the language this was found in, has the line.
        let ko = crate::i18n::LANGUAGES.iter().find(|l| l.code == "ko").unwrap();
        assert!(ko.source.contains("Couldn't save your settings.\t설정을 저장하지 못했습니다."));
    }

    /// #2857: a title that wraps in the fixed label column is as tall as its lines (the child UI
    /// the row allocates is a minimum size and doesn't clip), inside its row and the scroll area's
    /// clip, with the explanation below its last line; the control column starts where a one-line
    /// row's does.
    #[test]
    fn a_wrapped_row_title_gets_the_height_of_its_lines() {
        const LONG: &str = "A row title long enough that it needs a second and then a third line in the Settings label column, as a translation can";
        const SUB: &str = "The explanation under the long title";
        let context = egui::Context::default();
        crate::theme::install_fonts(&context);
        let input = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))), ..Default::default() };
        // (top, bottom) of each row and the left edge of its control.
        let mut rows = Vec::new();
        let mut output = context.run_ui(input, |ui| {
            egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
                for (title, sub) in [("Short", ""), (LONG, SUB), ("Short after", "")] {
                    let top = ui.cursor().top();
                    let mut left = f32::NAN;
                    row_with_subtitle(ui, title, sub, |ui| {
                        left = ui.add_sized(Vec2::new(CONTROL_W, widgets::control_height()), egui::Button::new("x")).rect.left();
                    });
                    rows.push((top, ui.cursor().top(), left));
                }
            });
        });
        output.textures_delta.clear();
        let text = |wanted: &str| {
            output
                .shapes
                .iter()
                .find_map(|clipped| match &clipped.shape {
                    egui::epaint::Shape::Text(t) if t.galley.text() == wanted => Some((t.galley.rect.translate(t.pos.to_vec2()), clipped.clip_rect)),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("{wanted:?} wasn't drawn"))
        };
        let (title, clip) = text(LONG);
        let (sub, _) = text(SUB);
        let (short, _) = text("Short");
        let (top, bottom, left) = rows[1];
        assert!(title.height() > widgets::control_height() && title.height() >= 2.0 * short.height() - 0.5, "title {title:?} isn't wrapped ({short:?})");
        assert!(title.width() <= theme::SETTINGS_LABEL_W + 0.5, "title {title:?} is wider than its column");
        assert!(title.top() >= top - 0.5 && title.bottom() <= bottom + 0.5, "title {title:?} outside its row {top}..{bottom}");
        assert!(clip.contains_rect(title), "title {title:?} clipped by {clip:?}");
        assert!(sub.top() >= title.bottom() - 0.5 && sub.bottom() <= bottom + 0.5, "explanation {sub:?} not below title {title:?}");
        assert!((left - rows[0].2).abs() <= 0.5 && (left - rows[2].2).abs() <= 0.5, "control columns {rows:?}");
        // The row after starts below the whole title, not over its second line.
        assert!(rows[2].0 >= sub.bottom() - 0.5, "next row at {} over {sub:?}", rows[2].0);
    }

    /// R5.2: a renderer chosen in Settings that the start set aside is said beside the choice, and
    /// only while it is still the choice (another one is tried at the next start).
    #[test]
    fn renderer_choice_set_aside_is_said_only_while_it_is_the_choice() {
        use craft_anything_engine::settings::RendererChoice;
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, true));
        let context = egui::Context::default();
        theme::install_fonts(&context);
        let text = |app: &mut CraftApp| {
            let mut output = context.run_ui(Default::default(), |ui| renderer(app, ui));
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        app.settings.renderer = RendererChoice::Gl;
        let shown = text(&mut app);
        assert!(shown.contains("OpenGL") && !shown.contains("couldn't open"), "{shown}");
        app.renderer_choice_set_aside(RendererChoice::Gl, crate::RendererSetAside::Failed);
        assert!(app.state.toasts.is_empty(), "only the start right after the failure says it at once");
        assert!(text(&mut app).contains("OpenGL couldn't open the window"));
        app.settings.renderer = RendererChoice::Vulkan;
        let other = text(&mut app);
        assert!(other.contains("Vulkan") && !other.contains("couldn't open"), "another choice is tried: {other}");
        app.renderer_choice_set_aside(RendererChoice::Gl, crate::RendererSetAside::JustFailed);
        assert_eq!(app.state.toasts.len(), 1, "said at once after the start that failed");
        // A choice whose mark couldn't be saved says that, not that it failed.
        app.renderer_choice_set_aside(RendererChoice::Vulkan, crate::RendererSetAside::NotRecorded);
        assert_eq!(app.state.toasts.len(), 2, "said at once at every start it isn't used");
        let unsaved = text(&mut app);
        assert!(unsaved.contains("Your choice of Vulkan was set aside") && !unsaved.contains("couldn't open the window"), "{unsaved}");
    }

    #[test]
    /// A non-Codex local agent gets the same Check action and result presentation.
    fn agent_connection_check_and_its_result_are_visible_in_settings() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.backends = vec![BackendConfig {
            name: "Agent test".into(),
            kind: BackendKind::AgentCli,
            model: "plain-test-agent".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        }];
        app.agent_connections.insert("Agent test".into(), Some(Err("Agent test is installed but is not signed in.".into())));
        let context = egui::Context::default();
        theme::install_fonts(&context);
        let mut output = context.run_ui(Default::default(), |ui| ai(&mut app, ui));
        output.textures_delta.clear();
        let text = output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(text.contains("Check"));
        assert!(text.contains("Agent test is installed but is not signed in."));
    }

    /// #170: each AI says how it's billed, and an agent whose check named an account shows it;
    /// a failed check stops showing the account it named before.
    #[test]
    fn each_ai_says_how_it_is_billed_and_a_checked_agent_names_its_account() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        let backend = |name: &str, kind, model: &str, base_url: Option<&str>| BackendConfig {
            name: name.into(),
            kind,
            model: model.into(),
            base_url: base_url.map(str::to_string),
            ssh_host: None,
            enabled: true,
        };
        app.backends = vec![
            backend("Claude API", BackendKind::Anthropic, "claude-opus-5-5", None),
            backend("Ollama", BackendKind::OpenaiCompatible, "llama", Some("http://127.0.0.1:11434/v1")),
            backend("Claude Code", BackendKind::AgentCli, "claude-code", None),
            backend("Codex", BackendKind::AgentCli, "codex", None),
        ];
        app.agent_sign_ins.insert("Claude Code".into(), (Billing::Subscription, Some("someone@example.com".into())));
        let text = ai_text(&mut app);
        assert!(text.contains("API key"), "{text}");
        assert!(text.contains("Your own server"), "{text}");
        assert!(text.contains("Subscription sign-in · Account: someone@example.com"), "{text}");
        assert!(text.contains("The app's own sign-in"), "an unchecked agent says only that it uses its own sign-in: {text}");
        app.handle_done(crate::jobs::Finished {
            job: 7,
            result: Ok(crate::Done::AgentConnection("Claude Code".into(), Err("Claude Code is installed but is not signed in.".into()), None)),
        });
        let text = ai_text(&mut app);
        assert!(!text.contains("someone@example.com"), "{text}");
    }

    /// The AI settings' text, drawn once.
    fn ai_text(app: &mut CraftApp) -> String {
        let context = egui::Context::default();
        theme::install_fonts(&context);
        let mut output = context.run_ui(Default::default(), |ui| ai(app, ui));
        output.textures_delta.clear();
        let shapes = output.shapes.iter().filter_map(|shape| match &shape.shape {
            egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
            _ => None,
        });
        shapes.collect::<Vec<_>>().join("\n")
    }

    /// The words the app looks up are the engine's, so the CLI and the app say the same. The
    /// keys are compared untranslated, so this holds in every UI language.
    #[test]
    fn billing_words_match_the_engine() {
        for billing in [Billing::Subscription, Billing::ApiKey, Billing::OwnServer, Billing::AgentSignIn] {
            assert_eq!(billing_words(billing, str::to_string), (billing.label().to_string(), billing.explanation().to_string()));
        }
    }

    #[test]
    fn settings_distinguishes_chat_from_the_open_projects_builder() {
        use craft_anything_engine::workspace::{TargetRef, Workspace};

        let dir = tempfile::tempdir().unwrap();
        let mut workspace = Workspace::create(dir.path(), "Notes", "Notes app", TargetRef::None).unwrap();
        workspace.manifest.builder = Some("Project builder".into());
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.workspace = Some(workspace);
        app.state.screen = crate::state::Screen::Project;
        app.state.backend = Some("Chat backend".into());
        app.builder = Some("Chat backend".into());
        app.detected = None;
        app.backends = ["Chat backend", "Project builder"]
            .map(|name| BackendConfig { name: name.into(), kind: BackendKind::Openai, model: "gpt-test".into(), base_url: None, ssh_host: None, enabled: true })
            .to_vec();

        let context = egui::Context::default();
        theme::install_fonts(&context);
        let settings_text = |app: &mut CraftApp| {
            let mut output = context.run_ui(Default::default(), |ui| ai(app, ui));
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };
        let text = settings_text(&mut app);
        assert!(text.contains("Chat AI"));
        assert!(text.contains("Project builder"));
        assert!(text.contains("Builder for a new run: Project builder"));

        app.backends[1].enabled = false;
        assert!(settings_text(&mut app).contains("Builder for a new run: Chat backend"));
        app.backends[0].enabled = false;
        assert!(settings_text(&mut app).contains("No builder available for a new run."));
        assert_eq!(app.workspace.as_ref().unwrap().manifest.builder.as_deref(), Some("Project builder"));
    }

    /// #1358: an API backend with a saved key can have it replaced or forgotten in place, while an
    /// agent app (which signs in its own way) has no key row.
    #[test]
    fn a_saved_backend_key_can_be_replaced_or_forgotten() {
        use std::collections::BTreeMap;

        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.backends = vec![BackendConfig {
            name: "OpenAI test".into(),
            kind: BackendKind::Openai,
            model: "gpt-test".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        }];
        let render = |app: &mut CraftApp| {
            let context = egui::Context::default();
            theme::install_fonts(&context);
            let mut output = context.run_ui(Default::default(), |ui| ai(app, ui));
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
                .join("\n")
        };

        app.backend_keys = Some(BTreeMap::from([("OpenAI test".to_string(), true)]));
        let text = render(&mut app);
        assert!(text.contains("Key saved"), "a saved key says so: {text}");
        assert!(text.contains("Forget the key"), "and can be forgotten without removing the AI: {text}");
        assert!(text.contains("API key (stored in your system keychain)"), "and replaced without forgetting it first: {text}");

        app.backend_keys = Some(BTreeMap::from([("OpenAI test".to_string(), false)]));
        let text = render(&mut app);
        assert!(text.contains("API key (stored in your system keychain)"), "a backend without one asks for it: {text}");
        assert!(text.contains("Save"));
        assert!(!text.contains("Key saved"));

        // Every API backend gets the row, including a local OpenAI-compatible server.
        app.backends = vec![BackendConfig {
            name: "Local test".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "local-test".into(),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            ssh_host: None,
            enabled: true,
        }];
        app.backend_keys = Some(BTreeMap::from([("Local test".to_string(), false)]));
        let text = render(&mut app);
        assert!(text.contains("API key (stored in your system keychain)"), "a local server can take a key too: {text}");

        app.backends = vec![BackendConfig {
            name: "Agent test".into(),
            kind: BackendKind::AgentCli,
            model: "plain-test-agent".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        }];
        app.backend_keys = Some(BTreeMap::from([("Agent test".to_string(), false)]));
        let text = render(&mut app);
        assert!(!text.contains("Key saved"));
        assert!(!text.contains("Forget the key"));
        assert!(!text.contains("API key (stored in your system keychain)"), "an agent app has no key row: {text}");
    }

    /// A key check that started before a save or a newer check must not put the old state back.
    #[test]
    fn a_stale_backend_key_check_does_not_replace_a_newer_one() {
        use std::collections::BTreeMap;

        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.backend_keys_request = 2;
        app.backend_keys = Some(BTreeMap::from([("OpenAI".to_string(), true)]));
        app.handle_done(Finished { job: 1, result: Ok(Done::BackendKeys { request: 1, keys: BTreeMap::from([("OpenAI".to_string(), false)]) }) });
        assert_eq!(app.backend_keys.as_ref().and_then(|keys| keys.get("OpenAI")), Some(&true), "the newer state stays");
        app.handle_done(Finished { job: 2, result: Ok(Done::BackendKeys { request: 2, keys: BTreeMap::from([("OpenAI".to_string(), false)]) }) });
        assert_eq!(app.backend_keys.as_ref().and_then(|keys| keys.get("OpenAI")), Some(&false), "the current check applies");
    }

    /// A failed key save keeps what was typed; a success clears it only when it is still the same
    /// text, so an edit made while the save was running is not lost.
    #[test]
    fn a_key_draft_survives_a_failed_save_and_a_newer_edit() {
        use std::collections::BTreeMap;

        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.backend_keys_request = 1;
        app.backend_key_inputs.insert("OpenAI".into(), "sk-draft".into());
        app.handle_done(Finished {
            job: 1,
            result: Ok(Done::BackendKeyResult {
                request: 1,
                name: "OpenAI".into(),
                keys: BTreeMap::from([("OpenAI".to_string(), false)]),
                error: Some("keychain is locked".into()),
                saved_key: None,
                forgot: false,
            }),
        });
        assert_eq!(app.backend_key_inputs.get("OpenAI").map(String::as_str), Some("sk-draft"), "a failure keeps the draft");
        assert_eq!(app.backend_keys.as_ref().and_then(|keys| keys.get("OpenAI")), Some(&false), "a failure still refreshes the shown status");

        app.backend_key_inputs.insert("OpenAI".into(), "sk-edited".into());
        app.handle_done(Finished {
            job: 2,
            result: Ok(Done::BackendKeyResult {
                request: 1,
                name: "OpenAI".into(),
                keys: BTreeMap::from([("OpenAI".to_string(), true)]),
                error: None,
                saved_key: Some("sk-saved".into()),
                forgot: false,
            }),
        });
        assert_eq!(app.backend_key_inputs.get("OpenAI").map(String::as_str), Some("sk-edited"), "a newer edit stays");

        app.backend_key_inputs.insert("OpenAI".into(), "sk-saved ".into());
        app.handle_done(Finished {
            job: 3,
            result: Ok(Done::BackendKeyResult {
                request: 1,
                name: "OpenAI".into(),
                keys: BTreeMap::from([("OpenAI".to_string(), true)]),
                error: None,
                saved_key: Some("sk-saved".into()),
                forgot: false,
            }),
        });
        assert!(!app.backend_key_inputs.contains_key("OpenAI"), "the saved draft is cleared");

        app.backend_key_inputs.insert("OpenAI".into(), "sk-next".into());
        app.handle_done(Finished {
            job: 4,
            result: Ok(Done::BackendKeyResult {
                request: 1,
                name: "OpenAI".into(),
                keys: BTreeMap::from([("OpenAI".to_string(), true)]),
                error: Some("keychain is locked".into()),
                saved_key: None,
                forgot: true,
            }),
        });
        assert_eq!(app.backend_key_inputs.get("OpenAI").map(String::as_str), Some("sk-next"), "a failed forget keeps the draft");

        app.handle_done(Finished {
            job: 5,
            result: Ok(Done::BackendKeyResult {
                request: 1,
                name: "OpenAI".into(),
                keys: BTreeMap::from([("OpenAI".to_string(), false)]),
                error: None,
                saved_key: None,
                forgot: true,
            }),
        });
        assert!(!app.backend_key_inputs.contains_key("OpenAI"), "a successful forget clears it");
    }

    /// Check and Test both ask the same question, so a row offers one of them: Check on a local
    /// coding agent, Test on everything else.
    #[test]
    fn a_row_offers_check_or_test_never_both() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        let row = |name: &str, kind| BackendConfig { name: name.into(), kind, model: "m".into(), base_url: None, ssh_host: None, enabled: true };
        let labels = |app: &mut CraftApp| {
            let context = egui::Context::default();
            theme::install_fonts(&context);
            let mut output = context.run_ui(Default::default(), |ui| ai(app, ui));
            output.textures_delta.clear();
            output
                .shapes
                .iter()
                .filter_map(|shape| match &shape.shape {
                    egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                    _ => None,
                })
                .collect::<Vec<_>>()
        };
        app.backends = vec![row("Local agent", BackendKind::AgentCli)];
        let shown = labels(&mut app);
        assert!(shown.iter().any(|l| l == "Check") && !shown.iter().any(|l| l == "Test"), "{shown:?}");
        app.backends = vec![row("Hosted", BackendKind::OpenaiCompatible)];
        let shown = labels(&mut app);
        assert!(shown.iter().any(|l| l == "Test") && !shown.iter().any(|l| l == "Check"), "{shown:?}");
    }

    /// A failed worker frees only its own Check button; unrelated pending/results remain intact.
    #[test]
    fn failed_agent_check_workers_can_be_retried_without_clearing_other_checks() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.agent_connections.insert("Failed agent".into(), None);
        app.agent_connections.insert("Running agent".into(), None);
        app.agent_connections.insert("Finished agent".into(), Some(Ok("already checked".into())));
        app.agent_connection_jobs.insert(41, "Failed agent".into());
        app.agent_connection_jobs.insert(42, "Running agent".into());
        app.agent_sign_ins.insert("Failed agent".into(), (Billing::Subscription, Some("someone@example.com".into())));
        app.agent_sign_ins.insert("Running agent".into(), (Billing::ApiKey, None));
        // Jobs::spawn emits this same Err completion if the thread cannot start (or panics).
        app.handle_done(Finished { job: 41, result: Err("Couldn't start a worker thread: test failure".into()) });
        assert!(!app.agent_sign_ins.contains_key("Failed agent"), "a check that couldn't run stops naming the account");
        assert!(app.agent_sign_ins.contains_key("Running agent"), "only the failed agent's account goes");
        assert!(matches!(app.agent_connections.get("Failed agent"), Some(Some(Err(error))) if error.contains("Couldn't start a worker thread")));
        assert!(!app.agent_connection_jobs.contains_key(&41));
        assert_eq!(app.agent_connections.get("Running agent"), Some(&None));
        assert_eq!(app.agent_connection_jobs.get(&42).map(String::as_str), Some("Running agent"));
        assert_eq!(app.agent_connections.get("Finished agent"), Some(&Some(Ok("already checked".into()))));
        app.handle_done(Finished { job: 99, result: Err("unrelated job failed".into()) });
        assert_eq!(app.agent_connections.get("Running agent"), Some(&None));
        app.handle_done(Finished { job: 42, result: Ok(Done::AgentConnection("Running agent".into(), Ok("checked".into()), None)) });
        assert!(app.agent_connection_jobs.is_empty());
        assert_eq!(app.agent_connections.get("Running agent"), Some(&Some(Ok("checked".into()))));
        // The backend is intentionally absent: no real agent or credential access is needed.
        app.check_agent_connection("Failed agent".into());
        assert_eq!(app.agent_connections.get("Failed agent"), Some(&None));
        assert_eq!(app.agent_connection_jobs.len(), 1, "retry was scheduled");
        let count = app.jobs.list.len();
        app.check_agent_connection("Failed agent".into());
        assert_eq!(app.jobs.list.len(), count, "a pending retry cannot start a duplicate");
    }

    /// #170: a new program or folder can be another account, so the one the last check named is
    /// dropped at once, and a check still running for the old setup doesn't bring it back.
    #[test]
    fn changing_an_agents_program_or_folder_forgets_its_account() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        let seen = || (Billing::Subscription, Some("someone@example.com".to_string()));
        let checked = |name: &str| Done::AgentConnection(name.into(), Ok("signed in".into()), Some(seen()));
        app.agent_sign_ins.insert("Claude Code".into(), seen());
        app.agent_sign_ins.insert("Other agent".into(), seen());
        app.set_agent_program("Claude Code", Some("/opt/other/claude".into()));
        assert!(!app.agent_sign_ins.contains_key("Claude Code"));
        assert!(app.agent_sign_ins.contains_key("Other agent"), "only the changed agent's account goes");
        app.agent_sign_ins.insert("Claude Code".into(), seen());
        app.set_agent_folder("Claude Code", Some("/home/someone/.claude-work".into()));
        assert!(!app.agent_sign_ins.contains_key("Claude Code"));

        // A check started before the change finishes after it: its account is the old setup's.
        app.agent_connections.insert("Claude Code".into(), None);
        app.agent_connection_jobs.insert(51, "Claude Code".into());
        app.set_agent_folder("Claude Code", None);
        app.handle_done(Finished { job: 51, result: Ok(checked("Claude Code")) });
        assert!(!app.agent_sign_ins.contains_key("Claude Code"), "a check of the old folder doesn't name its account");
        assert_eq!(app.agent_connections.get("Claude Code"), Some(&Some(Ok("signed in".into()))));
        // The next check is of the current setup, and its account is shown.
        app.agent_connection_jobs.insert(52, "Claude Code".into());
        app.handle_done(Finished { job: 52, result: Ok(checked("Claude Code")) });
        assert_eq!(app.agent_sign_ins.get("Claude Code"), Some(&seen()));
    }

    #[test]
    fn identical_model_names_are_shown_once_in_the_shared_picker() {
        use craft_anything_ai::{AgentModel, BackendEntry, ModelContext};
        use egui_kittest::{Harness, kittest::Queryable};
        let context = ModelContext {
            backend: BackendEntry {
                config: BackendConfig {
                    name: "Test agent".into(),
                    kind: BackendKind::AgentCli,
                    model: "copilot".into(),
                    base_url: None,
                    ssh_host: None,
                    enabled: true,
                },
                options: Default::default(),
            },
            directory: None,
        };
        let mut picker = AgentModelPicker {
            request: 1,
            context,
            model: None,
            thinking: None,
            result: Some(Ok(vec![
                AgentModel { id: "auto".into(), name: "auto".into(), thinking: Vec::new() },
                AgentModel { id: "provider/model".into(), name: "Friendly name".into(), thinking: Vec::new() },
            ])),
        };
        // Fonts installed in a pass bind from the next one: draw from the second pass.
        let mut fonts = false;
        let mut harness = Harness::builder().build_ui(move |ui| {
            if !std::mem::replace(&mut fonts, true) {
                theme::install_fonts(ui.ctx());
                return;
            }
            crate::builders::agent_model_picker(ui, &mut picker);
        });
        harness.get_by_label("Model").click();
        harness.run_steps(3);
        assert!(harness.query_by_label("auto").is_some());
        assert!(harness.query_by_label("auto · auto").is_none());
        assert!(harness.query_by_label("Friendly name · provider/model").is_some());
    }

    #[test]
    fn shared_picker_warnings_name_the_configured_agent() {
        use craft_anything_ai::{BackendEntry, ModelContext};
        use egui_kittest::{Harness, kittest::Queryable};
        for (agent, name) in [("copilot", "GitHub Copilot"), ("opencode", "OpenCode")] {
            let context = ModelContext {
                backend: BackendEntry {
                    config: BackendConfig {
                        name: "Test".into(),
                        kind: BackendKind::AgentCli,
                        model: agent.into(),
                        base_url: None,
                        ssh_host: None,
                        enabled: true,
                    },
                    options: Default::default(),
                },
                directory: None,
            };
            let mut picker = AgentModelPicker { request: 1, context, model: Some("missing-model".into()), thinking: None, result: Some(Ok(Vec::new())) };
            let mut fonts = false;
            let harness = Harness::builder().build_ui(move |ui| {
                if !std::mem::replace(&mut fonts, true) {
                    theme::install_fonts(ui.ctx());
                    return;
                }
                crate::builders::agent_model_picker(ui, &mut picker);
            });
            harness.get_by_label(format!("No chat models are visible in {name}. Check its setup, then reload.").as_str());
            harness.get_by_label(format!("The saved model is no longer visible. Choose another model or the {name} default.").as_str());
            if agent == "copilot" {
                assert!(harness.query_by_label("The saved model is no longer visible. Choose another model or the OpenCode default.").is_none());
            }
        }
    }

    /// Busy frames retain matching catalogue results, ignore older requests and defer context invalidation until readable.
    #[test]
    fn a_busy_session_keeps_the_picker_and_its_matching_result() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.hub
            .add_backend(
                BackendConfig { name: "OpenCode".into(), kind: BackendKind::AgentCli, model: "opencode".into(), base_url: None, ssh_host: None, enabled: true },
                None,
            )
            .unwrap();
        app.backends = app.hub.backends();
        app.backend_options = app.hub.options();
        let context = app.hub.model_context("OpenCode").unwrap();
        app.agent_model_picker = Some(AgentModelPicker { request: 2, context: context.clone(), result: None, model: None, thinking: None });
        let ctx = egui::Context::default();
        theme::install_fonts(&ctx);
        let draw = |app: &mut CraftApp| {
            let mut output = ctx.run_ui(Default::default(), |ui| ai(app, ui));
            output.textures_delta.clear();
        };
        let engine = app.engine.clone();
        let session = engine.session();
        app.handle_done(Finished { job: 0, result: Ok(Done::AgentModelChoices { request: 1, context: Box::new(context.clone()), result: Ok(Vec::new()) }) });
        assert!(app.agent_model_picker.as_ref().unwrap().result.is_none(), "an older reload must still be ignored");
        app.handle_done(Finished { job: 0, result: Ok(Done::AgentModelChoices { request: 2, context: Box::new(context), result: Ok(Vec::new()) }) });
        draw(&mut app);
        assert!(app.agent_model_picker.as_ref().unwrap().result.as_ref().unwrap().is_ok(), "a busy frame must keep the completed catalogue");
        drop(session);
        draw(&mut app);
        assert!(app.agent_model_picker.is_some(), "unlocking an unchanged session keeps the draft");
        app.hub.set_enabled("OpenCode", false).unwrap();
        draw(&mut app);
        assert!(app.agent_model_picker.is_none(), "a confirmed settings change still invalidates the picker");
    }

    /// An AI that finishes connecting is chosen, unless another choice (here "No AI for now") was
    /// made while it connected.
    #[test]
    fn a_late_add_does_not_undo_a_choice_made_meanwhile() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, false));
        let added = |choices| Ok(Done::BackendAdded { name: "Home server".into(), result: Ok(()), choices, address: String::new(), submitted_command: None });
        let started = app.backend_choices;
        app.choose_backend(None);
        app.handle_done(Finished { job: 0, result: added(started) });
        assert_eq!(app.state.backend, None, "the late add must not override No AI for now");
        app.handle_done(Finished { job: 0, result: added(app.backend_choices) });
        assert_eq!(app.state.backend.as_deref(), Some("Home server"), "with no choice meanwhile, the added AI is chosen");
        // Two adds at once: the first one's selection isn't a choice, so the second is selected too.
        let started = app.backend_choices;
        let other = |choices| Ok(Done::BackendAdded { name: "Laptop".into(), result: Ok(()), choices, address: String::new(), submitted_command: None });
        app.handle_done(Finished { job: 0, result: added(started) });
        app.handle_done(Finished { job: 0, result: other(started) });
        assert_eq!(app.state.backend.as_deref(), Some("Laptop"), "the add that finished last is selected");
    }

    /// A command edited while its SSH check runs is newer than the one submitted: the add clears
    /// only the exact draft it sent, and a failed check keeps whatever is there.
    #[test]
    fn a_command_edited_while_its_add_runs_is_kept() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Beginner, false));
        let name = "Claude on box";
        let answer = |result, submitted: Option<&str>, choices| crate::jobs::Finished {
            job: 0,
            result: Ok(Done::BackendAdded { name: name.into(), result, choices, address: String::new(), submitted_command: submitted.map(str::to_string) }),
        };
        app.state.remote_commands.insert(name.into(), " /opt/claude ".into());
        app.handle_done(answer(Ok(()), Some("/opt/claude"), app.backend_choices));
        assert!(!app.state.remote_commands.contains_key(name), "the submitted draft is cleared");

        app.state.remote_commands.insert(name.into(), "/opt/claude --new".into());
        app.handle_done(answer(Ok(()), Some("/opt/claude"), app.backend_choices));
        assert_eq!(app.state.remote_commands.get(name).map(String::as_str), Some("/opt/claude --new"), "an edit made while the check ran stays");

        app.state.remote_commands.insert(name.into(), "/opt/claude".into());
        app.handle_done(answer(Err(craft_anything_engine::evidence::ToolError::invalid("not found")), Some("/opt/claude"), app.backend_choices));
        assert_eq!(app.state.remote_commands.get(name).map(String::as_str), Some("/opt/claude"), "a failed check keeps the draft");

        app.state.remote_commands.insert(name.into(), "/typed while checking".into());
        app.handle_done(answer(Ok(()), None, app.backend_choices));
        assert_eq!(app.state.remote_commands.get(name).map(String::as_str), Some("/typed while checking"), "a draft typed with no command submitted stays");
    }

    /// A chat started while an AI connects is a choice too: the add doesn't switch AI under it.
    #[test]
    fn a_late_add_does_not_stop_a_chat_started_meanwhile() {
        let mut app = demo::app(demo::engine(craft_anything_engine::Mode::Experienced, true));
        // A closed local port: the chat starts, and its request fails without leaving this computer.
        let config = BackendConfig {
            name: "Box".into(),
            kind: BackendKind::OpenaiCompatible,
            model: "m".into(),
            base_url: Some("http://127.0.0.1:9/v1".into()),
            ssh_host: None,
            enabled: true,
        };
        app.hub.add_backend(config, None).unwrap();
        app.state.backend = Some("Box".into());
        let started = app.backend_choices;
        app.send("Hi", false);
        assert!(app.conversation.is_some(), "the chat started");
        app.handle_done(Finished {
            job: 0,
            result: Ok(Done::BackendAdded { name: "Laptop".into(), result: Ok(()), choices: started, address: String::new(), submitted_command: None }),
        });
        assert_eq!(app.state.backend.as_deref(), Some("Box"), "the chat's AI stays chosen");
        assert!(app.conversation.is_some(), "the chat keeps going");
        // A follow-up in a chat that started before the add counts the same way.
        let started = app.backend_choices;
        app.send("And then?", false);
        app.handle_done(Finished {
            job: 0,
            result: Ok(Done::BackendAdded { name: "Laptop".into(), result: Ok(()), choices: started, address: String::new(), submitted_command: None }),
        });
        assert_eq!(app.state.backend.as_deref(), Some("Box"), "a follow-up keeps its AI");
        assert!(app.conversation.is_some(), "the follow-up's answer keeps going");
    }
}

#[cfg(test)]
mod model_options_tests {
    use super::*;
    use craft_anything_ai::config::{CliContext, CliReasoningEffort};
    use craft_anything_ai::model_options::{ModelOption, ModelTuning};

    fn app_with_backend() -> CraftApp {
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, false));
        app.engine.session().settings.ai = Default::default();
        app.backends = vec![craft_anything_ai::BackendConfig {
            name: "Copilot test".into(),
            kind: BackendKind::AgentCli,
            model: "copilot".into(),
            base_url: None,
            ssh_host: None,
            enabled: true,
        }];
        app
    }

    fn render(app: &mut CraftApp) -> String {
        let context = egui::Context::default();
        crate::theme::install_fonts(&context);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| ai(app, ui));
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The text the address form draws.
    fn draw(app: &mut CraftApp) -> String {
        let context = egui::Context::default();
        crate::theme::install_fonts(&context);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| server_form(app, ui));
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// #1434: a server that lists several chat models and doesn't say which is loaded hands them to
    /// the form's model list, which keeps reading Automatic until the person picks one; a list for
    /// another address, or from a stale request, is not taken.
    #[test]
    fn a_server_with_several_models_offers_them_to_choose_from() {
        const A: &str = "http://127.0.0.1:0/v1";
        let mut app = app_with_backend();
        app.server_form.name = "Npu".into();
        app.server_form.address = A.into();
        let refused = || {
            craft_anything_engine::evidence::ToolError::invalid("lists 2 chat models")
                .with_details(serde_json::json!({ "choose_model": ["deepseek-r1:8b", "qwen3:8b"] }))
        };
        // The form's request, as `add_server` records it, and its answer for the address asked.
        let ask = |app: &mut CraftApp, job| app.server_form.connecting = Some((job, "Npu".into(), std::time::Instant::now()));
        let answer = |job, address: &str, result| crate::jobs::Finished {
            job,
            result: Ok(crate::Done::BackendAdded { name: "Npu".into(), result, choices: 0, address: address.into(), submitted_command: None }),
        };
        ask(&mut app, 7);
        app.handle_done(answer(7, A, Err(refused())));
        assert_eq!(app.server_form.choice.models, ["deepseek-r1:8b", "qwen3:8b"]);
        assert!(app.server_form.choice.chosen().is_empty(), "nothing is picked for the person");
        app.server_form.choice.picked = "qwen3:8b".into();
        assert!(draw(&mut app).contains("qwen3:8b"), "the choice shows");

        // Review of #1436: the address is changed to B while A is still answering. A's list is
        // A's, so it isn't offered for B.
        app.server_form = crate::ServerForm { name: "Npu".into(), address: A.into(), ..Default::default() };
        ask(&mut app, 8);
        app.server_form.address = "http://127.0.0.1:0/b/v1".into();
        app.handle_done(answer(8, A, Err(refused())));
        assert!(app.server_form.choice.models.is_empty(), "a list for the address that was asked, not the one shown");

        // An answer to an older Add, replaced by a newer one, is stale and offers nothing.
        app.server_form = crate::ServerForm { name: "Npu".into(), address: A.into(), ..Default::default() };
        ask(&mut app, 10);
        app.handle_done(answer(9, A, Err(refused())));
        assert!(app.server_form.choice.models.is_empty(), "a stale request's list isn't offered");
        assert!(app.server_form.connecting.is_some(), "the newer request is still waited for");

        // The form's own request offers the list; an unrelated failure adds none.
        app.handle_done(answer(10, A, Err(refused())));
        assert!(!app.server_form.choice.models.is_empty());
        app.server_form = crate::ServerForm { name: "Npu".into(), address: A.into(), ..Default::default() };
        ask(&mut app, 11);
        app.handle_done(answer(11, A, Err(craft_anything_engine::evidence::ToolError::invalid("down"))));
        assert!(app.server_form.choice.models.is_empty(), "an unrelated failure leaves no list");
    }

    /// #1429: while a server is asked for its models the form says so, with the seconds waited, and
    /// Add waits; the line goes when the job ends, whether the server was added or not.
    #[test]
    fn a_server_being_added_shows_that_it_is_connecting() {
        let mut app = app_with_backend();
        assert!(!draw(&mut app).contains("Connecting to"), "nothing to say before Add");
        // Port zero refuses at once: the job never reaches a network.
        app.server_form.name = "Home box".into();
        app.server_form.address = "http://127.0.0.1:0/v1".into();
        app.add_server();
        let job = app.server_form.connecting.as_ref().map(|(job, ..)| *job).expect("connecting");
        let text = draw(&mut app);
        assert!(text.contains("Connecting to Home box… 0 s"), "{text}");
        // A different job finishing leaves it alone; this one's failure clears it.
        app.handle_done(crate::jobs::Finished { job: job.wrapping_add(1000), result: Err("other".into()) });
        assert!(app.server_form.connecting.is_some());
        let refused = craft_anything_engine::evidence::ToolError::invalid("refused");
        app.handle_done(crate::jobs::Finished {
            job,
            result: Ok(crate::Done::BackendAdded {
                name: "Home box".into(),
                result: Err(refused),
                choices: app.backend_choices,
                address: "http://127.0.0.1:0/v1".into(),
                submitted_command: None,
            }),
        });
        assert!(app.server_form.connecting.is_none());
        assert!(!draw(&mut app).contains("Connecting to"));
        assert_eq!(app.server_form.address, "http://127.0.0.1:0/v1", "what was typed is kept to fix it");
    }

    /// #1429: the wait can be stopped from the form; a stop is said plainly, not as an error, and
    /// what was typed stays.
    #[test]
    fn adding_a_server_can_be_stopped_from_the_form() {
        let mut app = app_with_backend();
        app.server_form.name = "Home box".into();
        app.server_form.address = "http://127.0.0.1:0/v1".into();
        app.add_server();
        let job = app.server_form.connecting.as_ref().map(|(job, ..)| *job).expect("connecting");
        let context = egui::Context::default();
        crate::theme::install_fonts(&context);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| server_form(&mut app, ui));
        output.textures_delta.clear();
        let shown = output.shapes.iter().any(|shape| matches!(&shape.shape, egui::epaint::Shape::Text(t) if t.galley.text() == "Stop"));
        assert!(shown, "a Stop button beside the wait");
        app.handle_done(crate::jobs::Finished {
            job,
            result: Ok(crate::Done::BackendAdded {
                name: "Home box".into(),
                result: Err(craft_anything_engine::evidence::ToolError::cancelled()),
                choices: app.backend_choices,
                address: "http://127.0.0.1:0/v1".into(),
                submitted_command: None,
            }),
        });
        assert!(app.server_form.connecting.is_none());
        let (text, error) = app.state.toasts.last().cloned().expect("a note");
        assert_eq!((text.as_str(), error), ("Stopped adding Home box.", false));
        assert_eq!(app.server_form.name, "Home box", "what was typed is kept to add it again");
    }

    #[test]
    fn model_controls_use_shared_thinking_and_separate_context_without_loading_a_cli() {
        let mut app = app_with_backend();
        let mut draft = crate::ModelTuningDraft {
            backend: "Copilot test".into(),
            cli_model: Some("test-model".into()),
            choices: None,
            context: Some(CliContext::Long),
            saving: false,
            error: None,
        };
        draft.set_choices(ModelTuning {
            model: "test-model".into(),
            context: vec![ModelOption { value: CliContext::Long, label: "1M".into(), description: None }],
            reasoning: vec![ModelOption { value: CliReasoningEffort::High, label: "high".into(), description: None }],
        });
        app.model_tuning.insert(draft.backend.clone(), draft);
        let text = render(&mut app);
        assert!(text.contains("Context window") && text.contains("Thinking depth") && text.contains("1M") && !text.contains("Reasoning"), "{text}");
        assert_eq!(app.model_tuning["Copilot test"].params().context, Some(CliContext::Long));
    }

    #[test]
    fn model_controls_are_always_visible_and_discovery_is_not_requeued_each_frame() {
        let mut app = app_with_backend();
        let text = render(&mut app);
        assert!(text.contains("Context window") && text.contains("Thinking depth"), "{text}");
        let jobs = app.jobs.list.len();
        assert!(app.model_tuning.contains_key("Copilot test"));
        render(&mut app);
        assert_eq!(app.jobs.list.len(), jobs);
        app.model_tuning.get_mut("Copilot test").unwrap().error = Some("Discovery unavailable".into());
        let text = render(&mut app);
        assert!(text.contains("Context window") && text.contains("Thinking depth") && text.contains("Discovery unavailable"), "{text}");
        assert_eq!(app.jobs.list.len(), jobs, "failed discovery waits for an explicit retry");
    }

    #[test]
    fn model_option_changes_save_without_closing_the_controls() {
        let mut app = app_with_backend();
        app.hub.add_backend(app.backends[0].clone(), None).unwrap();
        app.backend_options = app.hub.options();
        let state = crate::ModelTuningDraft {
            backend: "Copilot test".into(),
            cli_model: None,
            choices: None,
            context: Some(CliContext::Long),
            saving: false,
            error: None,
        };
        let params = state.params();
        app.model_tuning.insert(state.backend.clone(), state);
        app.set_model_options(params);
        assert!(app.model_tuning["Copilot test"].saving);
        let started = std::time::Instant::now();
        while app.model_tuning["Copilot test"].saving && started.elapsed() < std::time::Duration::from_secs(3) {
            for finished in app.jobs.poll() {
                app.handle_done(finished);
            }
            std::thread::park_timeout(std::time::Duration::from_millis(5));
        }
        assert!(!app.model_tuning["Copilot test"].saving);
        assert_eq!(app.hub.options()["Copilot test"].cli_context, Some(CliContext::Long));
        assert_eq!(app.backend_options["Copilot test"].cli_thinking, None);
    }

    #[test]
    fn choosing_a_model_automatically_repopulates_its_options() {
        let mut app = app_with_backend();
        app.hub
            .add_backend_with(
                craft_anything_ai::BackendEntry {
                    config: app.backends[0].clone(),
                    options: craft_anything_ai::BackendOptions {
                        cli_model: Some("old-model".into()),
                        command: Some("craft-anything-no-such-test-agent".into()),
                        ..Default::default()
                    },
                },
                None,
            )
            .unwrap();
        app.backend_options = app.hub.options();
        app.model_tuning.insert(
            "Copilot test".into(),
            crate::ModelTuningDraft {
                backend: "Copilot test".into(),
                cli_model: Some("old-model".into()),
                choices: None,
                context: None,
                saving: false,
                error: Some("Old choices".into()),
            },
        );
        let mut options = app.backend_options["Copilot test"].clone();
        options.cli_model = Some("new-model".into());
        app.hub.add_backend_with(craft_anything_ai::BackendEntry { config: app.backends[0].clone(), options }, None).unwrap();
        let result = crate::backends(&app.hub);
        app.handle_done(crate::jobs::Finished { job: 0, result: Ok(result) });
        assert_eq!(app.backend_options["Copilot test"].cli_model.as_deref(), Some("new-model"));
        assert!(!app.model_tuning.contains_key("Copilot test"));
        let text = render(&mut app);
        assert!(text.contains("new-model") && text.contains("Context window") && text.contains("Thinking depth"), "{text}");
        assert_eq!(app.model_tuning["Copilot test"].cli_model.as_deref(), Some("new-model"));
        assert_eq!(app.model_tuning["Copilot test"].error, None);
    }

    /// #1358: an API provider detected from an environment variable still offers a labelled key
    /// field and distinct button in Settings → AI so a person can paste a different key instead of
    /// using the environment's, while local servers and harnesses do not show a key field.
    #[test]
    fn env_detected_providers_allow_pasting_a_custom_key_in_settings() {
        use craft_anything_ai::{AiHub, BackendConfig, BackendKind, Detected, KeyStore};
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };

        let tmp = tempfile::tempdir().unwrap();
        let keys_path = tmp.path().join("keys.toml");
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Experienced, true));
        app.hub = std::sync::Arc::new(AiHub::with_stores(app.engine.clone(), tmp.path().join("settings.toml"), KeyStore::file_only(keys_path.clone())));
        app.backends.clear();
        app.detected = Some(vec![
            Detected {
                suggestion: BackendConfig {
                    name: "OpenAI".into(),
                    kind: BackendKind::Openai,
                    model: "gpt-4o".into(),
                    base_url: None,
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found OPENAI_API_KEY in your environment".into(),
                needs_key: false,
            },
            Detected {
                suggestion: BackendConfig {
                    name: "Requesty".into(),
                    kind: BackendKind::OpenaiCompatible,
                    model: "openai/gpt-4o".into(),
                    base_url: Some("https://router.requesty.ai/v1".into()),
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found REQUESTY_API_KEY in your environment".into(),
                needs_key: false,
            },
            Detected {
                suggestion: BackendConfig {
                    name: "Gemini (Google AI Studio)".into(),
                    kind: BackendKind::Gemini,
                    model: "gemini-2.5-flash".into(),
                    base_url: None,
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Paste a key from Google AI Studio.".into(),
                needs_key: true,
            },
            Detected {
                suggestion: BackendConfig {
                    name: "Ollama".into(),
                    kind: BackendKind::OpenaiCompatible,
                    model: "llama3.2".into(),
                    base_url: Some("http://127.0.0.1:11434/v1".into()),
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found Ollama running with 2 models.".into(),
                needs_key: false,
            },
            Detected {
                suggestion: BackendConfig {
                    name: "Claude Code".into(),
                    kind: BackendKind::AgentCli,
                    model: "claude-code".into(),
                    base_url: None,
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found the claude command on this computer.".into(),
                needs_key: false,
            },
        ]);

        let mut ready = false;
        let mut h = Harness::builder().with_size(egui::vec2(720.0, 900.0)).build_ui_state(
            move |ui, app: &mut CraftApp| {
                if !ready {
                    CraftApp::setup_context(ui.ctx());
                    ready = true;
                    return;
                }
                egui::ScrollArea::vertical().show(ui, |ui| ai(app, ui));
            },
            app,
        );
        h.run_steps(3);

        // A coding agent was found, so the list opens on Coding agents (#186): open Providers.
        h.get_by_label("Providers (4)").click();
        h.run_steps(2);

        // Read the AccessKit tree: hosted API providers expose labelled editable key fields, while
        // local servers do not.
        let openai_field = h.get_by_label("OpenAI key");
        assert_eq!(openai_field.accesskit_node().role(), egui::accesskit::Role::PasswordInput);
        assert!(!openai_field.accesskit_node().is_disabled());
        assert_eq!(h.get_by_label("Requesty key").accesskit_node().role(), egui::accesskit::Role::PasswordInput);
        assert!(h.query_by_label("Ollama key").is_none(), "local servers must not show an API key field");

        // The paste-key button has its own label distinct from the environment-key Add button, and
        // starts disabled until a non-empty key is entered; a `needs_key: true` card keeps "Add".
        let enabled_adds = h.query_all_by_label("Add").filter(|n| !n.accesskit_node().is_disabled()).count();
        assert_eq!(enabled_adds, 3, "OpenAI, Requesty and Ollama each have one enabled environment/direct Add button");
        let disabled_adds = h.query_all_by_label("Add").filter(|n| n.accesskit_node().is_disabled()).count();
        assert_eq!(disabled_adds, 1, "only the Gemini card needs a key on the Providers tab");
        let key_adds: Vec<_> = h.query_all_by_label("Add with key").collect();
        assert_eq!(key_adds.len(), 2, "OpenAI and Requesty each have a distinct Add with key button");
        assert!(key_adds[0].accesskit_node().is_disabled(), "Add with key is disabled while empty");

        // Whitespace-only input keeps Add with key disabled.
        h.get_by_label("OpenAI key").focus();
        h.run();
        h.get_by_label("OpenAI key").type_text("   ");
        h.run_steps(2);
        assert!(h.query_all_by_label("Add with key").next().unwrap().accesskit_node().is_disabled(), "whitespace-only key must keep Add with key disabled");

        // Enter a custom key for OpenAI and click its Add with key button.
        h.get_by_label("OpenAI key").type_text("sk-custom-override");
        h.run_steps(2);
        let openai_key_add = h.query_all_by_label("Add with key").next().expect("OpenAI Add with key button");
        assert!(!openai_key_add.accesskit_node().is_disabled(), "Add with key enables once text is entered");
        openai_key_add.click();
        h.run_steps(2);

        let started = std::time::Instant::now();
        while !h.state().jobs.list.is_empty() && started.elapsed() < std::time::Duration::from_secs(5) {
            let done = h.state_mut().jobs.poll();
            for finished in done {
                h.state_mut().handle_done(finished);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(h.state().hub.backends().iter().any(|b| b.name == "OpenAI"), "OpenAI backend was added");
        assert!(h.state().hub.saved_backend_key("OpenAI").unwrap(), "pasted key was saved to the key store");
        let store = KeyStore::file_only(keys_path.clone());
        assert_eq!(
            store.resolve_with("OpenAI", BackendKind::Openai, |v| (v == "OPENAI_API_KEY").then(|| "sk-stale-env".into())).as_deref(),
            Some("sk-custom-override"),
            "pasted key must win over a stale OPENAI_API_KEY environment variable"
        );
        assert_eq!(
            store.resolve_with("Unpasted", BackendKind::Openai, |v| (v == "OPENAI_API_KEY").then(|| "sk-from-env".into())).as_deref(),
            Some("sk-from-env"),
            "a backend added without pasting still falls back to the environment variable"
        );
        let stored = std::fs::read_to_string(&keys_path).unwrap_or_default();
        assert!(stored.contains("sk-custom-override"), "saved key matches pasted text: {stored}");
        assert!(h.state().key_inputs.get("OpenAI").is_none_or(String::is_empty), "key draft is cleared after submit: {:?}", h.state().key_inputs.get("OpenAI"));

        // Also paste a custom key for Requesty (hosted OpenaiCompatible provider).
        h.get_by_label("Requesty key").focus();
        h.run();
        h.get_by_label("Requesty key").type_text("sk-requesty-custom");
        h.run_steps(2);
        let requesty_add = h.query_all_by_label("Add with key").find(|n| !n.accesskit_node().is_disabled()).expect("enabled Requesty Add with key");
        requesty_add.click();
        h.run_steps(2);
        let started = std::time::Instant::now();
        while !h.state().jobs.list.is_empty() && started.elapsed() < std::time::Duration::from_secs(5) {
            let done = h.state_mut().jobs.poll();
            for finished in done {
                h.state_mut().handle_done(finished);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(h.state().hub.saved_backend_key("Requesty").unwrap(), "pasted Requesty key was saved");
        assert_eq!(store.get("Requesty").as_deref(), Some("sk-requesty-custom"));

        // Switch to Coding agents and confirm they do not get an API key field.
        h.get_by_label("Coding agents (1)").click();
        h.run_steps(2);
        assert!(h.query_by_label("Claude Code key").is_none(), "harnesses must not show an API key field");

        // The empty manual form still has a disabled Add, but belongs to its own tab.
        h.get_by_label("Custom endpoint").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Custom endpoint").click();
        h.run_steps(3);
        assert!(h.get_by_label("Add").accesskit_node().is_disabled(), "the empty Custom endpoint form cannot be added");
    }

    /// #1358: first-run Brain step uses the same rule as Settings → AI for pasting a custom key on
    /// an env-detected provider and labels its key field in the accessibility tree.
    #[test]
    fn first_run_allows_pasting_a_custom_key_for_env_detected_provider() {
        use craft_anything_ai::{AiHub, BackendConfig, BackendKind, Detected, KeyStore};
        use egui_kittest::{
            Harness,
            kittest::{NodeT, Queryable},
        };

        let tmp = tempfile::tempdir().unwrap();
        let keys_path = tmp.path().join("keys.toml");
        let mut app = crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, true));
        app.hub = std::sync::Arc::new(AiHub::with_stores(app.engine.clone(), tmp.path().join("settings.toml"), KeyStore::file_only(keys_path.clone())));
        app.backends.clear();
        app.state.first_run = crate::state::FirstRunStep::Brain;
        app.detected = Some(vec![
            Detected {
                suggestion: BackendConfig {
                    name: "OpenAI".into(),
                    kind: BackendKind::Openai,
                    model: "gpt-4o".into(),
                    base_url: None,
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found OPENAI_API_KEY in your environment".into(),
                needs_key: false,
            },
            Detected {
                suggestion: BackendConfig {
                    name: "Ollama".into(),
                    kind: BackendKind::OpenaiCompatible,
                    model: "llama3.2".into(),
                    base_url: Some("http://127.0.0.1:11434/v1".into()),
                    ssh_host: None,
                    enabled: true,
                },
                reason: "Found Ollama running.".into(),
                needs_key: false,
            },
        ]);

        let mut ready = false;
        let mut h = Harness::builder().with_size(egui::vec2(820.0, 900.0)).build_ui_state(
            move |ui, app: &mut CraftApp| {
                if !ready {
                    CraftApp::setup_context(ui.ctx());
                    ready = true;
                    return;
                }
                crate::first_run::show(app, ui);
            },
            app,
        );
        h.run_steps(3);

        let field = h.get_by_label("OpenAI key");
        assert_eq!(field.accesskit_node().role(), egui::accesskit::Role::PasswordInput);
        assert!(h.query_by_label("Ollama key").is_none());
        let use_this_count = h.query_all_by_label("Use this").filter(|n| !n.accesskit_node().is_disabled()).count();
        assert_eq!(use_this_count, 2, "OpenAI and Ollama each expose an enabled Use this button");
        assert!(h.get_by_label("Connect").accesskit_node().is_disabled());

        h.get_by_label("OpenAI key").focus();
        h.run();
        h.get_by_label("OpenAI key").type_text("sk-first-run-key");
        h.run_steps(2);
        assert!(!h.get_by_label("Connect").accesskit_node().is_disabled());
        h.get_by_label("Connect").scroll_to_me();
        h.run_steps(3);
        h.get_by_label("Connect").click();
        h.run_steps(2);

        let started = std::time::Instant::now();
        while !h.state().jobs.list.is_empty() && started.elapsed() < std::time::Duration::from_secs(5) {
            let done = h.state_mut().jobs.poll();
            for finished in done {
                h.state_mut().handle_done(finished);
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(h.state().hub.saved_backend_key("OpenAI").unwrap());
        let stored = std::fs::read_to_string(&keys_path).unwrap_or_default();
        assert!(stored.contains("sk-first-run-key"), "{stored}");
    }
}

/// "Not found? Add an agent by its program" (#1060): the agent first, then the file dialog, for an
/// agent app kept where the scan doesn't look.
fn add_agent_by_program(app: &mut CraftApp, ui: &mut egui::Ui) {
    let t = Tokens::get(ui.ctx());
    let agents = craft_anything_ai::cli_agents::KNOWN;
    let shown = app.new_agent.as_deref().map_or_else(|| tr("Pick an agent"), craft_anything_ai::cli_agents::display_for);
    // The prompt takes its own line and wraps: in a narrow Settings dialog a label beside the
    // picker would push the dialog past the viewport instead of wrapping (#1401 CI).
    ui.add(egui::Label::new(RichText::new(tr("Not listed? Add an agent by its program")).color(t.text_dim)).wrap());
    ui.horizontal_wrapped(|ui| {
        egui::ComboBox::from_id_salt("new-agent").icon(widgets::combo_icon).selected_text(shown).width(180.0).show_ui(ui, |ui| {
            for (id, _, name) in agents {
                ui.selectable_value(&mut app.new_agent, Some(id.to_string()), *name);
            }
        });
        if app.new_agent.is_some() {
            let choose = ui.add_enabled_ui(app.picking_new_agent.is_none(), |ui| widgets::secondary(ui, Some("folder-open"), "Choose program…")).inner;
            if choose.clicked() {
                app.picking_new_agent = app.new_agent.clone();
                app.pick(Pick::NewAgentProgram);
            }
        }
    });
}

#[cfg(test)]
mod add_agent_by_program_tests {
    use super::*;
    use crate::Done;
    use crate::jobs::Finished;

    fn app() -> CraftApp {
        crate::demo::app(crate::demo::engine(craft_anything_engine::Mode::Beginner, false))
    }

    fn settle(app: &mut CraftApp, want: impl Fn(&CraftApp) -> bool) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while !want(app) && std::time::Instant::now() < deadline {
            app.take_finished_jobs();
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
    }

    fn render(app: &mut CraftApp) -> String {
        let context = egui::Context::default();
        crate::theme::install_fonts(&context);
        let mut output = context.run_ui(egui::RawInput::default(), |ui| ai(app, ui));
        output.textures_delta.clear();
        output
            .shapes
            .iter()
            .filter_map(|shape| match &shape.shape {
                egui::epaint::Shape::Text(text) => Some(text.galley.text().to_string()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// #1060: the file dialog's answer for the agent picked in the list adds that agent with the
    /// chosen program, and it is selected like any AI that finished connecting.
    #[test]
    fn a_chosen_program_adds_the_picked_agent() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("opencode-cli");
        std::fs::write(&file, "#!/bin/sh\n").unwrap();
        app.new_agent = Some("codex".into());
        app.picking_new_agent = Some("opencode".into());
        app.handle_done(Finished { job: 0, result: Ok(Done::Picked { pick: Pick::NewAgentProgram, path: Some(file.clone()) }) });
        settle(&mut app, |a| a.state.backend.as_deref() == Some("OpenCode"));
        assert_eq!(app.state.backend.as_deref(), Some("OpenCode"), "added and selected");
        let entry = app.hub.config().backends.into_iter().find(|b| b.config.name == "OpenCode").expect("saved");
        assert_eq!(entry.options.command.as_deref(), Some(file.display().to_string().as_str()));
    }

    /// #1060: closing the file dialog adds nothing, and the picked agent stays picked; a program
    /// chosen with no agent picked adds nothing either.
    #[test]
    fn cancelling_the_dialog_or_no_agent_adds_nothing() {
        let mut app = app();
        app.new_agent = Some("opencode".into());
        app.picking_new_agent = Some("opencode".into());
        app.handle_done(Finished { job: 0, result: Ok(Done::Picked { pick: Pick::NewAgentProgram, path: None }) });
        assert_eq!(app.new_agent.as_deref(), Some("opencode"));
        assert!(app.picking_new_agent.is_none(), "the cancelled picker is cleared");
        assert!(app.jobs.list.is_empty(), "no job for a cancelled dialog");
        app.new_agent = None;
        app.handle_done(Finished { job: 0, result: Ok(Done::Picked { pick: Pick::NewAgentProgram, path: Some(std::path::PathBuf::from("/x/y")) }) });
        assert!(app.jobs.list.is_empty(), "no agent picked, nothing to add");
        assert!(app.hub.config().backends.is_empty());
    }

    /// #1060: a program that can't run (a folder) is refused with a message, and nothing is added.
    #[test]
    fn a_folder_is_refused_as_the_program() {
        let mut app = app();
        let dir = tempfile::tempdir().unwrap();
        app.new_agent = Some("opencode".into());
        app.picking_new_agent = Some("opencode".into());
        app.handle_done(Finished { job: 0, result: Ok(Done::Picked { pick: Pick::NewAgentProgram, path: Some(dir.path().to_path_buf()) }) });
        settle(&mut app, |a| a.jobs.running().next().is_none());
        assert!(app.hub.config().backends.is_empty(), "nothing added for a folder");
        assert_eq!(app.state.backend, None);
    }

    /// #1060: Settings → AI offers the row, and "Choose program…" only once an agent is picked.
    #[test]
    fn the_row_offers_choose_program_only_after_an_agent_is_picked() {
        let mut app = app();
        let text = render(&mut app);
        assert!(text.contains("Not listed? Add an agent by its program") && text.contains("Pick an agent"), "{text}");
        assert!(!text.contains("Choose program"), "{text}");
        app.new_agent = Some("opencode".into());
        let text = render(&mut app);
        assert!(text.contains("OpenCode") && text.contains("Choose program"), "{text}");
    }
}
