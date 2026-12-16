//! Linux under Wayland: a program's own window, pictured through the desktop's screenshot portal
//! (`org.freedesktop.portal.Screenshot` on the session bus), the one way Wayland lets a program
//! picture what another draws. The portal pictures the whole screen. Where the compositor says
//! where windows are (Hyprland's `hyprctl`, Sway's `swaymsg`), the picture is cut to the
//! program's window and the rest of the picture is let go; elsewhere (GNOME, KDE) nothing is
//! pictured, and that is said before the program starts.

use super::{Candidate, WindowShot, choose, no_window};
use craft_anything_evidence::{ErrorCode, ToolError};
use serde_json::Value;
use std::collections::HashMap;
use std::time::Duration;

/// How long the portal may take to answer: the desktop can ask the person first.
const ANSWER: Duration = Duration::from_secs(60);
/// How long a compositor's own tool may take to list windows.
const LIST: Duration = Duration::from_secs(5);

pub(super) fn on_wayland() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_some_and(|d| !d.is_empty())
}

fn portal_missing(why: impl std::fmt::Display) -> ToolError {
    ToolError::new(ErrorCode::FeatureMissing, format!("This Wayland desktop has no screenshot portal to picture windows with: {why}."))
        .with_remediation("Install your desktop's xdg-desktop-portal backend (xdg-desktop-portal-gnome, -kde, -hyprland or -wlr), or run it with XWayland.")
}

/// Whether the session bus has the screenshot portal.
pub(super) fn check() -> Result<(), ToolError> {
    let conn = zbus::blocking::Connection::session().map_err(portal_missing)?;
    let portal = zbus::blocking::Proxy::new(&conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Screenshot")
        .map_err(portal_missing)?;
    portal.get_property::<u32>("version").map(drop).map_err(portal_missing)?;
    // The portal pictures the whole screen; one window is cut out of it only where the desktop
    // says where its windows are. Said before the program starts, rather than picturing more.
    if windows().and_then(|(_, layout)| layout).is_none() {
        return Err(unplaceable());
    }
    Ok(())
}

/// A window as the compositor places it, in the layout's logical pixels.
#[derive(Debug, Clone)]
struct Placed {
    candidate: Candidate,
    title: String,
    x: i32,
    y: i32,
    /// How high the window is drawn: tiled 0, floating 1, full screen 2, and 3 more on a
    /// Hyprland special workspace, which is drawn over the others.
    layer: u8,
    /// It has the focus, which puts it over the windows of its own layer.
    focused: bool,
}

/// The screens' layout: its top-left corner and logical width, to map a window onto the portal's
/// picture of all of them.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Layout {
    x: i32,
    y: i32,
    width: u32,
}

fn int(v: &Value, key: &str) -> Option<i64> {
    v.get(key).and_then(Value::as_i64)
}

