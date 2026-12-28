//! The parts around the code, laid out as in Visual Studio: toolbar commands,
//! the document's tab and footer, titles of docked windows and the status bar.

use crate::{
    HunkAction, Prepared, Viewer, actions, current_scroll_key, cursor, file_id, labels, patch,
    set_code_zoom, status_color, theme, view, vim::Pane,
};
use differ::git::Comparison;
use eframe::egui::{self, Align, Color32, Layout, RichText, Sense, vec2};
use std::sync::Arc;

/// Space between the docked windows.
pub const GAP: f32 = 6.0;

/// Least width of the text in the document's tab.
const TAB_WIDTH: f32 = 170.0;

fn dark(ui: &egui::Ui) -> bool {
    ui.visuals().dark_mode
}

/// Why the file cannot be staged or unstaged now, if so.
fn staging_unavailable(viewer: &Viewer, status: &str) -> Option<&'static str> {
    if status == "U" {
        Some("Resolve merge conflicts first")
    } else if viewer.staging_in_progress() {
        Some("Updating staging area…")
    } else if viewer.refresh_error.is_some() {
        Some("Reload the repository before staging")
    } else {
        None
    }
}

/// Keep free what `label` is shorter than `other`, which takes its place at
/// times, so that what comes after the button stays where it is.
fn steady_space(ui: &mut egui::Ui, label: &str, other: &str) {
    let font = egui::TextStyle::Button.resolve(ui.style());
    let width = |label: &str| {
        let ink = Color32::PLACEHOLDER;
        let text = ui.painter().layout_no_wrap(label.into(), font.clone(), ink);
        text.size().x
    };
    let space = width(other) - width(label);
    if space > 0.0 {
        ui.add_space(space);
    }
}

/// Everything that can be done with the selected file, for the toolbar.
pub fn commands(ui: &mut egui::Ui, viewer: &mut Viewer) {
    let Some(c) = viewer.comparison.clone() else {
        return;
    };
    let Some(index) = viewer.selected.filter(|&index| index < c.files.len()) else {
        return;
    };
    let file = &c.files[index];
    let prepared = viewer.cache.get(&index).and_then(|r| r.as_ref().ok());
    let prepared = prepared
        .filter(|prepared| !prepared.diff.rows.is_empty())
        .cloned();
    theme::group_line(ui);
    if c.working_tree {
        let unavailable = staging_unavailable(viewer, &file.status);
        let (label, hunk) = if file.staged {
            ("Unstage file", "Unstage hunk")
        } else {
            ("Stage file", "Stage hunk")
        };
        // Room for the green arrow of Visual Studio's Start button.
        let ink = if unavailable.is_none() {
            ui.visuals().text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let font = egui::TextStyle::Button.resolve(ui.style());
        let mut text = egui::text::LayoutJob::default();
        text.append(label, 14.0, egui::TextFormat::simple(font, ink));
        let button = ui.add_enabled(unavailable.is_none(), egui::Button::new(text));
        let at = button.rect.left_center() + vec2(ui.spacing().button_padding.x + 4.0, 0.0);
        let side = if file.staged { -1.0 } else { 1.0 };
        ui.painter().add(egui::Shape::convex_polygon(
            [vec2(-4.0, -5.0), vec2(4.5, 0.0), vec2(-4.0, 5.0)]
                .map(|p| at + vec2(p.x * side, p.y))
                .to_vec(),
            if unavailable.is_some() {
                ink
            } else {
                status_color(if file.staged { 'M' } else { 'A' }, dark(ui))
            },
            egui::Stroke::NONE,
        ));
        if button
            .on_hover_text("Space")
            .on_disabled_hover_text(unavailable.unwrap_or_default())
            .clicked()
        {
            viewer.toggle_staging(&[index]);
        }
        steady_space(ui, label, "Unstage file");
        let unavailable = viewer
            .hunk_unavailable(file)
            .or_else(|| prepared.is_none().then_some("No changed lines to stage"));
        if ui
            .add_enabled(unavailable.is_none(), egui::Button::new(hunk))
            .on_hover_text("The change the cursor is on, or the first one in view (x)")
            .on_disabled_hover_text(unavailable.unwrap_or_default())
            .clicked()
        {
            viewer.hunk_key = Some(HunkAction::Stage);
        }
        steady_space(ui, hunk, "Unstage hunk");
        theme::group_line(ui);
    }
    for (label, hover, step) in [
        ("↑ Previous", "Previous change (p)", -1),
        ("↓ Next", "Next change (n)", 1),
    ] {
        if ui
            .add_enabled(prepared.is_some(), egui::Button::new(label))
            .on_hover_text(hover)
            .clicked()
        {
            viewer.motions.push(cursor::Motion::Changes(step));
        }
    }
    theme::group_line(ui);
    let settings = &mut viewer.settings;
    let layouts = [(false, "Inline"), (true, "Side by side")];
    theme::segmented(ui, "split", &mut settings.split, &layouts);
    theme::group_line(ui);
    let contexts = [(false, "Changes"), (true, "Full file")];
    theme::segmented(ui, "full", &mut settings.full, &contexts);
    theme::group_line(ui);
    open_and_copy(ui, viewer, &c, index, prepared.as_ref());
}

fn open_and_copy(
    ui: &mut egui::Ui,
    viewer: &mut Viewer,
    c: &Comparison,
    index: usize,
    prepared: Option<&Arc<Prepared>>,
) {
    let file = &c.files[index];
    let exists = std::fs::symlink_metadata(c.repo.join(&file.path)).is_ok();
    let open = ui
        .add_enabled(exists, egui::Button::new("Open"))
        .on_hover_text(format!(
            "Open at the first change with ${} or the default app",
            actions::EDITOR_VARIABLE
        ))
        .on_disabled_hover_text("This file does not exist in the working tree");
    if open.clicked() {
        let line = prepared
            .and_then(|prepared| patch::first_changed_line(&prepared.diff.rows))
            .unwrap_or(1);
        viewer.open_file(c, index, line);
    }
    ui.menu_button("Copy", |ui| {
        if ui
            .add(egui::Button::new("Path").shortcut_text("Ctrl+Shift+C"))
            .clicked()
        {
            ui.ctx().copy_text(file.path.to_string_lossy().into_owned());
            viewer.toasts.info("Copied path");
            ui.close();
        }
        if ui
            .button("Changes as patch")
            .on_hover_text("This file's unified diff, for git apply")
            .clicked()
        {
            viewer.copy_patch(ui.ctx(), c, index);
            ui.close();
        }
        ui.separator();
        for (label, right, done) in [
            ("Old version", false, "Copied old version"),
            ("New version", true, "Copied new version"),
        ] {
            let button = ui
                .add_enabled(prepared.is_some(), egui::Button::new(label))
                .on_hover_text("The whole file's text");
            if let Some(prepared) = prepared.filter(|_| button.clicked()) {
                ui.ctx()
                    .copy_text(view::file_text(&prepared.diff.rows, right));
                viewer.toasts.info(done);
                ui.close();
            }
        }
    });
}

/// Title of a docked window, in colour while the keyboard acts on it.
pub fn title(ui: &mut egui::Ui, text: &str, focused: bool) {
    let p = theme::palette(dark(ui));
    let (fill, ink) = if focused {
        (p.title, p.on_title)
    } else {
        (p.idle_title, p.on_idle_title)
    };
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), 23.0), Sense::hover());
    ui.painter().rect_filled(rect, 0.0, fill);
    let mut inside = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(8.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    inside.add(egui::Label::new(RichText::new(text).color(ink)).truncate());
}

