//! Colours, type and small custom widgets that give the app its look: that of
//! Visual Studio, in its dark theme and, as the light one, its Blue theme.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Shape, Stroke, StrokeKind, Vec2,
    pos2, vec2,
};

const DISPLAY: &str = "display";
/// Corner radius of buttons and similar.
pub const RADIUS: u8 = 2;

pub struct Palette {
    /// What shows between the docked windows, and text on it.
    window: Color32,
    pub on_window: Color32,
    /// The toolbar.
    pub toolbar: Color32,
    /// Docked windows, popups and menus.
    pub panel: Color32,
    /// The sheet the diff is shown on.
    pub sheet: Color32,
    /// Fields and pickers.
    pub raised: Color32,
    hover: Color32,
    pressed: Color32,
    edge: Color32,
    ink: Color32,
    muted: Color32,
    /// Behind selected text.
    pub selection: Color32,
    /// The selected row of the file list, and everything on it.
    pub row: Color32,
    pub on_row: Color32,
    /// The chosen option of a [`segmented`] control.
    thumb: Color32,
    thumb_edge: Color32,
    /// Title of the docked window the keyboard acts on.
    pub title: Color32,
    pub on_title: Color32,
    pub idle_title: Color32,
    pub on_idle_title: Color32,
    /// The status bar.
    pub bar: Color32,
    pub on_bar: Color32,
    pub accent: Color32,
    /// Text on an accent fill.
    pub on_accent: Color32,
    pub added: Color32,
    pub removed: Color32,
    renamed: Color32,
    modified: Color32,
    /// Behind added and removed lines, and behind the changed words in them.
    added_row: Color32,
    removed_row: Color32,
    added_word: Color32,
    removed_word: Color32,
    pub line_number: Color32,
}

/// The dark theme.
const DARK: Palette = Palette {
    window: Color32::from_rgb(28, 28, 28),
    on_window: Color32::from_rgb(200, 200, 200),
    toolbar: Color32::from_rgb(43, 43, 43),
    panel: Color32::from_rgb(37, 37, 38),
    sheet: Color32::from_rgb(30, 30, 30),
    raised: Color32::from_rgb(56, 56, 56),
    hover: Color32::from_rgb(62, 62, 66),
    pressed: Color32::from_rgb(77, 77, 85),
    edge: Color32::from_rgb(76, 76, 76),
    ink: Color32::from_rgb(220, 220, 220),
    muted: Color32::from_rgb(163, 163, 163),
    selection: Color32::from_rgb(38, 79, 120),
    row: Color32::from_rgb(81, 69, 143),
    on_row: Color32::from_rgb(255, 255, 255),
    thumb: Color32::from_rgb(64, 57, 107),
    thumb_edge: Color32::from_rgb(138, 123, 240),
    title: Color32::from_rgb(113, 96, 232),
    on_title: Color32::from_rgb(255, 255, 255),
    idle_title: Color32::from_rgb(58, 58, 61),
    on_idle_title: Color32::from_rgb(220, 220, 220),
    bar: Color32::from_rgb(86, 73, 176),
    on_bar: Color32::from_rgb(255, 255, 255),
    accent: Color32::from_rgb(157, 144, 245),
    on_accent: Color32::from_rgb(20, 16, 46),
    added: Color32::from_rgb(111, 191, 115),
    removed: Color32::from_rgb(232, 128, 123),
    renamed: Color32::from_rgb(108, 176, 232),
    modified: Color32::from_rgb(217, 179, 108),
    added_row: Color32::from_rgb(40, 57, 31),
    removed_row: Color32::from_rgb(74, 32, 35),
    added_word: Color32::from_rgb(63, 92, 45),
    removed_word: Color32::from_rgb(115, 48, 47),
    line_number: Color32::from_rgb(95, 168, 184),
};

/// The Blue theme.
const LIGHT: Palette = Palette {
    window: Color32::from_rgb(93, 107, 153),
    on_window: Color32::from_rgb(255, 255, 255),
    toolbar: Color32::from_rgb(204, 213, 240),
    panel: Color32::from_rgb(240, 242, 249),
    sheet: Color32::from_rgb(255, 255, 255),
    raised: Color32::from_rgb(255, 255, 255),
    hover: Color32::from_rgb(253, 240, 200),
    pressed: Color32::from_rgb(248, 217, 138),
    edge: Color32::from_rgb(163, 170, 196),
    ink: Color32::from_rgb(30, 30, 30),
    muted: Color32::from_rgb(85, 91, 110),
    selection: Color32::from_rgb(173, 214, 255),
    row: Color32::from_rgb(10, 100, 173),
    on_row: Color32::from_rgb(255, 255, 255),
    thumb: Color32::from_rgb(253, 240, 200),
    thumb_edge: Color32::from_rgb(217, 167, 48),
    title: Color32::from_rgb(245, 204, 132),
    on_title: Color32::from_rgb(30, 30, 30),
    idle_title: Color32::from_rgb(77, 96, 130),
    on_idle_title: Color32::from_rgb(255, 255, 255),
    bar: Color32::from_rgb(64, 80, 141),
    on_bar: Color32::from_rgb(255, 255, 255),
    accent: Color32::from_rgb(10, 88, 160),
    on_accent: Color32::from_rgb(255, 255, 255),
    added: Color32::from_rgb(35, 122, 53),
    removed: Color32::from_rgb(179, 38, 30),
    renamed: Color32::from_rgb(10, 88, 160),
    modified: Color32::from_rgb(138, 90, 0),
    added_row: Color32::from_rgb(220, 239, 200),
    removed_row: Color32::from_rgb(251, 213, 211),
    added_word: Color32::from_rgb(181, 220, 147),
    removed_word: Color32::from_rgb(244, 170, 166),
    line_number: Color32::from_rgb(35, 120, 147),
};

