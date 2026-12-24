//! The window: device name, live status, fullscreen button, and the received
//! screen. Four states the user sees: waiting, connecting, connected, error.

use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::caststream::{FrameSlot, FRAME_H, FRAME_W};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum UiState {
    Waiting,
    Connecting,
    Connected,
    Error,
}

pub struct Shared {
    pub device_name: String,
    pub state: Mutex<UiState>,
    pub detail: Mutex<String>,
    pub frame: FrameSlot,
}

impl Shared {
    pub fn new(device_name: String, frame: FrameSlot) -> Arc<Self> {
        Arc::new(Shared {
            device_name,
            state: Mutex::new(UiState::Waiting),
            detail: Mutex::new(String::new()),
            frame,
        })
    }
    pub fn set(&self, s: UiState, detail: impl Into<String>) {
        *self.state.lock().unwrap() = s;
        *self.detail.lock().unwrap() = detail.into();
    }
    pub fn snapshot(&self) -> (UiState, String) {
        (
            *self.state.lock().unwrap(),
            self.detail.lock().unwrap().clone(),
        )
    }
}

pub struct App {
    shared: Arc<Shared>,
    texture: Option<egui::TextureHandle>,
    last_frame_len: usize,
    fullscreen: bool,
}

impl App {
    pub fn new(shared: Arc<Shared>) -> Self {
        App {
            shared,
            texture: None,
            last_frame_len: 0,
            fullscreen: false,
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // pull the newest decoded frame, if any
        if let Ok(slot) = self.shared.frame.lock() {
            if let Some(rgba) = slot.as_ref() {
                if rgba.len() != self.last_frame_len {
                    let img = egui::ColorImage::from_rgba_unmultiplied(
                        [FRAME_W, FRAME_H],
                        rgba.as_slice(),
                    );
                    self.texture = Some(ctx.load_texture(
                        "video",
                        img,
                        egui::TextureOptions::LINEAR,
                    ));
                    self.last_frame_len = rgba.len();
                }
            }
        }

        let (state, detail) = self.shared.snapshot();

        egui::TopBottomPanel::top("bar").show(ctx, |ui| {
            ui.add_space(4.0);
            ui.horizontal(|ui| {
                ui.heading("Instinct Cast");
                ui.separator();
                ui.label("Device name:");
                ui.strong(&self.shared.device_name);
                ui.separator();
                let (text, color) = match state {
                    UiState::Waiting => ("Waiting for a device", egui::Color32::from_rgb(150, 150, 150)),
                    UiState::Connecting => ("Connecting", egui::Color32::from_rgb(240, 190, 60)),
                    UiState::Connected => ("Mirroring", egui::Color32::from_rgb(80, 200, 120)),
                    UiState::Error => ("Error", egui::Color32::from_rgb(230, 90, 90)),
                };
                let (rect, _) = ui.allocate_exact_size(egui::vec2(14.0, 14.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, color);
                ui.colored_label(color, text);
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    let label = if self.fullscreen { "Exit fullscreen" } else { "Fullscreen" };
                    if ui.button(label).clicked() {
                        self.fullscreen = !self.fullscreen;
                        ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(self.fullscreen));
                    }
                });
            });
            ui.add_space(4.0);
        });

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(egui::Color32::BLACK))
            .show(ctx, |ui| {
                let area = ui.available_size();
                match state {
                    UiState::Connected => {
                        if let Some(tex) = &self.texture {
                            let size = tex.size_vec2();
                            let scale = (area.x / size.x).min(area.y / size.y);
                            let draw = size * scale;
                            let rect = ui.available_rect_before_wrap();
                            let center = rect.center();
                            let target = egui::Rect::from_center_size(center, draw);
                            ui.painter().image(
                                tex.id(),
                                target,
                                egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                                egui::Color32::WHITE,
                            );
                        } else {
                            centered_note(ui, area, "Mirroring", "waiting for the first frame…");
                        }
                    }
                    UiState::Waiting => centered_note(
                        ui,
                        area,
                        "Waiting for a screen cast",
                        "On your phone: Cast / Screen cast, then pick this computer.",
                    ),
                    UiState::Connecting => {
                        centered_note(ui, area, "Connecting", &detail)
                    }
                    UiState::Error => centered_note(ui, area, "Could not connect", &detail),
                }
            });

        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

fn centered_note(ui: &mut egui::Ui, area: egui::Vec2, title: &str, sub: &str) {
    ui.allocate_ui(area, |ui| {
        ui.vertical_centered(|ui| {
            ui.add_space(area.y * 0.35);
            ui.heading(egui::RichText::new(title).size(28.0).color(egui::Color32::WHITE));
            ui.add_space(8.0);
            ui.label(egui::RichText::new(sub).size(16.0).color(egui::Color32::from_rgb(170, 170, 170)));
        });
    });
}