/// What Git says about a file beyond its lines, without what its status tells.
fn notable(summary: &str) -> Vec<&str> {
    let told = ["new file mode 100644", "deleted file mode "];
    summary
        .lines()
        .filter(|line| !told.iter().any(|told| line.starts_with(told)))
        .collect()
}

/// The tab of the file shown, with its folder and what is special after it.
pub fn document_tab(ui: &mut egui::Ui, viewer: &Viewer, c: &Comparison, index: usize) {
    let p = theme::palette(dark(ui));
    let (fill, ink) = if viewer.vim.pane == Pane::Diff {
        (p.title, p.on_title)
    } else {
        (p.idle_title, p.on_idle_title)
    };
    let file = &c.files[index];
    let name = file.path.file_name().unwrap_or(file.path.as_os_str());
    let full_path = file.path.to_string_lossy();
    // Without lines, it is shown in their place.
    let summary = viewer
        .cache
        .get(&index)
        .and_then(|result| result.as_ref().ok())
        .filter(|prepared| !prepared.diff.rows.is_empty())
        .and_then(|prepared| prepared.diff.summary.as_deref());
    let mut hover = match (c.working_tree, file.staged) {
        (false, _) => full_path.to_string(),
        (true, true) => format!("{full_path}\nStaged: HEAD → index"),
        (true, false) => format!("{full_path}\nUnstaged: index → working tree"),
    };
    if let Some(summary) = summary {
        hover = format!("{hover}\n{summary}");
    }
    ui.spacing_mut().item_spacing = vec2(10.0, 0.0);
    // Most names fit, so that the folder stays in place from file to file.
    let tab_width = TAB_WIDTH.min(ui.available_width() / 3.0);
    let row = ui
        .horizontal(|ui| {
            egui::Frame::new()
                .fill(fill)
                .inner_margin(egui::Margin::symmetric(10, 2))
                .show(ui, |ui| {
                    ui.set_min_height(19.0);
                    ui.set_min_width(tab_width);
                    let name = format!("Diff - {}", name.to_string_lossy());
                    ui.add(egui::Label::new(RichText::new(name).color(ink)).truncate())
                        .on_hover_text(&hover);
                });
            let mut about = Vec::new();
            if let Some(parent) = file.path.parent().filter(|p| !p.as_os_str().is_empty()) {
                about.push(format!("{}/", parent.to_string_lossy()));
            }
            about.extend(labels::status_chip(file));
            let notable = summary.map(notable).unwrap_or_default();
            if !notable.is_empty() {
                about.push(notable.join(", "));
            }
            let about = RichText::new(about.join("   ")).color(p.on_window);
            ui.add(egui::Label::new(about).truncate())
                .on_hover_text(hover);
        })
        .response;
    let line = egui::Rect::from_x_y_ranges(
        ui.max_rect().x_range(),
        row.rect.bottom()..=row.rect.bottom() + 2.0,
    );
    ui.painter().rect_filled(line, 0.0, fill);
    ui.add_space(2.0);
}

