//! The conversation: turning agent events into chat items, and drawing them (Beginner Ask screen
//! and the Experienced agent console share the renderer).

use crate::i18n::tr;
use crate::state::{ChatItem, ConsentAnswer};
use crate::theme::{self, Tokens};
use crate::{CraftApp, evidence_ui, glossary, icons, widgets};
use craft_anything_ai::AgentEvent;
use craft_anything_engine::TargetKind;
use egui::{Margin, RichText, Ui, Vec2};
use serde_json::Value;

/// Fold one agent event into the conversation.
pub fn apply_event(chat: &mut Vec<ChatItem>, e: AgentEvent) {
    match e {
        AgentEvent::TextDelta { text } => {
            if let Some(ChatItem::Assistant { text: t, streaming: true, .. }) = chat.last_mut() {
                t.push_str(&text);
            } else {
                // Status lines from this turn are superseded once the answer starts.
                if matches!(chat.last(), Some(ChatItem::Status(_))) {
                    chat.pop();
                }
                chat.push(ChatItem::Assistant { text, backend: None, streaming: true });
            }
        }
        // For logs and the Raw tab, not the conversation; plan usage is shown with the project's
        // usage (#941).
        AgentEvent::Output { .. } | AgentEvent::Raw { .. } | AgentEvent::PlanUsage { .. } => {}
        // Native checklists belong to the project's plan card, not a running tool row.
        AgentEvent::PlanUpdated { .. } => {}
        AgentEvent::Status { text } => {
            if let Some(ChatItem::Status(s)) = chat.last_mut() {
                *s = text;
            } else {
                chat.push(ChatItem::Status(text));
            }
        }
        AgentEvent::ToolStarted { call_id, tool, .. } => {
            end_streaming(chat);
            chat.push(ChatItem::Tool { call_id, tool, ok: None, summary: String::new(), evidence_id: None, evidence: None });
        }
        AgentEvent::ToolFinished { call_id, tool, ok, summary, evidence_id } => {
            let found = chat.iter_mut().rev().find_map(|i| match i {
                ChatItem::Tool { call_id: c, ok: o, summary: s, evidence_id: e, .. } if *c == call_id => Some((o, s, e)),
                _ => None,
            });
            match found {
                Some((o, s, e)) => {
                    *o = Some(ok);
                    *s = summary;
                    *e = evidence_id;
                }
                None => chat.push(ChatItem::Tool { call_id, tool, ok: Some(ok), summary, evidence_id, evidence: None }),
            }
        }
        AgentEvent::ConsentNeeded { call_id, tool, title, explanation } => {
            end_streaming(chat);
            chat.push(ChatItem::Consent { call_id, tool, title, explanation, answer: None });
        }
        AgentEvent::TurnDone { backend, .. } => {
            if matches!(chat.last(), Some(ChatItem::Status(_))) {
                chat.pop();
            }
            for item in chat.iter_mut().rev() {
                if let ChatItem::Assistant { streaming, backend: b, .. } = item {
                    *streaming = false;
                    if b.is_none() {
                        *b = Some(backend.clone());
                    }
                    break;
                }
                if matches!(item, ChatItem::User(_)) {
                    break;
                }
            }
        }
        AgentEvent::Error { message, remediation, log } => {
            end_streaming(chat);
            if matches!(chat.last(), Some(ChatItem::Status(_))) {
                chat.pop();
            }
            chat.push(ChatItem::Error { message, remediation, log });
        }
    }
}

fn end_streaming(chat: &mut [ChatItem]) {
    if let Some(ChatItem::Assistant { streaming, .. }) = chat.last_mut() {
        *streaming = false;
    }
}

/// Plain-words rendering of a non-evidence tool result (status values).
pub fn describe_value(v: &Value) -> String {
    match v {
        Value::Object(m) => m
            .iter()
            .take(24)
            .map(|(k, v)| {
                let val = match v {
                    Value::String(s) => s.clone(),
                    Value::Null => "none".into(),
                    Value::Array(a) => crate::i18n::trf("{n} item(s)", &[("n", &a.len().to_string())]),
                    Value::Object(_) => "…".into(),
                    other => other.to_string(),
                };
                format!("- **{}**: {}", k.replace('_', " "), val)
            })
            .collect::<Vec<_>>()
            .join("\n"),
        other => other.to_string(),
    }
}

