//! The window, following the approved dark-glass design:
//! title bar with the app name and a status capsule, a large stream area,
//! a right-hand panel with state, rows and actions, and a small bottom bar.
//! All text is rendered through `text::TextEngine` so Arabic is shaped properly.

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use eframe::egui::{self, Align2, Color32, Pos2, Rect, Rounding, Stroke, Vec2};

use crate::caststream::FrameSlot;
use crate::text::{TextEngine, Weight};

// ---------------------------------------------------------------- tokens

const BG_TOP: Color32 = Color32::from_rgb(0x09, 0x0D, 0x14);
const BG_BOTTOM: Color32 = Color32::from_rgb(0x10, 0x18, 0x27);
const GLOW: Color32 = Color32::from_rgba_premultiplied(0x0A, 0x84, 0xFF, 0x33);
const CARD: Color32 = Color32::from_rgba_premultiplied(0x18, 0x1C, 0x25, 0xF0);
const CARD_STROKE: Color32 = Color32::from_rgba_premultiplied(0x2A, 0x31, 0x3E, 0xFF);
const TEXT_MAIN: Color32 = Color32::from_rgb(0xF5, 0xF7, 0xFA);
const TEXT_2: Color32 = Color32::from_rgb(0xA7, 0xB0, 0xBE);
const TEXT_3: Color32 = Color32::from_rgb(0x6E, 0x7A, 0x8A);
const BLUE: Color32 = Color32::from_rgb(0x0A, 0x84, 0xFF);
const WARN: Color32 = Color32::from_rgb(0xFF, 0x9F, 0x0A);
const OK: Color32 = Color32::from_rgb(0x30, 0xD1, 0x58);
const DANGER: Color32 = Color32::from_rgb(0xFF, 0x45, 0x3A);

const RADIUS_CARD: f32 = 28.0;
const RADIUS_BTN: f32 = 16.0;
const BTN_H: f32 = 52.0;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UiState {
    Waiting,
    Asking,
    Connecting,
    Connected,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Quality {
    High,
    Medium,
    Low,
}

impl Quality {
    pub fn label(self) -> &'static str {
        match self {
            Quality::High => "عالية",
            Quality::Medium => "متوسطة",
            Quality::Low => "اقتصادية",
        }
    }
    pub fn scale(self) -> f32 {
        match self {
            Quality::High => 1.0,
            Quality::Medium => 0.75,
            Quality::Low => 0.5,
        }
    }
    fn next(self) -> Quality {
        match self {
            Quality::High => Quality::Medium,
            Quality::Medium => Quality::Low,
            Quality::Low => Quality::High,
        }
    }
}

pub struct Shared {
    pub device_name: String,
    pub state: Mutex<UiState>,
    pub detail: Mutex<String>,
    pub frame: FrameSlot,
    pub quality: Mutex<Quality>,
    pub muted: Mutex<bool>,
    pub audio_active: Mutex<bool>,
    pub stream_info: Mutex<String>,
    pub stop_requested: Mutex<bool>,
    pub reannounce: Mutex<u32>,
    /// a device is waiting for the user's answer: (peer label, reply channel)
    pub asking: Mutex<Option<(String, std::sync::mpsc::Sender<bool>)>>,
    /// serialises approval dialogs: one device at a time
    ask_gate: Mutex<()>,
}

impl Shared {
    pub fn new(device_name: String, frame: FrameSlot) -> Arc<Self> {
        Arc::new(Shared {
            device_name,
            state: Mutex::new(UiState::Waiting),
            detail: Mutex::new(String::new()),
            frame,
            quality: Mutex::new(Quality::High),
            muted: Mutex::new(false),
            audio_active: Mutex::new(false),
            stream_info: Mutex::new(String::new()),
            stop_requested: Mutex::new(false),
            reannounce: Mutex::new(0),
            asking: Mutex::new(None),
            ask_gate: Mutex::new(()),
        })
    }
    pub fn set(&self, s: UiState, detail: impl Into<String>) {
        *self.state.lock().unwrap_or_else(|e| e.into_inner()) = s;
        *self.detail.lock().unwrap_or_else(|e| e.into_inner()) = detail.into();
    }
    /// Block the caller until the user accepts or rejects the device.
    pub fn ask(&self, peer: String) -> bool {
        // only one approval dialog at a time: a second device waits its turn
        // instead of stealing the pending prompt
        let _gate = self.ask_gate.lock().unwrap_or_else(|e| e.into_inner());
        let (tx, rx) = std::sync::mpsc::channel();
        *self.asking.lock().unwrap_or_else(|e| e.into_inner()) = Some((peer.clone(), tx));
        self.set(UiState::Asking, peer);
        let answer = rx.recv_timeout(std::time::Duration::from_secs(60)).unwrap_or(false);
        *self.asking.lock().unwrap_or_else(|e| e.into_inner()) = None;
        answer
    }
    pub fn answer_ask(&self, accept: bool) {
        if let Some((_, tx)) = self.asking.lock().unwrap_or_else(|e| e.into_inner()).take() {
            let _ = tx.send(accept);
        }
    }
    pub fn snapshot(&self) -> (UiState, String) {
        (
            *self.state.lock().unwrap_or_else(|e| e.into_inner()),
            self.detail.lock().unwrap_or_else(|e| e.into_inner()).clone(),
        )
    }
}

