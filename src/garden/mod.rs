//! The Garden look: a meadow above the code in which every changed file is a
//! plant. It grows with the lines added, drops leaves for the lines removed,
//! and blooms once it is staged. The file list is under the ground, hanging
//! from the roots of a tree.
//!
//! Nothing here moves by itself: plants only grow, bloom and lean in answer
//! to something, so an idle window is not redrawn.

mod art;
mod sprites;

use crate::{Viewer, settings, theme};
use art::Brush;
pub use art::warm_up;
use differ::git::{ChangedFile, DiffStat};
use eframe::egui::{
    self, Color32, Mesh, Painter, Pos2, Rect, Shape, Stroke, emath::Rot2, pos2, vec2,
};
use std::{
    f32::consts::{PI, TAU},
    path::Path,
};

/// The ground is this far above the lower edge of the meadow.
const GROUND: f32 = 12.0;
/// The artwork was drawn with the ground at this height.
const ART_GROUND: f32 = 214.0;
const TALL: f32 = ART_GROUND + GROUND;
const LOW: f32 = 112.0;
/// Plants stand to the right of the tree.
const FIRST_PLANT: f32 = 316.0;
/// How far the turf hangs over what is below the meadow.
pub const OVERHANG: f32 = 10.0;
/// Room for the main root beside the file list.
pub const ROOT_SPACE: f32 = 24.0;

struct Colors {
    sky: [Color32; 3],
    glow: Color32,
    stem: Color32,
    vine: Color32,
    sign: Color32,
    sign_edge: Color32,
    sign_ink: Color32,
    soil: [Color32; 3],
    button: Color32,
    tint: Color32,
}

const fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

const DAY: Colors = Colors {
    sky: [rgb(0x6fc3e8), rgb(0xa9dff0), rgb(0xfdf0cf)],
    glow: rgb(0xfff4c2),
    stem: rgb(0x2f7a3f),
    vine: rgb(0x3f8a45),
    sign: rgb(0x8a5e3c),
    sign_edge: rgb(0x5f3e28),
    sign_ink: rgb(0xfff5e0),
    soil: [rgb(0x5d3f2c), rgb(0x4a3124), rgb(0x33211a)],
    button: rgb(0xf4fbfd),
    tint: Color32::WHITE,
};

const NIGHT: Colors = Colors {
    sky: [rgb(0x0c1a3a), rgb(0x1f3560), rgb(0x4a5a86)],
    glow: rgb(0xc9d6ff),
    stem: rgb(0x3f7d55),
    vine: rgb(0x5fae62),
    sign: rgb(0x6a4a3a),
    sign_edge: rgb(0x432d27),
    sign_ink: rgb(0xffeed4),
    soil: [rgb(0x33262f), rgb(0x271d27), rgb(0x19131b)],
    button: rgb(0x2b3e72),
    tint: rgb(0xbcc8ee),
};

fn colors(light: bool) -> &'static Colors {
    if light { &DAY } else { &NIGHT }
}

/// Which kind of flower a file is: any, but always the same one.
fn seed(path: &Path) -> u32 {
    // FNV-1a, which stays the same between versions unlike the standard hasher.
    path.to_string_lossy()
        .bytes()
        .fold(0x811c_9dc5, |hash, byte| {
            (hash ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        })
}

/// Index into the flower sprites: daisy, cosmos, sunflower, poppy, bluebell,
/// lupin, tulip. How much of the plant's height the open flower takes up.
const HEAD_HEIGHTS: [f32; 7] = [15.0, 17.0, 22.0, 17.0, 10.0, 46.0, 24.0];
const SUNFLOWER: usize = 2;
const LUPIN: usize = 5;

fn kind(path: &Path) -> usize {
    seed(path) as usize % HEAD_HEIGHTS.len()
}

fn changed_lines(file: &ChangedFile) -> (u32, u32) {
    match file.stat {
        Some(DiffStat::Lines { added, removed }) => (added, removed),
        _ => (0, 0),
    }
}

/// Height of a plant with its flower. Logarithmic, so that a file with
/// thousands of new lines still fits and a small one is still visible.
fn plant_height(added: u32) -> f32 {
    38.0 + 96.0 * ((added as f32).ln_1p() / 2001f32.ln()).min(1.0)
}

/// A repeatable random number from 0 to 1.
fn random(seed: u32, n: u32) -> f32 {
    let mut x = seed ^ n.wrapping_mul(0x9e37_79b9);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9_f3b5);
    x = (x ^ (x >> 16)).wrapping_mul(0x45d9_f3b5);
    ((x ^ (x >> 16)) & 0xffff) as f32 / 65535.0
}