/// Questions to suggest for a kind of target.
pub fn suggestions(kind: Option<TargetKind>) -> Vec<&'static str> {
    use TargetKind::*;
    match kind {
        None => vec!["What can Craft Anything do?", "How do I open an app?", "Is it safe to look inside programs?"],
        Some(Elf | Pe | MachO | MachOFat | DosCom | RawBinary) => {
            vec!["What does this program do?", "What does it send over the internet?", "Is it safe to run?", "Which files does it read or write?"]
        }
        Some(Managed | Jar | JavaClass) => vec!["What does this program do?", "What are its main parts?", "Does it talk to the internet?"],
        Some(Sqlite) => vec!["What does this app store?", "What tables are in here?", "Is anything sensitive saved in plain text?"],
        Some(Apk | Dex) => vec!["What does this app do?", "What permissions does it ask for?", "Which servers does it talk to?", "Does it track me?"],
        Some(Asar | Script) => vec!["How is this app built?", "Which websites does it load?", "How do the window and the page talk to each other?"],
        Some(Wasm) => vec!["What does this module do?", "What does it need from the page?"],
        Some(Directory) => vec!["What's in this folder?", "Which file is the main program?", "How is this app put together?"],
        Some(Zip) => vec!["What's inside this archive?", "Is anything in here a program?"],
        Some(NetworkCapture) => vec!["Which servers were contacted?", "What data was sent?"],
        Some(Plist) => vec!["What settings are in here?"],
        Some(Evm) => vec!["What does this contract do?", "Who can move funds?"],
        Some(Text) => vec!["What does this text say?", "What is this file for?"],
        Some(Unknown) => vec!["What kind of file is this?", "Is there any readable text inside?"],
    }
}

/// Beginner Ask screen: target card on the left, conversation in the centre.
pub fn ask_screen(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    let side_w = 300.0_f32.min(ui.available_width() * 0.3);
    // What's open sits on the right; the app's sidebar is on the left.
    egui::Panel::right("ask-side").exact_size(side_w).resizable(false).frame(egui::Frame::new().fill(t.canvas).inner_margin(theme::pad::ROOMY)).show(
        ui,
        |ui| {
            target_card(app, ui);
        },
    );
    egui::CentralPanel::default().frame(egui::Frame::new().fill(t.canvas).inner_margin(PANE_MARGIN)).show(ui, |ui| {
        conversation(app, ui, false);
    });
}

fn target_card(app: &mut CraftApp, ui: &mut Ui) {
    let t = Tokens::get(ui.ctx());
    widgets::card(&t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        match app.view.active_target().cloned() {
            Some(target) => {
                ui.horizontal(|ui| {
                    let (rect, _) = ui.allocate_exact_size(Vec2::splat(48.0), egui::Sense::hover());
                    ui.painter().rect_filled(rect, t.radius, t.accent_soft);
                    icons::paint(ui, rect, crate::kind_icon(target.kind), theme::icon::XL, t.accent_ink);
                    ui.vertical(|ui| {
                        ui.add(egui::Label::new(theme::heading(&target.name, theme::CARD)).truncate());
                        ui.label(RichText::new(crate::human_bytes(target.bytes.len())).color(t.text_faint).size(theme::CAPTION));
                    });
                });
                ui.add_space(theme::space::MD);
                widgets::caption(ui, "What is it");
                ui.label(RichText::new(tr(target.kind.plain())).size(theme::BODY));
                ui.add_space(theme::space::MD);
                ui.horizontal_wrapped(|ui| {
                    if app.view.clean_room {
                        widgets::pill(ui, "Clean room", t.success, t.raised).on_hover_text(tr("Nothing inside it is read."));
                    } else {
                        widgets::pill(ui, "Deep", t.accent_ink, t.accent_soft);
                    }
                    widgets::pill(ui, &format!("{} {}", app.view.ledger_len, tr("findings")), t.text_dim, t.raised);
                });
            }
            None => {
                widgets::empty_state(ui, "folder-open", "Nothing open yet", "Drop a file or app anywhere in this window.");
                ui.vertical_centered(|ui| {
                    if widgets::primary_icon(ui, Some("folder-open"), "Open an app or file", true).clicked() {
                        app.pick(crate::Pick::OpenFile);
                    }
                });
            }
        }
    });
    ui.add_space(theme::space::LG);
    widgets::card(&t).show(ui, |ui| {
        ui.set_width(ui.available_width());
        widgets::caption(ui, "Try asking");
        ui.add_space(theme::space::XS);
        let kind = app.view.active_target().map(|t| t.kind);
        ui.spacing_mut().item_spacing.y = theme::space::SM;
        ui.with_layout(egui::Layout::top_down_justified(egui::Align::Min), |ui| {
            for q in suggestions(kind) {
                if widgets::suggestion(ui, q).clicked() {
                    app.send(&tr(q), true);
                }
            }
        });
    });
    ui.add_space(theme::space::LG);
    ui.horizontal(|ui| {
        widgets::toggle(ui, &mut app.state.explain_new, "Explain like I'm new")
            .on_hover_text(tr("Plain words, short sentences, and every technical word explained."));
    });
    ui.add_space(theme::space::MD);
    if widgets::secondary(ui, Some("download"), "Export a report").on_hover_text(tr("Everything found so far, as a Markdown file.")).clicked() {
        app.export_report();
    }
}