/// Hyprland: `hyprctl clients -j` and `hyprctl monitors -j`. A window is shown when it's mapped,
/// not hidden and on a workspace a monitor shows (its active one, or an open special workspace);
/// without the monitors, which workspaces are shown isn't known and isn't checked.
fn hyprland(clients: &Value, monitors: Option<&Value>) -> (Vec<Placed>, Option<Layout>) {
    let known = monitors.is_some();
    let monitors = monitors.and_then(Value::as_array).map(Vec::as_slice).unwrap_or_default();
    let shown: Vec<i64> = monitors
        .iter()
        .flat_map(|m| [m.pointer("/activeWorkspace/id"), m.pointer("/specialWorkspace/id")])
        .filter_map(|id| id.and_then(Value::as_i64))
        .filter(|id| *id != 0)
        .collect();
    let placed = clients
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .filter_map(|c| {
            let at = c.get("at")?.as_array()?;
            let size = c.get("size")?.as_array()?;
            let on_screen = !known || c.pointer("/workspace/id").and_then(Value::as_i64).is_some_and(|w| shown.contains(&w));
            Some(Placed {
                candidate: Candidate {
                    pid: int(c, "pid").and_then(|p| u32::try_from(p).ok()),
                    app: c.get("class").and_then(Value::as_str).unwrap_or_default().to_string(),
                    width: u32::try_from(size.first()?.as_i64()?).ok()?,
                    height: u32::try_from(size.get(1)?.as_i64()?).ok()?,
                    shown: c.get("mapped").and_then(Value::as_bool).unwrap_or(false) && !c.get("hidden").and_then(Value::as_bool).unwrap_or(false) && on_screen,
                },
                title: c.get("title").and_then(Value::as_str).unwrap_or_default().to_string(),
                x: i32::try_from(at.first()?.as_i64()?).ok()?,
                y: i32::try_from(at.get(1)?.as_i64()?).ok()?,
                layer: {
                    let full = c.get("fullscreen").is_some_and(|f| f.as_bool().unwrap_or(false) || f.as_i64().is_some_and(|n| n != 0));
                    let floating = c.get("floating").and_then(Value::as_bool).unwrap_or(false);
                    let special = c.pointer("/workspace/id").and_then(Value::as_i64).is_some_and(|w| w < 0);
                    let own = if full { 2 } else { u8::from(floating) };
                    own + if special { 3 } else { 0 }
                },
                focused: int(c, "focusHistoryID") == Some(0),
            })
        })
        .collect();
    let layout = layout(monitors.iter().filter_map(|m| {
        let scale = m.get("scale").and_then(Value::as_f64).filter(|s| *s > 0.0).unwrap_or(1.0);
        // Transforms 1, 3, 5 and 7 turn the monitor a quarter: its height runs across.
        let turned = int(m, "transform").is_some_and(|t| t % 2 == 1);
        let across = if turned { int(m, "height")? } else { int(m, "width")? };
        Some((int(m, "x")?, int(m, "y")?, (across as f64 / scale).round() as i64))
    }));
    (placed, layout)
}

/// Sway: `swaymsg -t get_tree` and `swaymsg -t get_outputs`, where every window's `rect` is in
/// the layout's logical pixels.
fn sway(tree: &Value, outputs: Option<&Value>) -> (Vec<Placed>, Option<Layout>) {
    let mut placed = Vec::new();
    // Each node with whether it lies in a floating container.
    let mut stack = vec![(tree, false)];
    while let Some((node, floating)) = stack.pop() {
        for (key, floats) in [("nodes", floating), ("floating_nodes", true)] {
            stack.extend(node.get(key).and_then(Value::as_array).into_iter().flatten().map(|n| (n, floats)));
        }
        let Some(pid) = int(node, "pid") else { continue };
        let rect = node.get("rect");
        let get = |k: &str| rect.and_then(|r| int(r, k));
        let (Some(x), Some(y), Some(w), Some(h)) = (get("x"), get("y"), get("width"), get("height")) else { continue };
        let app = node.get("app_id").and_then(Value::as_str).or_else(|| node.pointer("/window_properties/class").and_then(Value::as_str)).unwrap_or_default();
        placed.push(Placed {
            candidate: Candidate {
                pid: u32::try_from(pid).ok(),
                app: app.to_string(),
                width: u32::try_from(w).unwrap_or(0),
                height: u32::try_from(h).unwrap_or(0),
                shown: node.get("visible").and_then(Value::as_bool).unwrap_or(false),
            },
            title: node.get("name").and_then(Value::as_str).unwrap_or_default().to_string(),
            x: i32::try_from(x).unwrap_or(0),
            y: i32::try_from(y).unwrap_or(0),
            layer: if int(node, "fullscreen_mode").is_some_and(|m| m != 0) { 2 } else { u8::from(floating) },
            focused: node.get("focused").and_then(Value::as_bool).unwrap_or(false),
        });
    }
    let layout = layout(
        outputs
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or_default()
            .iter()
            .filter(|o| o.get("active").and_then(Value::as_bool).unwrap_or(true))
            .filter_map(|o| {
                let r = o.get("rect")?;
                Some((int(r, "x")?, int(r, "y")?, int(r, "width")?))
            }),
    );
    (placed, layout)
}

