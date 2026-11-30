//! URL 변환 화면의 앱 안 브라우저.
//!
//! 위: 뒤로·앞으로·새로고침 · 주소 · 「목록으로」「닫기」
//! 가운데: 브라우저 (실제 WebView 는 앱이 이 자리에 붙인다)
//! 아래: 감지된 영상 수 · 「이 페이지 주소로 찾기」「목록에 추가」

use egui::{Align2, CornerRadius, FontId, RichText, Sense, Stroke, vec2};

use super::theme::{self, Tone};
use crate::app::{AppState, BrowserCommand};

const BOTTOM_H: f32 = 58.0;

/// 주소창 입력을 열 수 있는 주소로 (스킴이 없으면 https://)
pub fn normalize_address(input: &str) -> Option<String> {
    let t = input.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_ascii_lowercase();
    if lower.contains("://") && !lower.starts_with("http://") && !lower.starts_with("https://") {
        return None; // file:// 등 다른 스킴
    }
    let full = if lower.starts_with("http://") || lower.starts_with("https://") { t.to_owned() } else { format!("https://{t}") };
    crate::url::safety::validate_url(&full).ok()
}

pub fn show(ui: &mut egui::Ui, state: &mut AppState) {
    toolbar(ui, state);
    ui.add_space(8.0);

    let avail = ui.available_size();
    let (rect, _) = ui.allocate_exact_size(vec2(avail.x, (avail.y - BOTTOM_H - 8.0).max(160.0)), Sense::hover());
    let painter = ui.painter();
    painter.rect_filled(rect, CornerRadius::same(theme::RADIUS), theme::CARD);
    painter.rect_stroke(rect, CornerRadius::same(theme::RADIUS), Stroke::new(1.0, theme::BORDER), egui::StrokeKind::Inside);
    let b = &mut state.url_ui.browser;
    if let Some(err) = b.error.clone() {
        // WebView2 를 쓸 수 없음: 안내만 하고 자리에 브라우저를 붙이지 않는다
        let inner = rect.shrink(24.0);
        ui.scope_builder(egui::UiBuilder::new().max_rect(inner), |ui| {
            ui.vertical_centered(|ui| {
                ui.add_space(inner.height() * 0.3);
                ui.label(RichText::new("브라우저를 열 수 없습니다").font(theme::bold(15.0)).color(theme::DANGER));
                ui.label(RichText::new(err).size(12.5).color(theme::TEXT_DIM));
                ui.add_space(6.0);
                ui.hyperlink_to("Microsoft Edge WebView2 런타임 받기", crate::browser::WEBVIEW2_DOWNLOAD_URL);
                if ui.button("다시 시도").clicked() {
                    b.error = None;
                }
            });
        });
    } else {
        if !b.alive {
            painter.text(rect.center(), Align2::CENTER_CENTER, "브라우저를 여는 중…", FontId::proportional(13.0), theme::TEXT_FAINT);
        }
        // 테두리 안쪽에 붙인다
        b.rect = Some(rect.shrink(1.0));
    }
    ui.add_space(8.0);
    bottom_bar(ui, state);
}

fn toolbar(ui: &mut egui::Ui, state: &mut AppState) {
    let mut invalid = false;
    let b = &mut state.url_ui.browser;
    // 페이지가 바뀌면 주소창을 따라 바꾼다 (입력 중이 아닐 때)
    let page_url = b.captured().page_url.clone();
    let edit_id = ui.make_persistent_id("browser_address");
    let editing = ui.memory(|m| m.has_focus(edit_id));
    if !editing && !page_url.is_empty() && page_url != "about:blank" && b.shown_url != page_url {
        b.address = page_url.clone();
        b.shown_url = page_url;
    }
    ui.horizontal(|ui| {
        let alive = b.alive;
        let nav = |ui: &mut egui::Ui, text: &str, tip: &str| {
            ui.add_enabled(alive, egui::Button::new(RichText::new(text).size(15.0)).min_size(vec2(32.0, 30.0)))
                .on_hover_text(tip)
                .clicked()
        };
        if nav(ui, "←", "뒤로") {
            b.commands.push(BrowserCommand::Back);
        }
        if nav(ui, "→", "앞으로") {
            b.commands.push(BrowserCommand::Forward);
        }
        if refresh_button(ui, alive) {
            b.commands.push(BrowserCommand::Reload);
        }
        let right_w = 150.0;
        let edit = egui::TextEdit::singleline(&mut b.address)
            .id(edit_id)
            .hint_text("주소를 입력하세요")
            .desired_width((ui.available_width() - right_w).max(120.0))
            .margin(vec2(10.0, 6.0));
        let resp = ui.add(edit);
        if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
            match normalize_address(&b.address) {
                Some(url) => {
                    b.address = url.clone();
                    b.commands.push(BrowserCommand::Navigate(url));
                }
                None => invalid = true,
            }
        }
        if ui.button("목록으로").on_hover_text("브라우저를 잠시 숨깁니다. 로그인 상태는 유지됩니다").clicked() {
            b.open = false;
        }
        if ui.button("닫기").on_hover_text("브라우저를 닫고 로그인 정보와 감지한 영상 주소를 지웁니다").clicked() {
            b.commands.push(BrowserCommand::Close);
        }
    });
    if invalid {
        state.set_status(crate::app::StatusLevel::Warning, "http:// 또는 https:// 로 시작하는 주소를 입력하세요.");
    }
}