/// The chat panes' margins: a little more air under the prompt box than at the top.
pub const PANE_MARGIN: Margin = Margin { left: 12, right: 20, top: 12, bottom: 24 };
/// Between the last message and the prompt box.
pub const COMPOSER_GAP: f32 = 16.0;
/// Between messages (on top of the item spacing).
pub const MESSAGE_GAP: f32 = 6.0;

/// The conversation with its composer. `dense` = Experienced agent console.
pub fn conversation(app: &mut CraftApp, ui: &mut Ui, dense: bool) {
    let width = ui.available_width();
    let max_w = if dense { width } else { width.min(720.0) };
    let pad = ((width - max_w) / 2.0).max(0.0);
    // The history gets exactly what the composer leaves (its height is measured last frame), so
    // a panel never grows to fit us.
    let comp_id = ui.scope_id().with(("composer-h", dense));
    // Before the first measure, a guess that isn't short: anything left over on that frame grows
    // the console's panel, and it keeps that size.
    let comp_h = ui.data(|d| d.get_temp::<f32>(comp_id)).unwrap_or(if dense { 125.0 } else { 70.0 });
    // The item spacing after the history counts too. Anything here that comes out taller than the
    // space given makes the agent console's panel grow by that much every frame, until it reaches
    // its maximum and the top of its tab strip is cut off.
    let rest = Vec2::new(width, (ui.available_height() - comp_h - COMPOSER_GAP - ui.spacing().item_spacing.y).max(40.0));
    ui.allocate_ui_with_layout(rest, egui::Layout::top_down(egui::Align::Min), |ui| {
        ui.set_min_height(rest.y);
        history(app, ui, dense, pad, max_w)
    });
    ui.add_space(COMPOSER_GAP);
    // Top-aligned: `horizontal` centres in its row, which put the box 12 points below the gap.
    let r = ui.horizontal_top(|ui| {
        ui.add_space(pad);
        composer(app, ui, max_w, dense);
    });
    remember_composer_height(ui, comp_id, comp_h, r.response.rect.height());
    // A guess that was too tall leaves room under the box on that first frame; fill it, or the
    // console's panel shrinks by that much and keeps the size.
    let left = ui.available_height();
    if left > 0.0 {
        ui.add_space(left);
    }
}

/// Keep the prompt box's height for the next frame's layout. When it changed (a line added or
/// removed, a note appeared), this frame was laid out with the old height, so it's thrown away
/// and laid out again before it's shown: otherwise the box and the feed jump while typing.
pub fn remember_composer_height(ui: &mut Ui, id: egui::Id, used: f32, measured: f32) {
    ui.data_mut(|d| d.insert_temp(id, measured));
    if (measured - used).abs() > 0.5 {
        ui.ctx().request_discard("the prompt box changed height");
    }
}

fn history(app: &mut CraftApp, ui: &mut Ui, dense: bool, pad: f32, max_w: f32) {
    egui::ScrollArea::vertical().auto_shrink([false, false]).stick_to_bottom(true).show(ui, |ui| {
        ui.horizontal(|ui| {
            ui.add_space(pad);
            ui.vertical(|ui| {
                ui.set_width(max_w);
                if app.state.chat.is_empty() {
                    greeting(app, ui, dense);
                }
                let mut actions = Vec::new();
                let beginner = app.beginner();
                let last_proof = app.state.chat.iter().rposition(|i| matches!(i, ChatItem::Proof { .. }));
                for (i, item) in app.state.chat.iter().enumerate() {
                    let open = !dense && Some(i) == last_proof;
                    ui.push_id(i, |ui| item_ui(ui, item, beginner, dense, open, &mut actions));
                    ui.add_space(if dense { 4.0 } else { MESSAGE_GAP });
                }
                // Only for this conversation: a build or a download elsewhere isn't an answer.
                if app.answering() && !matches!(app.state.chat.last(), Some(ChatItem::Assistant { streaming: true, .. })) {
                    if dense {
                        widgets::thinking(ui);
                    } else {
                        widgets::working(ui, "Working on your answer", None);
                    }
                }
                for a in actions {
                    match a {
                        ChatAction::Consent(id, ans) => app.answer_consent(&id, ans),
                        ChatAction::OpenLog(path) => app.open_log(&path),
                        ChatAction::AddBrain => {
                            app.state.settings_open = true;
                            app.state.settings_tab = crate::state::SettingsTab::Ai;
                            app.detect_backends();
                        }
                    }
                }
            });
        });
    });
}

