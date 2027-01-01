//! Dev-only: drives the real window from a text file, for checks of the program as it runs. `MICUS_DEV_SCRIPT=<file>`: every line
//! added to the file is done in turn, with input fed to egui (the real mouse and keyboard are not used):
//! `size W H` · `click X Y` · `rclick X Y` · `mclick X Y` · `hold X Y MS` · `drag X1 Y1 X2 Y2` · `wheel X Y NOTCHES`
//! · `key NAME [ctrl] [shift]` · `down NAME` · `up NAME` · `text WORDS` · `drop PATH|PATH` · `shot FILE.png` · `wait MS` · `close`

use eframe::egui::{pos2, vec2, ColorImage, ScreenshotCallback, Event, Key, Modifiers, MouseWheelUnit, PointerButton, RawInput, ViewportCommand};
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

#[derive(Default)]
struct Script {
    /// Lines already taken from the file.
    taken: usize,
    /// What is left to feed, one entry a pass, each after its own pause.
    queue: VecDeque<(u64, Vec<Event>, Option<String>)>,
    since: Option<Instant>,
}

static SCRIPT: Mutex<Option<Script>> = Mutex::new(None);

pub fn feed(ctx: &eframe::egui::Context, raw: &mut RawInput) {
    let Some(file) = std::env::var_os("MICUS_DEV_SCRIPT") else { return };
    let mut s = SCRIPT.lock().unwrap();
    // A repaint asked for from the input hook is forgotten when the pass begins: a thread asks instead.
    let s = s.get_or_insert_with(|| {
        let ctx = ctx.clone();
        std::thread::spawn(move || loop {
            std::thread::sleep(Duration::from_millis(30));
            ctx.request_repaint();
        });
        Script::default()
    });
    raw.events.retain(|e| !matches!(e, Event::PointerMoved(_) | Event::PointerGone | Event::PointerButton { .. } | Event::MouseMoved(_)));
    if s.queue.is_empty() {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        if let Some(line) = text.split_inclusive('\n').nth(s.taken).filter(|l| l.ends_with('\n')) {
            s.taken += 1;
            parse(ctx, line.trim(), &mut s.queue);
        }
        return;
    }
    let since = *s.since.get_or_insert_with(Instant::now);
    if since.elapsed() < Duration::from_millis(s.queue[0].0) {
        return;
    }
    s.since = None;
    let Some((_, events, other)) = s.queue.pop_front() else { return };
    raw.events.extend(events);
    match other.as_deref().map(|o| o.split_once(' ').unwrap_or((o, ""))) {
        Some(("shot", path)) => {
            let path = path.to_string();
            ctx.send_viewport_cmd(ViewportCommand::Screenshot(ScreenshotCallback::new(move |image| save(&path, &image))));
        }
        Some(("drop", paths)) => raw.dropped_files.extend(paths.split('|').map(|p| Arc::new(super::dropzone::Dropped(p.into())) as _)),
        Some(("close", _)) => ctx.send_viewport_cmd(ViewportCommand::Close),
        _ => {}
    }
}

fn save(path: &str, image: &ColorImage) {
    let Ok(f) = std::fs::File::create(path) else { return };
    let mut enc = png::Encoder::new(f, image.width() as u32, image.height() as u32);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let _ = enc.write_header().and_then(|mut w| w.write_image_data(image.as_raw()));
}

fn parse(ctx: &eframe::egui::Context, line: &str, q: &mut VecDeque<(u64, Vec<Event>, Option<String>)>) {
    let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
    let words: Vec<&str> = rest.split_whitespace().collect();
    let n = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.0);
    let none = Modifiers::NONE;
    let moved = |x, y| Event::PointerMoved(pos2(x, y));
    let button = |x, y, button, pressed| Event::PointerButton { pos: pos2(x, y), button, pressed, modifiers: none };
    match cmd {
        "click" | "rclick" | "mclick" | "hold" => {
            let b = match cmd {
                "rclick" => PointerButton::Secondary,
                "mclick" => PointerButton::Middle,
                _ => PointerButton::Primary,
            };
            let (x, y) = (n(0), n(1));
            q.extend([(0, vec![moved(x, y)], None), (60, vec![button(x, y, b, true)], None), (if cmd == "hold" { n(2) as u64 } else { 40 }, vec![button(x, y, b, false)], None)]);
        }
        "drag" => {
            let (x, y, to_x, to_y) = (n(0), n(1), n(2), n(3));
            q.extend([(0, vec![moved(x, y)], None), (60, vec![button(x, y, PointerButton::Primary, true)], None)]);
            q.extend((1..=8).map(|k| (30, vec![moved(x + (to_x - x) * k as f32 / 8.0, y + (to_y - y) * k as f32 / 8.0)], None)));
            q.push_back((60, vec![button(to_x, to_y, PointerButton::Primary, false)], None));
        }
        "wheel" => q.extend([(0, vec![moved(n(0), n(1))], None), (60, vec![Event::MouseWheel { unit: MouseWheelUnit::Line, delta: vec2(0.0, n(2)), modifiers: none, phase: eframe::egui::TouchPhase::Move, source: eframe::egui::MouseWheelSource::Wheel }], None)]),
        "key" | "down" | "up" => {
            let Some(key) = words.first().and_then(|w| Key::from_name(w)) else { return };
            let ctrl = words.contains(&"ctrl");
            let modifiers = Modifiers { ctrl, command: ctrl, shift: words.contains(&"shift"), ..none };
            let ev = |pressed| (60, vec![Event::Key { key, physical_key: Some(key), pressed, repeat: false, modifiers }], None);
            if cmd != "up" {
                q.push_back(ev(true));
            }
            if cmd != "down" {
                q.push_back(ev(false));
            }
        }
        "text" => q.push_back((60, vec![Event::Text(rest.into())], None)),
        "wait" => q.push_back((n(0) as u64, Vec::new(), None)),
        "size" => ctx.send_viewport_cmd(ViewportCommand::InnerSize(vec2(n(0), n(1)))),
        _ => q.push_back((100, Vec::new(), Some(line.into()))),
    }
}