struct Plant {
    index: usize,
    x: f32,
    /// Whether its name sign is shown.
    sign: bool,
}

/// What [`show`] planted, for [`front`].
pub struct Planted {
    ground: f32,
    pitch: f32,
    plants: Vec<Plant>,
}

/// Whether the meadow is low: when asked for, in a short window, or when there
/// are too many plants for their full size.
fn is_low(ctx: &egui::Context, viewer: &Viewer, files: usize) -> bool {
    let size = ctx.content_rect().size();
    viewer.settings.low_garden || size.y < 720.0 || pitch(size.x, files) < 34.0
}

/// Distance between plants.
fn pitch(width: f32, plants: usize) -> f32 {
    ((width - FIRST_PLANT - 16.0).max(0.0) / plants.max(1) as f32).min(150.0)
}

/// The meadow with the toolbar in its sky, across the top of the window.
pub fn show(ctx: &egui::Context, viewer: &mut Viewer, light: bool) -> Planted {
    let order = viewer.sidebar_order();
    let low = is_low(ctx, viewer, order.len());
    let height = if low { LOW } else { TALL };
    egui::TopBottomPanel::top("garden")
        .exact_height(height)
        .show_separator_line(false)
        .frame(egui::Frame::NONE)
        .show(ctx, |ui| {
            let rect = ui.max_rect();
            let c = colors(light);
            let ground = rect.bottom() - GROUND;
            // Moves the artwork so that its ground is at the ground.
            let shift = ground - ART_GROUND;
            let painter = ui.painter_at(rect);
            sky(&painter, rect, c, light, low);
            let hills = shift + 80.0;
            art::strip(
                &painter,
                light,
                art::HILLS,
                rect.left(),
                hills,
                rect.width(),
            );
            let trunk = pos2(rect.left(), shift);
            art::scenery(&painter, light, art::TREE, trunk, 1.0);
            let planted = plants(ui, viewer, &order, ground, low, c);
            if viewer.comparison.is_some() {
                project_sign(ui, viewer, (132.0 + shift).max(rect.top() + 7.0), c);
            }
            let bar = Rect::from_min_max(
                pos2(rect.left() + 304.0, rect.top() + 10.0),
                pos2(rect.right() - 14.0, rect.bottom()),
            );
            ui.scope_builder(egui::UiBuilder::new().max_rect(bar), |ui| {
                let widgets = &mut ui.visuals_mut().widgets;
                widgets.inactive.bg_fill = c.button;
                crate::toolbar(ui, viewer);
            });
            planted
        })
        .inner
}

