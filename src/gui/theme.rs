//! Micus look: colors, sizes and fonts from the mockup (mockup/src/Editor.dc.html).

use eframe::egui::{
    self, Button, Color32, CornerRadius, FontData, FontDefinitions, FontFamily, FontId, Margin,
    RichText, Sense, Shadow, Stroke, TextStyle, Ui, Vec2, Frame, TextEdit, vec2,
};
use eframe::egui::{Id, Pos2, Rect};
use crate::core::model::TRACK_COLORS;

// Surfaces
pub const PAGE: Color32 = Color32::from_rgb(0x15, 0x16, 0x18);
pub const CANVAS: Color32 = Color32::from_rgb(0x10, 0x11, 0x13);
pub const PANEL: Color32 = Color32::from_rgb(0x1d, 0x1f, 0x23);
pub const STATUS_BAR: Color32 = Color32::from_rgb(0x1a, 0x1b, 0x1e);
pub const POPUP: Color32 = Color32::from_rgb(0x23, 0x26, 0x2b);
pub const INPUT_BG: Color32 = Color32::from_rgb(0x12, 0x13, 0x15);
pub const BUTTON: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x33);
pub const BUTTON_HOVER: Color32 = Color32::from_rgb(0x35, 0x39, 0x41);
pub const BORDER: Color32 = Color32::from_rgb(0x2a, 0x2d, 0x32);
pub const BORDER_STRONG: Color32 = Color32::from_rgb(0x33, 0x36, 0x3c);

// Text
pub const TEXT: Color32 = Color32::from_rgb(0xe8, 0xe8, 0xea);
pub const TEXT_QUIET: Color32 = Color32::from_rgb(0xd6, 0xd8, 0xdc);
pub const MUTED: Color32 = Color32::from_rgb(0xa0, 0xa4, 0xab);
pub const FAINT: Color32 = Color32::from_rgb(0x8c, 0x90, 0x98);
/// Small caps section titles (sound panel groups, SONGS, LIBRARY).
pub const SECTION: Color32 = Color32::from_rgb(0x7d, 0x82, 0x8a);

// Colour = which track, everything else is grey. Red is only recording, delete, clipping and errors.
/// A track keeps one for life (`Track::color`): orange, blue, yellow, violet, green.
pub const TRACK: [Color32; TRACK_COLORS] = [
    Color32::from_rgb(0xff, 0x7a, 0x1a),
    Color32::from_rgb(0x5b, 0x97, 0xf5),
    Color32::from_rgb(0xf5, 0xb4, 0x00),
    Color32::from_rgb(0xa9, 0x70, 0xf2),
    Color32::from_rgb(0x2b, 0xb2, 0x4c),
];
pub const REC: Color32 = Color32::from_rgb(0xe8, 0x26, 0x2b);

/// The colour of a track (`Track::color`; the first one without a track).
pub fn track(color: Option<u8>) -> Color32 {
    TRACK[color.unwrap_or(0) as usize % TRACK_COLORS]
}

/// `c` moved a share `t` of the way to `to`.
pub fn mix(c: Color32, to: Color32, t: f32) -> Color32 {
    let m = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
    Color32::from_rgb(m(c.r(), to.r()), m(c.g(), to.g()), m(c.b(), to.b()))
}

/// The colours of a block of a track coloured `c`.
#[derive(Clone, Copy)]
pub struct BlockTones {
    pub body: Color32,
    pub band: Color32,
    pub name: Color32,
    /// The wave: the whole sound (dark where only the lows reach), without the lows, the highs alone (light).
    pub wave: [Color32; 3],
    pub note: Color32,
}

pub fn block_tones(c: Color32, selected: bool) -> BlockTones {
    let white = Color32::WHITE;
    if selected {
        let wave = [mix(c, CANVAS, 0.3), mix(c, white, 0.3), mix(c, white, 0.9)];
        BlockTones { body: mix(c, CANVAS, 0.7), band: mix(c, white, 0.15), name: dark(c), wave, note: mix(c, white, 0.5) }
    } else {
        let wave = [mix(c, CANVAS, 0.5), c, mix(c, white, 0.7)];
        BlockTones { body: mix(c, CANVAS, 0.86), band: mix(c, CANVAS, 0.6), name: white, wave, note: c }
    }
}

/// The edge of a selected block.
pub fn block_edge(c: Color32) -> Color32 {
    mix(c, Color32::WHITE, 0.35)
}

