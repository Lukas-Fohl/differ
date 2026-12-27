//! Colours, type and small custom widgets that give the app its look.
//!
//! The plain look is neutral greys, green for added, red for removed and one
//! blue accent. The garden look has a leafy sheet for the code and warm soil
//! around it.

use crate::settings::Look;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2,
};
use std::cell::Cell;

const DISPLAY: &str = "display";
const GARDEN: &str = "garden";
const GARDEN_DISPLAY: &str = "garden-display";

pub struct Palette {
    /// The sidebar and the toolbar.
    window: Color32,
    /// Surface of popups and menus.
    panel: Color32,
    /// The sheet the diff is shown on.
    pub sheet: Color32,
    /// Buttons and tracks that sit on the backdrop or the sheet.
    pub raised: Color32,
    hover: Color32,
    pressed: Color32,
    edge: Color32,
    ink: Color32,
    muted: Color32,
    pub selection: Color32,
    /// The chosen option of a [`segmented`] track, and its text.
    thumb: Color32,
    on_thumb: Color32,
    pub accent: Color32,
    /// Text on an accent fill.
    pub on_accent: Color32,
    pub added: Color32,
    pub removed: Color32,
    renamed: Color32,
    modified: Color32,
}

const DARK: Palette = Palette {
    window: Color32::from_rgb(37, 37, 38),
    panel: Color32::from_rgb(43, 43, 45),
    sheet: Color32::from_rgb(30, 30, 30),
    raised: Color32::from_rgb(53, 53, 55),
    hover: Color32::from_rgb(63, 63, 66),
    pressed: Color32::from_rgb(75, 75, 79),
    edge: Color32::from_rgb(63, 63, 66),
    ink: Color32::from_rgb(220, 220, 220),
    muted: Color32::from_rgb(154, 154, 158),
    selection: Color32::from_rgb(44, 74, 110),
    thumb: Color32::from_rgb(44, 74, 110),
    on_thumb: Color32::from_rgb(220, 220, 220),
    accent: Color32::from_rgb(74, 158, 234),
    on_accent: Color32::from_rgb(11, 26, 40),
    added: Color32::from_rgb(87, 179, 106),
    removed: Color32::from_rgb(229, 114, 108),
    renamed: Color32::from_rgb(108, 176, 232),
    modified: Color32::from_rgb(211, 168, 79),
};

const LIGHT: Palette = Palette {
    window: Color32::from_rgb(243, 243, 243),
    panel: Color32::from_rgb(255, 255, 255),
    sheet: Color32::from_rgb(255, 255, 255),
    raised: Color32::from_rgb(230, 230, 231),
    hover: Color32::from_rgb(218, 218, 220),
    pressed: Color32::from_rgb(202, 202, 205),
    edge: Color32::from_rgb(212, 212, 214),
    ink: Color32::from_rgb(31, 31, 31),
    muted: Color32::from_rgb(98, 98, 102),
    selection: Color32::from_rgb(195, 220, 246),
    thumb: Color32::from_rgb(195, 220, 246),
    on_thumb: Color32::from_rgb(31, 31, 31),
    accent: Color32::from_rgb(20, 100, 180),
    on_accent: Color32::from_rgb(255, 255, 255),
    added: Color32::from_rgb(27, 122, 53),
    removed: Color32::from_rgb(192, 41, 43),
    renamed: Color32::from_rgb(20, 100, 180),
    modified: Color32::from_rgb(138, 92, 0),
};