// ---------------------------------------------------------------- app

pub struct App {
    shared: Arc<Shared>,
    text: TextEngine,
    video: Option<egui::TextureHandle>,
    video_serial: Option<u64>,
    fullscreen: bool,
    state_shown: UiState,
    state_fade: f32,
    last_tick: Instant,
    frame_count: u32,
    about_open: bool,
    bg: Option<egui::TextureHandle>,
    bg_key: Option<(usize, usize)>,
}

impl App {
    pub fn new(shared: Arc<Shared>) -> Self {
        App {
            shared,
            text: TextEngine::new(),
            video: None,
            video_serial: None,
            fullscreen: false,
            state_shown: UiState::Waiting,
            state_fade: 1.0,
            last_tick: Instant::now(),
            frame_count: 0,
            about_open: false,
            bg: None,
            bg_key: None,
        }
    }

    fn text_bitmap(&mut self, s: &str, px: f32, w: Weight, color: Color32) -> Arc<crate::text::TextBitmap> {
        self.text
            .render(s, px, w, [color.r(), color.g(), color.b(), color.a()])
    }

    /// Draw a line of text; `anchor` is where the text box sits.
    /// Right-aligned text that wraps to the given width, so a long status line
    /// can never run out of the panel.
    fn draw_text_wrapped(
        &mut self,
        painter: &egui::Painter,
        s: &str,
        px: f32,
        weight: Weight,
        color: Color32,
        right_x: f32,
        max_w: f32,
        top_y: f32,
        max_lines: usize,
    ) -> Vec2 {
        let words: Vec<&str> = s.split_whitespace().collect();
        if words.is_empty() {
            return Vec2::ZERO;
        }
        let mut lines: Vec<String> = Vec::new();
        let mut cur = String::new();
        let mut truncated = false;
        for w in words {
            let candidate = if cur.is_empty() {
                w.to_string()
            } else {
                format!("{cur} {w}")
            };
            let wpx = self.text_bitmap(&candidate, px, weight, color).width as f32;
            if wpx <= max_w || cur.is_empty() {
                cur = candidate;
            } else if lines.len() + 1 < max_lines {
                lines.push(cur);
                cur = w.to_string();
            } else {
                truncated = true;
                break;
            }
        }
        if !cur.is_empty() {
            if truncated {
                cur.push('…');
            }
            lines.push(cur);
        }
        let line_h = px * 1.5;
        let mut y = top_y + line_h / 2.0;
        for l in &lines {
            self.draw_text(painter, l, px, weight, color, Pos2::new(right_x, y), Align2::RIGHT_CENTER);
            y += line_h;
        }
        Vec2::new(max_w, line_h * lines.len() as f32)
    }