/// Dark shade of a colour, for text drawn on a fill of that colour.
pub fn dark(c: Color32) -> Color32 {
    Color32::from_rgb(c.r() / 5, c.g() / 5, c.b() / 5)
}

/// Lighter shade of a track colour: the selected part of its wave.
pub fn light(c: Color32) -> Color32 {
    let m = |v: u8| v + ((255 - v) as f32 * 0.45) as u8;
    Color32::from_rgb(m(c.r()), m(c.g()), m(c.b()))
}

/// The colour of what is on in this `ui`: the track's in the panels that follow the selection (`set_accent`), else light grey.
pub fn accent(ui: &Ui) -> Color32 {
    ui.visuals().hyperlink_color
}

/// Makes `ui` and its children use `c` for what is on (knob arcs, lit keys, chosen style, focus). Selected rows stay grey.
pub fn set_accent(ui: &mut Ui, c: Color32) {
    ui.visuals_mut().hyperlink_color = c;
}

pub const DANGER: Color32 = Color32::from_rgb(0xc2, 0x3a, 0x3c);
pub const CLIP: Color32 = Color32::from_rgb(0xff, 0x4d, 0x4f);
pub const WAVEFORM: Color32 = Color32::from_rgb(0xae, 0xb3, 0xbb);
pub const BLOCK_BG: Color32 = Color32::from_rgb(0x1a, 0x1c, 0x20);
pub const RULER_TICK: Color32 = Color32::from_rgb(0x4a, 0x4e, 0x56);
/// A selected row (its text stays white).
pub const SELECTED: Color32 = Color32::from_rgb(0x41, 0x45, 0x4d);
pub const ROW_HOVER: Color32 = Color32::from_rgb(0x33, 0x37, 0x3e);
pub const HOVER_WASH: Color32 = Color32::from_rgba_premultiplied(8, 8, 8, 8);
pub const SHADOW: Color32 = Color32::from_black_alpha(115);
/// Behind a label written over a picture.
pub const BADGE: Color32 = Color32::from_black_alpha(200);
pub const RAIL_FILL: Color32 = Color32::from_rgb(0x6b, 0x70, 0x78);
pub const HEADER_BG: Color32 = Color32::from_rgb(0x17, 0x18, 0x1b);
pub const SEPARATOR: Color32 = Color32::from_rgb(0x0b, 0x0b, 0x0c);
pub const BUBBLE_BG: Color32 = Color32::from_rgb(0x23, 0x24, 0x29);
pub const WHITE_KEY: Color32 = Color32::from_rgb(0xc4, 0xc6, 0xcb);
pub const WHITE_KEY_LABEL: Color32 = Color32::from_rgb(0x33, 0x36, 0x3c);
pub const BLACK_KEY: Color32 = Color32::from_rgb(0x3a, 0x3d, 0x44);

// Sizes (points)
/// Bars with a separator line: egui counts the 1 px line inside `Panel::exact_size`, so pass height + 1.
pub const BUTTON_H: f32 = 28.0;
/// The one margin: from the edge of a panel, a bar or a part of the strip to what is in it, on every side.
pub const PAD: f32 = 14.0;
/// A control of the right panel and of the strip (drop box, arrow, switch, input). In the bars and the windows: `BUTTON_H`.
pub const CONTROL_H: f32 = 34.0;
/// A line of a list of names.
pub const LIST_ROW_H: f32 = 24.0;
/// The two side panels: height of their head, and width once folded. Their fold icon keeps its place, in the middle of that.
pub const SIDE_HEAD_H: f32 = 48.0;
pub const SIDE_FOLDED: f32 = 44.0;
/// The small square buttons around an icon, in the side panels.
pub const ICON_BOX: f32 = 28.0;
pub const QUIET_BUTTON_H: f32 = 26.0;
pub const ICON_BUTTON: f32 = 36.0;
pub const TOOLBAR_H: f32 = 44.0;
pub const RULER_H: f32 = 24.0;
pub const TRANSPORT_H: f32 = 56.0;
pub const STATUS_BAR_H: f32 = 26.0;
pub const BLOCK_STRIP_H: f32 = 17.0;
pub const BUTTON_PAD_X: f32 = 10.0;
pub const RADIUS: u8 = 4;
pub const POPUP_RADIUS: u8 = 6;
pub const CONTROL_RADIUS: u8 = 6;
pub const BLOCK_RADIUS: u8 = 6;

