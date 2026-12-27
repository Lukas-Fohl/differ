//! Dismissible notifications stacked in the bottom-right corner.
//!
//! Info toasts expire after [`INFO_LIFETIME`]; errors stay until dismissed.
//! Background threads can report through [`Toasts::sender`].

use eframe::egui;
use std::{
    collections::HashMap,
    sync::mpsc,
    time::{Duration, Instant},
};

pub const INFO_LIFETIME: Duration = Duration::from_secs(6);
const MAX_TOASTS: usize = 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Info,
    Error,
}

/// Something a toast button asks the application to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    RetryRefresh,
}

/// User interaction with a toast, returned from [`Toasts::show`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Event {
    /// A toast created by [`Toasts::sync`] with this key was dismissed.
    Dismissed(&'static str),
    Action(Action),
}

struct Toast {
    id: u64,
    kind: Kind,
    text: String,
    created: Instant,
    key: Option<&'static str>,
    button: Option<(&'static str, Action)>,
}

pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
    synced: HashMap<&'static str, String>,
    sender: mpsc::Sender<(Kind, String)>,
    receiver: mpsc::Receiver<(Kind, String)>,
}

impl Default for Toasts {
    fn default() -> Self {
        let (sender, receiver) = mpsc::channel();
        Self {
            items: Vec::new(),
            next_id: 0,
            synced: HashMap::new(),
            sender,
            receiver,
        }
    }
}

impl Toasts {
    /// A brief confirmation that disappears on its own.
    pub fn info(&mut self, text: impl Into<String>) {
        let text = text.into();
        // Repeating the same confirmation restarts it instead of stacking.
        self.items
            .retain(|toast| !(toast.kind == Kind::Info && toast.text == text));
        self.push(Kind::Info, text, None, None);
    }

    /// An error that stays until dismissed.
    pub fn error(&mut self, text: impl Into<String>) {
        self.push(Kind::Error, text.into(), None, None);
    }

    /// A channel for reporting from other threads; messages appear on the next frame.
    pub fn sender(&self) -> mpsc::Sender<(Kind, String)> {
        self.sender.clone()
    }