fn sky(painter: &Painter, rect: Rect, c: &Colors, light: bool, low: bool) {
    let mut mesh = Mesh::default();
    for (i, color) in c.sky.into_iter().enumerate() {
        let y = egui::lerp(rect.y_range(), i as f32 / 2.0);
        mesh.colored_vertex(pos2(rect.left(), y), color);
        mesh.colored_vertex(pos2(rect.right(), y), color);
    }
    for i in [0, 2] {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    painter.add(Shape::mesh(mesh));
    if !light {
        for n in 0..(rect.width() / 11.0) as u32 {
            let x = rect.left() + rect.width() * random(1, n);
            let y = rect.top() + 120.0 * random(2, n);
            let shine = 0.4 + 0.5 * random(3, n);
            let star = rgb(0xfff6da).gamma_multiply(shine);
            painter.circle_filled(pos2(x, y), 0.6 + 0.7 * random(4, n), star);
        }
    }
    if low {
        return;
    }
    let sun = pos2(rect.left() + rect.width() * 0.55, rect.top() + 64.0);
    glow(painter, sun, if light { 210.0 } else { 150.0 }, c.glow);
    let mut brush = Brush::new(painter.ctx(), Color32::WHITE);
    if light {
        brush.sprite(sprites::SUN, sun, 1.0, 0.0);
        for (x, y, scale) in [(0.34, 62.0, 1.0), (0.43, 40.0, 0.55), (0.72, 84.0, 0.8)] {
            let at = pos2(rect.left() + rect.width() * x, rect.top() + y);
            brush.sprite(sprites::CLOUD, at, scale, 0.0);
        }
        let at = pos2(rect.left() + rect.width() * 0.42, rect.top() + 98.0);
        brush.sprite(sprites::BUTTERFLY, at, 0.8, -0.3);
    } else {
        brush.sprite(sprites::MOON, sun, 1.0, 0.0);
    }
    brush.paint(painter);
}

/// Light that fades out evenly around `center`.
fn glow(painter: &Painter, center: Pos2, radius: f32, color: Color32) {
    const RINGS: u32 = 8;
    const SIDES: u32 = 40;
    let mut mesh = Mesh::default();
    for ring in 0..=RINGS {
        let share = ring as f32 / RINGS as f32;
        let color = color.gamma_multiply(0.8 * (1.0 - share).powf(2.4));
        for side in 0..SIDES {
            let turn = Rot2::from_angle(TAU * side as f32 / SIDES as f32);
            mesh.colored_vertex(center + turn * vec2(radius * share, 0.0), color);
            if ring > 0 {
                let next = (side + 1) % SIDES;
                let (inner, outer) = ((ring - 1) * SIDES, ring * SIDES);
                mesh.add_triangle(inner + side, inner + next, outer + side);
                mesh.add_triangle(inner + next, outer + side, outer + next);
            }
        }
    }
    painter.add(Shape::mesh(mesh));
}

/// The project menu, as a sign hanging from the tree.
fn project_sign(ui: &mut egui::Ui, viewer: &mut Viewer, top: f32, c: &Colors) {
    let area = Rect::from_min_size(pos2(ui.max_rect().left() + 176.0, top), vec2(112.0, 28.0));
    let strings = ui.painter().add(Shape::Noop);
    let sign = ui.scope_builder(
        egui::UiBuilder::new()
            .max_rect(area)
            .layout(egui::Layout::right_to_left(egui::Align::Center)),
        |ui| {
            let widgets = &mut ui.visuals_mut().widgets;
            for (widget, fill) in [
                (&mut widgets.inactive, c.sign),
                (&mut widgets.hovered, c.sign.lerp_to_gamma(c.sign_ink, 0.12)),
                (&mut widgets.active, c.sign_edge),
                (&mut widgets.open, c.sign_edge),
            ] {
                widget.weak_bg_fill = fill;
                widget.bg_stroke = Stroke::new(1.5, c.sign_edge);
                widget.fg_stroke.color = c.sign_ink;
                widget.corner_radius = 5.into();
            }
            crate::project_menu(ui, viewer);
        },
    );
    let sign = sign.response.rect;
    let string = |x: f32| {
        Shape::line_segment(
            [pos2(x, sign.top()), pos2(x, sign.top() - 18.0)],
            Stroke::new(2.0, c.sign_edge),
        )
    };
    ui.painter().set(
        strings,
        Shape::Vec(vec![
            string(sign.left() + 10.0),
            string(sign.right() - 10.0),
        ]),
    );
}

fn plants(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    order: &[usize],
    ground: f32,
    low: bool,
    c: &Colors,
) -> Planted {
    let rect = ui.max_rect();
    let mut planted = Planted {
        ground,
        pitch: pitch(rect.width(), order.len()),
        plants: Vec::new(),
    };
    let Some(comparison) = viewer.comparison.clone() else {
        return planted;
    };
    if rect.width() < FIRST_PLANT + 120.0 {
        return planted;
    }
    // With very many files, only those around the open one have a place.
    let place = order.iter().position(|&i| Some(i) == viewer.selected);
    let room = ((rect.width() - FIRST_PLANT - 16.0) / 9.0) as usize;
    let first = place
        .unwrap_or(0)
        .saturating_sub(room / 2)
        .min(order.len().saturating_sub(room));
    let shown = &order[first..order.len().min(first + room)];
    planted.pitch = pitch(rect.width(), shown.len());
    let size = if low { 0.5 } else { 1.0 };
    let base = ground - if low { 9.0 } else { 14.0 };
    let painter = ui.painter_at(rect);
    let mut brush = Brush::new(ui.ctx(), c.tint);
    let mut stems = Vec::new();
    let mut open = None;
    for (slot, &index) in shown.iter().enumerate() {
        let file = &comparison.files[index];
        // A file that is staged in part is two plants, each in its own state.
        let id = egui::Id::new(("plant", &comparison.repo, &file.path));
        let twin = comparison
            .files
            .iter()
            .any(|other| other.staged != file.staged && other.path == file.path);
        let id = if twin { id.with(file.staged) } else { id };
        let slot = ui
            .ctx()
            .animate_value_with_time(id.with("slot"), slot as f32, 0.35);
        let x = rect.left() + FIRST_PLANT + (slot + 0.5) * planted.pitch;
        let half = (planted.pitch / 2.0).min(60.0);
        let spot = Rect::from_x_y_ranges(x - half..=x + half, ground - 130.0 * size..=ground);
        let response = ui
            .interact(spot.intersect(rect), id, egui::Sense::click())
            .on_hover_cursor(egui::CursorIcon::PointingHand);
        let selected = viewer.selected == Some(index);
        let hovered = response.hovered();
        let bloom = ui
            .ctx()
            .animate_bool_with_time(id.with("bloom"), file.staged, 0.6);
        let lean = 5.0
            * ui.ctx()
                .animate_bool_with_time(id.with("lean"), hovered, 0.25);
        let top = grow(
            &mut brush,
            &mut stems,
            c,
            file,
            pos2(x, base),
            size,
            bloom,
            lean,
        );
        if selected {
            open = Some(top);
        }
        planted.plants.push(Plant {
            index,
            x,
            sign: selected || hovered || planted.pitch >= 96.0,
        });
        response.widget_info(|| {
            let path = file.path.to_string_lossy();
            egui::WidgetInfo::selected(egui::WidgetType::SelectableLabel, true, selected, path)
        });
        let clicked = response.clicked();
        response.on_hover_ui(|ui| {
            let (added, removed) = changed_lines(file);
            ui.label(file.path.to_string_lossy());
            let state = match (comparison.working_tree, file.staged) {
                (false, _) => "",
                (true, true) => ", staged",
                (true, false) => ", not staged",
            };
            ui.weak(format!("+{added} −{removed}{state}"));
        });
        if clicked && !selected {
            viewer.user_select(index);
            crate::keys::reveal_this_frame(ui.ctx());
        }
    }
    painter.extend(stems);
    brush.paint(&painter);
    if let Some(top) = open {
        bee(ui, &painter, top, size, c);
    }
    planted
}

/// The bee flies to the open file.
fn bee(ui: &egui::Ui, painter: &Painter, flower: Pos2, size: f32, c: &Colors) {
    let size = size.max(0.7);
    let mut target = flower + vec2(29.0, -15.0) * size;
    // Not behind the toolbar.
    target.y = target.y.max(painter.clip_rect().top() + 50.0);
    let id = egui::Id::new("garden_bee");
    let x = ui
        .ctx()
        .animate_value_with_time(id.with("x"), target.x, 0.5);
    let y = ui
        .ctx()
        .animate_value_with_time(id.with("y"), target.y, 0.5);
    // An arc on the way, higher for longer flights.
    let at = pos2(x, y - (target.x - x).abs().min(120.0) * 0.25);
    let trail = if c.tint == Color32::WHITE {
        rgb(0x234236)
    } else {
        rgb(0xfff1c4)
    };
    for step in 0..22 {
        let t = step as f32 / 21.0;
        // One loop on the way in.
        let turn = Rot2::from_angle(TAU * t * 1.15 - 0.4);
        let loops = vec2(16.0 + 58.0 * t * t, -8.0 - 34.0 * t) + turn * vec2(0.0, 11.0);
        painter.circle_filled(at + loops * size, 0.9, trail.gamma_multiply(0.75));
    }
    let mut brush = Brush::new(ui.ctx(), Color32::WHITE);
    brush.sprite(sprites::BEE, at, size, 0.0);
    brush.paint(painter);
}

/// Draw one plant and return where its flower is.
#[allow(clippy::too_many_arguments)]
fn grow(
    brush: &mut Brush,
    stems: &mut Vec<Shape>,
    c: &Colors,
    file: &ChangedFile,
    base: Pos2,
    size: f32,
    bloom: f32,
    lean: f32,
) -> Pos2 {
    let seed = seed(&file.path);
    let (added, removed) = changed_lines(file);
    for n in 0..removed.div_ceil(6).min(11) {
        let at = base
            + vec2(
                72.0 * random(seed, 3 * n) - 36.0,
                9.0 * random(seed, 3 * n + 1) - 1.0,
            ) * size;
        let leaf = sprites::FALLEN[n as usize % 3];
        brush.sprite(leaf, at, size, TAU * random(seed, 3 * n + 2));
    }
    if file.status.starts_with('D') {
        // Deleted: wilted, and cut down once that is staged.
        if bloom > 0.5 {
            brush.sprite(sprites::STUMP, base, size, 0.0);
            return base - vec2(0.0, 30.0 * size);
        }
        brush.sprite(sprites::WILTED, base, size, lean * 0.01);
        return base + vec2(20.0, -58.0) * size;
    }
    let kind = seed as usize % HEAD_HEIGHTS.len();
    let height = (plant_height(added) - HEAD_HEIGHTS[kind]).max(22.0) * size;
    let side = if seed & 0x100 == 0 { 1.0 } else { -1.0 };
    let bend = side * (4.0 + 5.0 * random(seed, 90)) * size;
    let tip = base + vec2(bend + lean * size, -height);
    let middle = base + vec2(-bend * 1.6, -height * 0.55);
    let width = if kind == SUNFLOWER { 4.4 } else { 3.0 } * size.max(0.7);
    stems.push(Shape::QuadraticBezier(
        egui::epaint::QuadraticBezierShape::from_points_stroke(
            [base + vec2(0.0, 5.0 * size), middle, tip],
            false,
            Color32::TRANSPARENT,
            Stroke::new(width, c.stem),
        ),
    ));
    let along = |t: f32| {
        let (a, b, d) = ((1.0 - t) * (1.0 - t), 2.0 * t * (1.0 - t), t * t);
        (base.to_vec2() * a + middle.to_vec2() * b + tip.to_vec2() * d).to_pos2()
    };
    match kind {
        // Daisy, bluebell and tulip have long leaves from the ground.
        0 | 4 | 6 => {
            let ground = base + vec2(0.0, 4.0 * size);
            for (n, (degrees, length)) in
                [(-34f32, 30.0f32), (28.0, 34.0), (-14.0, 24.0), (48.0, 22.0)]
                    .into_iter()
                    .enumerate()
            {
                let length = (length * size).min(height * 0.8) / 34.0;
                brush.sprite(sprites::STRAP[n % 2], ground, length, degrees.to_radians());
            }
        }
        LUPIN => {
            for (n, t) in [0.15, 0.32, 0.5, 0.68, 0.86].into_iter().enumerate() {
                let side = if n % 2 == 0 { -1.0 } else { 1.0 };
                let from = along(t);
                let to = from + vec2(side * 15.0, -7.0) * size;
                stems.push(Shape::line_segment(
                    [from, to],
                    Stroke::new(1.5 * size, c.stem),
                ));
                brush.sprite(sprites::PALM, to, size, side * 0.35);
            }
        }
        _ => {
            let (gap, leaf, scale) = if kind == SUNFLOWER {
                (20.0, sprites::LEAF, 1.0)
            } else {
                (13.0, sprites::SMALL_LEAF, 1.35)
            };
            let count = ((height / size / gap) as usize).max(2);
            for n in 0..count {
                let t = (n as f32 + 0.5) / (count as f32 + 0.6);
                let side = if n % 2 == 0 { -1.0 } else { 1.0 };
                let angle = side * (62.0 - 10.0 * t).to_radians();
                brush.sprite(leaf[n % 2], along(t), (scale - 0.35 * t) * size, angle);
            }
        }
    }
    // The bud closes in a little, then opens past its size and settles.
    let (heads, scale) = if bloom < 0.4 {
        (&sprites::HEADS_BUD, 1.0 - 0.5 * bloom)
    } else {
        let t = (bloom - 0.4) / 0.6;
        (&sprites::HEADS_OPEN, 0.4 + 0.6 * t + 0.25 * (PI * t).sin())
    };
    brush.sprite(heads[kind], tip, scale * size, lean * 0.03);
    tip - vec2(0.0, (HEAD_HEIGHTS[kind] - 14.0).max(4.0) * size)
}

/// The turf, which hangs over the panels below, and the name signs in it.
pub fn front(ctx: &egui::Context, viewer: &Viewer, planted: &Planted, light: bool) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let window = ctx.content_rect();
    let c = colors(light);
    let top = planted.ground - ART_GROUND + 196.0;
    art::strip(
        &painter,
        light,
        art::TURF,
        window.left(),
        top,
        window.width(),
    );
    if let Some(comparison) = &viewer.comparison {
        // The open file's sign goes on top of the others.
        let selected = |plant: &&Plant| viewer.selected == Some(plant.index);
        let signs = || planted.plants.iter().filter(|plant| plant.sign);
        for plant in signs()
            .filter(|plant| !selected(plant))
            .chain(signs().filter(selected))
        {
            let file = &comparison.files[plant.index];
            let dot = comparison.working_tree.then_some(file.staged);
            let widest = if planted.pitch >= 96.0 {
                planted.pitch - 6.0
            } else {
                200.0
            };
            let at = pos2(plant.x, planted.ground + 1.0);
            sign(&painter, at, &file.path, dot, selected(&plant), widest, c);
        }
    }
    if !light {
        for n in 0..(window.width() / 50.0) as u32 {
            let x = window.left() + 290.0 + (window.width() - 290.0) * random(5, n);
            let y = planted.ground - 14.0 - (planted.ground * 0.5) * random(6, n);
            for (radius, strength) in [(8.0, 0.13), (4.0, 0.22), (1.6, 1.0)] {
                let light = rgb(0xf0fa8c).gamma_multiply(strength);
                painter.circle_filled(pos2(x, y), radius, light);
            }
        }
    }
}