fn greeting(app: &CraftApp, ui: &mut Ui, dense: bool) {
    let t = Tokens::get(ui.ctx());
    if dense {
        ui.label(RichText::new(tr("Ask the agent about this target. It cites evidence for every claim.")).color(t.text_faint));
        return;
    }
    ui.add_space(theme::space::XL);
    let name = app.view.active_target().map(|t| t.name.clone());
    let title = match &name {
        Some(n) => crate::i18n::trf("What would you like to know about {name}?", &[("name", n)]),
        None => tr("What would you like to find out?"),
    };
    ui.label(theme::heading(title, theme::TITLE));
    ui.add_space(theme::space::XS);
    let sub = if app.state.backend.is_some() {
        "Ask in your own words. Every answer shows how sure we are, and the proof."
    } else {
        "No AI brain is set up, so answers come straight from the built-in engines. Add one any time for plain-words explanations."
    };
    ui.label(RichText::new(tr(sub)).color(t.text_dim));
    ui.add_space(theme::space::LG);
}

fn composer(app: &mut CraftApp, ui: &mut Ui, width: f32, dense: bool) {
    let answering = app.answering();
    let hint = if dense { tr("Ask the agent…") } else { tr("Ask anything, e.g. \"What does this program do?\"") };
    ui.allocate_ui_with_layout(Vec2::new(width, 0.0), egui::Layout::top_down(egui::Align::Min), |ui| {
        disabled_backend_recovery(app, ui);
        if let Some(a) = app.state.chat_attachment.clone() {
            attachment_chip(app, ui, &a);
        }
        if std::mem::take(&mut app.state.focus_composer) {
            // The same id the prompt box gives its editor, made in the same place.
            let editor = ui.make_persistent_id(("prompt-box", "Ask a question"));
            ui.memory_mut(|m| m.request_focus(editor));
        }
        let disabled = app.backends.iter().any(|b| Some(&b.name) == app.state.backend.as_ref() && !b.enabled);
        let history = || {
            app.state
                .chat
                .iter()
                .filter_map(|i| if let ChatItem::User(text) = i { Some(crate::prompt_box::Prompt { text: text.clone(), pictures: Vec::new() }) } else { None })
                .collect()
        };
        let out = crate::prompt_box::show(
            ui,
            &mut app.state.input,
            &[],
            crate::prompt_box::PromptBox {
                name: "Ask a question",
                hint,
                min_rows: if dense { 3 } else { 1 },
                viewport_height: if dense { crate::prompt_box::ViewportHeight::Rows(4) } else { crate::prompt_box::ViewportHeight::PaneWithRowFloor(8) },
                text_height_limit: None,
                attach: None,
                previews: &[],
                stop_button: answering.then_some("Stop"),
                stopping: false,
                send: !answering && !disabled,
                recall: false,
                history: Some(&history),
                font_size: if dense { 14.0 } else { 16.0 },
            },
        );
        if out.stop {
            app.stop();
        }
        // One answer at a time; a turned-off choice keeps the question for after recovery too.
        // Enter can request a send even when the prompt box's Send button is hidden.
        if out.send && !answering && !disabled {
            let text = std::mem::take(&mut app.state.input);
            app.send(&text, !dense);
        }
    });
}

/// The saved item the next message is about, with a way to take it off.
fn attachment_chip(app: &mut CraftApp, ui: &mut Ui, a: &crate::state::ChatAttachment) {
    let t = Tokens::get(ui.ctx());
    ui.horizontal(|ui| {
        crate::icons::show(ui, "paperclip", crate::theme::icon::SM, t.text_dim);
        let text = crate::i18n::trf("Attached: {what}", &[("what", &a.label)]);
        ui.add(egui::Label::new(RichText::new(text).color(t.text_dim).size(crate::theme::CAPTION)).truncate());
        if crate::icons::button(ui, "x", crate::theme::ControlSize::Small, false, "Remove the attachment").clicked() {
            app.state.chat_attachment = None;
        }
    });
}

fn disabled_backend_recovery(app: &mut CraftApp, ui: &mut Ui) {
    let Some(name) = app.backends.iter().find(|b| Some(&b.name) == app.state.backend.as_ref() && !b.enabled).map(|b| b.name.clone()) else {
        return;
    };
    let pending_id = ui.scope_id().with(("enable-chat-backend", &name));
    let pending = ui.data(|d| d.get_temp::<u64>(pending_id)).is_some_and(|id| app.jobs.list.iter().any(|j| j.id == id && j.outcome.is_none()));
    if !pending {
        ui.data_mut(|d| d.remove::<u64>(pending_id));
    }
    let t = Tokens::get(ui.ctx());
    ui.add(
        egui::Label::new(RichText::new(crate::i18n::trf("{name} is turned off. Turn it on or choose another AI.", &[("name", &name)])).color(t.text_dim))
            .wrap(),
    );
    ui.horizontal_wrapped(|ui| {
        if widgets::primary_icon(ui, None, "Turn on", !pending).clicked() {
            let job = app.set_backend_enabled(&name, true);
            ui.data_mut(|d| d.insert_temp(pending_id, job));
        }
        let enabled: Vec<_> = app.backends.iter().filter(|b| b.enabled).map(|b| b.name.clone()).collect();
        widgets::dropdown("chat-recovery-backend")
            .selected_text(tr("Choose another AI"))
            .show_ui(ui, |ui| {
                for name in enabled {
                    if widgets::menu_item(ui, false, &name).clicked() {
                        app.choose_backend(Some(name));
                        ui.close();
                    }
                }
                if widgets::menu_item(ui, false, tr("No AI (built-in engines only)")).clicked() {
                    app.choose_backend(None);
                    ui.close();
                }
            })
            .response
            .widget_info(|| egui::WidgetInfo::labeled(egui::Role::ComboBox, true, tr("Choose another AI")));
    });
    ui.add_space(theme::space::SM);
}

