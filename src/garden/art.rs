//! The baked artwork (see `tools/garden_art.py`): loading it and drawing
//! pieces of it.

use super::sprites;
use eframe::egui::{
    self, Color32, Mesh, Pos2, Rect, TextureHandle, TextureOptions, Vec2, emath::Rot2, pos2, vec2,
};
use std::sync::Mutex;

/// Images are baked at this many pixels per point.
#[cfg(test)]
const DENSITY: f32 = 2.0;

/// A piece of the sprite sheet, in points, and the point it is placed by.
#[derive(Clone, Copy)]
pub struct Sprite {
    rect: Rect,
    origin: Vec2,
}

impl Sprite {
    pub const fn new(x: f32, y: f32, w: f32, h: f32, origin_x: f32, origin_y: f32) -> Self {
        Self {
            rect: Rect {
                min: pos2(x, y),
                max: pos2(x + w, y + h),
            },
            origin: vec2(origin_x, origin_y),
        }
    }
}

/// Pieces of the scenery images, in points.
pub const SCENERY: Vec2 = vec2(640.0, 656.0);
pub const HILLS: [Rect; 2] = [area(0.0, 0.0, 640.0, 152.0), area(0.0, 156.0, 640.0, 152.0)];
pub const TURF: [Rect; 2] = [area(0.0, 312.0, 640.0, 50.0), area(0.0, 366.0, 640.0, 50.0)];
pub const TREE: Rect = area(0.0, 420.0, 300.0, 236.0);
pub const BURROW: Rect = area(310.0, 420.0, 290.0, 122.0);

const fn area(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect {
        min: pos2(x, y),
        max: pos2(x + w, y + h),
    }
}

#[derive(Clone, Copy)]
pub enum Image {
    Sprites,
    Day,
    Night,
}

impl Image {
    fn png(self) -> &'static [u8] {
        match self {
            Self::Sprites => include_bytes!("../../assets/garden/sprites.png"),
            Self::Day => include_bytes!("../../assets/garden/day.png"),
            Self::Night => include_bytes!("../../assets/garden/night.png"),
        }
    }

    fn decode(self) -> egui::ColorImage {
        let mut reader = png::Decoder::new(std::io::Cursor::new(self.png()))
            .read_info()
            .expect("bundled artwork is a valid PNG");
        let mut data = vec![
            0;
            reader
                .output_buffer_size()
                .expect("bundled artwork is small")
        ];
        let info = reader
            .next_frame(&mut data)
            .expect("bundled artwork is a valid PNG");
        assert_eq!(info.color_type, png::ColorType::Rgba);
        let size = [info.width as usize, info.height as usize];
        egui::ColorImage::from_rgba_unmultiplied(size, &data[..info.buffer_size()])
    }

    /// The uploaded image; decoded on first use unless [`warm_up`] did it.
    pub fn texture(self, ctx: &egui::Context) -> TextureHandle {
        let id = egui::Id::new(("garden_image", self as usize));
        if let Some(texture) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
            return texture;
        }
        let ready = DECODED
            .lock()
            .ok()
            .and_then(|mut all| all[self as usize].take());
        let image = ready.unwrap_or_else(|| self.decode());
        let options = TextureOptions::LINEAR.with_mipmap_mode(Some(egui::TextureFilter::Linear));
        let texture = ctx.load_texture("garden", image, options);
        ctx.data_mut(|data| data.insert_temp(id, texture.clone()));
        texture
    }
}

static DECODED: Mutex<[Option<egui::ColorImage>; 3]> = Mutex::new([None, None, None]);

/// Decode the images the first frame needs, while the window opens.
pub fn warm_up(light: bool) {
    if let Ok(mut all) = DECODED.lock() {
        for image in [
            Image::Sprites,
            if light { Image::Day } else { Image::Night },
        ] {
            all[image as usize] = Some(image.decode());
        }
    }
}

/// Sprites collected into one mesh, so that they are one draw call.
pub struct Brush {
    mesh: Mesh,
    pub tint: Color32,
}

impl Brush {
    pub fn new(ctx: &egui::Context, tint: Color32) -> Self {
        Self {
            mesh: Mesh::with_texture(Image::Sprites.texture(ctx).id()),
            tint,
        }
    }

    pub fn sprite(&mut self, sprite: Sprite, at: Pos2, scale: f32, angle: f32) {
        self.stretched(sprite, at, Vec2::splat(scale), angle);
    }

    pub fn stretched(&mut self, sprite: Sprite, at: Pos2, scale: Vec2, angle: f32) {
        let turn = Rot2::from_angle(angle);
        let first = self.mesh.vertices.len() as u32;
        let size = sprite.rect.size();
        for corner in [
            vec2(0.0, 0.0),
            vec2(size.x, 0.0),
            vec2(0.0, size.y),
            vec2(size.x, size.y),
        ] {
            let on_sheet = sprite.rect.min + corner;
            self.mesh.vertices.push(egui::epaint::Vertex {
                pos: at + turn * ((corner - sprite.origin) * scale),
                uv: pos2(
                    on_sheet.x / sprites::SHEET[0],
                    on_sheet.y / sprites::SHEET[1],
                ),
                color: self.tint,
            });
        }
        self.mesh.add_triangle(first, first + 1, first + 2);
        self.mesh.add_triangle(first + 1, first + 2, first + 3);
    }

    pub fn paint(self, painter: &egui::Painter) {
        if !self.mesh.is_empty() {
            painter.add(egui::Shape::mesh(self.mesh));
        }
    }
}

/// Draw a piece of the day or night scenery with its top left corner at `at`.
pub fn scenery(painter: &egui::Painter, light: bool, piece: Rect, at: Pos2, scale: f32) {
    let image = if light { Image::Day } else { Image::Night };
    let uv = Rect::from_min_max(
        (piece.min.to_vec2() / SCENERY).to_pos2(),
        (piece.max.to_vec2() / SCENERY).to_pos2(),
    );
    painter.image(
        image.texture(painter.ctx()).id(),
        Rect::from_min_size(at, piece.size() * scale),
        uv,
        Color32::WHITE,
    );
}

/// Repeat a strip of the scenery, given as its halves, across `width`.
pub fn strip(
    painter: &egui::Painter,
    light: bool,
    halves: [Rect; 2],
    left: f32,
    top: f32,
    width: f32,
) {
    let mut x = 0.0;
    for piece in halves.into_iter().cycle() {
        if x >= width {
            break;
        }
        scenery(painter, light, piece, pos2(left + x, top), 1.0);
        x += piece.width();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_artwork_matches_the_sizes_in_the_code() {
        for (image, size) in [
            (Image::Sprites, Vec2::from(sprites::SHEET)),
            (Image::Day, SCENERY),
            (Image::Night, SCENERY),
        ] {
            let pixels = image.decode().size;
            assert_eq!(vec2(pixels[0] as f32, pixels[1] as f32), size * DENSITY);
        }
    }
}