fn sign(
    painter: &Painter,
    center: Pos2,
    path: &Path,
    staged: Option<bool>,
    selected: bool,
    widest: f32,
    c: &Colors,
) {
    let (fill, edge, ink) = if selected {
        let p = theme::palette(true);
        let (fill, ink) = if c.tint == Color32::WHITE {
            (rgb(0xffd84d), rgb(0x3a2608))
        } else {
            (p.accent, p.on_accent)
        };
        (fill, ink, ink)
    } else {
        (c.sign, c.sign_edge, c.sign_ink)
    };
    let name = path.file_name().unwrap_or(path.as_os_str());
    let font = egui::TextStyle::Button.resolve(&painter.ctx().style());
    let mut job =
        egui::text::LayoutJob::simple_singleline(name.to_string_lossy().into_owned(), font, ink);
    let marker = if staged.is_some() { 13.0 } else { 0.0 };
    job.wrap = egui::text::TextWrapping::truncate_at_width(widest - 16.0 - marker);
    let text = painter.layout_job(job);
    let size = vec2(text.size().x + marker + 16.0, 20.0);
    let mut rect = Rect::from_center_size(center, size);
    // Keep it inside the window.
    let right = painter.clip_rect().right() - 4.0;
    rect = rect.translate(vec2((right - rect.right()).min(0.0), 0.0));
    let post = Rect::from_center_size(center + vec2(0.0, 12.0), vec2(5.0, 12.0));
    painter.rect_filled(post, 0.0, c.sign_edge);
    painter.rect(
        rect,
        5.0,
        fill,
        Stroke::new(1.5, edge),
        egui::StrokeKind::Middle,
    );
    if let Some(staged) = staged {
        let at = pos2(rect.left() + 12.0, rect.center().y);
        if staged {
            painter.circle_filled(at, 4.2, ink);
        } else {
            painter.circle_stroke(at, 3.4, Stroke::new(1.6, ink));
        }
    }
    let at = pos2(
        rect.left() + 8.0 + marker,
        rect.center().y - text.size().y / 2.0,
    );
    painter.galley(at, text, ink);
}