enum ChatAction {
    Consent(String, ConsentAnswer),
    AddBrain,
    OpenLog(std::path::PathBuf),
}

/// The side of a message's copy button.
const COPY: f32 = theme::ControlSize::Small.height();

fn margin(dense: bool) -> Margin {
    if dense { theme::pad::FIELD_COMPACT } else { theme::pad::ROW }
}

pub(crate) fn bubble(t: &Tokens, user: bool, dense: bool) -> egui::Frame {
    let fill = if user { t.accent_soft } else { t.card };
    let stroke = if user { egui::Stroke::NONE } else { egui::Stroke::new(1.0, t.card_border) };
    egui::Frame::new().fill(fill).stroke(stroke).corner_radius(t.r_lg()).inner_margin(margin(dense))
}

/// A button at `at` that copies a whole message (#825: selecting text in the feed is
/// unreliable). Shown while the pointer is over the message (`over`) or the button has keyboard
/// focus; it's always laid out, so Tab reaches it.
fn copy_button(ui: &mut Ui, over: egui::Rect, at: egui::Pos2, text: &str) {
    let at = egui::Rect::from_min_size(at, Vec2::splat(COPY));
    let mut slot = ui.new_child(egui::UiBuilder::new().max_rect(at));
    if !(ui.rect_contains_pointer(over.union(at)) || ui.memory(|m| m.has_focus(slot.next_auto_id()))) {
        slot.set_opacity(0.0);
    }
    if icons::button(&mut slot, "copy", theme::ControlSize::Small, false, "Copy the message").clicked() {
        ui.ctx().copy_text(text.to_owned());
    }
}

/// The person's message on the right, with its copy button beside it. Labels in a right-to-left
/// row don't wrap by themselves, so a long prompt would run off the side: wrap it inside the bubble.
pub(crate) fn user_bubble(ui: &mut Ui, text: &str, dense: bool) {
    let t = Tokens::get(ui.ctx());
    ui.with_layout(egui::Layout::right_to_left(egui::Align::Min), |ui| {
        let shown = bubble(&t, true, dense).show(ui, |ui| {
            ui.set_max_width((ui.available_width() - COPY - 4.0).min(560.0));
            // The bubble sits on the right; its lines still read from the left.
            ui.with_layout(egui::Layout::top_down(egui::Align::Min), |ui| {
                ui.add(egui::Label::new(RichText::new(text).color(t.text)).wrap());
            });
        });
        let r = shown.response.rect;
        copy_button(ui, r, egui::pos2(r.left() - COPY - 4.0, r.top() + f32::from(margin(dense).top) - 1.0), text);
    });
}

/// An answer in its bubble, with its copy button in a column of its own on the right, so it
/// never covers the text.
pub(crate) fn answer_bubble(ui: &mut Ui, dense: bool, text: &str, content: impl FnOnce(&mut Ui)) {
    let t = Tokens::get(ui.ctx());
    let shown = bubble(&t, false, dense).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.allocate_ui_with_layout(Vec2::new((ui.available_width() - COPY - 4.0).max(0.0), 0.0), egui::Layout::top_down(egui::Align::Min), content);
    });
    let (r, m) = (shown.response.rect, margin(dense));
    copy_button(ui, r, egui::pos2(r.right() - f32::from(m.right) - COPY, r.top() + f32::from(m.top) - 1.0), text);
}

/// A one-line activity row (icon and text) that wraps instead of running off the side.
pub(crate) fn activity_row(ui: &mut Ui, text: RichText) {
    let t = Tokens::get(ui.ctx());
    ui.horizontal_top(|ui| {
        icons::show(ui, "activity", theme::icon::SM, t.accent);
        ui.add(egui::Label::new(text).wrap());
    });
}