/// Whether a shown window is drawn over part of window `i`: one of a higher layer, or of its own
/// layer when `i` doesn't have the focus (the order among those isn't known).
fn covered(placed: &[Placed], i: usize) -> bool {
    let Some(t) = placed.get(i) else { return false };
    let span = |p: &Placed| {
        let (x, y) = (i64::from(p.x), i64::from(p.y));
        (x, y, x + i64::from(p.candidate.width), y + i64::from(p.candidate.height))
    };
    let (ax, ay, bx, by) = span(t);
    placed.iter().enumerate().any(|(j, o)| {
        let (cx, cy, dx, dy) = span(o);
        let overlaps = cx < bx && ax < dx && cy < by && ay < dy;
        let above = o.layer > t.layer || (o.layer == t.layer && !t.focused);
        j != i && o.candidate.shown && overlaps && above
    })
}

/// The layout around screens given as (x, y, logical width).
fn layout(screens: impl Iterator<Item = (i64, i64, i64)>) -> Option<Layout> {
    let screens: Vec<_> = screens.collect();
    let left = screens.iter().map(|s| s.0).min()?;
    let top = screens.iter().map(|s| s.1).min()?;
    let right = screens.iter().map(|s| s.0.checked_add(s.2)).collect::<Option<Vec<_>>>()?.into_iter().max()?;
    Some(Layout { x: i32::try_from(left).ok()?, y: i32::try_from(top).ok()?, width: u32::try_from(right.checked_sub(left)?).ok()? })
}