    fn draw_text(
        &mut self,
        painter: &egui::Painter,
        s: &str,
        px: f32,
        weight: Weight,
        color: Color32,
        pos: Pos2,
        align: Align2,
    ) -> Vec2 {
        let bmp = self.text_bitmap(s, px, weight, color);
        let size = Vec2::new(bmp.width as f32, bmp.height as f32);
        let mut min = pos;
        if align.x() == egui::Align::Center {
            min.x -= size.x / 2.0;
        } else if align.x() == egui::Align::Max {
            min.x -= size.x;
        }
        if align.y() == egui::Align::Center {
            min.y -= size.y / 2.0;
        } else if align.y() == egui::Align::Max {
            min.y -= size.y;
        }
        let rect = Rect::from_min_size(min, size);
        let tex = painter.ctx().load_texture(
            format!("t{}", bmp.width * 31 + bmp.height),
            egui::ColorImage::from_rgba_unmultiplied([bmp.width, bmp.height], &bmp.rgba),
            egui::TextureOptions::LINEAR,
        );
        painter.image(
            tex.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        size
    }
}

fn capsule(painter: &egui::Painter, rect: Rect, fill: Color32, stroke: Color32) {
    painter.rect_filled(rect, Rounding::same(rect.height() / 2.0), fill);
    painter.rect_stroke(
        rect,
        Rounding::same(rect.height() / 2.0),
        Stroke::new(1.0, stroke),
    );
}

fn dot(painter: &egui::Painter, center: Pos2, color: Color32) {
    painter.circle_filled(center, 5.0, color);
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        let dt = self.last_tick.elapsed().as_secs_f32().min(0.1);
        self.last_tick = Instant::now();

        // newest decoded frame -> texture. The frame is moved out of the slot
        // first so the receive thread is never blocked behind the upload, and
        // the serial (not the size) decides whether it is new.
        let incoming = self.shared.frame.lock().ok().and_then(|mut g| g.take());
        let mut got_frame = false;
        if let Some(frame) = incoming {
            if Some(frame.serial) != self.video_serial || self.video.is_none() {
                let img = egui::ColorImage::from_rgba_unmultiplied(
                    [frame.width, frame.height],
                    frame.rgba.as_slice(),
                );
                self.video = Some(ctx.load_texture("video", img, egui::TextureOptions::LINEAR));
                self.video_serial = Some(frame.serial);
                self.frame_count = self.frame_count.wrapping_add(1);
            }
            got_frame = true;
        }

        let (state, detail) = self.shared.snapshot();
        if state != self.state_shown {
            self.state_shown = state;
            self.state_fade = 0.0;
        }
        if self.state_fade < 1.0 {
            self.state_fade = (self.state_fade + dt / 0.18).min(1.0);
        }

        let screen = ctx.screen_rect();
        let painter = ctx.layer_painter(egui::LayerId::background());

        // ---- background: one dithered texture (gradient + soft glow), no banding
        let screen_size = (
            screen.width().max(1.0) as usize,
            screen.height().max(1.0) as usize,
        );
        if self.bg_key != Some(screen_size) {
            let img = build_background(screen_size.0, screen_size.1);
            self.bg = Some(ctx.load_texture("bg", img, egui::TextureOptions::NEAREST));
            self.bg_key = Some(screen_size);
        }
        if let Some(bg) = &self.bg {
            painter.image(
                bg.id(),
                screen,
                Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                Color32::WHITE,
            );
        }

        // ---- geometry
        let pad = 18.0;
        let title_h = 64.0;
        let bottom_h = 46.0;
        let title_rect = Rect::from_min_size(
            Pos2::new(screen.left() + pad, screen.top() + 10.0),
            Vec2::new(screen.width() - pad * 2.0, title_h),
        );
        let body_top = title_rect.bottom() + 6.0;
        let body_bottom = screen.bottom() - bottom_h - 6.0;
        let panel_w = (screen.width() * 0.32).clamp(320.0, 460.0);
        let display_rect = Rect::from_min_max(
            Pos2::new(screen.left() + pad, body_top),
            Pos2::new(screen.right() - pad - panel_w - 16.0, body_bottom),
        );
        let panel_rect = Rect::from_min_max(
            Pos2::new(screen.right() - pad - panel_w, body_top),
            Pos2::new(screen.right() - pad, body_bottom),
        );
        // while a stream runs the card takes the picture's shape, so the frame
        // fills it instead of sitting above a big black band
        let display_rect = if matches!(state, UiState::Connected) {
            let aspect = self
                .video
                .as_ref()
                .map(|t| {
                    let s = t.size_vec2();
                    if s.y > 0.0 {
                        s.x / s.y
                    } else {
                        16.0 / 9.0
                    }
                })
                .unwrap_or(16.0 / 9.0);
            let (w, h) = (display_rect.width(), display_rect.height());
            let (cw, ch) = if w / aspect <= h {
                (w, w / aspect)
            } else {
                (h * aspect, h)
            };
            Rect::from_center_size(display_rect.center(), Vec2::new(cw, ch))
        } else {
            display_rect
        };

        // ---- title bar
        let (capsule_text, capsule_color, capsule_stroke) = match state {
            UiState::Waiting => ("مستني الموبايل", TEXT_2, CARD_STROKE),
            UiState::Asking => ("جهاز بيطلب", BLUE, BLUE),
            UiState::Connecting => ("يتصل بالموبايل", WARN, WARN),
            UiState::Connected => ("متصل بالموبايل", OK, OK),
            UiState::Error => ("الاتصال اتقطع", DANGER, DANGER),
        };
        // app mark (24x24) at the right edge, then 10px, then the name: RTL order,
        // laid out from the mark's own edge so nothing can overlap
        let mark = Rect::from_min_size(
            Pos2::new(title_rect.right() - 24.0, title_rect.center().y - 12.0),
            Vec2::new(24.0, 24.0),
        );
        painter.rect_filled(mark, Rounding::same(7.0), OK);
        painter.rect_filled(
            Rect::from_center_size(mark.center(), Vec2::new(12.0, 9.0)),
            Rounding::same(2.5),
            BG_TOP,
        );
        self.draw_text(
            &painter,
            "Bob Cast",
            26.0,
            Weight::Bold,
            TEXT_MAIN,
            Pos2::new(mark.left() - 10.0, title_rect.center().y),
            Align2::RIGHT_CENTER,
        );

        let cap_w = 190.0;
        let buttons_w = 3.0 * 34.0;
        let cap_rect = Rect::from_min_size(
            Pos2::new(title_rect.left() + buttons_w + 8.0, title_rect.center().y - 18.0),
            Vec2::new(cap_w, 36.0),
        );
        capsule(&painter, cap_rect, CARD, capsule_stroke);
        dot(&painter, Pos2::new(cap_rect.left() + 18.0, cap_rect.center().y), capsule_color);
        self.draw_text(
            &painter,
            capsule_text,
            15.0,
            Weight::SemiBold,
            TEXT_MAIN,
            Pos2::new(cap_rect.right() - 16.0, cap_rect.center().y),
            Align2::RIGHT_CENTER,
        );
        // window buttons
        let mut bx = title_rect.left() + 10.0;
        for glyph in ["min", "max", "close"] {
            let r = Rect::from_center_size(Pos2::new(bx, title_rect.center().y), Vec2::splat(18.0));
            let resp = ui_interact(ctx, r, egui::Id::new(glyph));
            let col = if resp.hovered() { TEXT_MAIN } else { TEXT_3 };
            match glyph {
                "close" => {
                    painter.line_segment([r.left_top(), r.right_bottom()], Stroke::new(1.6, col));
                    painter.line_segment([r.right_top(), r.left_bottom()], Stroke::new(1.6, col));
                    if resp.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
                "max" => {
                    painter.rect_stroke(r.shrink(2.0), Rounding::same(3.0), Stroke::new(1.6, col));
                }
                _ => {
                    painter.line_segment(
                        [Pos2::new(r.left(), r.center().y), Pos2::new(r.right(), r.center().y)],
                        Stroke::new(1.6, col),
                    );
                    if resp.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
                    }
                }
            }
            bx += 34.0;
        }

        // ---- display area
        painter.rect_filled(display_rect, Rounding::same(RADIUS_CARD), Color32::from_rgb(0x07, 0x09, 0x0E));
        painter.rect_stroke(
            display_rect,
            Rounding::same(RADIUS_CARD),
            Stroke::new(1.0, CARD_STROKE),
        );
        let inner = display_rect.shrink(10.0);
        match state {
            UiState::Connected => {
                if let Some(tex) = &self.video {
                    let size = tex.size_vec2();
                    let scale = (inner.width() / size.x).min(inner.height() / size.y);
                    let target = Rect::from_center_size(inner.center(), size * scale);
                    painter.image(
                        tex.id(),
                        target,
                        Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                        Color32::WHITE,
                    );
                } else {
                    self.draw_text(
                        &painter,
                        "بنستنى أول فريم…",
                        18.0,
                        Weight::Regular,
                        TEXT_3,
                        inner.center(),
                        Align2::CENTER_CENTER,
                    );
                }
            }
            _ => {
                // idle placeholder: soft rounded frame with a cast glyph
                let ph_h = (inner.height() * 0.62).min(inner.width() * 0.55);
                let ph = Rect::from_center_size(
                    inner.center(),
                    Vec2::new(ph_h * 0.49, ph_h),
                );
                painter.rect_filled(ph, Rounding::same(28.0), Color32::from_rgb(0x0C, 0x10, 0x16));
                painter.rect_stroke(
                    ph,
                    Rounding::same(28.0),
                    Stroke::new(1.4, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
                );
                // notch
                painter.rect_filled(
                    Rect::from_center_size(
                        Pos2::new(ph.center().x, ph.top() + 14.0),
                        Vec2::new(ph.width() * 0.38, 7.0),
                    ),
                    Rounding::same(4.0),
                    Color32::from_rgb(0x06, 0x08, 0x0C),
                );
                // cast glyph in the middle of the phone
                let c = ph.center();
                painter.circle_filled(Pos2::new(c.x - 18.0, c.y + 18.0), 4.0, TEXT_2);
                for r in [14.0f32, 26.0, 38.0] {
                    let rect = Rect::from_center_size(
                        Pos2::new(c.x - 18.0 + r * 0.5, c.y + 18.0 - r * 0.5),
                        Vec2::new(r * 2.0, r * 2.0),
                    );
                    let _ = rect;
                    painter.circle_stroke(
                        Pos2::new(c.x - 18.0, c.y + 18.0),
                        r,
                        Stroke::new(1.4, Color32::from_rgba_unmultiplied(255, 255, 255, 26)),
                    );
                }
                self.draw_text(
                    &painter,
                    "مفيش بث لحد دلوقتي",
                    15.0,
                    Weight::Regular,
                    TEXT_3,
                    Pos2::new(ph.center().x, ph.bottom() + 34.0),
                    Align2::CENTER_CENTER,
                );
            }
        }

        // ---- right panel
        painter.rect_filled(panel_rect, Rounding::same(RADIUS_CARD), CARD);
        painter.rect_stroke(
            panel_rect,
            Rounding::same(RADIUS_CARD),
            Stroke::new(1.0, CARD_STROKE),
        );
        let mut y = panel_rect.top() + 28.0;
        let px_right = panel_rect.right() - 26.0;
        let px_left = panel_rect.left() + 26.0;

        let (title, desc, primary, primary_color) = match state {
            UiState::Waiting => (
                "مستني موبايلك",
                "افتح بث الشاشة من موبايلك واختار الكمبيوتر ده",
                "ابدأ الاستقبال",
                OK,
            ),
            UiState::Asking => (
                "جهاز بيطلب يتصل",
                detail.as_str(),
                "قبول",
                OK,
            ),
            UiState::Connecting => (
                "جاري الاتصال",
                "استنى لحظة، بنوصّل موبايلك بالكمبيوتر",
                "بيتصل…",
                CARD_STROKE,
            ),
            UiState::Connected => (
                "البث شغال",
                "شاشة موبايلك بتتعرض دلوقتي على الكمبيوتر",
                "وقف البث",
                DANGER,
            ),
            UiState::Error => ("الاتصال اتقطع", detail.as_str(), "حاول تاني", DANGER),
        };
        let alpha = self.state_fade;
        let title_col = Color32::from_rgba_unmultiplied(
            TEXT_MAIN.r(),
            TEXT_MAIN.g(),
            TEXT_MAIN.b(),
            (255.0 * alpha) as u8,
        );
        self.draw_text(
            &painter,
            title,
            28.0,
            Weight::Bold,
            title_col,
            Pos2::new(px_right, y),
            Align2::RIGHT_TOP,
        );
        y += 46.0;
        let desc_size = self.draw_text_wrapped(
            &painter,
            desc,
            15.0,
            Weight::Regular,
            TEXT_2,
            px_right,
            (px_right - px_left).max(80.0),
            y,
            2,
        );
        y += desc_size.y.max(22.0) + 22.0;

        // rows
        let quality = *self.shared.quality.lock().unwrap_or_else(|e| e.into_inner());
        let muted = *self.shared.muted.lock().unwrap_or_else(|e| e.into_inner());
        let audio_active = *self.shared.audio_active.lock().unwrap_or_else(|e| e.into_inner());

        let rows: Vec<(&str, String, RowKind)> = vec![
            ("الجودة", quality.label().to_string(), RowKind::Cycle),
            (
                "الصوت",
                if !audio_active {
                    "غير متاح".to_string()
                } else if muted {
                    "مكتوم".to_string()
                } else {
                    "شغال".to_string()
                },
                RowKind::Toggle(!muted, audio_active),
            ),
        ];
        for (label, value, kind) in rows {
            let row = Rect::from_min_size(Pos2::new(px_left, y), Vec2::new(px_right - px_left, 62.0));
            painter.rect_filled(row, Rounding::same(18.0), Color32::from_rgba_premultiplied(0x14, 0x19, 0x22, 0xFF));
            painter.rect_stroke(row, Rounding::same(18.0), Stroke::new(1.0, CARD_STROKE));
            self.draw_text(
                &painter,
                label,
                16.0,
                Weight::SemiBold,
                TEXT_MAIN,
                Pos2::new(row.right() - 18.0, row.center().y),
                Align2::RIGHT_CENTER,
            );
            match kind {
                RowKind::Toggle(on, enabled) => {
                    let sw = Rect::from_center_size(
                        Pos2::new(row.left() + 40.0, row.center().y),
                        Vec2::new(44.0, 24.0),
                    );
                    let fill = if !enabled {
                        Color32::from_rgb(0x2A, 0x31, 0x3E)
                    } else if on {
                        OK
                    } else {
                        Color32::from_rgb(0x3A, 0x42, 0x50)
                    };
                    painter.rect_filled(sw, Rounding::same(12.0), fill);
                    let knob_x = if on { sw.right() - 12.0 } else { sw.left() + 12.0 };
                    painter.circle_filled(Pos2::new(knob_x, sw.center().y), 9.0, Color32::WHITE);
                    self.draw_text(
                        &painter,
                        &value,
                        14.0,
                        Weight::Regular,
                        TEXT_3,
                        Pos2::new(sw.right() + 14.0, row.center().y),
                        Align2::LEFT_CENTER,
                    );
                    let resp = ui_interact(ctx, row, egui::Id::new(("row", label)));
                    if resp.clicked() && enabled {
                        let mut m = self.shared.muted.lock().unwrap_or_else(|e| e.into_inner());
                        *m = !*m;
                        crate::audio::set_muted(*m);
                    }
                }
                RowKind::Cycle | RowKind::Action => {
                    let resp = ui_interact(ctx, row, egui::Id::new(("row", label)));
                    if resp.clicked() {
                        match label {
                            "الجودة" => {
                                let next = quality.next();
                                *self.shared.quality.lock().unwrap_or_else(|e| e.into_inner()) = next;
                                crate::caststream::set_quality(next.scale());
                            }
                            _ => {
                                self.fullscreen = !self.fullscreen;
                                ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(
                                    self.fullscreen,
                                ));
                            }
                        }
                    }
                    let chev = Pos2::new(row.left() + 34.0, row.center().y);
                    if matches!(kind, RowKind::Cycle) {
                        // two arrows: this row cycles through values, it does not open a list
                        for (dy, up) in [(-3.0f32, true), (3.0, false)] {
                            let (ay, by) = if up { (dy + 3.0, dy - 3.0) } else { (dy - 3.0, dy + 3.0) };
                            painter.line_segment(
                                [Pos2::new(chev.x - 5.0, chev.y + ay), Pos2::new(chev.x, chev.y + by)],
                                Stroke::new(1.5, TEXT_3),
                            );
                            painter.line_segment(
                                [Pos2::new(chev.x, chev.y + by), Pos2::new(chev.x + 5.0, chev.y + ay)],
                                Stroke::new(1.5, TEXT_3),
                            );
                        }
                    } else {
                        painter.line_segment(
                            [Pos2::new(chev.x + 4.0, chev.y - 5.0), Pos2::new(chev.x - 2.0, chev.y)],
                            Stroke::new(1.6, TEXT_3),
                        );
                        painter.line_segment(
                            [Pos2::new(chev.x - 2.0, chev.y), Pos2::new(chev.x + 4.0, chev.y + 5.0)],
                            Stroke::new(1.6, TEXT_3),
                        );
                    }
                    self.draw_text(
                        &painter,
                        &value,
                        14.0,
                        Weight::Regular,
                        TEXT_3,
                        Pos2::new(chev.x + 22.0, row.center().y),
                        Align2::LEFT_CENTER,
                    );
                }
            }
            y += 62.0 + 12.0;
        }

        // primary + secondary buttons
        y += 8.0;
        let primary_rect = Rect::from_min_size(Pos2::new(px_left, y), Vec2::new(px_right - px_left, BTN_H));
        let primary_resp = ui_interact(ctx, primary_rect, egui::Id::new("primary"));
        let danger_btn = matches!(state, UiState::Connected | UiState::Error);
        let pfill = if danger_btn {
            // stop / retry: an outlined action, not a red warning block
            if primary_resp.hovered() {
                Color32::from_rgba_unmultiplied(0xFF, 0x45, 0x3A, 24)
            } else {
                Color32::TRANSPARENT
            }
        } else if primary_resp.hovered() {
            match state {
                UiState::Connecting => CARD_STROKE,
                _ => Color32::from_rgb(0x3A, 0xD8, 0x68),
            }
        } else {
            primary_color
        };
        painter.rect_filled(primary_rect, Rounding::same(RADIUS_BTN), pfill);
        if danger_btn {
            painter.rect_stroke(
                primary_rect,
                Rounding::same(RADIUS_BTN),
                Stroke::new(1.6, DANGER),
            );
        }
        let ptext_col = if danger_btn {
            DANGER
        } else if matches!(state, UiState::Connecting) {
            TEXT_2
        } else {
            Color32::from_rgb(0x06, 0x0A, 0x0F)
        };
        self.draw_text(
            &painter,
            primary,
            16.0,
            Weight::SemiBold,
            ptext_col,
            primary_rect.center(),
            Align2::CENTER_CENTER,
        );
        if primary_resp.clicked() {
            match state {
                UiState::Connected => {
                    *self.shared.stop_requested.lock().unwrap_or_else(|e| e.into_inner()) = true;
                }
                UiState::Error => {
                    self.shared.set(UiState::Waiting, "");
                }
                UiState::Waiting => {
                    *self.shared.reannounce.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                }
                UiState::Asking => {
                    self.shared.answer_ask(true);
                }
                UiState::Connecting => {}
            }
        }
        y += BTN_H + 12.0;

        let secondary = Rect::from_min_size(Pos2::new(px_left, y), Vec2::new(px_right - px_left, BTN_H));
        let sec_resp = ui_interact(ctx, secondary, egui::Id::new("secondary"));
        painter.rect_filled(
            secondary,
            Rounding::same(RADIUS_BTN),
            if sec_resp.hovered() {
                Color32::from_rgba_unmultiplied(0x0A, 0x84, 0xFF, 26)
            } else {
                Color32::TRANSPARENT
            },
        );
        painter.rect_stroke(secondary, Rounding::same(RADIUS_BTN), Stroke::new(1.4, BLUE));
        self.draw_text(
            &painter,
            if self.fullscreen { "خروج من ملء الشاشة" } else { "ملء الشاشة" },
            16.0,
            Weight::SemiBold,
            BLUE,
            secondary.center(),
            Align2::CENTER_CENTER,
        );
        // expand icon
        let ic = Pos2::new(secondary.left() + 30.0, secondary.center().y);
        for (dx, dy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
            let p0 = Pos2::new(ic.x + dx * 7.0, ic.y + dy * 7.0);
            let p1 = Pos2::new(p0.x - dx * 5.0, p0.y);
            let p2 = Pos2::new(p0.x, p0.y - dy * 5.0);
            painter.line_segment([p1, p0], Stroke::new(1.6, BLUE));
            painter.line_segment([p0, p2], Stroke::new(1.6, BLUE));
        }
        if sec_resp.clicked() {
            self.fullscreen = !self.fullscreen;
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
        }

        // device name under the buttons
        self.draw_text(
            &painter,
            &format!("الجهاز: {}", self.shared.device_name),
            13.0,
            Weight::Regular,
            TEXT_3,
            Pos2::new(px_right, panel_rect.bottom() - 18.0),
            Align2::RIGHT_BOTTOM,
        );

        // ---- bottom bar
        let bb = Rect::from_min_max(
            Pos2::new(screen.left() + pad, screen.bottom() - bottom_h),
            Pos2::new(screen.right() - pad, screen.bottom() - 8.0),
        );
        let mut bx = bb.left() + 10.0;
        for glyph in ["info", "refresh", "power"] {
            let r = Rect::from_center_size(Pos2::new(bx, bb.center().y), Vec2::splat(22.0));
            let resp = ui_interact(ctx, r, egui::Id::new(("bb", glyph)));
            let col = if resp.hovered() { TEXT_MAIN } else { TEXT_3 };
            match glyph {
                "info" => {
                    painter.circle_stroke(r.center(), 7.0, Stroke::new(1.4, col));
                    if resp.clicked() {
                        self.about_open = !self.about_open;
                    }
                }
                "refresh" => {
                    painter.circle_stroke(r.center(), 7.0, Stroke::new(1.4, col));
                    painter.line_segment(
                        [Pos2::new(r.center().x + 7.0, r.center().y - 4.0), Pos2::new(r.center().x + 7.0, r.center().y + 1.0)],
                        Stroke::new(1.4, col),
                    );
                    if resp.clicked() {
                        *self.shared.reannounce.lock().unwrap_or_else(|e| e.into_inner()) += 1;
                    }
                }
                _ => {
                    painter.circle_stroke(r.center(), 7.0, Stroke::new(1.4, col));
                    painter.line_segment(
                        [Pos2::new(r.center().x, r.center().y - 6.0), Pos2::new(r.center().x, r.center().y + 1.0)],
                        Stroke::new(1.4, col),
                    );
                    if resp.clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                }
            }
            bx += 34.0;
        }
        self.draw_text(
            &painter,
            "مفتوح المصدر · Bob Cast",
            12.0,
            Weight::Regular,
            TEXT_3,
            Pos2::new(bb.right() - 6.0, bb.center().y),
            Align2::RIGHT_CENTER,
        );

        if self.about_open {
            painter.rect_filled(screen, Rounding::ZERO, Color32::from_rgba_unmultiplied(3, 5, 9, 190));
            let r = Rect::from_center_size(screen.center(), Vec2::new(420.0, 200.0));
            painter.rect_filled(r, Rounding::same(22.0), Color32::from_rgb(0x12, 0x17, 0x20));
            painter.rect_stroke(r, Rounding::same(22.0), Stroke::new(1.0, CARD_STROKE));
            self.draw_text(&painter, "Bob Cast", 22.0, Weight::Bold, TEXT_MAIN,
                Pos2::new(r.center().x, r.top() + 44.0), Align2::CENTER_CENTER);
            self.draw_text(&painter, "استقبال بث الشاشة من الموبايل", 15.0, Weight::Regular, TEXT_2,
                Pos2::new(r.center().x, r.top() + 84.0), Align2::CENTER_CENTER);
            self.draw_text(&painter, "كود MIT · ffmpeg مدمج برخصة LGPL", 13.0, Weight::Regular, TEXT_3,
                Pos2::new(r.center().x, r.top() + 116.0), Align2::CENTER_CENTER);
            self.draw_text(&painter, "دوس على أي حتة للقفل", 13.0, Weight::Regular, TEXT_3,
                Pos2::new(r.center().x, r.bottom() - 30.0), Align2::CENTER_CENTER);
            let resp = ui_interact(ctx, screen, egui::Id::new("about-close"));
            if resp.clicked() {
                self.about_open = false;
            }
        }


        // ---- approval dialog: nothing is shown until the user accepts
        if state == UiState::Asking {
            painter.rect_filled(screen, Rounding::ZERO, Color32::from_rgba_unmultiplied(3, 5, 9, 190));
            let card = Rect::from_center_size(screen.center(), Vec2::new(520.0, 300.0));
            painter.rect_filled(card, Rounding::same(RADIUS_CARD), Color32::from_rgb(0x12, 0x17, 0x20));
            painter.rect_stroke(card, Rounding::same(RADIUS_CARD), Stroke::new(1.0, CARD_STROKE));
            self.draw_text(
                &painter,
                "جهاز بيطلب يتصل",
                26.0,
                Weight::Bold,
                TEXT_MAIN,
                Pos2::new(card.center().x, card.top() + 56.0),
                Align2::CENTER_CENTER,
            );
            self.draw_text(
                &painter,
                &detail,
                15.0,
                Weight::Regular,
                TEXT_2,
                Pos2::new(card.center().x, card.top() + 100.0),
                Align2::CENTER_CENTER,
            );
            self.draw_text(
                &painter,
                "لو مش عارف الجهاز ده، ارفض.",
                13.0,
                Weight::Regular,
                TEXT_3,
                Pos2::new(card.center().x, card.top() + 130.0),
                Align2::CENTER_CENTER,
            );
            let bw = 190.0;
            let accept = Rect::from_min_size(
                Pos2::new(card.center().x + 10.0, card.bottom() - 100.0),
                Vec2::new(bw, BTN_H),
            );
            let reject = Rect::from_min_size(
                Pos2::new(card.center().x - bw - 10.0, card.bottom() - 100.0),
                Vec2::new(bw, BTN_H),
            );
            let a_resp = ui_interact(ctx, accept, egui::Id::new("accept"));
            let r_resp = ui_interact(ctx, reject, egui::Id::new("reject"));
            painter.rect_filled(accept, Rounding::same(RADIUS_BTN), if a_resp.hovered() { Color32::from_rgb(0x3A, 0xD8, 0x68) } else { OK });
            self.draw_text(&painter, "قبول", 16.0, Weight::SemiBold, Color32::from_rgb(0x06, 0x0A, 0x0F), accept.center(), Align2::CENTER_CENTER);
            painter.rect_filled(
                reject,
                Rounding::same(RADIUS_BTN),
                if r_resp.hovered() {
                    Color32::from_rgba_unmultiplied(0xFF, 0x45, 0x3A, 28)
                } else {
                    Color32::TRANSPARENT
                },
            );
            painter.rect_stroke(reject, Rounding::same(RADIUS_BTN), Stroke::new(1.6, DANGER));
            self.draw_text(&painter, "رفض", 16.0, Weight::SemiBold, DANGER, reject.center(), Align2::CENTER_CENTER);
            if a_resp.clicked() {
                self.shared.answer_ask(true);
            }
            if r_resp.clicked() {
                self.shared.answer_ask(false);
            }
        }

        if got_frame {
            ctx.request_repaint();
        } else {
            ctx.request_repaint_after(Duration::from_millis(120));
        }
    }
}