fn item_ui(ui: &mut Ui, item: &ChatItem, beginner: bool, dense: bool, open: bool, actions: &mut Vec<ChatAction>) {
    let t = Tokens::get(ui.ctx());
    match item {
        ChatItem::User(text) => user_bubble(ui, text, dense),
        ChatItem::Assistant { text, backend, streaming } => {
            answer_bubble(ui, dense, text, |ui| {
                rich_text(ui, text, beginner && !dense);
                if *streaming {
                    widgets::thinking(ui);
                }
                if let Some(b) = backend {
                    ui.add_space(theme::space::XS);
                    ui.label(RichText::new(crate::i18n::trf("Answered by {name}", &[("name", b)])).color(t.text_faint).size(theme::CAPTION));
                }
            });
        }
        ChatItem::Status(text) => {
            activity_row(ui, RichText::new(text).italics().color(t.text_dim).size(theme::CAPTION));
        }
        ChatItem::Tool { tool, ok, summary, evidence, .. } => {
            ui.horizontal_wrapped(|ui| {
                let (icon, col) = match ok {
                    None => ("loader", t.text_faint),
                    Some(true) => ("check", t.success),
                    Some(false) => ("triangle-alert", t.danger),
                };
                egui::Frame::new().fill(t.raised).corner_radius(t.r_sm()).inner_margin(theme::pad::CHIP).show(ui, |ui| {
                    ui.horizontal(|ui| {
                        icons::show(ui, icon, theme::icon::SM, col);
                        ui.label(RichText::new(tool.replace('_', " ")).font(theme::mono(theme::CAPTION)).color(t.text_dim));
                    });
                });
                if !summary.is_empty() {
                    ui.label(RichText::new(summary).color(t.text_dim).size(theme::CAPTION));
                }
            });
            if let Some(e) = evidence {
                ui.add_space(theme::space::XS);
                evidence_ui::proof_card(ui, e, dense, false);
            }
        }
        ChatItem::Proof { intro, evidence } => {
            if !intro.is_empty() {
                ui.label(RichText::new(intro).color(t.text_dim));
                ui.add_space(theme::space::XS);
            }
            evidence_ui::proof_card(ui, evidence, dense, open);
        }
        ChatItem::Consent { call_id, title, explanation, answer, .. } => {
            egui::Frame::new().fill(t.card).stroke(egui::Stroke::new(1.5, t.warning)).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::show(ui, "shield", theme::icon::LG, t.warning);
                    ui.label(RichText::new(crate::i18n::trf("May I run \"{title}\"?", &[("title", title)])).font(theme::semibold(theme::BODY)));
                });
                ui.label(RichText::new(explanation).color(t.text_dim));
                ui.label(
                    RichText::new(tr("This runs code from the target or changes a device. Nothing runs until you say so."))
                        .color(t.text_faint)
                        .size(theme::CAPTION),
                );
                ui.add_space(theme::space::SM);
                match answer {
                    None => {
                        ui.horizontal(|ui| {
                            if widgets::primary(ui, "Allow once").clicked() {
                                actions.push(ChatAction::Consent(call_id.clone(), ConsentAnswer::Once));
                            }
                            if widgets::secondary(ui, None, "Always for this project").clicked() {
                                actions.push(ChatAction::Consent(call_id.clone(), ConsentAnswer::AlwaysForProject));
                            }
                            if widgets::secondary(ui, None, "Don't allow").clicked() {
                                actions.push(ChatAction::Consent(call_id.clone(), ConsentAnswer::Deny));
                            }
                        });
                    }
                    Some(a) => {
                        let text = match a {
                            ConsentAnswer::Once => "Allowed once.",
                            ConsentAnswer::AlwaysForProject => "Allowed for this project.",
                            ConsentAnswer::Deny => "Not allowed.",
                        };
                        ui.label(RichText::new(tr(text)).color(t.text_faint));
                    }
                }
            });
        }
        ChatItem::Error { message, remediation, log } => {
            egui::Frame::new()
                .fill(t.card)
                .stroke(egui::Stroke::new(1.0, t.danger.gamma_multiply(0.6)))
                .corner_radius(t.r_lg())
                .inner_margin(theme::pad::PANEL)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.horizontal(|ui| {
                        icons::show(ui, "triangle-alert", theme::icon::MD, t.danger);
                        ui.add(egui::Label::new(RichText::new(message).color(t.text)).wrap());
                    });
                    if let Some(r) = remediation {
                        ui.add(egui::Label::new(RichText::new(r).color(t.text_dim)).wrap());
                    }
                    if let Some(l) = log
                        && widgets::open_log_button(ui, l)
                    {
                        actions.push(ChatAction::OpenLog(l.clone()));
                    }
                });
        }
        ChatItem::AddBrain => {
            egui::Frame::new().fill(t.accent_soft).corner_radius(t.r_lg()).inner_margin(theme::pad::CARD).show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.horizontal(|ui| {
                    icons::show(ui, "sparkles", theme::icon::LG, t.accent_ink);
                    ui.vertical(|ui| {
                        ui.label(RichText::new(tr("Want answers in plain words?")).font(theme::semibold(theme::BODY)));
                        ui.label(
                            RichText::new(tr("Add an AI brain and I'll read this evidence for you, answer follow-up questions and point at the proof."))
                                .color(t.text_dim),
                        );
                        ui.add_space(theme::space::XS);
                        if widgets::primary_icon(ui, Some("plus"), "Add a brain", true).clicked() {
                            actions.push(ChatAction::AddBrain);
                        }
                    });
                });
            });
        }
    }
}