/// 새로고침 버튼 (글꼴에 없는 기호 대신 직접 그린다)
fn refresh_button(ui: &mut egui::Ui, enabled: bool) -> bool {
    let resp = ui.add_enabled(enabled, egui::Button::new("").min_size(vec2(32.0, 30.0))).on_hover_text("새로고침");
    let color = if enabled { theme::TEXT } else { theme::TEXT_FAINT };
    let c = resp.rect.center();
    let r = 6.5;
    let (start, sweep) = (40.0f32, 280.0f32);
    let at = |deg: f32| {
        let a = deg.to_radians();
        egui::pos2(c.x + r * a.cos(), c.y + r * a.sin())
    };
    let points: Vec<egui::Pos2> = (0..=24).map(|i| at(start + sweep * i as f32 / 24.0)).collect();
    let painter = ui.painter();
    painter.add(egui::Shape::line(points, Stroke::new(1.6, color)));
    // 화살촉: 호 끝에서 진행 방향으로
    let end_deg = (start + sweep).to_radians();
    let (radial, tangent) = (vec2(end_deg.cos(), end_deg.sin()), vec2(-end_deg.sin(), end_deg.cos()));
    let tip = at(start + sweep) + tangent * 3.5;
    let base = at(start + sweep) - tangent * 0.5;
    painter.add(egui::Shape::convex_polygon(vec![tip, base + radial * 3.2, base - radial * 3.2], color, Stroke::NONE));
    resp.clicked()
}

fn bottom_bar(ui: &mut egui::Ui, state: &mut AppState) {
    let (count, usable, drm_here, page_url, summary) = {
        let cap = state.url_ui.browser.captured();
        let summary: Vec<String> = cap
            .items
            .iter()
            .map(|c| {
                let name = crate::url::safety::redact_url(&c.url).rsplit('/').next().unwrap_or_default().to_owned();
                let drm = if cap.is_drm(c) { " (DRM)" } else { "" };
                format!("{} · {name}{drm}", c.kind.label())
            })
            .collect();
        (cap.items.len(), cap.usable_count(), cap.drm.is_some(), cap.page_url.clone(), summary)
    };
    let mut add = false;
    let mut find = false;
    let mut clear = false;
    egui::Frame::new()
        .fill(theme::CARD)
        .stroke(Stroke::new(1.0, theme::BORDER))
        .corner_radius(CornerRadius::same(theme::RADIUS))
        .inner_margin(egui::Margin::symmetric(14, 10))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.horizontal(|ui| {
                let buttons_w = if count > 0 { 350.0 } else { 280.0 };
                let left_w = (ui.available_width() - buttons_w).max(80.0);
                ui.allocate_ui_with_layout(vec2(left_w, 30.0), egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let pill = theme::pill(ui, &format!("감지된 영상 {count}개"), if usable > 0 { Tone::Info } else { Tone::Neutral });
                    if !summary.is_empty() {
                        pill.on_hover_text(summary.join("\n"));
                    }
                    let hint = if drm_here {
                        RichText::new("DRM 보호 영상은 처리할 수 없습니다").color(theme::WARN)
                    } else if count == 0 {
                        RichText::new("로그인한 뒤 영상을 재생하면 여기에 잡힙니다").color(theme::TEXT_FAINT)
                    } else {
                        RichText::new("다른 영상도 재생하면 함께 추가됩니다").color(theme::TEXT_FAINT)
                    };
                    ui.add(egui::Label::new(hint.size(12.0)).truncate());
                });
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    add = ui
                        .add_enabled(usable > 0, theme::primary_button("목록에 추가").min_size(vec2(96.0, 30.0)))
                        .on_disabled_hover_text(if count > 0 { "DRM으로 보호된 영상은 추가할 수 없습니다" } else { "먼저 영상을 재생하세요" })
                        .clicked();
                    find = ui
                        .add_enabled(page_url.starts_with("http"), egui::Button::new(RichText::new("이 페이지 주소로 찾기").size(13.0)))
                        .on_hover_text("영상이 잡히지 않는 사이트(유튜브 등)는 페이지 주소로 찾아 봅니다")
                        .clicked();
                    if count > 0 {
                        clear = ui.small_button("비우기").on_hover_text("감지한 영상 목록을 비웁니다").clicked();
                    }
                });
            });
        });
    let b = &mut state.url_ui.browser;
    if clear {
        let mut cap = b.captured();
        cap.items.clear();
        cap.drm_pages.clear();
    }
    if add {
        b.add_requested = true;
    }
    if find {
        b.open = false;
        state.url_ui.input = page_url;
        state.url_ui.discover_requested = true;
    }
}

#[cfg(test)]
mod tests {
    use super::normalize_address;

    #[test]
    fn normalizes_addresses() {
        assert_eq!(normalize_address(" lms.example.ac.kr/course ").as_deref(), Some("https://lms.example.ac.kr/course"));
        assert_eq!(normalize_address("http://a.example").as_deref(), Some("http://a.example"));
        assert_eq!(normalize_address("file:///C:/x"), None);
        assert_eq!(normalize_address(""), None);
        assert_eq!(normalize_address("a b"), None);
    }
}
