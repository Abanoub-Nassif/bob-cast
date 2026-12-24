//! Arabic-capable text rendering for egui.
//!
//! egui has no complex-script shaping, so Arabic would come out as disconnected
//! letters in the wrong order. Here every string is split into script runs,
//! shaped with rustybuzz (real Arabic joining) and rasterised with fontdue,
//! then handed to egui as a texture. Results are cached.

use std::collections::HashMap;
use std::sync::Arc;

use fontdue::Font;

pub const FONT_REGULAR: &[u8] = include_bytes!("../assets/fonts/IBMPlexSansArabic-Regular.ttf");
pub const FONT_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/IBMPlexSansArabic-SemiBold.ttf");
pub const FONT_BOLD: &[u8] = include_bytes!("../assets/fonts/IBMPlexSansArabic-Bold.ttf");

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Weight {
    Regular,
    SemiBold,
    Bold,
}

impl Weight {
    fn bytes(self) -> &'static [u8] {
        match self {
            Weight::Regular => FONT_REGULAR,
            Weight::SemiBold => FONT_SEMIBOLD,
            Weight::Bold => FONT_BOLD,
        }
    }
}

pub struct TextBitmap {
    pub width: usize,
    pub height: usize,
    pub rgba: Vec<u8>,
}

pub struct TextEngine {
    fonts: HashMap<u8, Arc<Font>>,
    cache: HashMap<(String, u32, u8, u32), Arc<TextBitmap>>,
}

fn weight_key(w: Weight) -> u8 {
    match w {
        Weight::Regular => 0,
        Weight::SemiBold => 1,
        Weight::Bold => 2,
    }
}

fn is_arabic(c: char) -> bool {
    matches!(c as u32,
        0x0590..=0x05FF | 0x0600..=0x06FF | 0x0750..=0x077F |
        0x08A0..=0x08FF | 0xFB50..=0xFDFF | 0xFE70..=0xFEFF)
}

/// Split into runs of "Arabic" vs "everything else". Spaces and neutral
/// punctuation join the run they follow, which is what our labels need.
fn split_runs(text: &str) -> Vec<(String, bool)> {
    let mut runs: Vec<(String, bool)> = Vec::new();
    for c in text.chars() {
        let rtl = is_arabic(c);
        let neutral = c.is_whitespace() || "·:،,.:×/()[]-–".contains(c);
        match runs.last_mut() {
            Some((s, r)) if neutral || *r == rtl => s.push(c),
            _ => runs.push((c.to_string(), rtl)),
        }
    }
    runs
}

impl TextEngine {
    pub fn new() -> Self {
        let mut fonts = HashMap::new();
        for w in [Weight::Regular, Weight::SemiBold, Weight::Bold] {
            let settings = fontdue::FontSettings {
                scale: 40.0,
                ..Default::default()
            };
            if let Ok(f) = Font::from_bytes(w.bytes(), settings) {
                fonts.insert(weight_key(w), Arc::new(f));
            }
        }
        TextEngine {
            fonts,
            cache: HashMap::new(),
        }
    }

    fn font(&self, w: Weight) -> Option<&Arc<Font>> {
        self.fonts.get(&weight_key(w))
    }

    /// Shape and rasterise one line of text into RGBA.
    pub fn render(
        &mut self,
        text: &str,
        px: f32,
        weight: Weight,
        color: [u8; 4],
    ) -> Arc<TextBitmap> {
        let key = (
            text.to_string(),
            (px * 4.0) as u32,
            weight_key(weight),
            u32::from_be_bytes(color),
        );
        if let Some(hit) = self.cache.get(&key) {
            return hit.clone();
        }
        let bitmap = self.render_uncached(text, px, weight, color);
        let arc = Arc::new(bitmap);
        self.cache.insert(key, arc.clone());
        arc
    }