pub fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
}

/// The colours behind an added or removed line and behind its changed words.
pub fn row_fills(added: bool, dark: bool) -> (Color32, Color32) {
    let p = palette(dark);
    if added {
        (p.added_row, p.added_word)
    } else {
        (p.removed_row, p.removed_word)
    }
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
    visuals.text_edit_bg_color = Some(p.raised);
    visuals.window_stroke = Stroke::new(1.0, p.edge);
    visuals.window_corner_radius = 2.into();
    visuals.menu_corner_radius = 2.into();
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
        widget.corner_radius = RADIUS.into();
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
pub fn apply(ctx: &egui::Context, light: bool) {
    ctx.set_visuals(visuals(light));
    let heading = display(ctx, 17.0);
    ctx.style_mut(|style| {
        for (text_style, size) in [
            (egui::TextStyle::Small, 11.0),
            (egui::TextStyle::Body, 12.5),
            (egui::TextStyle::Button, 12.5),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::proportional(size));
        }
        style.text_styles.insert(egui::TextStyle::Heading, heading);
        style.spacing.button_padding = vec2(7.0, 2.0);
        style.spacing.interact_size.y = 23.0;
        style.spacing.menu_margin = egui::Margin::same(8);
    });
}

/// Open Sans, close to Visual Studio's own Segoe UI, and JetBrains Mono for code. egui's own fonts stay
/// behind them for arrows and symbols they lack (→ ↑ ↓ ● ◐).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let builtin_mono = fonts.families[&FontFamily::Monospace].clone();
    for (name, bytes) in [
        (
            "open-sans",
            &include_bytes!("../assets/fonts/OpenSans-Regular.ttf")[..],
        ),
        (
            "open-sans-semibold",
            &include_bytes!("../assets/fonts/OpenSans-Semibold.ttf")[..],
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
    proportional.insert(0, "open-sans".into());
    for name in builtin_mono {
        if !proportional.contains(&name) {
            proportional.push(name);
        }
    }
    let proportional = proportional.clone();
    let mut names = proportional.clone();
    names.insert(0, "open-sans-semibold".into());
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), names);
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
    FontId::new(size, family(ctx, DISPLAY))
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
        .corner_radius(CornerRadius::same(RADIUS))
}

/// Make the pickers in `ui` look like fields.
pub fn field_buttons(ui: &mut egui::Ui) {
    let edge = palette(ui.visuals().dark_mode).edge;
    let widgets = &mut ui.visuals_mut().widgets;
    widgets.inactive.weak_bg_fill = widgets.inactive.bg_fill;
    for widget in [&mut widgets.inactive, &mut widgets.hovered] {
        widget.bg_stroke = Stroke::new(1.0, edge);
    }
}

/// A thin line between groups of buttons in a toolbar.
pub fn group_line(ui: &mut egui::Ui) {
    let size = vec2(5.0, ui.spacing().interact_size.y);
    let (rect, _) = ui.allocate_exact_size(size, egui::Sense::hover());
    let edge = palette(ui.visuals().dark_mode).edge;
    ui.painter().vline(
        rect.center().x,
        rect.shrink(3.0).y_range(),
        Stroke::new(1.0, edge),
    );
}

/// Mutually exclusive toolbar buttons; a frame slides to the choice.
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
    let pad = 8.0;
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
    if let Some(chosen) = options.iter().position(|(option, _)| option == value) {
        let target = segments[chosen];
        let ctx = ui.ctx();
        // Animate relative to the track, so moving the track is instant.
        let left = ctx.animate_value_with_time(id.with("x"), target.left() - track.left(), 0.14);
        let wide = ctx.animate_value_with_time(id.with("w"), target.width(), 0.14);
        let thumb = Rect::from_min_size(track.min + vec2(left, 0.0), vec2(wide, height));
        painter.rect(
            thumb,
            RADIUS,
            p.thumb,
            Stroke::new(1.0, p.thumb_edge),
            StrokeKind::Inside,
        );
    }
    for (((rect, galley), response), (option, label)) in
        segments.iter().zip(galleys).zip(&responses).zip(options)
    {
        let selected = option == value;
        if !selected && (response.hovered() || response.has_focus()) {
            painter.rect_filled(*rect, RADIUS, p.hover);
        }
        painter.galley(rect.center() - galley.size() / 2.0, galley, p.ink);
        response.widget_info(|| {
            egui::WidgetInfo::selected(egui::WidgetType::RadioButton, true, selected, *label)
        });
    }
}