const SEMIBOLD: &str = "semibold";

/// Inter SemiBold at `size`. Regular is the default proportional font.
pub fn semibold(size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(SEMIBOLD.into()))
}

/// Toolbar button: no fill until hovered (mockup class `.q`).
pub fn quiet(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).color(TEXT_QUIET))
        .frame_when_inactive(false)
        .min_size(Vec2::new(0.0, QUIET_BUTTON_H))
}

/// The one main button of a screen (SAVE, OK, Import, Run): light, the same everywhere.
pub fn primary(text: &str) -> Button<'_> {
    Button::new(RichText::new(text).font(semibold(13.0)).color(PAGE)).fill(TEXT)
}

pub fn apply(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::empty();
    fonts.font_data.insert(
        "inter".into(),
        FontData::from_static(include_bytes!("../../assets/fonts/Inter-Regular.ttf")).into(),
    );
    fonts.font_data.insert(
        "inter-semibold".into(),
        FontData::from_static(include_bytes!("../../assets/fonts/Inter-SemiBold.ttf")).into(),
    );
    fonts.families.insert(FontFamily::Proportional, vec!["inter".into()]);
    // shortcut: no monospace font embedded (Inter only), add one if a mono field is ever needed.
    fonts.families.insert(FontFamily::Monospace, vec!["inter".into()]);
    fonts
        .families
        .insert(FontFamily::Name(SEMIBOLD.into()), vec!["inter-semibold".into(), "inter".into()]);
    ctx.set_fonts(fonts);
    // A press elsewhere ends the typing at once: a drawn key held under it is struck once.
    ctx.options_mut(|o| o.input_options.surrender_focus_on = egui::SurrenderFocusOn::Presses);

    // Dark only: ignore the OS light/dark setting.
    ctx.set_theme(egui::Theme::Dark);
    ctx.all_styles_mut(|style| {
        use FontFamily::Proportional;
        style.text_styles = [
            (TextStyle::Small, FontId::new(11.0, Proportional)),
            (TextStyle::Body, FontId::new(13.0, Proportional)),
            (TextStyle::Button, FontId::new(13.0, Proportional)),
            (TextStyle::Monospace, FontId::new(13.0, FontFamily::Monospace)),
            (TextStyle::Heading, FontId::new(22.0, Proportional)),
        ]
        .into();

        let s = &mut style.spacing;
        s.item_spacing = Vec2::new(4.0, 4.0);
        s.button_padding = Vec2::new(BUTTON_PAD_X, 0.0);
        s.interact_size = Vec2::new(28.0, BUTTON_H);
        s.menu_margin = Margin::same(4);
        s.window_margin = Margin::same(12);

        let v = &mut style.visuals;
        v.dark_mode = true;
        v.panel_fill = PANEL;
        v.window_fill = POPUP;
        v.window_stroke = Stroke::new(1.0, BORDER_STRONG);
        v.window_corner_radius = CornerRadius::same(POPUP_RADIUS);
        v.menu_corner_radius = CornerRadius::same(POPUP_RADIUS);
        let shadow = Shadow { offset: [0, 6], blur: 16, spread: 0, color: SHADOW };
        v.window_shadow = shadow;
        v.popup_shadow = shadow;
        v.extreme_bg_color = INPUT_BG;
        v.text_edit_bg_color = Some(INPUT_BG);
        v.faint_bg_color = BLOCK_BG;
        v.hyperlink_color = TEXT; // also `accent`
        v.error_fg_color = CLIP;
        v.warn_fg_color = TEXT;
        v.selection.bg_fill = SELECTED;
        v.selection.stroke = Stroke::new(1.0, TEXT);
        v.text_cursor.stroke = Stroke::new(1.5, TEXT);

        let r = CornerRadius::same(RADIUS);
        let w = &mut v.widgets;
        w.noninteractive.bg_fill = PANEL;
        w.noninteractive.weak_bg_fill = PANEL;
        w.noninteractive.bg_stroke = Stroke::new(1.0, BORDER); // separators
        w.noninteractive.fg_stroke = Stroke::new(1.0, TEXT);
        w.noninteractive.corner_radius = r;
        for (wv, fill) in [
            (&mut w.inactive, BUTTON),
            (&mut w.hovered, BUTTON_HOVER),
            (&mut w.active, BUTTON_HOVER),
            (&mut w.open, BUTTON_HOVER),
        ] {
            wv.bg_fill = fill;
            wv.weak_bg_fill = fill;
            wv.bg_stroke = Stroke::NONE;
            wv.fg_stroke = Stroke::new(1.0, TEXT);
            wv.corner_radius = r;
            wv.expansion = 0.0; // egui grows hovered buttons by default; the mockup does not
        }
    });
}

