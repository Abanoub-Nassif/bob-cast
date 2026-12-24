// Renders one string big so glyph placement can be inspected.
#[path = "../text.rs"]
mod text;

use std::io::Write;

fn main() {
    let mut engine = text::TextEngine::new();
    let s = std::env::args().nth(1).unwrap_or_else(|| "بث الشاشة".to_string());
    let px: f32 = std::env::args()
        .nth(2)
        .and_then(|v| v.parse().ok())
        .unwrap_or(64.0);
    let bmp = engine.render(&s, px, text::Weight::Bold, [245, 247, 250, 255]);
    let mut out = Vec::new();
    for row in 0..bmp.height {
        for col in 0..bmp.width {
            let idx = (row * bmp.width + col) * 4;
            let a = bmp.rgba[idx + 3] as f32 / 255.0;
            let r = (bmp.rgba[idx] as f32 * a + 9.0 * (1.0 - a)) as u8;
            let g = (bmp.rgba[idx + 1] as f32 * a + 13.0 * (1.0 - a)) as u8;
            let b = (bmp.rgba[idx + 2] as f32 * a + 20.0 * (1.0 - a)) as u8;
            out.extend_from_slice(&[r, g, b]);
        }
    }
    let mut f = std::fs::File::create("/tmp/bob-cast-dev-one.ppm").unwrap();
    write!(f, "P6\n{} {}\n255\n", bmp.width, bmp.height).unwrap();
    f.write_all(&out).unwrap();
    println!("/tmp/bob-cast-dev-one.ppm {}x{}", bmp.width, bmp.height);
}