/// Ask the compositor where windows are, when it says: Hyprland, then Sway.
fn windows() -> Option<(Vec<Placed>, Option<Layout>)> {
    let json = |program: &str, args: &[&str]| -> Option<Value> {
        let out = crate::process::Process::new(program).args(args).timeout(LIST).label(program.to_string()).run().ok()?;
        if !out.success {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    };
    if std::env::var_os("HYPRLAND_INSTANCE_SIGNATURE").is_some() {
        let clients = json("hyprctl", &["clients", "-j"])?;
        return Some(hyprland(&clients, json("hyprctl", &["monitors", "-j"]).as_ref()));
    }
    if std::env::var_os("SWAYSOCK").is_some() {
        let tree = json("swaymsg", &["-t", "get_tree"])?;
        return Some(sway(&tree, json("swaymsg", &["-t", "get_outputs"]).as_ref()));
    }
    None
}

/// The portal's picture of the whole screen, as PNG bytes. The file the portal saved for us is
/// removed once read.
fn screenshot() -> Result<Vec<u8>, ToolError> {
    let conn = zbus::blocking::Connection::session().map_err(portal_missing)?;
    let sender = conn.unique_name().map(|n| n.trim_start_matches(':').replace('.', "_")).ok_or_else(|| portal_missing("no name on the session bus"))?;
    let token =
        format!("craft_anything_{}_{}", std::process::id(), std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    let request = format!("/org/freedesktop/portal/desktop/request/{sender}/{token}");
    let abandoned = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let (tx, rx) = std::sync::mpsc::channel();
    // The portal can wait for the person (a permission question), so it's asked on a thread of its
    // own and waited for with a deadline.
    {
        let (conn, request, abandoned) = (conn.clone(), request.clone(), abandoned.clone());
        std::thread::spawn(move || {
            let answer = ask_portal(&conn, &request, &token);
            // An answer that comes after the deadline still saved a file: remove it.
            if abandoned.load(std::sync::atomic::Ordering::SeqCst)
                && let Ok(uri) = &answer
                && let Some(path) = uri.strip_prefix("file://").map(percent_decoded)
            {
                let _ = std::fs::remove_file(path);
            }
            let _ = tx.send(answer);
        });
    }
    let uri = match rx.recv_timeout(ANSWER) {
        Ok(answer) => answer?,
        Err(_) => {
            abandoned.store(true, std::sync::atomic::Ordering::SeqCst);
            // Close the request, so the desktop stops asking the person.
            if let Ok(r) = zbus::blocking::Proxy::new(&conn, "org.freedesktop.portal.Desktop", request.as_str(), "org.freedesktop.portal.Request") {
                let _: Result<(), _> = r.call("Close", &());
            }
            return Err(ToolError::new(ErrorCode::TimedOut, "The desktop didn't answer the screenshot request in time.")
                .with_remediation("If the desktop asked whether to allow screenshots, allow it and try again."));
        }
    };
    let path = uri
        .strip_prefix("file://")
        .map(percent_decoded)
        .ok_or_else(|| ToolError::new(ErrorCode::ProgramFailed, format!("The screenshot portal gave an address that isn't a file: {uri}")))?;
    let bytes = std::fs::read(&path).map_err(|e| ToolError::io(&path, e))?;
    if let Err(e) = std::fs::remove_file(&path) {
        log::warn!("couldn't remove the portal's screenshot {path}: {e}");
    }
    Ok(bytes)
}

/// A file URI's path with its %XX escapes decoded.
fn percent_decoded(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        let hex = bytes.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (b, hex) {
            (b'%', Some(v)) => {
                out.push(v);
                i += 3;
            }
            _ => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One Screenshot request without customization (the desktop may still ask for permission),
/// answered at `request`; the URI of the picture it saved.
fn ask_portal(conn: &zbus::blocking::Connection, request: &str, token: &str) -> Result<String, ToolError> {
    use zbus::zvariant::{OwnedObjectPath, OwnedValue, Value as Variant};
    // Listen for the answer before asking, so a quick one isn't missed.
    let request = zbus::blocking::Proxy::new(conn, "org.freedesktop.portal.Desktop", request, "org.freedesktop.portal.Request").map_err(portal_missing)?;
    let mut answers = request.receive_signal("Response").map_err(portal_missing)?;
    let portal = zbus::blocking::Proxy::new(conn, "org.freedesktop.portal.Desktop", "/org/freedesktop/portal/desktop", "org.freedesktop.portal.Screenshot")
        .map_err(portal_missing)?;
    let mut options: HashMap<&str, Variant<'_>> = HashMap::new();
    options.insert("handle_token", Variant::from(token));
    options.insert("interactive", Variant::from(false));
    let _handle: OwnedObjectPath =
        portal.call("Screenshot", &("", options)).map_err(|e| ToolError::new(ErrorCode::ProgramFailed, format!("The screenshot portal refused: {e}")))?;
    let answer = answers.next().ok_or_else(|| ToolError::new(ErrorCode::ProgramFailed, "The screenshot portal closed without answering."))?;
    let (code, results): (u32, HashMap<String, OwnedValue>) =
        answer.body().deserialize().map_err(|e| ToolError::new(ErrorCode::ProgramFailed, format!("The screenshot portal's answer can't be read: {e}")))?;
    match code {
        0 => results
            .get("uri")
            .and_then(|v| String::try_from(v.clone()).ok())
            .ok_or_else(|| ToolError::new(ErrorCode::ProgramFailed, "The screenshot portal answered without a picture.")),
        1 => Err(ToolError::new(ErrorCode::NoPermission, "The screenshot was refused on this desktop.")
            .with_remediation("Allow Craft Anything to take screenshots when the desktop asks, then run this again.")),
        // Some desktops answer a refusal this way too, so the person is told to check.
        _ => Err(ToolError::new(ErrorCode::ProgramFailed, "The screenshot portal couldn't take the picture.").with_remediation(
            "If the desktop asked whether to allow screenshots and it was refused, allow it in the desktop's privacy settings and run this again.",
        )),
    }
}

/// A PNG as 8-bit RGBA.
fn decode(bytes: &[u8]) -> Result<(u32, u32, Vec<u8>), ToolError> {
    let bad = |e: png::DecodingError| ToolError::new(ErrorCode::ProgramFailed, format!("The portal's screenshot can't be read: {e}"));
    let mut decoder = png::Decoder::new(std::io::Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder.read_info().map_err(bad)?;
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).map_err(bad)?;
    buf.truncate(info.buffer_size());
    let rgba = match info.color_type {
        png::ColorType::Rgba => buf,
        png::ColorType::Rgb => buf.as_chunks::<3>().0.iter().flat_map(|p| [p[0], p[1], p[2], u8::MAX]).collect(),
        png::ColorType::GrayscaleAlpha => buf.as_chunks::<2>().0.iter().flat_map(|p| [p[0], p[0], p[0], p[1]]).collect(),
        png::ColorType::Grayscale => buf.iter().flat_map(|g| [*g, *g, *g, u8::MAX]).collect(),
        png::ColorType::Indexed => return Err(ToolError::new(ErrorCode::ProgramFailed, "The portal's screenshot uses a palette, which can't be read.")),
    };
    Ok((info.width, info.height, rgba))
}

/// The part of a picture of the whole layout that shows `w`, scaled from logical pixels to the
/// picture's own; `None` when none of it is in the picture.
fn crop(width: u32, height: u32, rgba: &[u8], layout: Layout, w: &Placed) -> Option<(u32, u32, Vec<u8>)> {
    let scale = f64::from(width) / f64::from(layout.width.max(1));
    let px = |v: i32, origin: i32| ((i64::from(v) - i64::from(origin)) as f64 * scale).round() as i64;
    let (left, top) = (px(w.x, layout.x).max(0), px(w.y, layout.y).max(0));
    let right = (px(w.x, layout.x) + (f64::from(w.candidate.width) * scale).round() as i64).min(i64::from(width));
    let bottom = (px(w.y, layout.y) + (f64::from(w.candidate.height) * scale).round() as i64).min(i64::from(height));
    if right <= left || bottom <= top {
        return None;
    }
    let row = usize::try_from(width).ok()? * 4;
    let (l, t, r, b) = (usize::try_from(left).ok()?, usize::try_from(top).ok()?, usize::try_from(right).ok()?, usize::try_from(bottom).ok()?);
    let mut out = Vec::with_capacity((r - l) * (b - t) * 4);
    for y in t..b {
        out.extend_from_slice(rgba.get(y * row + l * 4..y * row + r * 4)?);
    }
    Some((u32::try_from(r - l).ok()?, u32::try_from(b - t).ok()?, out))
}

/// Where windows can't be placed on the screen, no single window can be pictured.
fn unplaceable() -> ToolError {
    ToolError::new(
        ErrorCode::FeatureMissing,
        "This Wayland desktop doesn't say where its windows are, so one window can't be pictured; the screen as a whole isn't pictured instead.",
    )
    .with_remediation(
        "Use Hyprland or Sway (their window lists give each window's place), or run the program under XWayland, where its window can be pictured by itself.",
    )
}

/// Picture the program's window: the compositor finds it, the portal pictures the screen and the
/// picture is cut to it. Without a compositor that says where windows are, nothing is pictured.
/// The window would be pictured where it was, so the compositor is asked again after the picture:
/// a window that moved meanwhile is pictured again, a few times at most.
pub(super) fn capture(pid: u32, app_name: Option<&str>) -> Result<WindowShot, ToolError> {
    let find = || -> Result<(Placed, Layout), ToolError> {
        let Some((placed, Some(layout))) = windows() else { return Err(unplaceable()) };
        let candidates: Vec<Candidate> = placed.iter().map(|p| p.candidate.clone()).collect();
        let i = choose(&candidates, pid, app_name).ok_or_else(no_window)?;
        let chosen = placed.get(i).cloned().ok_or_else(no_window)?;
        // The screenshot shows whatever is on top; a window drawn over this one would be pictured
        // in its place.
        if covered(&placed, i) {
            return Err(ToolError::new(
                ErrorCode::NotFound,
                "Another window covers part of the program's window, so a picture of the screen there wouldn't show it.",
            )
            .with_remediation("Bring the program's window to the front, or move the other window off it, and try again."));
        }
        Ok((chosen, layout))
    };
    let same = |(p, l): &(Placed, Layout), (q, m): &(Placed, Layout)| {
        (p.x, p.y, p.candidate.width, p.candidate.height) == (q.x, q.y, q.candidate.width, q.candidate.height) && l == m
    };
    for _ in 0..MOVES {
        let before = find()?;
        let (width, height, rgba) = decode(&screenshot()?)?;
        if !same(&before, &find()?) {
            continue;
        }
        return cut(before, width, height, rgba);
    }
    Err(ToolError::new(ErrorCode::ProgramFailed, "The program's window kept moving while it was pictured.")
        .with_remediation("Leave the window still and try again."))
}

/// Times a window that moved while it was pictured is pictured again.
const MOVES: usize = 3;

/// The window cut out of the screen's picture; the rest of the picture isn't kept.
fn cut((w, layout): (Placed, Layout), width: u32, height: u32, rgba: Vec<u8>) -> Result<WindowShot, ToolError> {
    let (cw, ch, cut) = crop(width, height, &rgba, layout, &w)
        .ok_or_else(|| ToolError::new(ErrorCode::NotFound, "The program's window is off the screen, so it can't be pictured."))?;
    Ok(WindowShot { title: w.title, app: w.candidate.app, width: cw, height: ch, rgba: cut, from_screen: true })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn hyprland_says_where_shown_windows_are() {
        let clients = json!([
            {"at": [100, 50], "size": [800, 600], "pid": 42, "class": "game", "title": "Game", "mapped": true, "hidden": false, "workspace": {"id": 1}},
            {"at": [0, 0], "size": [1920, 1080], "pid": 42, "class": "game", "title": "Other", "mapped": true, "hidden": false, "workspace": {"id": 3}}
        ]);
        let monitors = json!([{"x": 0, "y": 0, "width": 3840, "scale": 2.0, "activeWorkspace": {"id": 1}}]);
        let (placed, layout) = hyprland(&clients, Some(&monitors));
        assert_eq!(layout, Some(Layout { x: 0, y: 0, width: 1920 }), "a scaled monitor is laid out in logical pixels");
        let candidates: Vec<Candidate> = placed.iter().map(|p| p.candidate.clone()).collect();
        assert_eq!(choose(&candidates, 42, None), Some(0), "the window on a workspace no monitor shows isn't chosen, though it's larger");

        let special = json!([{"x": 0, "y": 0, "width": 1080, "height": 1920, "transform": 1, "activeWorkspace": {"id": 1}, "specialWorkspace": {"id": -98}}]);
        let clients =
            json!([{"at": [0, 0], "size": [300, 300], "pid": 7, "class": "g", "title": "G", "mapped": true, "hidden": false, "workspace": {"id": -98}}]);
        let (placed, layout) = hyprland(&clients, Some(&special));
        assert!(placed[0].candidate.shown, "a window on an open special workspace is shown");
        assert_eq!(layout.map(|l| l.width), Some(1920), "a monitor turned a quarter is as wide as it is high");
        let (placed, layout) = hyprland(&clients, None);
        assert!(placed[0].candidate.shown && layout.is_none(), "without the monitors the window is still found");
        assert!(super::layout([(i64::MAX, 0, 1)].into_iter()).is_none(), "an output past the end of the numbers is refused, not overflowed");
    }

    #[test]
    fn sway_windows_are_found_anywhere_in_the_tree() {
        let tree = json!({"nodes": [{"nodes": [{"pid": 7, "app_id": "foot", "name": "term", "visible": true, "rect": {"x": 10, "y": 20, "width": 300, "height": 200}}],
                           "floating_nodes": [{"pid": 8, "window_properties": {"class": "Game"}, "name": "g", "visible": false, "rect": {"x": 0, "y": 0, "width": 50, "height": 50}}]}]});
        let outputs = json!([{"active": true, "rect": {"x": 0, "y": 0, "width": 1280}}, {"active": false, "rect": {"x": 1280, "y": 0, "width": 1920}}]);
        let (placed, layout) = sway(&tree, Some(&outputs));
        assert_eq!(placed.len(), 2);
        assert!(placed.iter().any(|p| p.candidate.app == "Game" && !p.candidate.shown), "an X window's class, from a floating node");
        assert_eq!(layout.map(|l| l.width), Some(1280), "inactive outputs aren't part of the picture");
    }

    #[test]
    fn a_window_is_cut_from_the_screen_at_the_pictures_scale() {
        // A 4×2 logical layout pictured at 8×4: the window at (1, 0), 2×1, is 4×2 pixels at (2, 0).
        let rgba: Vec<u8> = (0..8 * 4).flat_map(|i| [i as u8, 0, 0, 255]).collect();
        let w = Placed {
            candidate: Candidate { pid: Some(1), app: "a".into(), width: 2, height: 1, shown: true },
            title: String::new(),
            x: 1,
            y: 0,
            layer: 0,
            focused: false,
        };
        let (width, height, cut) = crop(8, 4, &rgba, Layout { x: 0, y: 0, width: 4 }, &w).unwrap();
        assert_eq!((width, height), (4, 2));
        assert_eq!(cut[0], 2, "starts at the window's left edge");
        let far = Placed { x: 1, ..w.clone() };
        assert!(crop(8, 4, &rgba, Layout { x: i32::MIN, y: 0, width: 4 }, &far).is_none(), "coordinates far apart don't overflow");
        let off = Placed { x: 9, ..w };
        assert!(crop(8, 4, &rgba, Layout { x: 0, y: 0, width: 4 }, &off).is_none(), "a window off the screen has no picture");
    }

    #[test]
    fn a_window_drawn_over_the_program_is_found() {
        let tree = json!({"nodes": [{"nodes": [{"pid": 7, "app_id": "game", "name": "g", "visible": true, "focused": false, "rect": {"x": 0, "y": 0, "width": 400, "height": 300}},
                                                {"pid": 9, "app_id": "foot", "name": "t", "visible": true, "rect": {"x": 400, "y": 0, "width": 400, "height": 300}}],
                           "floating_nodes": [{"pid": 8, "app_id": "popup", "name": "p", "visible": true, "rect": {"x": 350, "y": 100, "width": 100, "height": 50}}]}]});
        let (placed, _) = sway(&tree, None);
        let at = |pid: u32| placed.iter().position(|p| p.candidate.pid == Some(pid)).unwrap();
        assert!(covered(&placed, at(7)), "a floating window over a tiled one covers it");
        assert!(!covered(&placed, at(8)), "the floating window itself is on top");
        let apart = json!({"nodes": [{"nodes": [{"pid": 7, "app_id": "game", "name": "g", "visible": true, "rect": {"x": 0, "y": 0, "width": 400, "height": 300}},
                                                 {"pid": 9, "app_id": "foot", "name": "t", "visible": true, "rect": {"x": 400, "y": 0, "width": 400, "height": 300}}]}]});
        let (placed, _) = sway(&apart, None);
        assert!(!covered(&placed, 0) && !covered(&placed, 1), "windows side by side don't cover each other");
        let clients = json!([
            {"at": [0, 0], "size": [400, 300], "pid": 7, "class": "game", "title": "G", "mapped": true, "hidden": false, "floating": true, "focusHistoryID": 0, "workspace": {"id": 1}},
            {"at": [100, 100], "size": [400, 300], "pid": 9, "class": "foot", "title": "T", "mapped": true, "hidden": false, "floating": false, "focusHistoryID": 1, "workspace": {"id": 1}}
        ]);
        let (placed, _) = hyprland(&clients, None);
        assert!(!covered(&placed, 0), "a focused floating window is over a tiled one");
        assert!(covered(&placed, 1), "and covers it");
    }

    #[test]
    fn file_addresses_are_decoded() {
        assert_eq!(percent_decoded("/home/a/Pictures/Screenshot%20from%202026.png"), "/home/a/Pictures/Screenshot from 2026.png");
        assert_eq!(percent_decoded("/tmp/100%"), "/tmp/100%", "a stray percent stays");
    }
}