/// Single-line text field with the mockup border (`accent` while focused). Buttons and text edits
/// share egui widget strokes, so the border lives here, not in `apply` (egui theming is experimental).
pub fn text_field<'t>(ui: &egui::Ui, id: egui::Id, text: &'t mut String) -> TextEdit<'t> {
    let border = if ui.memory(|m| m.has_focus(id)) { accent(ui) } else { BORDER_STRONG };
    // The default text-edit style aligns to the top; a custom frame keeps that, so center it.
    TextEdit::singleline(text).id(id).align(egui::Align2::LEFT_CENTER).frame(
        Frame::NONE
            .fill(INPUT_BG)
            .stroke(Stroke::new(1.0, border))
            .corner_radius(RADIUS)
            .inner_margin(Margin::symmetric(7, 0)),
    )
}

/// The text field `id` shows its first `len` characters selected: typing replaces them.
pub fn select_all(ctx: &egui::Context, id: Id, len: usize) {
    use egui::text::{CCursor, CCursorRange};
    if let Some(mut st) = TextEdit::load_state(ctx, id) {
        st.cursor.set_char_range(Some(CCursorRange::two(CCursor::new(0), CCursor::new(len))));
        st.store(ctx, id);
    }
}

/// The one rule of every number in the app, on the control `resp`: the wheel over it changes `v` by one natural `step`, a middle click (or
/// `reset`, one seen by a part of the control) puts `default` back. True when that gesture has ended (the caller closes its undo step).
/// Knobs and rails have the same through `turned`.
pub fn number_rule(ui: &Ui, resp: &egui::Response, v: &mut f32, range: std::ops::RangeInclusive<f32>, step: f32, default: f32, reset: bool) -> bool {
    if !resp.enabled() {
        return false;
    }
    let (notches, burst_over) = knob_wheel(ui, resp);
    if notches != 0.0 {
        *v = ((*v / step + notches).round() * step).clamp(*range.start(), *range.end());
    }
    let reset = reset || resp.middle_clicked();
    if reset {
        *v = default;
    }
    burst_over || reset
}

/// The boxed number of a setting (drag or type to change it; wheel and middle click as `number_rule`), drawn like a text field.
pub fn value(ui: &mut Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, default: f32, step: f64, decimals: usize, unit: &str) -> egui::Response {
    value_box(ui, v, range, default, step, decimals, "", unit)
}

/// The box of an effect's setting: a list of names for the voice style, else a number (0.1 dB, whole %, tenths of the rest, or finer
/// when it holds finer) that crosses its range in 300 px.
pub fn param_value(ui: &mut Ui, p: &crate::core::effects::Param, v: &mut f32, prefix: &str) -> bool {
    if p.key == "style" {
        let names = crate::core::effects::VOICE_STYLES;
        let now = (v.round() as usize).min(names.len() - 1);
        let mut to = now;
        egui::ComboBox::from_id_salt("voice-style").icon(combo_arrow).width(96.0).selected_text(names[now]).show_ui(ui, |ui| {
            for i in crate::core::effects::VOICE_STYLES_SHOWN {
                ui.selectable_value(&mut to, i, names[i]);
            }
        });
        if to != now {
            *v = to as f32;
        }
        return to != now;
    }
    let decimals = match p.unit {
        "%" => 0,
        "Hz" if p.max > 1000.0 => 0,
        "dB" => 1,
        _ if (*v * 10.0 - (*v * 10.0).round()).abs() > 0.01 => 2,
        _ => 1,
    };
    value_box(ui, v, p.min..=p.max, p.default, ((p.max - p.min) / 300.0) as f64, decimals, prefix, &format!(" {}", p.unit)).on_hover_text(p.label).changed()
}

