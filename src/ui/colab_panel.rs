//! Colab 변환 화면: 앱 안 브라우저에 노트북을 띄운다 (실제 WebView 는 앱이 이 자리에 붙인다).

use egui::{Align2, CornerRadius, FontId, RichText, Sense, Stroke, vec2};

use super::theme;
use crate::app::{AppState, BrowserCommand, StatusLevel};
use crate::task::colab::NOTEBOOK_URL;

const BOTTOM_H: f32 = 58.0;

pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    let waiting = state.colab.link.waiting();
    toolbar(ui, state);
    ui.add_space(8.0);

    let avail = ui.available_size();
    let (rect, _) = ui.allocate_exact_size(vec2(avail.x, (avail.y - BOTTOM_H - 8.0).max(160.0)), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::CARD);
    painter.rect_stroke(rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);
    let c = &mut state.colab;
    if let Some(err) = c.error.clone() {
        ui.scope_builder(egui::UiBuilder::new().max_rect(rect.shrink(24.0)), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(rect.height() * 0.3);
                ui.label(RichText::new("브라우저를 열 수 없습니다").font(theme::bold(15.0)).color(theme::DANGER));
                ui.label(RichText::new(err).size(12.5).color(theme::TEXT_DIM));
                ui.add_space(6.0);
                ui.hyperlink_to("Microsoft Edge WebView2 런타임 받기", crate::browser::WEBVIEW2_DOWNLOAD_URL);
                if ui.button("다시 시도").clicked() {
                    c.error = None;
                }
            });
        });
    } else {
        if !c.alive {
            painter.text(rect.center(), Align2::CENTER_CENTER, "Colab 여는 중…", FontId::proportional(13.0), theme::TEXT_FAINT);
        }
        c.rect = Some(rect.shrink(1.0));
    }
    ui.add_space(8.0);

    let mut copied = false;
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let (note, attention) = state.colab.note.unwrap_or(("노트북 여는 중…", false));
                let color = if attention { theme::DANGER } else { theme::TEXT_DIM };
                ui.label(RichText::new(note).size(13.0).color(color));
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if ui.add_enabled(waiting.is_some(), egui::Button::new("파일 경로 복사")).clicked()
                        && let Some(w) = &waiting
                    {
                        ui.ctx().copy_text(w.audio.display().to_string());
                        copied = true;
                    }
                });
            });
        });
    if copied {
        state.set_status(StatusLevel::Info, "파일 경로를 복사했습니다.");
    }
}

fn toolbar(ui: &mut egui::Ui, state: &mut AppState) {
    let c = &mut state.colab;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Google Colab").font(theme::bold(16.0)).color(theme::TEXT));
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            if ui.button("목록으로").clicked() {
                c.open = false;
            }
            let label = if c.maximized { "원래 크기" } else { "크게 보기" };
            if ui.button(label).clicked() {
                c.maximized = !c.maximized;
            }
            if ui.add_enabled(c.alive, egui::Button::new("노트북 다시 열기")).clicked() {
                c.commands.push(BrowserCommand::Navigate(NOTEBOOK_URL.to_owned()));
            }
        });
    });
}