/// Fill the window with soil. The panels are drawn on top of it.
pub fn soil(ctx: &egui::Context, light: bool) {
    let painter = ctx.layer_painter(egui::LayerId::background());
    let rect = ctx.content_rect();
    let mut mesh = Mesh::default();
    for (i, color) in colors(light).soil.into_iter().enumerate() {
        let y = egui::lerp(rect.y_range(), i as f32 / 2.0);
        mesh.colored_vertex(pos2(rect.left(), y), color);
        mesh.colored_vertex(pos2(rect.right(), y), color);
    }
    for i in [0, 2] {
        mesh.add_triangle(i, i + 1, i + 2);
        mesh.add_triangle(i + 1, i + 2, i + 3);
    }
    painter.add(Shape::mesh(mesh));
}

/// Where the main root is at height `y`.
fn root_x(left: f32, y: f32) -> f32 {
    left + 14.0 + 1.6 * (y / 41.0).sin() + 0.9 * (y / 15.0).sin()
}

/// A root along a curve, getting thinner.
fn root(painter: &Painter, points: [Pos2; 4], from: f32, to: f32, color: Color32) {
    const STEPS: usize = 14;
    let curve = egui::epaint::CubicBezierShape::from_points_stroke(
        points,
        false,
        Color32::TRANSPARENT,
        Stroke::NONE,
    );
    let mut last = points[0];
    for step in 1..=STEPS {
        let t = step as f32 / STEPS as f32;
        let next = curve.sample(t);
        let width = egui::lerp(from..=to, t);
        painter.line_segment([last, next], Stroke::new(width, color));
        painter.circle_filled(next, width / 2.0, color);
        last = next;
    }
}