/// Below the code: zoom, line counts and the cursor's line.
pub fn document_footer(ui: &mut egui::Ui, viewer: &mut Viewer, c: &Comparison, index: usize) {
    let prepared = viewer.cache.get(&index).and_then(|r| r.as_ref().ok());
    let counts = prepared.map(|p| patch::change_counts(&p.diff.rows));
    let line = prepared
        .zip(viewer.cursors.get(&file_id(c, index)))
        .and_then(|(prepared, cursor)| prepared.diff.rows.get(cursor.line))
        .and_then(|row| row.new.or(row.old));
    let height = ui.spacing().interact_size.y;
    ui.style_mut().wrap_mode = Some(egui::TextWrapMode::Extend);
    ui.horizontal(|ui| {
        ui.set_min_height(height);
        ui.scope(|ui| {
            theme::field_buttons(ui);
            let zoom = viewer.settings.code_zoom;
            ui.menu_button(format!("{:.0} %  ⏷", zoom * 100.0), |ui| {
                for percent in [200, 150, 125, 100, 90, 80, 70, 60, 50] {
                    let value = percent as f32 / 100.0;
                    let chosen = (zoom - value).abs() < 0.005;
                    if ui
                        .selectable_label(chosen, format!("{percent} %"))
                        .clicked()
                    {
                        let key = current_scroll_key(viewer);
                        set_code_zoom(viewer, value, key);
                        ui.close();
                    }
                }
            })
            .response
            .on_hover_text("Code zoom (Ctrl+= / Ctrl+−)");
        });
        if let Some((added, removed)) = counts.filter(|(a, r)| a + r > 0) {
            let dark = dark(ui);
            ui.label(RichText::new(format!("−{removed}")).color(status_color('D', dark)))
                .on_hover_text(format!("{removed} removed lines"));
            ui.label(RichText::new(format!("+{added}")).color(status_color('A', dark)))
                .on_hover_text(format!("{added} added lines"));
        }
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(line) = line {
                ui.label(format!("Ln: {line}"));
            }
        });
    });
}

/// What is going on, what is compared and how much is staged.
pub fn status_bar(ui: &mut egui::Ui, viewer: &Viewer) {
    let ink = theme::palette(dark(ui)).on_bar;
    let label = |ui: &mut egui::Ui, text: &str, color: Color32| {
        ui.add(egui::Label::new(RichText::new(text).color(color)).truncate())
    };
    let state = if viewer.staging_in_progress() {
        "Staging…"
    } else if viewer.loading {
        "Loading…"
    } else if viewer.refresh_error.is_some() {
        "Auto-refresh failed"
    } else {
        "Ready"
    };
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 20.0;
        label(ui, state, ink);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if let Some(c) = viewer.comparison.as_ref() {
                let text = if c.working_tree {
                    let staged = c.files.iter().filter(|file| file.staged).count();
                    format!("{staged} staged, {} unstaged", c.files.len() - staged)
                } else if c.files.len() == 1 {
                    "1 change".to_owned()
                } else {
                    format!("{} changes", c.files.len())
                };
                label(ui, &text, ink);
            }
            if let Some(line) = viewer.comparison_line() {
                // The short form says more than the beginning of the long one.
                let font = egui::TextStyle::Body.resolve(ui.style());
                let long = ui
                    .painter()
                    .layout_no_wrap(line.clone(), font, ink)
                    .size()
                    .x;
                let short = viewer
                    .comparison_line_short()
                    .filter(|_| long > ui.available_width());
                label(ui, short.as_deref().unwrap_or(&line), ink).on_hover_text(line);
            }
        });
    });
}