/// `value` with a word before the number ("keep 0.2 s").
#[allow(clippy::too_many_arguments)] // a number box is these eight things
pub fn value_box(ui: &mut Ui, v: &mut f32, range: std::ops::RangeInclusive<f32>, default: f32, speed: f64, decimals: usize, prefix: &str, unit: &str) -> egui::Response {
    ui.scope(|ui| {
        box_look(ui);
        let before = *v;
        let mut resp = ui.add(egui::DragValue::new(v).range(range.clone()).speed(speed).fixed_decimals(decimals).prefix(prefix).suffix(unit));
        // One natural step: a whole unit, a tenth on a short range with decimals.
        let step = if decimals == 0 || range.end() - range.start() > 20.0 { 1.0 } else { 0.1 };
        number_rule(ui, &resp, v, range, step, default, false);
        if *v != before {
            resp.mark_changed();
        }
        resp
    })
    .inner
}

/// The numbers `ui` adds are boxes like a text field.
pub fn box_look(ui: &mut Ui) {
    let accent = accent(ui);
    let w = &mut ui.visuals_mut().widgets;
    for s in [&mut w.inactive, &mut w.hovered, &mut w.active] {
        s.weak_bg_fill = INPUT_BG;
        s.bg_fill = INPUT_BG;
    }
    w.inactive.bg_stroke = Stroke::new(1.0, BORDER_STRONG);
    w.hovered.bg_stroke = Stroke::new(1.0, MUTED);
    w.active.bg_stroke = Stroke::new(1.0, accent);
    ui.spacing_mut().button_padding.x = 8.0;
}

/// Filled box with a dark tick when on (mockup); the label toggles it too.
pub fn checkbox(ui: &mut Ui, on: &mut bool, label: &str) {
    let (rect, resp) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::click());
    let text = ui.add(egui::Label::new(RichText::new(label).color(TEXT_QUIET)).sense(Sense::click()));
    if resp.clicked() || text.clicked() {
        *on = !*on;
    }
    resp.widget_info(|| egui::WidgetInfo::selected(egui::Role::CheckBox, true, *on, label));
    let accent = accent(ui);
    let p = ui.painter();
    if *on {
        p.rect_filled(rect, 3, accent);
        let c = rect.center();
        p.line(vec![c + vec2(-4.0, 0.0), c + vec2(-1.0, 3.0), c + vec2(4.0, -3.5)], Stroke::new(1.8, dark(accent)));
    } else {
        p.rect_stroke(rect, 3, Stroke::new(1.0, MUTED), egui::StrokeKind::Inside);
    }
}

/// Left-aligned text in a fixed-size cell: the names of a window's rows.
pub fn cell(ui: &mut Ui, width: f32, height: f32, text: impl Into<egui::WidgetText>) {
    ui.allocate_ui_with_layout(vec2(width, height), egui::Layout::left_to_right(egui::Align::Center), |ui| {
        ui.set_min_size(vec2(width, height));
        ui.label(text);
    });
}