/// The main root down the left of the file list, from the tree above it.
pub fn main_root(ui: &egui::Ui, panel: Rect) {
    let painter = ui.painter_at(panel);
    let bark = theme::palette(true).edge();
    let (left, top) = (panel.left(), panel.top());
    let start = pos2(root_x(left, top + 84.0), top + 84.0);
    let below = vec2(0.0, 1.0);
    root(
        &painter,
        [
            pos2(left + 104.0, top - 8.0),
            pos2(left + 70.0, top + 16.0),
            start - below * 74.0,
            start,
        ],
        30.0,
        8.0,
        bark,
    );
    root(
        &painter,
        [
            pos2(left + 150.0, top - 6.0),
            pos2(left + 190.0, top + 14.0),
            pos2(left + 240.0, top + 8.0),
            pos2(left + 300.0, top + 34.0),
        ],
        20.0,
        1.0,
        bark,
    );
    let end = panel.bottom();
    let mut y = start.y;
    while y < end {
        let next = (y + 9.0).min(end);
        let share = (y - start.y) / (end - start.y).max(1.0);
        let points = [pos2(root_x(left, y), y), pos2(root_x(left, next), next)];
        painter.line_segment(points, Stroke::new(egui::lerp(8.0..=3.0, share), bark));
        y = next;
    }
}

