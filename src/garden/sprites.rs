//! Where each sprite is in `sprites.png`. Written by `tools/garden_art.py`.

use super::art::Sprite;

pub const SHEET: [f32; 2] = [620.0, 330.0];
pub const HEADS_BUD: [Sprite; 7] = [
    Sprite::new(0.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(68.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(136.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(204.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(272.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(340.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(408.0, 0.0, 64.0, 86.0, 32.0, 58.0),
];
pub const HEADS_OPEN: [Sprite; 7] = [
    Sprite::new(476.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(544.0, 0.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(0.0, 90.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(68.0, 90.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(136.0, 90.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(204.0, 90.0, 64.0, 86.0, 32.0, 58.0),
    Sprite::new(272.0, 90.0, 64.0, 86.0, 32.0, 58.0),
];
pub const ICONS_BUD: [Sprite; 8] = [
    Sprite::new(340.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(372.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(404.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(436.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(468.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(500.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(532.0, 90.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(564.0, 90.0, 28.0, 28.0, 14.0, 14.0),
];
pub const ICONS_OPEN: [Sprite; 8] = [
    Sprite::new(0.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(32.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(64.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(96.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(128.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(160.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(192.0, 180.0, 28.0, 28.0, 14.0, 14.0),
    Sprite::new(224.0, 180.0, 28.0, 28.0, 14.0, 14.0),
];
pub const LEAF: [Sprite; 2] = [
    Sprite::new(256.0, 180.0, 18.0, 27.0, 9.0, 25.0),
    Sprite::new(278.0, 180.0, 18.0, 27.0, 9.0, 25.0),
];
pub const STRAP: [Sprite; 2] = [
    Sprite::new(300.0, 180.0, 18.0, 37.0, 9.0, 35.0),
    Sprite::new(322.0, 180.0, 18.0, 37.0, 9.0, 35.0),
];
pub const SMALL_LEAF: [Sprite; 2] = [
    Sprite::new(344.0, 180.0, 18.0, 14.0, 9.0, 12.0),
    Sprite::new(366.0, 180.0, 18.0, 14.0, 9.0, 12.0),
];
pub const PALM: Sprite = Sprite::new(388.0, 180.0, 26.0, 26.0, 13.0, 13.0);
pub const FALLEN: [Sprite; 3] = [
    Sprite::new(418.0, 180.0, 20.0, 14.0, 10.0, 7.0),
    Sprite::new(442.0, 180.0, 20.0, 14.0, 10.0, 7.0),
    Sprite::new(466.0, 180.0, 20.0, 14.0, 10.0, 7.0),
];
pub const WILTED: Sprite = Sprite::new(490.0, 180.0, 68.0, 74.0, 26.0, 68.0);
pub const STUMP: Sprite = Sprite::new(562.0, 180.0, 49.0, 42.0, 24.0, 32.0);
pub const BEE: Sprite = Sprite::new(0.0, 258.0, 42.0, 40.0, 22.0, 22.0);
pub const BUTTERFLY: Sprite = Sprite::new(46.0, 258.0, 44.0, 36.0, 22.0, 18.0);
pub const SNAIL: Sprite = Sprite::new(94.0, 258.0, 35.0, 60.0, 32.0, 30.0);
pub const CLOUD: Sprite = Sprite::new(133.0, 258.0, 114.0, 46.0, 60.0, 30.0);
pub const SUN: Sprite = Sprite::new(251.0, 258.0, 54.0, 54.0, 27.0, 27.0);
pub const MOON: Sprite = Sprite::new(309.0, 258.0, 58.0, 58.0, 29.0, 29.0);
