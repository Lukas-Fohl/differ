//! Loads file diffs on a thread of their own, so that a click never waits for
//! a repository refresh. The latest request goes first and prefetches last.

use crate::{Event, Events, Prepared};
use differ::git::{self, Comparison};
use std::{
    sync::{
        Arc,
        atomic::{AtomicU64, Ordering},
        mpsc,
    },
    thread,
    time::Duration,
};

/// Waiting requests beyond this are dropped, oldest first, e.g. while an
/// arrow key is held down.
const MAX_WAITING: usize = 6;
/// How long a finished diff waits for the colours of its first lines, so
/// files usually do not flash up plain first. Less than one frame.
const COLOR_WAIT: Duration = Duration::from_millis(12);

pub struct Load {
    pub generation: u64,
    pub index: usize,
    pub comparison: Arc<Comparison>,
    pub options: git::LoadOptions,
    /// Not on screen yet: only load it when nothing else is waiting.
    pub prefetch: bool,
}

/// Remove the most urgent request from `waiting` (in order of arrival).
fn take_next(waiting: &mut Vec<Load>) -> Option<Load> {
    match waiting.iter().rposition(|load| !load.prefetch) {
        Some(index) => Some(waiting.remove(index)),
        // Prefetches come nearest neighbour first.
        None => (!waiting.is_empty()).then(|| waiting.remove(0)),
    }
}

pub fn start(events: Events, latest_generation: Arc<AtomicU64>) -> mpsc::Sender<Load> {
    let (sender, receiver) = mpsc::channel::<Load>();
    thread::spawn(move || {
        let mut waiting = Vec::new();
        loop {
            if waiting.is_empty() {
                match receiver.recv() {
                    Ok(load) => waiting.push(load),
                    Err(_) => return,
                }
            }
            waiting.extend(receiver.try_iter());
            let latest = latest_generation.load(Ordering::Relaxed);
            waiting.retain(|load| load.generation == latest);
            let Some(load) = take_next(&mut waiting) else {
                continue;
            };
            while waiting.len() > MAX_WAITING {
                let dropped = waiting.remove(0);
                events.send(Event::FileSkipped(dropped.generation, dropped.index));
            }
            let result =
                git::load_file_with(&load.comparison, load.index, load.options).map(|diff| {
                    let prepared = Arc::new(Prepared::new(diff));
                    let path = &load.comparison.files[load.index].path;
                    let first_colors = prepared.decorate_in_background(path);
                    if !load.prefetch {
                        let _ = first_colors.recv_timeout(COLOR_WAIT);
                    }
                    prepared
                });
            events.send(Event::File(load.generation, load.index, result));
        }
    });
    sender
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_latest_click_goes_first_and_prefetches_last() {
        let comparison = Arc::new(Comparison {
            repo: "/nonexistent".into(),
            old: String::new(),
            new: String::new(),
            label: String::new(),
            working_tree: true,
            files: Vec::new(),
        });
        let mut waiting: Vec<Load> = [(1, false), (2, true), (3, true), (4, false)]
            .into_iter()
            .map(|(index, prefetch)| Load {
                generation: 0,
                index,
                comparison: comparison.clone(),
                options: git::LoadOptions::default(),
                prefetch,
            })
            .collect();
        let order: Vec<_> = std::iter::from_fn(|| take_next(&mut waiting))
            .map(|load| load.index)
            .collect();
        assert_eq!(order, [4, 1, 2, 3]);
    }
}