/// A side root to a row of the file list. `from` is where it leaves its
/// parent, or `None` for the main root.
pub fn side_root(painter: &Painter, panel_left: f32, from: Option<f32>, to: Pos2) {
    let bark = theme::palette(true).edge();
    let start = to.y - 9.0;
    let (x, width) = match from {
        Some(x) => (x, 2.2),
        None => (root_x(panel_left, start), 4.0),
    };
    let points = [
        pos2(x, start),
        pos2(x + 1.0, to.y),
        pos2(x + 0.4 * (to.x - x), to.y),
        to,
    ];
    root(painter, points, width, 0.8, bark);
}

/// The plant of a file, small enough for the file list.
pub fn icon(ui: &egui::Ui, painter: &Painter, file: &ChangedFile, center: Pos2, size: f32) {
    let sprite = if file.status.starts_with('D') {
        7
    } else {
        kind(&file.path)
    };
    let icons = if file.staged {
        &sprites::ICONS_OPEN
    } else {
        &sprites::ICONS_BUD
    };
    let mut brush = Brush::new(ui.ctx(), Color32::WHITE);
    brush.sprite(icons[sprite], center, size / 28.0, 0.0);
    brush.paint(painter);
}

/// A sleeping fox in the space left below the file list, if there is enough.
pub fn fox(ui: &egui::Ui, space: Rect, light: bool) {
    let size = art::BURROW.size();
    let scale = (space.width() / size.x).min(1.0);
    if space.height() < size.y * scale + 14.0 || scale < 0.6 {
        return;
    }
    let at = pos2(space.left(), space.bottom() - size.y * scale + 4.0);
    art::scenery(&ui.painter_at(space), light, art::BURROW, at, scale);
}