/// The code sheet of the garden by night.
const GARDEN_DARK: Palette = Palette {
    window: Color32::from_rgb(39, 29, 39),
    panel: Color32::from_rgb(27, 42, 38),
    sheet: Color32::from_rgb(21, 33, 31),
    raised: Color32::from_rgb(38, 56, 47),
    hover: Color32::from_rgb(48, 70, 59),
    pressed: Color32::from_rgb(59, 86, 73),
    edge: Color32::from_rgb(58, 81, 69),
    ink: Color32::from_rgb(230, 240, 226),
    muted: Color32::from_rgb(163, 186, 173),
    selection: Color32::from_rgb(58, 97, 70),
    thumb: Color32::from_rgb(243, 220, 106),
    on_thumb: Color32::from_rgb(42, 34, 8),
    accent: Color32::from_rgb(243, 220, 106),
    on_accent: Color32::from_rgb(42, 34, 8),
    added: Color32::from_rgb(147, 220, 132),
    removed: Color32::from_rgb(245, 162, 122),
    renamed: Color32::from_rgb(139, 213, 232),
    modified: Color32::from_rgb(243, 220, 106),
};

/// The code sheet of the garden by day.
const GARDEN_LIGHT: Palette = Palette {
    window: Color32::from_rgb(74, 49, 36),
    panel: Color32::from_rgb(252, 255, 250),
    sheet: Color32::from_rgb(252, 255, 250),
    raised: Color32::from_rgb(228, 241, 220),
    hover: Color32::from_rgb(211, 232, 200),
    pressed: Color32::from_rgb(191, 220, 177),
    edge: Color32::from_rgb(189, 210, 178),
    ink: Color32::from_rgb(29, 58, 45),
    muted: Color32::from_rgb(72, 97, 79),
    selection: Color32::from_rgb(196, 229, 172),
    thumb: Color32::from_rgb(43, 122, 69),
    on_thumb: Color32::from_rgb(255, 255, 255),
    accent: Color32::from_rgb(43, 122, 69),
    on_accent: Color32::from_rgb(255, 255, 255),
    added: Color32::from_rgb(28, 115, 54),
    removed: Color32::from_rgb(172, 63, 22),
    renamed: Color32::from_rgb(20, 100, 180),
    modified: Color32::from_rgb(138, 92, 0),
};

/// The file list, which is under the ground.
const SOIL_NIGHT: Palette = Palette {
    window: Color32::from_rgb(39, 29, 39),
    panel: Color32::from_rgb(39, 29, 39),
    sheet: Color32::from_rgb(18, 12, 18),
    raised: Color32::from_rgb(18, 12, 18),
    hover: Color32::from_rgb(74, 56, 65),
    pressed: Color32::from_rgb(92, 70, 80),
    edge: Color32::from_rgb(106, 77, 71),
    ink: Color32::from_rgb(248, 236, 221),
    muted: Color32::from_rgb(195, 175, 176),
    selection: Color32::from_rgb(243, 220, 106),
    thumb: Color32::from_rgb(106, 74, 58),
    on_thumb: Color32::from_rgb(255, 238, 212),
    accent: Color32::from_rgb(243, 220, 106),
    on_accent: Color32::from_rgb(51, 38, 10),
    added: Color32::from_rgb(165, 224, 140),
    removed: Color32::from_rgb(255, 171, 134),
    renamed: Color32::from_rgb(169, 220, 240),
    modified: Color32::from_rgb(243, 220, 106),
};

/// The same by day.
const SOIL_DAY: Palette = Palette {
    window: Color32::from_rgb(74, 49, 36),
    panel: Color32::from_rgb(74, 49, 36),
    sheet: Color32::from_rgb(44, 27, 18),
    raised: Color32::from_rgb(44, 27, 18),
    hover: Color32::from_rgb(107, 74, 53),
    pressed: Color32::from_rgb(128, 89, 63),
    edge: Color32::from_rgb(139, 98, 67),
    ink: Color32::from_rgb(255, 243, 223),
    muted: Color32::from_rgb(220, 195, 166),
    selection: Color32::from_rgb(255, 216, 77),
    thumb: Color32::from_rgb(138, 94, 60),
    on_thumb: Color32::from_rgb(255, 245, 224),
    accent: Color32::from_rgb(255, 216, 77),
    on_accent: Color32::from_rgb(58, 38, 8),
    added: Color32::from_rgb(181, 229, 136),
    removed: Color32::from_rgb(255, 176, 138),
    renamed: Color32::from_rgb(169, 220, 240),
    modified: Color32::from_rgb(255, 216, 77),
};