/// The triangle of a tree row, pointing right when closed (0) and to the lower
/// right when open (1).
pub fn chevron(painter: &egui::Painter, center: Pos2, openness: f32, color: Color32) {
    let rotation = egui::emath::Rot2::from_angle(openness * std::f32::consts::FRAC_PI_4);
    let center = center + vec2(1.0, 1.0) * openness;
    let points: Vec<Pos2> = [vec2(-1.8, -4.2), vec2(2.4, 0.0), vec2(-1.8, 4.2)]
        .into_iter()
        .map(|p: Vec2| center + rotation * p)
        .collect();
    let fill = color.gamma_multiply(openness);
    painter.add(Shape::convex_polygon(points, fill, Stroke::new(1.0, color)));
}

/// The icon of a file: a letter for its type, or a small picture or page.
/// `ink` replaces its colour, for rows with a fill.
pub fn file_icon(
    ui: &egui::Ui,
    painter: &egui::Painter,
    center: Pos2,
    path: &std::path::Path,
    ink: Option<Color32>,
) {
    let extension = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let (letter, [r, g, b]) = match extension.to_ascii_lowercase().as_str() {
        "rs" => ("R", [214, 124, 72]),
        "py" => ("P", [78, 146, 204]),
        "js" | "jsx" | "mjs" => ("J", [196, 158, 40]),
        "ts" | "tsx" => ("T", [66, 134, 200]),
        "c" | "h" => ("C", [88, 140, 206]),
        "cc" | "cpp" | "hpp" => ("C+", [88, 140, 206]),
        "cs" => ("C#", [150, 104, 208]),
        "go" => ("G", [40, 160, 186]),
        "java" | "kt" => ("J", [208, 96, 80]),
        "rb" => ("R", [206, 74, 74]),
        "html" | "xml" | "vue" | "svelte" => ("<>", [214, 112, 66]),
        "css" | "scss" => ("#", [92, 130, 214]),
        "json" | "toml" | "yaml" | "yml" | "lock" | "ini" | "cfg" => ("{}", [138, 142, 150]),
        "md" => ("M", [70, 146, 186]),
        "sh" | "bash" | "zsh" | "fish" => ("$", [98, 160, 88]),
        "ttf" | "otf" | "woff" | "woff2" => ("A", [200, 90, 90]),
        "png" | "jpg" | "jpeg" | "gif" | "svg" | "webp" | "ico" => ("image", [160, 112, 200]),
        _ => ("", [138, 142, 150]),
    };
    let color = ink.unwrap_or(Color32::from_rgb(r, g, b));
    let stroke = Stroke::new(1.0, color);
    match letter {
        "image" => {
            let rect = Rect::from_center_size(center, vec2(11.0, 9.0));
            painter.rect_stroke(rect, 1.0, stroke, StrokeKind::Inside);
            painter.add(Shape::convex_polygon(
                vec![
                    rect.left_bottom() + vec2(2.0, -2.0),
                    rect.center() + vec2(-0.5, -1.5),
                    rect.right_bottom() + vec2(-2.0, -2.0),
                ],
                color,
                Stroke::NONE,
            ));
        }
        "" => {
            let rect = Rect::from_center_size(center, vec2(9.0, 11.0));
            painter.rect_stroke(rect, 1.0, stroke, StrokeKind::Inside);
            for y in [-2.0, 0.5, 3.0] {
                let x = rect.left() + 2.5..=rect.right() - 2.5;
                painter.hline(x, center.y + y, stroke);
            }
        }
        _ => {
            let size = if letter.len() > 1 { 10.0 } else { 12.0 };
            let font = display(ui.ctx(), size);
            painter.text(center, egui::Align2::CENTER_CENTER, letter, font, color);
        }
    }
}

/// The yellow folder before a directory.
pub fn folder_icon(painter: &egui::Painter, center: Pos2) {
    let color = Color32::from_rgb(216, 178, 95);
    let body = Rect::from_center_size(center + vec2(0.0, 1.0), vec2(13.0, 8.0));
    let tab = Rect::from_min_size(body.min - vec2(0.0, 2.0), vec2(6.0, 3.0));
    painter.rect_filled(tab, 1.0, color);
    painter.rect_filled(body, 1.0, color);
}