/// The snail that rides on the scroll bar, creeping along `edge`.
pub fn snail(ui: &egui::Ui, painter: &Painter, edge: Pos2) {
    let mut brush = Brush::new(ui.ctx(), Color32::WHITE);
    brush.sprite(sprites::SNAIL, edge, 0.8, 0.0);
    brush.paint(painter);
}

/// Decorate the margin of a changed line: a vine up along added lines, fallen
/// leaves beside removed ones. `first` and `last` are the ends of the block.
#[allow(clippy::too_many_arguments)]
pub fn margin(
    painter: &Painter,
    row: Rect,
    x: f32,
    zoom: f32,
    added: bool,
    first: bool,
    last: bool,
    line: usize,
) {
    let light = !painter.ctx().style().visuals.dark_mode;
    let mut brush = Brush::new(painter.ctx(), Color32::WHITE);
    if !added {
        for n in 0..2u32 {
            let at = pos2(
                x + (8.0 * n as f32 - 4.0) * zoom,
                egui::lerp(row.y_range(), 0.32 + 0.36 * n as f32),
            );
            let leaf = sprites::FALLEN[(line + n as usize) % 3];
            let angle = TAU * random(line as u32, n);
            brush.sprite(leaf, at, 0.72 * zoom, angle);
        }
        brush.paint(painter);
        return;
    }
    let color = colors(light).vine;
    let top = if first { 4.0 * zoom } else { 0.0 };
    let bottom = if last { 2.0 * zoom } else { 0.0 };
    let (top, bottom) = (row.top() + top, row.bottom() - bottom);
    let at = |t: f32| {
        pos2(
            x + 3.2 * zoom * (TAU * t).sin(),
            egui::lerp(bottom..=top, t),
        )
    };
    let mut points: Vec<Pos2> = (0..=12).map(|n| at(n as f32 / 12.0)).collect();
    if first {
        // A tendril that curls over.
        points.extend((1..=9).map(|n| {
            let t = n as f32 / 9.0;
            let turn = Rot2::from_angle(-PI + 1.6 * PI * t);
            let radius = 3.4 * zoom * (1.0 - 0.45 * t);
            pos2(x + 3.4 * zoom, top) + turn * vec2(radius, 0.0)
        }));
    }
    painter.add(Shape::line(points, Stroke::new(1.7 * zoom, color)));
    if last {
        let mound = Rect::from_center_size(pos2(x, bottom + zoom), vec2(12.0, 2.4) * zoom);
        painter.rect_filled(mound, 1.2 * zoom, colors(light).sign_edge);
    }
    for (n, (t, side)) in [(0.25, 1.0), (0.75, -1.0)].into_iter().enumerate() {
        brush.sprite(sprites::SMALL_LEAF[n], at(t), 0.8 * zoom, side * 0.98);
    }
    brush.paint(painter);
}

/// Whether the garden is chosen, for code that has the settings at hand.
pub fn chosen(viewer: &Viewer) -> bool {
    viewer.settings.look == settings::Look::Garden
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bigger_changes_grow_taller_and_stay_below_the_toolbar() {
        let heights: Vec<f32> = [0, 1, 6, 30, 120, 2000, 90_000]
            .into_iter()
            .map(plant_height)
            .collect();
        assert!(heights.is_sorted());
        assert!(heights[0] >= 30.0);
        assert!(*heights.last().unwrap() < ART_GROUND - 60.0);
    }

    #[test]
    fn a_file_is_always_the_same_flower() {
        let path = Path::new("src/main.rs");
        assert_eq!(kind(path), kind(path));
        let kinds: std::collections::HashSet<_> = (0..60)
            .map(|n| kind(Path::new(&format!("src/file_{n}.rs"))))
            .collect();
        assert_eq!(kinds.len(), HEAD_HEIGHTS.len());
    }

    #[test]
    fn every_plant_has_room_however_many_there_are() {
        for files in [0, 1, 8, 40, 5000] {
            let pitch = pitch(1280.0, files);
            assert!(pitch.is_finite() && pitch > 0.0);
        }
    }
}