/// Light Markdown (headings, bullets, code fences, **bold**) with glossary hovers when `glossary`.
pub fn rich_text(ui: &mut Ui, text: &str, with_glossary: bool) {
    let t = Tokens::get(ui.ctx());
    let body = ui.style().text_styles.get(&egui::TextStyle::Body).cloned().unwrap_or_else(|| egui::FontId::proportional(theme::SMALL));
    let mut in_code = false;
    let mut code = String::new();
    for line in text.lines() {
        if line.trim_start().starts_with("```") {
            if in_code {
                code_block(ui, &code, &t);
                code.clear();
            }
            in_code = !in_code;
            continue;
        }
        if in_code {
            code.push_str(line);
            code.push('\n');
            continue;
        }
        let trimmed = line.trim_start();
        if trimmed.is_empty() {
            ui.add_space(theme::space::XS);
            continue;
        }
        if let Some(h) = trimmed.strip_prefix("### ").or_else(|| trimmed.strip_prefix("## ")).or_else(|| trimmed.strip_prefix("# ")) {
            ui.add(egui::Label::new(RichText::new(h).font(theme::semibold(body.size + 2.0))).wrap());
            continue;
        }
        let (bullet, rest) = match trimmed.strip_prefix("- ").or_else(|| trimmed.strip_prefix("* ")) {
            Some(r) => (true, r),
            None => (false, trimmed),
        };
        paragraph(ui, rest, bullet, with_glossary, &body, &t);
    }
    if in_code && !code.is_empty() {
        code_block(ui, &code, &t);
    }
}

struct GlossarySpan {
    start: usize,
    end: usize,
    word: String,
    meaning: &'static str,
}

fn paragraph(ui: &mut Ui, text: &str, bullet: bool, with_glossary: bool, body: &egui::FontId, t: &Tokens) {
    // Shape the whole paragraph together. Separate wrapping labels interleaved with glossary
    // widgets can move the row's left edge backwards when a later run starts with a long link.
    let mut job = egui::text::LayoutJob::default();
    job.wrap.max_width = ui.available_width().max(1.0);
    job.first_row_min_height = ui.spacing().interact_size.y;
    let mut spans = Vec::new();
    let mut at = 0;
    if bullet {
        let prefix = "  •  ";
        job.append(prefix, 0.0, egui::TextFormat { font_id: body.clone(), color: t.accent, ..Default::default() });
        at += prefix.chars().count();
    }
    // Split on ** and ` markers; alternate plain/bold and plain/code.
    let mut bold = false;
    for (bi, part) in text.split("**").enumerate() {
        if bi > 0 {
            bold = !bold;
        }
        for (ci, piece) in part.split('`').enumerate() {
            let code = ci % 2 == 1;
            if piece.is_empty() {
                continue;
            }
            if code {
                job.append(
                    piece,
                    0.0,
                    egui::TextFormat { font_id: theme::mono(body.size - 1.0), color: t.accent_ink, background: t.code_bg, ..Default::default() },
                );
                at += piece.chars().count();
                continue;
            }
            let font = if bold { theme::semibold(body.size) } else { body.clone() };
            let format = egui::TextFormat { font_id: font, color: t.text, ..Default::default() };
            if with_glossary {
                for (run, meaning) in glossary::segments(piece) {
                    let end = at + run.chars().count();
                    job.append(&run, 0.0, format.clone());
                    if let Some(meaning) = meaning {
                        spans.push(GlossarySpan { start: at, end, word: run, meaning });
                    }
                    at = end;
                }
            } else {
                job.append(piece, 0.0, format);
                at += piece.chars().count();
            }
        }
    }
    let galley = ui.fonts_mut(|fonts| fonts.layout_job(job));
    let response = ui.add(egui::Label::new(galley.clone()));
    if !ui.is_rect_visible(response.rect) {
        return;
    }
    let hover = response.hover_pos();
    let mut meaning = None;
    for span in &spans {
        let mut rows: Vec<egui::Rect> = Vec::new();
        for index in span.start..span.end {
            let from = galley.pos_from_cursor(egui::text::CCursor { index: egui::text::CharIndex(index), prefer_next_row: true });
            let to = galley.pos_from_cursor(egui::text::CCursor { index: egui::text::CharIndex(index + 1), prefer_next_row: false });
            if from.top() != to.top() {
                continue;
            }
            let rect = egui::Rect::from_min_max(from.min, egui::pos2(to.left().max(from.left()), from.bottom()));
            if let Some(last) = rows.last_mut().filter(|last| last.top() == rect.top()) {
                *last = last.union(rect);
            } else {
                rows.push(rect);
            }
        }
        for rect in rows {
            let rect = rect.translate(response.rect.min.to_vec2());
            let mut x = rect.left();
            while x < rect.right() {
                ui.painter().hline(x..=(x + 2.0).min(rect.right()), rect.bottom() - 1.0, egui::Stroke::new(1.0, t.accent));
                x += 4.0;
            }
            if hover.is_some_and(|pos| rect.contains(pos)) {
                meaning = Some(span);
            }
        }
    }
    if let Some(span) = meaning {
        response.on_hover_ui(|ui| {
            ui.label(RichText::new(&span.word).font(theme::semibold(theme::SMALL)));
            ui.label(tr(span.meaning));
        });
    }
}