    /// Mirror an error field as a keyed error toast. A new value replaces the
    /// toast; `None` removes it. Dismissing hides a value until it changes.
    pub fn sync(
        &mut self,
        key: &'static str,
        value: Option<String>,
        button: Option<(&'static str, Action)>,
    ) {
        match value {
            None => {
                if self.synced.remove(key).is_some() {
                    self.items.retain(|toast| toast.key != Some(key));
                }
            }
            Some(value) if self.synced.get(key) != Some(&value) => {
                self.items.retain(|toast| toast.key != Some(key));
                self.synced.insert(key, value.clone());
                self.push(Kind::Error, value, Some(key), button);
            }
            Some(_) => {}
        }
    }

    fn push(
        &mut self,
        kind: Kind,
        text: String,
        key: Option<&'static str>,
        button: Option<(&'static str, Action)>,
    ) {
        self.next_id += 1;
        self.items.push(Toast {
            id: self.next_id,
            kind,
            text,
            created: Instant::now(),
            key,
            button,
        });
        if self.items.len() > MAX_TOASTS {
            // Drop the oldest info first; errors only when nothing else is left.
            let index = self
                .items
                .iter()
                .position(|toast| toast.kind == Kind::Info)
                .unwrap_or(0);
            self.items.remove(index);
        }
    }

    /// Receive messages from other threads and drop expired info toasts.
    /// Returns how long until the next one expires.
    pub fn update(&mut self, now: Instant) -> Option<Duration> {
        while let Ok((kind, text)) = self.receiver.try_recv() {
            match kind {
                Kind::Info => self.info(text),
                Kind::Error => self.error(text),
            }
        }
        self.items.retain(|toast| {
            toast.kind == Kind::Error || now.duration_since(toast.created) < INFO_LIFETIME
        });
        self.items
            .iter()
            .filter(|toast| toast.kind == Kind::Info)
            .map(|toast| INFO_LIFETIME.saturating_sub(now.duration_since(toast.created)))
            .min()
    }

    #[cfg(test)]
    fn texts(&self) -> Vec<&str> {
        self.items.iter().map(|toast| toast.text.as_str()).collect()
    }

    fn dismiss(&mut self, id: u64) -> Option<Event> {
        let index = self.items.iter().position(|toast| toast.id == id)?;
        self.items.remove(index).key.map(Event::Dismissed)
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Vec<Event> {
        let mut events = Vec::new();
        if let Some(wait) = self.update(Instant::now()) {
            ctx.request_repaint_after(wait);
        }
        if self.items.is_empty() {
            return events;
        }
        let mut dismissed = Vec::new();
        // Over the code, clear of the file list and the status bar.
        let files = egui::containers::panel::PanelState::load(ctx, egui::Id::new("files"));
        let right = files.map_or(0.0, |panel| panel.rect.width());
        egui::Area::new(egui::Id::new("toasts"))
            .anchor(egui::Align2::RIGHT_BOTTOM, egui::vec2(-right - 24.0, -64.0))
            .order(egui::Order::Foreground)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_max_width(360.0);
                for toast in &self.items {
                    let visuals = ui.visuals();
                    let stroke = match toast.kind {
                        Kind::Error => egui::Stroke::new(1.0, visuals.error_fg_color),
                        Kind::Info => visuals.window_stroke,
                    };
                    egui::Frame::popup(ui.style())
                        .stroke(stroke)
                        .inner_margin(egui::Margin::symmetric(10, 6))
                        .show(ui, |ui| {
                            ui.set_max_width(340.0);
                            ui.horizontal(|ui| {
                                ui.with_layout(
                                    egui::Layout::right_to_left(egui::Align::Min),
                                    |ui| {
                                        if ui.small_button("×").on_hover_text("Dismiss").clicked()
                                        {
                                            dismissed.push(toast.id);
                                        }
                                        if let Some((label, action)) = toast.button {
                                            // Keep the toast: a synced error clears
                                            // itself once the action succeeds.
                                            if ui.small_button(label).clicked() {
                                                events.push(Event::Action(action));
                                            }
                                        }
                                        ui.with_layout(
                                            egui::Layout::left_to_right(egui::Align::Min)
                                                .with_main_wrap(true),
                                            |ui| {
                                                let text = egui::RichText::new(&toast.text);
                                                ui.label(match toast.kind {
                                                    Kind::Error => {
                                                        text.color(ui.visuals().error_fg_color)
                                                    }
                                                    Kind::Info => text,
                                                });
                                            },
                                        );
                                    },
                                );
                            });
                        });
                    ui.add_space(6.0);
                }
            });
        for id in dismissed {
            events.extend(self.dismiss(id));
        }
        events
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_expires_but_errors_persist_until_dismissed() {
        let mut toasts = Toasts::default();
        toasts.info("Copied");
        toasts.error("Failed");
        toasts.info("Copied");
        assert_eq!(toasts.texts(), ["Failed", "Copied"]);
        let wait = toasts.update(Instant::now()).unwrap();
        assert!(wait <= INFO_LIFETIME);
        toasts.update(Instant::now() + INFO_LIFETIME + Duration::from_secs(1));
        assert_eq!(toasts.texts(), ["Failed"]);
        let id = toasts.items[0].id;
        assert_eq!(toasts.dismiss(id), None);
        assert!(toasts.texts().is_empty());
    }

    #[test]
    fn synced_errors_follow_their_field_and_respect_dismissal() {
        let mut toasts = Toasts::default();
        let retry = Some(("Retry", Action::RetryRefresh));
        toasts.sync("refresh", Some("offline".into()), retry);
        toasts.sync("refresh", Some("offline".into()), retry);
        assert_eq!(toasts.texts(), ["offline"]);
        let id = toasts.items[0].id;
        assert_eq!(toasts.dismiss(id), Some(Event::Dismissed("refresh")));
        toasts.sync("refresh", Some("offline".into()), retry);
        assert!(toasts.texts().is_empty());
        toasts.sync("refresh", Some("still offline".into()), retry);
        assert_eq!(toasts.texts(), ["still offline"]);
        toasts.sync("refresh", None, retry);
        assert!(toasts.texts().is_empty());
    }

    #[test]
    fn background_messages_and_overflow() {
        let mut toasts = Toasts::default();
        toasts
            .sender()
            .send((Kind::Error, "editor".into()))
            .unwrap();
        toasts.update(Instant::now());
        assert_eq!(toasts.texts(), ["editor"]);
        for n in 0..MAX_TOASTS {
            toasts.info(format!("info {n}"));
        }
        assert_eq!(toasts.items.len(), MAX_TOASTS);
        assert_eq!(toasts.texts()[0], "editor");
    }
}
