//! Colours, type and small custom widgets that give the app its look.
//!
//! Everything derives from the two inks of a diff, mint for added and coral
//! for removed, over a dusk (dark) or dawn (light) gradient, with one accent.

use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Pos2, Rect, Shape, Stroke, Vec2, pos2, vec2,
};

const DISPLAY: &str = "display";

pub struct Palette {
    /// Corners of the window gradient: top left, top right, bottom left, bottom right.
    backdrop: [Color32; 4],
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
    pub accent: Color32,
    /// Text on an accent fill.
    pub on_accent: Color32,
    pub added: Color32,
    pub removed: Color32,
    renamed: Color32,
    modified: Color32,
}

const DARK: Palette = Palette {
    backdrop: [
        Color32::from_rgb(22, 22, 58),
        Color32::from_rgb(62, 27, 72),
        Color32::from_rgb(13, 16, 38),
        Color32::from_rgb(20, 32, 62),
    ],
    panel: Color32::from_rgb(32, 32, 68),
    sheet: Color32::from_rgb(18, 19, 43),
    raised: Color32::from_rgb(43, 42, 84),
    hover: Color32::from_rgb(54, 52, 100),
    pressed: Color32::from_rgb(70, 65, 122),
    edge: Color32::from_rgb(59, 57, 102),
    ink: Color32::from_rgb(236, 234, 250),
    muted: Color32::from_rgb(166, 163, 203),
    selection: Color32::from_rgb(68, 58, 104),
    accent: Color32::from_rgb(255, 196, 92),
    on_accent: Color32::from_rgb(45, 28, 12),
    added: Color32::from_rgb(92, 226, 184),
    removed: Color32::from_rgb(255, 126, 118),
    renamed: Color32::from_rgb(136, 178, 255),
    modified: Color32::from_rgb(255, 196, 92),
};

const LIGHT: Palette = Palette {
    backdrop: [
        Color32::from_rgb(226, 226, 250),
        Color32::from_rgb(255, 221, 212),
        Color32::from_rgb(214, 226, 246),
        Color32::from_rgb(240, 224, 244),
    ],
    panel: Color32::from_rgb(250, 249, 255),
    sheet: Color32::from_rgb(254, 253, 255),
    raised: Color32::from_rgb(232, 230, 247),
    hover: Color32::from_rgb(220, 216, 243),
    pressed: Color32::from_rgb(204, 198, 238),
    edge: Color32::from_rgb(209, 205, 230),
    ink: Color32::from_rgb(34, 30, 72),
    muted: Color32::from_rgb(92, 87, 130),
    selection: Color32::from_rgb(211, 205, 246),
    accent: Color32::from_rgb(82, 60, 196),
    on_accent: Color32::WHITE,
    added: Color32::from_rgb(0, 112, 86),
    removed: Color32::from_rgb(190, 40, 48),
    renamed: Color32::from_rgb(38, 86, 178),
    modified: Color32::from_rgb(134, 80, 8),
};

pub fn palette(dark: bool) -> &'static Palette {
    if dark { &DARK } else { &LIGHT }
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
    visuals.window_corner_radius = 12.into();
    visuals.menu_corner_radius = 12.into();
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
        widget.corner_radius = 8.into();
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
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: if light {
            Color32::from_rgba_unmultiplied(60, 40, 120, 36)
        } else {
            Color32::from_black_alpha(90)
        },
    }
}

/// Install the visuals, text sizes and spacing for this frame.
pub fn apply(ctx: &egui::Context, light: bool) {
    ctx.set_visuals(visuals(light));
    ctx.style_mut(|style| {
        for (text_style, size) in [
            (egui::TextStyle::Small, 12.0),
            (egui::TextStyle::Body, 14.5),
            (egui::TextStyle::Button, 14.5),
        ] {
            style
                .text_styles
                .insert(text_style, FontId::proportional(size));
        }
        style.spacing.button_padding = vec2(8.0, 3.0);
        style.spacing.interact_size.y = 24.0;
        style.spacing.menu_margin = egui::Margin::same(10);
    });
    let heading = display(ctx, 24.0);
    ctx.style_mut(|style| {
        style.text_styles.insert(egui::TextStyle::Heading, heading);
    });
}