fn code_block(ui: &mut Ui, code: &str, t: &Tokens) {
    egui::Frame::new().fill(t.code_bg).corner_radius(t.r()).inner_margin(theme::pad::PANEL).show(ui, |ui| {
        ui.set_width(ui.available_width());
        ui.add(egui::Label::new(RichText::new(code.trim_end()).font(theme::mono(theme::CAPTION)).color(t.text)).wrap());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    /// #825: the person's message and the answer each have a button that copies all of it.
    #[test]
    fn a_message_is_copied_whole() {
        use egui_kittest::{Harness, kittest::Queryable};
        let text = "Run `cargo build` in the app folder,\nthen open it.";
        for item in [ChatItem::User(text.into()), ChatItem::Assistant { text: text.into(), backend: None, streaming: false }] {
            let mut h = Harness::builder().build_ui(move |ui| {
                theme::install_fonts(ui.ctx());
                // As the app sets up: without them an icon draws a warning sign its fonts lack.
                egui_extras::install_image_loaders(ui.ctx());
                item_ui(ui, &item, false, false, false, &mut Vec::new());
            });
            h.get_by_label("Copy the message").click();
            h.step();
            let commands = &h.output().platform_output.commands;
            assert!(commands.iter().any(|c| matches!(c, egui::OutputCommand::CopyText(t) if t == text)), "{commands:?}");
        }
    }

    #[test]
    fn events_fold_into_a_tidy_conversation() {
        let mut chat = vec![ChatItem::User("hi".into())];
        apply_event(&mut chat, AgentEvent::Status { text: "Looking…".into() });
        apply_event(&mut chat, AgentEvent::Status { text: "Still looking…".into() });
        assert_eq!(chat.len(), 2);
        apply_event(&mut chat, AgentEvent::TextDelta { text: "Hel".into() });
        apply_event(&mut chat, AgentEvent::TextDelta { text: "lo".into() });
        assert_eq!(chat.len(), 2, "status replaced by the answer");
        apply_event(&mut chat, AgentEvent::ToolStarted { call_id: "c1".into(), tool: "core_target_triage".into(), input: Value::Null });
        apply_event(
            &mut chat,
            AgentEvent::ToolFinished {
                call_id: "c1".into(),
                tool: "core_target_triage".into(),
                ok: true,
                summary: "done".into(),
                evidence_id: Some("ev".into()),
            },
        );
        apply_event(&mut chat, AgentEvent::ConsentNeeded { call_id: "c2".into(), tool: "run".into(), title: "Run it".into(), explanation: "runs".into() });
        apply_event(
            &mut chat,
            AgentEvent::TurnDone {
                backend: "Claude".into(),
                input_tokens: 1,
                output_tokens: 2,
                tokens_unknown: false,
                cost_usd: None,
                cost_is_estimate: false,
            },
        );
        match &chat[1] {
            ChatItem::Assistant { text, streaming, backend } => {
                assert_eq!(text, "Hello");
                assert!(!streaming);
                assert_eq!(backend.as_deref(), Some("Claude"));
            }
            other => panic!("{other:?}"),
        }
        assert!(matches!(&chat[2], ChatItem::Tool { ok: Some(true), evidence_id: Some(_), .. }));
        assert!(matches!(&chat[3], ChatItem::Consent { answer: None, .. }));
    }

    #[test]
    fn every_kind_has_suggestions() {
        for k in [TargetKind::Elf, TargetKind::Apk, TargetKind::Asar, TargetKind::Text, TargetKind::Unknown, TargetKind::Directory] {
            assert!(suggestions(Some(k)).len() >= 2);
        }
        assert!(!suggestions(None).is_empty());
        assert!(describe_value(&serde_json::json!({"a_b": 1})).contains("a b"));
    }
}