/// What went wrong, in a window: the red mark, level with the first line of `msg`.
pub fn fault(ui: &mut Ui, msg: &str, more: &str) {
    ui.horizontal_top(|ui| {
        ui.spacing_mut().item_spacing = vec2(10.0, 6.0);
        let (r, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
        ui.painter().circle_filled(r.center(), 10.0, CLIP);
        ui.painter().text(r.center(), egui::Align2::CENTER_CENTER, "!", semibold(13.0), TEXT);
        ui.vertical(|ui| {
            ui.add_space((20.0 - ui.text_style_height(&TextStyle::Body)) / 2.0);
            ui.add(egui::Label::new(RichText::new(msg).size(13.0).color(TEXT)).wrap());
            if !more.is_empty() {
                ui.label(RichText::new(more).size(12.0).color(MUTED));
            }
        });
    });
}

/// The one drop-down arrow (combo boxes, the Instrument button), around `c`.
pub fn drop_arrow(p: &egui::Painter, c: Pos2) {
    p.add(egui::Shape::convex_polygon(vec![c + vec2(-4.0, -2.5), c + vec2(4.0, -2.5), c + vec2(0.0, 2.5)], MUTED, Stroke::NONE));
}

/// `drop_arrow` as a `ComboBox::icon`.
pub fn combo_arrow(ui: &Ui, r: Rect, _: &egui::style::WidgetVisuals, _: bool) {
    drop_arrow(ui.painter(), r.center());
}

/// The one drawing of a rail (track volume and pan, voice level, effect settings): a line over `x` at `y`, a part of it filled.
pub fn rail(p: &egui::Painter, x: std::ops::RangeInclusive<f32>, y: f32, fill: Option<(std::ops::RangeInclusive<f32>, Color32)>, fade: impl Fn(Color32) -> Color32) {
    p.hline(x, y, Stroke::new(3.0, fade(BORDER_STRONG)));
    if let Some((part, color)) = fill {
        p.hline(part, y, Stroke::new(3.0, fade(color)));
    }
}

/// The thumb of a `rail`.
pub fn thumb(p: &egui::Painter, x: f32, y: f32, color: Color32) {
    p.rect_filled(Rect::from_center_size(egui::pos2(x, y), vec2(4.0, 12.0)), 1, color);
}

/// The wheel over a knob or a rail (`resp`): notches turned (up = +) this frame, and whether a burst of notches just ended (400 ms of
/// quiet, or the pointer left), which closes the undo step. With Ctrl it is the zoom's. Eats the scroll so nothing under the knob moves.
pub fn knob_wheel(ui: &Ui, resp: &egui::Response) -> (f32, bool) {
    let id = resp.id.with("wheel");
    let now = ui.input(|i| i.time);
    let mut notches = 0.0;
    // Over it, even where an arrow or a number lies on top of it.
    if resp.contains_pointer() {
        notches = ui.input(|i| {
            i.events.iter().map(|e| match e {
                egui::Event::MouseWheel { unit, delta, modifiers, .. } if !modifiers.ctrl => delta.y / match unit {
                    egui::MouseWheelUnit::Line => 1.0,
                    egui::MouseWheelUnit::Point => 50.0,
                    egui::MouseWheelUnit::Page => 0.125,
                },
                _ => 0.0,
            }).sum::<f32>()
        });
        ui.input_mut(|i| i.smooth_scroll_delta = Vec2::ZERO);
    }
    let last: Option<f64> = ui.data(|d| d.get_temp(id));
    if notches != 0.0 {
        ui.data_mut(|d| d.insert_temp(id, now));
        ui.ctx().request_repaint_after(std::time::Duration::from_millis(420));
        return (notches, false);
    }
    let over = last.is_some_and(|t| !resp.contains_pointer() || now - t > 0.4);
    if over {
        ui.data_mut(|d| d.remove_temp::<f64>(id));
    }
    (0.0, over)
}

/// Pixels of drag that turn a knob over its whole range.
pub const KNOB_DRAG: f32 = 160.0;

/// How a knob's dial or a `bar` looks: its value `t` (0..1) in `accent`, brighter when `lit` (hover, drag), dimmed when `idle`.
pub struct Dial {
    pub t: f32,
    pub accent: Color32,
    pub lit: bool,
    pub idle: bool,
}

/// A knob's dial around `c`, radius `r`: a 270-degree track opening at the bottom (from the lower left, clockwise), the value arc, the body disc.
pub fn dial(g: &egui::Painter, c: egui::Pos2, r: f32, d: Dial) {
    use std::f32::consts::PI;
    let fade = |col: Color32| if d.idle { col.gamma_multiply(0.4) } else { col };
    let at = |t: f32, r: f32| {
        let a = 0.75 * PI + 1.5 * PI * t;
        c + vec2(a.cos(), a.sin()) * r
    };
    let arc = |from: f32, to: f32| (0..=24).map(|k| at(from + (to - from) * k as f32 / 24.0, r)).collect::<Vec<_>>();
    g.circle_filled(c, r * 0.72, fade(if d.lit { BUTTON_HOVER } else { BUTTON }));
    g.add(egui::Shape::line(arc(0.0, 1.0), Stroke::new(3.0, fade(BORDER_STRONG))));
    if d.t > 0.003 {
        g.add(egui::Shape::line(arc(0.0, d.t), Stroke::new(3.0, fade(d.accent))));
    }
    g.line_segment([at(d.t, r * 0.28), at(d.t, r * 0.67)], Stroke::new(2.0, fade(TEXT)));
}

/// What a turned knob or a moved `bar` asks for. `to` is the new position (0..1, not rounded: the caller maps it to its value and rounds it).
pub struct Turn {
    /// Where it sits (hit area): tests mark it.
    pub rect: Rect,
    /// Hovered or being dragged.
    pub lit: bool,
    pub to: Option<f32>,
    /// Double-click or middle-click: the caller sets its default (and `end` is true).
    pub reset: bool,
    /// A gesture ended (drag released, wheel burst over, reset): the caller closes its undo step.
    pub end: bool,
}

/// The one knob of the app: a dial at `c` (radius `r`) drawn as `look` (its `t` is the position, 0..1). Drag up or down (`KNOB_DRAG` px for the whole range,
/// the unrounded position is kept while dragging so a slow drag never sticks on a whole-number value), wheel (1 % of the range a
/// notch), double-click or middle-click for the default. `step` is one whole unit of the value in 0..1 (0 = continuous): a notch moves
/// at least that. `id` is the caller's persistent id, `name` and `tip` the accessible name and hover text (either may be empty).
#[allow(clippy::too_many_arguments)] // a knob is these eight things; a struct for three callers would only move them
pub fn knob(ui: &mut Ui, id: Id, c: Pos2, r: f32, step: f32, name: &str, tip: &str, look: Dial) -> Turn {
    let rect = Rect::from_center_size(c, vec2(2.0 * r + 6.0, 2.0 * r + 6.0));
    let mut resp = ui.interact(rect, id, Sense::click_and_drag());
    if !tip.is_empty() {
        resp = resp.on_hover_text(tip);
    }
    let lit = resp.hovered() || resp.dragged();
    if lit {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeVertical);
    }
    if !name.is_empty() {
        resp.widget_info(|| egui::WidgetInfo::slider(true, look.t as f64, name));
    }
    let held = id.with("held");
    let turn = turned(ui, &resp, step, look.t, || {
        // A new drag starts from the knob, not from a position a lost drag left behind.
        let from = if resp.drag_started() { look.t } else { ui.data(|d| d.get_temp::<f32>(held)).unwrap_or(look.t) };
        let x = (from - resp.drag_delta().y / KNOB_DRAG).clamp(0.0, 1.0);
        ui.data_mut(|d| d.insert_temp(held, x));
        x
    });
    if resp.drag_stopped() {
        ui.data_mut(|d| d.remove_temp::<f32>(held));
    }
    dial(ui.painter(), c, r, Dial { lit, ..look });
    turn
}

