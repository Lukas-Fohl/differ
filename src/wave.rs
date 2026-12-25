//! The changeset as a recording: every changed file is a pulse, additions
//! above the centre line and deletions below it. Click a pulse to open it.

use crate::{Viewer, keys, theme};
use bevy_egui::egui::{self, Rect, pos2, vec2};
use differ::git::{Comparison, DiffStat};

/// Distance between the strokes a pulse is drawn with.
const PITCH: f32 = 4.0;
const GROUP_GAP: f32 = 22.0;
const LABEL_HEIGHT: f32 = 16.0;
pub const HEIGHT: f32 = 84.0;

#[derive(Clone, Copy, Debug, PartialEq)]
struct Pulse {
    index: usize,
    left: f32,
    right: f32,
}

fn lines(stat: Option<DiffStat>) -> (u32, u32) {
    match stat {
        Some(DiffStat::Lines { added, removed }) => (added, removed),
        _ => (0, 0),
    }
}

/// Divide `width` among the files of each group. A file's share grows with
/// the square root of its changed lines, so one huge file cannot crowd out
/// the rest; every file keeps a minimum share while there is room for it.
fn arrange(groups: &[Vec<(usize, u32)>], width: f32) -> Vec<Vec<Pulse>> {
    let count: usize = groups.iter().map(Vec::len).sum();
    if count == 0 {
        return groups.iter().map(|_| Vec::new()).collect();
    }
    let shown = groups.iter().filter(|group| !group.is_empty()).count();
    let gaps = GROUP_GAP * shown.saturating_sub(1) as f32;
    let available = (width - gaps).max(1.0);
    let least = (4.0 * PITCH).min(available / count as f32);
    let spare = available - least * count as f32;
    let weight = |lines: u32| (lines as f32 + 1.0).sqrt();
    let total: f32 = groups.iter().flatten().map(|(_, n)| weight(*n)).sum();
    let mut x = 0.0;
    groups
        .iter()
        .map(|group| {
            let pulses = group
                .iter()
                .map(|&(index, n)| {
                    let left = x;
                    x += least + spare * weight(n) / total;
                    Pulse {
                        index,
                        left,
                        right: x,
                    }
                })
                .collect();
            if !group.is_empty() {
                x += GROUP_GAP;
            }
            pulses
        })
        .collect()
}

/// Height of a pulse as a share of the tallest possible one.
fn loudness(lines: u32, loudest: u32) -> f32 {
    if lines == 0 {
        return 0.0;
    }
    let level = (lines as f32 + 1.0).ln() / (loudest as f32 + 1.0).ln().max(f32::EPSILON);
    level.clamp(0.12, 1.0)
}