/// Barlow for the interface and JetBrains Mono for code. egui's own fonts stay
/// behind them for arrows and symbols they lack (→ ↑ ↓ ● ◐).
pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let builtin_mono = fonts.families[&FontFamily::Monospace].clone();
    for (name, bytes) in [
        (
            "barlow",
            &include_bytes!("../assets/fonts/BarlowSemiCondensed-Medium.ttf")[..],
        ),
        (
            "barlow-display",
            &include_bytes!("../assets/fonts/BarlowCondensed-SemiBold.ttf")[..],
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
    proportional.insert(0, "barlow".into());
    for name in builtin_mono {
        if !proportional.contains(&name) {
            proportional.push(name);
        }
    }
    let mut headings = proportional.clone();
    headings.insert(0, "barlow-display".into());
    fonts
        .families
        .insert(FontFamily::Name(DISPLAY.into()), headings);
    fonts
        .families
        .entry(FontFamily::Monospace)
        .or_default()
        .insert(0, "jetbrains-mono".into());
    ctx.set_fonts(fonts);
}

/// The headline font. Newly installed fonts are only usable from the next
/// frame on, so the first one falls back to the regular font.
pub fn display(ctx: &egui::Context, size: f32) -> FontId {
    let family = FontFamily::Name(DISPLAY.into());
    if ctx.fonts(|fonts| fonts.definitions().families.contains_key(&family)) {
        FontId::new(size, family)
    } else {
        FontId::proportional(size)
    }
}

/// A rectangle with one colour per corner: top left, top right, bottom left,
/// bottom right.
fn gradient(rect: Rect, colors: [Color32; 4]) -> Shape {
    let mut mesh = egui::Mesh::default();
    let corners = [
        rect.left_top(),
        rect.right_top(),
        rect.left_bottom(),
        rect.right_bottom(),
    ];
    for (corner, color) in corners.into_iter().zip(colors) {
        mesh.colored_vertex(corner, color);
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    Shape::mesh(mesh)
}

/// A horizontal fade between two colours.
pub fn fade(rect: Rect, left: Color32, right: Color32) -> Shape {
    gradient(rect, [left, right, left, right])
}

pub fn paint_backdrop(ctx: &egui::Context, light: bool) {
    ctx.layer_painter(egui::LayerId::background())
        .add(gradient(ctx.content_rect(), palette(!light).backdrop));
}

/// The one filled button of a view.
pub fn primary_button(ui: &egui::Ui, label: &str) -> egui::Button<'static> {
    let p = palette(ui.visuals().dark_mode);
    egui::Button::new(egui::RichText::new(label).color(p.on_accent))
        .fill(p.accent)
        .corner_radius(CornerRadius::same(13))
}

/// Make plain buttons and pickers in `ui` look like raised pills.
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
        widget.corner_radius = CornerRadius::same(13);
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
    painter.rect_filled(track, 13.0, p.raised);
    if let Some(chosen) = options.iter().position(|(option, _)| option == value) {
        let target = segments[chosen];
        let ctx = ui.ctx();
        // Animate relative to the track, so moving the track is instant.
        let left = ctx.animate_value_with_time(id.with("x"), target.left() - track.left(), 0.14);
        let wide = ctx.animate_value_with_time(id.with("w"), target.width(), 0.14);
        let thumb = Rect::from_min_size(track.min + vec2(left, 0.0), vec2(wide, height));
        painter.rect(
            thumb.shrink(2.0),
            11.0,
            p.selection,
            Stroke::new(1.0, p.accent.gamma_multiply(0.7)),
            egui::StrokeKind::Inside,
        );
    }
    for (((rect, galley), response), (option, label)) in
        segments.iter().zip(galleys).zip(&responses).zip(options)
    {
        let selected = option == value;
        let color = if selected || response.hovered() || response.has_focus() {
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
