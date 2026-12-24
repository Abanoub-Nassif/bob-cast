// Renders Arabic samples to PPM files so the shaping can be checked by eye.
#[path = "../text.rs"]
mod text;

use std::io::Write;

fn main() {
    let mut engine = text::TextEngine::new();
    let samples: [(&str, f32, text::Weight); 6] = [
        ("بث الشاشة", 44.0, text::Weight::Bold),
        ("مستني موبايلك", 32.0, text::Weight::Bold),
        ("افتح بث الشاشة من موبايلك واختار الكمبيوتر ده", 20.0, text::Weight::Regular),
        ("جاري الاتصال", 32.0, text::Weight::SemiBold),
        ("الجودة: عالية", 20.0, text::Weight::Regular),
        ("متصل بالموبايل  ·  1280×720", 18.0, text::Weight::Regular),
    ];
    for (i, (s, px, w)) in samples.iter().enumerate() {
        let bmp = engine.render(s, *px, *w, [245, 247, 250, 255]);
        let path = format!("/tmp/bob-cast-dev-text-{i}.ppm");
        let mut f = std::fs::File::create(&path).unwrap();
        // dark background so light text is visible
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
        write!(f, "P6\n{} {}\n255\n", bmp.width, bmp.height).unwrap();
        f.write_all(&out).unwrap();
        println!("{path}: {}x{}", bmp.width, bmp.height);
    }
}