/// Deterministic value noise in [-1, 1], used for dithering.
fn hash_noise(x: usize, y: usize) -> f32 {
    let mut h = (x as u32).wrapping_mul(374761393) ^ (y as u32).wrapping_mul(668265263);
    h = (h ^ (h >> 13)).wrapping_mul(1274126177);
    let v = ((h ^ (h >> 16)) & 0xffff) as f32 / 65535.0;
    v * 2.0 - 1.0
}

/// Vertical gradient plus a soft blue glow in the top-right corner, dithered so
/// it cannot band on an 8-bit display.
fn build_background(w: usize, h: usize) -> egui::ColorImage {
    let mut pixels = Vec::with_capacity(w * h);
    let glow_x = w as f32 - 120.0;
    let glow_y = -140.0;
    for y in 0..h {
        let t = y as f32 / h.max(1) as f32;
        for x in 0..w {
            let mut r = BG_TOP.r() as f32 + (BG_BOTTOM.r() as f32 - BG_TOP.r() as f32) * t;
            let mut g = BG_TOP.g() as f32 + (BG_BOTTOM.g() as f32 - BG_TOP.g() as f32) * t;
            let mut b = BG_TOP.b() as f32 + (BG_BOTTOM.b() as f32 - BG_TOP.b() as f32) * t;
            let dx = x as f32 - glow_x;
            let dy = y as f32 - glow_y;
            let d = ((dx * dx + dy * dy).sqrt() / 720.0).min(1.0);
            let glow = (1.0 - d) * (1.0 - d) * 0.22;
            r += (0x0A as f32 - r) * glow;
            g += (0x84 as f32 - g) * glow;
            b += (0xFF as f32 - b) * glow;
            let n = hash_noise(x, y) * 2.2;
            pixels.push(Color32::from_rgb(
                (r + n).clamp(0.0, 255.0) as u8,
                (g + n).clamp(0.0, 255.0) as u8,
                (b + n).clamp(0.0, 255.0) as u8,
            ));
        }
    }
    egui::ColorImage {
        size: [w, h],
        pixels,
    }
}

enum RowKind {
    Cycle,
    Toggle(bool, bool),
    Action,
}

fn ui_interact(ctx: &egui::Context, rect: Rect, id: egui::Id) -> egui::Response {
    egui::Area::new(id)
        .fixed_pos(rect.min)
        .order(egui::Order::Middle)
        .interactable(true)
        .show(ctx, |ui| {
            ui.allocate_ui(rect.size(), |ui| {
                let (r, resp) = ui.allocate_exact_size(rect.size(), egui::Sense::click());
                let _ = r;
                resp
            })
            .inner
        })
        .inner
}