/// What the current frame is drawn in. Per thread, since tests draw several
/// windows at the same time.
#[derive(Clone, Copy)]
struct Current {
    look: Look,
    light: bool,
    soil: bool,
}

thread_local! {
    static CURRENT: Cell<Current> = const {
        Cell::new(Current { look: Look::Plain, light: false, soil: false })
    };
}

/// Whether this frame is drawn in the garden look.
pub fn garden() -> bool {
    CURRENT.get().look == Look::Garden
}

pub fn palette(dark: bool) -> &'static Palette {
    let current = CURRENT.get();
    match (current.look, current.soil) {
        (Look::Plain, _) if dark => &DARK,
        (Look::Plain, _) => &LIGHT,
        (Look::Garden, true) if current.light => &SOIL_DAY,
        (Look::Garden, true) => &SOIL_NIGHT,
        (Look::Garden, false) if dark => &GARDEN_DARK,
        (Look::Garden, false) => &GARDEN_LIGHT,
    }
}

/// The colour behind added or removed lines, before it is thinned out. By day
/// the garden's text colours are too dark to look like leaves.
pub fn row_tint(added: bool, dark: bool) -> Color32 {
    let p = palette(dark);
    match (garden() && !dark, added) {
        (true, true) => Color32::from_rgb(92, 196, 40),
        (true, false) => Color32::from_rgb(255, 112, 40),
        (false, true) => p.added,
        (false, false) => p.removed,
    }
}

/// Draw `contents` in the colours for things under the ground: light text on
/// brown, by day too. Changes nothing in the plain look.
pub fn in_soil<R>(ui: &mut egui::Ui, contents: impl FnOnce(&mut egui::Ui) -> R) -> R {
    if !garden() {
        return contents(ui);
    }
    let before = CURRENT.get();
    CURRENT.set(Current {
        soil: true,
        ..before
    });
    *ui.visuals_mut() = visuals(false);
    let result = contents(ui);
    CURRENT.set(before);
    result
}

/// Corner radius of buttons and similar.
pub fn radius() -> u8 {
    if garden() { 12 } else { 4 }
}

impl Palette {
    pub fn edge(&self) -> Color32 {
        self.edge
    }
}

pub fn status_color(status: char, dark: bool) -> Color32 {
    let p = palette(dark);
    match status {
        'A' | '?' => p.added,
        'D' | 'U' => p.removed,
        'R' => p.renamed,
        _ => p.modified,
    }
}

pub fn visuals(light: bool) -> egui::Visuals {
    let p = palette(!light);
    let mut visuals = if light {
        egui::Visuals::light()
    } else {
        egui::Visuals::dark()
    };
    visuals.panel_fill = p.panel;
    visuals.window_fill = p.panel;
    visuals.extreme_bg_color = p.sheet;
    visuals.faint_bg_color = p.sheet;
    visuals.window_stroke = Stroke::new(1.0, p.edge);
    visuals.window_corner_radius = 6.into();
    visuals.menu_corner_radius = 6.into();
    visuals.popup_shadow = shadow(light);
    visuals.window_shadow = shadow(light);
    visuals.selection.bg_fill = p.selection;
    visuals.selection.stroke = Stroke::new(1.0, p.accent);
    visuals.hyperlink_color = p.accent;
    visuals.error_fg_color = p.removed;
    for (widget, fill, border) in [
        (&mut visuals.widgets.noninteractive, p.panel, p.edge),
        (&mut visuals.widgets.inactive, p.raised, p.edge),
        (&mut visuals.widgets.hovered, p.hover, p.edge),
        (&mut visuals.widgets.active, p.pressed, p.accent),
        (&mut visuals.widgets.open, p.hover, p.accent),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0, border);
        widget.fg_stroke.color = p.ink;
        widget.corner_radius = radius().into();
        widget.expansion = 0.0;
    }
    visuals.widgets.inactive.weak_bg_fill = Color32::TRANSPARENT;
    visuals.widgets.inactive.bg_stroke = Stroke::NONE;
    visuals.widgets.hovered.bg_stroke = Stroke::NONE;
    visuals.weak_text_color = Some(p.muted);
    visuals
}