pub fn show(ui: &mut egui::Ui, viewer: &mut Viewer, c: &Comparison) {
    let group = |tree: &crate::Tree| -> Vec<(usize, u32)> {
        tree.ordered_indices()
            .into_iter()
            .map(|index| {
                let (added, removed) = lines(c.files[index].stat);
                (index, added.saturating_add(removed))
            })
            .collect()
    };
    let (groups, titles) = if c.working_tree {
        (
            vec![group(&viewer.staged_tree), group(&viewer.tree)],
            ["Staged", "Unstaged"],
        )
    } else {
        (vec![group(&viewer.tree)], ["", ""])
    };
    let (rect, response) = ui.allocate_exact_size(
        vec2(ui.available_width(), HEIGHT),
        egui::Sense::click_and_drag(),
    );
    let arranged = arrange(&groups, rect.width());
    let p = theme::palette(ui.visuals().dark_mode);
    let weak = ui.visuals().weak_text_color();
    let painter = ui.painter().with_clip_rect(rect);
    let wave = rect.with_min_y(rect.top() + if c.working_tree { LABEL_HEIGHT } else { 4.0 });
    let middle = wave.center().y;
    let reach = wave.height() / 2.0 - 4.0;
    let loudest = c
        .files
        .iter()
        .map(|file| lines(file.stat))
        .map(|(added, removed)| added.max(removed))
        .max()
        .unwrap_or(0)
        .max(12);

    // The label above a group is dropped when the group is too narrow for it.
    let font = egui::TextStyle::Small.resolve(ui.style());
    for (pulses, title) in arranged.iter().zip(titles) {
        let (Some(first), Some(last)) = (pulses.first(), pulses.last()) else {
            continue;
        };
        let span = rect.left() + first.left..=rect.left() + last.right;
        painter.hline(
            span.clone(),
            middle,
            egui::Stroke::new(1.0, weak.gamma_multiply(0.35)),
        );
        if title.is_empty() {
            continue;
        }
        let galley = painter.layout_no_wrap(title.to_owned(), font.clone(), weak);
        if galley.size().x <= span.end() - span.start() {
            painter.galley(pos2(*span.start(), rect.top()), galley, weak);
        }
    }

    let pulses: Vec<Pulse> = arranged.into_iter().flatten().collect();
    let hovered = response.hover_pos().and_then(|pointer| {
        let x = pointer.x - rect.left();
        pulses
            .iter()
            .find(|pulse| (pulse.left..pulse.right).contains(&x))
            .copied()
    });
    // One stroke per pitch, whatever the number of files, so a changeset of
    // thousands costs no more to draw than a small one.
    let mut at = 0;
    let mut x = PITCH / 2.0;
    while x < rect.width() && !pulses.is_empty() {
        while at + 1 < pulses.len() && pulses[at].right <= x {
            at += 1;
        }
        let pulse = pulses[at];
        let here = x;
        x += PITCH;
        if here < pulse.left || here > pulse.right {
            continue;
        }
        let file = &c.files[pulse.index];
        // Strokes swell towards the middle of their file's pulse.
        let phase = (here - pulse.left) / (pulse.right - pulse.left).max(PITCH);
        let swell = 0.25 + 0.75 * (phase * std::f32::consts::PI).sin().max(0.0);
        let lit = viewer.selected == Some(pulse.index)
            || hovered.is_some_and(|hover| hover.index == pulse.index);
        let strength = if lit { 1.0 } else { 0.5 };
        let (added, removed) = lines(file.stat);
        let up = loudness(added, loudest) * swell * reach;
        let down = loudness(removed, loudest) * swell * reach;
        let screen = rect.left() + here;
        if up + down == 0.0 {
            painter.circle_filled(pos2(screen, middle), 1.2, weak.gamma_multiply(strength));
        }
        for (color, top, bottom) in [
            (p.added, middle - 1.0 - up, middle - 1.0),
            (p.removed, middle + 1.0, middle + 1.0 + down),
        ] {
            if bottom - top > 0.5 {
                painter.rect_filled(
                    Rect::from_x_y_ranges(screen - 1.2..=screen + 1.2, top..=bottom),
                    1.2,
                    color.gamma_multiply(strength),
                );
            }
        }
    }

    if let Some(pulse) = pulses
        .iter()
        .find(|pulse| Some(pulse.index) == viewer.selected)
    {
        let time = 0.22;
        let id = response.id;
        let left = ui
            .ctx()
            .animate_value_with_time(id.with("left"), pulse.left, time);
        let right = ui
            .ctx()
            .animate_value_with_time(id.with("right"), pulse.right, time);
        let head = Rect::from_x_y_ranges(
            rect.left() + left..=rect.left() + right,
            rect.bottom() - 3.0..=rect.bottom(),
        );
        painter.rect_filled(
            head.with_min_y(wave.top()),
            6.0,
            p.accent.gamma_multiply(0.09),
        );
        painter.rect_filled(head, 1.5, p.accent);
    }

    if let Some(pulse) = hovered {
        let file = &c.files[pulse.index];
        response
            .clone()
            .on_hover_cursor(egui::CursorIcon::PointingHand)
            .on_hover_ui_at_pointer(|ui| {
                ui.label(file.path.to_string_lossy());
                match file.stat {
                    Some(DiffStat::Lines { added, removed }) => {
                        ui.horizontal(|ui| {
                            ui.colored_label(p.added, format!("+{added}"));
                            ui.colored_label(p.removed, format!("−{removed}"));
                        });
                    }
                    Some(DiffStat::Binary) => {
                        ui.weak("Binary file");
                    }
                    None => {}
                }
            });
        // Dragging scrubs through the files.
        if response.is_pointer_button_down_on() && viewer.selected != Some(pulse.index) {
            viewer.selected = Some(pulse.index);
            keys::reveal_next_frame(ui.ctx());
        }
    }
}

/// The waveform of an empty changeset: a flat line, for the empty state.
pub fn silence(ui: &mut egui::Ui) {
    let (rect, _) = ui.allocate_exact_size(
        vec2(ui.available_width().min(220.0), 28.0),
        egui::Sense::hover(),
    );
    let p = theme::palette(ui.visuals().dark_mode);
    let strokes = (rect.width() / PITCH) as usize;
    for i in 0..strokes {
        let phase = i as f32 / strokes as f32;
        let near = 1.0 - (phase * 2.0 - 1.0).abs();
        for (color, side) in [(p.added, -1.0), (p.removed, 1.0)] {
            let center = pos2(
                rect.left() + (i as f32 + 0.5) * PITCH,
                rect.center().y + side * 2.5,
            );
            ui.painter()
                .circle_filled(center, 1.2, color.gamma_multiply(0.15 + 0.85 * near));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pulses_fill_the_width_in_order_without_overlap() {
        let groups = vec![vec![(0, 5), (1, 0)], vec![(2, 4000), (3, 1)]];
        let arranged = arrange(&groups, 400.0);
        let pulses: Vec<_> = arranged.iter().flatten().collect();
        assert_eq!(pulses[0].left, 0.0);
        assert!((pulses[3].right - 400.0).abs() < 0.01);
        for pair in pulses.windows(2) {
            assert!(pair[0].right <= pair[1].left + 0.01);
        }
        assert!((pulses[2].left - pulses[1].right - GROUP_GAP).abs() < 0.01);
        assert!(pulses.iter().all(|p| p.right - p.left >= 4.0 * PITCH));
    }

    #[test]
    fn many_files_and_empty_groups_still_fit() {
        let many = vec![Vec::new(), (0..5000).map(|i| (i, 3)).collect()];
        let arranged = arrange(&many, 300.0);
        assert!(arranged[0].is_empty());
        assert!((arranged[1].last().unwrap().right - 300.0).abs() < 1.0);
        assert!(arrange(&[Vec::new()], 300.0)[0].is_empty());
    }

    #[test]
    fn loudness_is_bounded_and_grows() {
        assert_eq!(loudness(0, 100), 0.0);
        assert_eq!(loudness(100, 100), 1.0);
        assert!(loudness(1, 100_000) > 0.0);
        assert!(loudness(10, 100) < loudness(50, 100));
    }
}