    fn render_uncached(&self, text: &str, px: f32, weight: Weight, color: [u8; 4]) -> TextBitmap {
        let empty = TextBitmap {
            width: 1,
            height: 1,
            rgba: vec![0, 0, 0, 0],
        };
        if text.is_empty() {
            return empty;
        }
        let Some(font) = self.font(weight) else {
            return empty;
        };
        let Some(face) = rustybuzz::Face::from_slice(weight.bytes(), 0) else {
            return empty;
        };
        let upem = face.units_per_em() as f32;
        let scale = if upem > 0.0 { px / upem } else { 1.0 };
        let ascent = (face.ascender() as f32 * scale).ceil().max(px);
        let descent = (-face.descender() as f32 * scale).ceil();
        let height = (ascent + descent).max(px).ceil() as usize;

        let base_rtl = text.chars().any(is_arabic);
        let runs = split_runs(text);

        // shape each run, remember its width and glyph boxes in local coordinates
        struct ShapedRun {
            width: f32,
            glyphs: Vec<(f32, f32, usize, usize, Vec<u8>)>,
        }
        let mut shaped_runs: Vec<ShapedRun> = Vec::new();
        for (slice, rtl) in &runs {
            let mut buffer = rustybuzz::UnicodeBuffer::new();
            buffer.push_str(slice);
            buffer.guess_segment_properties();
            buffer.set_direction(if *rtl {
                rustybuzz::Direction::RightToLeft
            } else {
                rustybuzz::Direction::LeftToRight
            });
            let shaped = rustybuzz::shape(&face, &[], buffer);
            let mut pen = 0f32;
            let mut glyphs = Vec::new();
            for (info, pos) in shaped
                .glyph_infos()
                .iter()
                .zip(shaped.glyph_positions().iter())
            {
                let (metrics, coverage) = font.rasterize_indexed(info.glyph_id as u16, px);
                let x = pen + pos.x_offset as f32 * scale + metrics.xmin as f32;
                let y = ascent
                    - pos.y_offset as f32 * scale
                    - (metrics.ymin as f32 + metrics.height as f32);
                pen += pos.x_advance as f32 * scale;
                glyphs.push((x, y, metrics.width, metrics.height, coverage));
            }
            shaped_runs.push(ShapedRun {
                width: pen,
                glyphs,
            });
        }

        let total: f32 = shaped_runs.iter().map(|r| r.width).sum();
        let width = total.ceil().max(1.0) as usize;

        // place runs: RTL text starts from the right edge, LTR from the left
        let mut glyphs: Vec<(f32, f32, usize, usize, Vec<u8>)> = Vec::new();
        let mut cursor = if base_rtl { total } else { 0.0 };
        for run in &shaped_runs {
            let offset = if base_rtl { cursor - run.width } else { cursor };
            for (x, y, gw, gh, cov) in &run.glyphs {
                glyphs.push((x + offset, *y, *gw, *gh, cov.clone()));
            }
            if base_rtl {
                cursor -= run.width;
            } else {
                cursor += run.width;
            }
        }

        let mut rgba = vec![0u8; width * height * 4];
        for (x, y, gw, gh, coverage) in glyphs {
            if gw == 0 || gh == 0 {
                continue;
            }
            let ox = x.round() as i32;
            let oy = y.round() as i32;
            for gy in 0..gh {
                for gx in 0..gw {
                    let alpha = coverage[gy * gw + gx] as u32;
                    if alpha == 0 {
                        continue;
                    }
                    let px_x = ox + gx as i32;
                    let px_y = oy + gy as i32;
                    if px_x < 0 || px_y < 0 || px_x as usize >= width || px_y as usize >= height {
                        continue;
                    }
                    let idx = (px_y as usize * width + px_x as usize) * 4;
                    let src_a = alpha as f32 / 255.0;
                    let dst_a = rgba[idx + 3] as f32 / 255.0;
                    let out_a = src_a + dst_a * (1.0 - src_a);
                    if out_a <= 0.0 {
                        continue;
                    }
                    for c in 0..3 {
                        let src = color[c] as f32 / 255.0;
                        let dst = rgba[idx + c] as f32 / 255.0;
                        let out = (src * src_a + dst * dst_a * (1.0 - src_a)) / out_a;
                        rgba[idx + c] = (out * 255.0).round().clamp(0.0, 255.0) as u8;
                    }
                    rgba[idx + 3] = (out_a * 255.0).round().clamp(0.0, 255.0) as u8;
                }
            }
        }

        TextBitmap {
            width,
            height,
            rgba,
        }
    }
}