pub fn shadow(light: bool) -> egui::Shadow {
    egui::Shadow {
        offset: [0, 2],
        blur: 10,
        spread: 0,
        color: if light {
            Color32::from_black_alpha(36)
        } else {
            Color32::from_black_alpha(90)
        },
    }
}

/// Install the visuals, text sizes and spacing for this frame.
pub fn apply(ctx: &egui::Context, light: bool, look: Look) {
    CURRENT.set(Current {
        look,
        light,
        soil: false,
    });
    let (family, larger) = if look == Look::Garden {
        (family(ctx, GARDEN), 1.0)
    } else {
        (FontFamily::Proportional, 0.0)
    };
    ctx.set_visuals(visuals(light));
    ctx.style_mut(|style| {
        for (text_style, size) in [
            (egui::TextStyle::Small, 11.5),
            (egui::TextStyle::Body, 13.0),
            (egui::TextStyle::Button, 13.0),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::new(size + larger, family.clone()));
        }
        style.spacing.button_padding = vec2(8.0, 3.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.menu_margin = egui::Margin::same(10);
    });
    let heading = display(ctx, 17.0);
    ctx.style_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Heading, heading);
    });
}

/// Inter for the plain look, Cabin and Comfortaa for the garden, and JetBrains Mono for code. egui's own fonts stay
/// behind them for arrows and symbols they lack (→ ↑ ↓ ● ◐).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let builtin_mono = fonts.families[&FontFamily::Monospace].clone();
    for (name, bytes) in [
        (
            "inter",
            &include_bytes!("../assets/fonts/Inter-Regular.otf")[..],
        ),
        (
            "inter-semibold",
            &include_bytes!("../assets/fonts/Inter-SemiBold.otf")[..],
        ),
        (
            "cabin",
            &include_bytes!("../assets/fonts/Cabin-SemiBold.otf")[..],
        ),
        (
            "comfortaa",
            &include_bytes!("../assets/fonts/Comfortaa-Bold.ttf")[..],
        ),
        (
            "jetbrains-mono",
            &include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf")[..],
        ),
    ] {
        fonts.font_data.insert(
            name.into(),
            std::sync::Arc::new(egui::FontData::from_static(bytes)),
        );
    }
    let proportional = fonts.families.entry(FontFamily::Proportional).or_default();
    proportional.insert(0, "inter".into());
    for name in builtin_mono {
        if !proportional.contains(&name) {
            proportional.push(name);
        }
    }
    let proportional = proportional.clone();
    for (family, first) in [
        (DISPLAY, "inter-semibold"),
        (GARDEN, "cabin"),
        (GARDEN_DISPLAY, "comfortaa"),
    ] {
        let mut names = proportional.clone();
        names.insert(0, first.into());
        fonts
            .families
            .insert(FontFamily::Name(family.into()), names);
    }
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains-mono".into());
    ctx.set_fonts(fonts);
}

/// A font family by name. Newly installed fonts are only usable from the next
/// frame on, so the first one falls back to the regular font.
fn family(ctx: &egui::Context, name: &str) -> FontFamily {
    let family = FontFamily::Name(name.into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        family
    } else {
        FontFamily::Proportional
    }
}

/// The headline font.
pub fn display(ctx: &egui::Context, size: f32) -> FontId {
    if garden() {
        FontId::new(size + 1.5, family(ctx, GARDEN_DISPLAY))
    } else {
        FontId::new(size, family(ctx, DISPLAY))
    }
}

pub fn paint_backdrop(ctx: &egui::Context, light: bool) {
    ctx.layer_painter(egui::LayerId::background()).rect_filled(
        ctx.content_rect(),
        0.0,
        palette(!light).window,
    );
}