/// The gestures a knob and a `bar` share, on the control `resp` at `t`: `drag` gives the position under way.
fn turned(ui: &Ui, resp: &egui::Response, step: f32, t: f32, drag: impl FnOnce() -> f32) -> Turn {
    let (notches, burst_over) = knob_wheel(ui, resp);
    let mut turn = Turn { rect: resp.rect, lit: resp.hovered() || resp.dragged(), to: None, reset: false, end: burst_over || resp.drag_stopped() };
    if resp.double_clicked() || resp.middle_clicked() {
        (turn.reset, turn.end) = (true, true);
    } else if resp.dragged() {
        turn.to = Some(drag());
    } else if notches != 0.0 {
        let d = 0.01 * notches;
        turn.to = Some((t + if d.abs() < step { step * d.signum() } else { d }).clamp(0.0, 1.0));
    }
    turn
}

/// A setting as a `rail` over the width of `rect`, filled from `zero` (0..1) to its value, with its `thumb`. A click or a drag puts it under the
/// pointer; wheel, double-click and middle-click as on a `knob`.
pub fn bar(ui: &Ui, id: Id, rect: Rect, zero: f32, name: &str, look: Dial) -> Turn {
    let resp = ui.interact(rect, id, Sense::click_and_drag());
    resp.widget_info(|| egui::WidgetInfo::slider(true, look.t as f64, name));
    let at = |t: f32| rect.left() + t * rect.width();
    let under = || resp.interact_pointer_pos().map_or(look.t, |p| ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0));
    let mut turn = turned(ui, &resp, 0.0, look.t, under);
    if resp.clicked() && !turn.reset {
        (turn.to, turn.end) = (Some(under()), true);
    }
    if turn.lit {
        ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
    }
    let fade = |c: Color32| if look.idle { c.gamma_multiply(0.45) } else { c };
    let (y, p) = (rect.center().y, ui.painter());
    rail(p, at(0.0)..=at(1.0), y, Some((at(zero.min(look.t))..=at(zero.max(look.t)), look.accent)), fade);
    thumb(p, at(look.t), y, fade(if turn.lit { TEXT } else { TEXT_QUIET }));
    turn
}