/// The one filled button of a view.
pub fn primary_button(ui: &egui::Ui, label: &str) -> egui::Button<'static> {
    let p = palette(ui.visuals().dark_mode);
    egui::Button::new(egui::RichText::new(label).color(p.on_accent))
        .fill(p.accent)
        .corner_radius(CornerRadius::same(radius()))
}

/// Make plain buttons and pickers in `ui` look raised.
pub fn pill_buttons(ui: &mut egui::Ui) {
    ui.spacing_mut().button_padding.x = 11.0;
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.inactive.weak_bg_fill = widgets.inactive.bg_fill;
    for widget in [
        &mut widgets.inactive,
        &mut widgets.hovered,
        &mut widgets.active,
        &mut widgets.open,
    ] {
        widget.corner_radius = CornerRadius::same(radius());
    }
}

/// A track of mutually exclusive options whose thumb slides to the choice.
/// Allocated as one unit, so wrapping rows never split it.
pub fn segmented<T: Copy + PartialEq>(
    ui: &mut egui::Ui,
    id: &str,
    value: &mut T,
    options: &[(T, &str)],
) {
    let p = palette(ui.visuals().dark_mode);
    let font = egui::TextStyle::Button.resolve(ui.style());
    let galleys: Vec<_> = options
        .iter()
        .map(|(_, label)| {
            ui.painter()
                .layout_no_wrap((*label).to_owned(), font.clone(), Color32::PLACEHOLDER)
        })
        .collect();
    let pad = 11.0;
    let height = ui.spacing().interact_size.y;
    let width: f32 = galleys.iter().map(|g| g.size().x + 2.0 * pad).sum();
    let (track, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    let id = ui.id().with(id);
    let mut x = track.left();
    let segments: Vec<Rect> = galleys
        .iter()
        .map(|galley| {
            let size = vec2(galley.size().x + 2.0 * pad, height);
            let rect = Rect::from_min_size(pos2(x, track.top()), size);
            x = rect.right();
            rect
        })
        .collect();
    let responses: Vec<_> = segments
        .iter()
        .enumerate()
        .map(|(i, rect)| ui.interact(*rect, id.with(i), egui::Sense::click()))
        .collect();
    for (response, (option, _)) in responses.iter().zip(options) {
        if response.clicked() {
            *value = *option;
        }
    }
    let painter = ui.painter();
    painter.rect_filled(track, radius(), p.raised);
    if let Some(chosen) = options.iter().position(|(option, _)| option == value) {
        let target = segments[chosen];
        let ctx = ui.ctx();
        // Animate relative to the track, so moving the track is instant.
        let left = ctx.animate_value_with_time(id.with("x"), target.left() - track.left(), 0.14);
        let wide = ctx.animate_value_with_time(id.with("w"), target.width(), 0.14);
        let thumb = Rect::from_min_size(track.min + vec2(left, 0.0), vec2(wide, height));
        painter.rect_filled(thumb, radius(), p.thumb);
    }
    for (((rect, galley), response), (option, label)) in
        segments.iter().zip(galleys).zip(&responses).zip(options)
    {
        let selected = option == value;
        let color = if selected {
            p.on_thumb
        } else if response.hovered() || response.has_focus() {
            p.ink
        } else {
            p.muted
        };
        painter.galley(rect.center() - galley.size() / 2.0, galley, color);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, *label)
        });
    }
}

/// A chevron pointing right when closed (0) and down when open (1).
pub fn chevron(painter: &egui::Painter, center: Pos2, openness: f32, color: Color32) {
    let rotation = egui::emath::Rot2::from_angle(openness * std::f32::consts::FRAC_PI_2);
    let points: Vec<Pos2> = [vec2(-1.8, -3.6), vec2(1.8, 0.0), vec2(-1.8, 3.6)]
        .into_iter()
        .map(|p: Vec2| center + rotation * p)
        .collect();
    painter.add(Shape::line(points, Stroke::new(1.6, color)));
}
