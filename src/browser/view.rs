//! 앱 창 안에 붙는 WebView2 브라우저 (Windows).
//!
//! - InPrivate(시크릿) 모드: 로그인 정보·쿠키는 이 창이 살아 있는 동안 메모리에만 있고, 닫으면 사라진다.
//! - Colab 용 브라우저([`BrowserView::create_colab`])만 로그인을 디스크에 유지하고, 기다리는 TXT 만 받는다.
//! - 새 창 요청은 같은 창에서 열고, 파일 다운로드와 http(s) 밖의 주소(file: 등)는 막는다.
//! - 응답 이벤트에서 미디어 요청을 골라 `CaptureState` 에 넣는다 (주소·헤더는 로그에 남기지 않는다).
//! - 페이지가 DRM 재생(EME)을 요청하면 기록해 두고, 그 페이지의 영상은 처리하지 않는다.

use std::sync::{Arc, Mutex};

use webview2_com::Microsoft::Web::WebView2::Win32::{ICoreWebView2_2, ICoreWebView2HttpRequestHeaders};
use webview2_com::{WebResourceResponseReceivedEventHandler, take_pwstr};
use windows::core::{BOOL, Interface, PWSTR};
use wry::{WebView, WebViewBuilder, WebViewExtWindows};

use super::capture::{CaptureState, Response};
use crate::task::colab::ColabLink;

/// 페이지의 DRM 재생 요청(EME)을 앱에 알리는 스크립트. 재생 자체는 그대로 둔다.
const DRM_PROBE: &str = r#"
(() => {
  const orig = navigator.requestMediaKeySystemAccess;
  if (!orig) return;
  navigator.requestMediaKeySystemAccess = function (keySystem) {
    try { window.ipc.postMessage('drm:' + String(keySystem).slice(0, 64)); } catch (e) {}
    return orig.apply(this, arguments);
  };
})();
"#;

pub struct BrowserView {
    webview: WebView,
    visible: bool,
    bounds: Option<[i32; 4]>,
    /// Colab 용 브라우저에만 있다
    file_chooser: Option<super::file_chooser::FileChooser>,
}

/// WebView2 런타임 버전 (없으면 오류)
pub fn runtime_version() -> Result<String, String> {
    wry::webview_version().map_err(|e| e.to_string())
}

fn allowed_navigation(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    lower.starts_with("https://") || lower.starts_with("http://") || lower == "about:blank"
}

fn lock(shared: &Mutex<CaptureState>) -> std::sync::MutexGuard<'_, CaptureState> {
    shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl BrowserView {
    pub fn create(
        frame: &eframe::Frame,
        ctx: &egui::Context,
        context: &mut wry::WebContext,
        start_url: &str,
        shared: Arc<Mutex<CaptureState>>,
        rect: egui::Rect,
    ) -> Result<Self, String> {
        let ppp = ctx.pixels_per_point();
        let (ipc_state, ipc_ctx) = (Arc::clone(&shared), ctx.clone());
        let (title_state, title_ctx) = (Arc::clone(&shared), ctx.clone());
        let (load_state, load_ctx) = (Arc::clone(&shared), ctx.clone());
        let (popup_state, popup_ctx) = (Arc::clone(&shared), ctx.clone());
        let builder = WebViewBuilder::new_with_web_context(context)
            .with_url(if allowed_navigation(start_url) { start_url } else { "about:blank" })
            .with_incognito(true)
            .with_bounds(to_wry(rect, ppp))
            .with_initialization_script(DRM_PROBE)
            .with_ipc_handler(move |req| {
                if let Some(ks) = req.body().strip_prefix("drm:") {
                    tracing::info!(key_system = %ks, "페이지가 DRM 재생을 요청함");
                    lock(&ipc_state).mark_drm(ks);
                    ipc_ctx.request_repaint();
                }
            })
            .with_document_title_changed_handler(move |title| {
                lock(&title_state).title = title;
                title_ctx.request_repaint();
            })
            .with_on_page_load_handler(move |event, url| {
                let mut s = lock(&load_state);
                match event {
                    wry::PageLoadEvent::Started => s.page_started(url),
                    wry::PageLoadEvent::Finished => {
                        s.loading = false;
                        s.page_url = url;
                    }
                }
                drop(s);
                load_ctx.request_repaint();
            })
            .with_navigation_handler(|url: String| allowed_navigation(&url))
            // 새 창(팝업)은 열지 않고 같은 창에서 연다
            .with_new_window_req_handler(move |url, _| {
                if allowed_navigation(&url) {
                    lock(&popup_state).pending_nav = Some(url);
                    popup_ctx.request_repaint();
                }
                wry::NewWindowResponse::Deny
            })
            .with_download_started_handler(|_, _| false);
        let webview = builder.build_as_child(frame).map_err(|e| e.to_string())?;
        if let Err(e) = unsafe { watch_responses(&webview, shared, ctx.clone()) } {
            return Err(format!("영상 감지를 시작하지 못했습니다: {e}"));
        }
        tracing::info!("앱 안 브라우저 열림");
        Ok(Self { webview, visible: true, bounds: None, file_chooser: None })
    }

    /// Colab 노트북용. 로그인은 `context` 의 폴더에 남고, 영상 감지는 하지 않는다.
    pub fn create_colab(
        frame: &eframe::Frame,
        ctx: &egui::Context,
        context: &mut wry::WebContext,
        link: Arc<ColabLink>,
        rect: egui::Rect,
    ) -> Result<Self, String> {
        let (popup_link, popup_ctx) = (Arc::clone(&link), ctx.clone());
        let (done_link, file_link) = (Arc::clone(&link), Arc::clone(&link));
        let webview = WebViewBuilder::new_with_web_context(context)
            .with_url(crate::task::colab::NOTEBOOK_URL)
            .with_bounds(to_wry(rect, ctx.pixels_per_point()))
            .with_navigation_handler(|url: String| allowed_navigation(&url))
            .with_new_window_req_handler(move |url, _| {
                if allowed_navigation(&url) {
                    popup_link.request_nav(url);
                    popup_ctx.request_repaint();
                }
                wry::NewWindowResponse::Deny
            })
            // 파일을 이어서 변환하면 같은 페이지가 여러 번 내려받는다 (받을 파일은 아래에서 고른다)
            .with_permission_handler(|kind| match kind {
                wry::PermissionKind::AutomaticDownloads => wry::PermissionResponse::Allow,
                _ => wry::PermissionResponse::Default,
            })
            .with_download_started_handler(move |url, path| {
                let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                match link.accept(&url, &name) {
                    Some(target) => {
                        tracing::info!("Colab 결과 받는 중");
                        *path = target;
                        true
                    }
                    None => {
                        // 주소에 내용이 들어 있을 수 있어(data:) 출처만 남긴다
                        let origin: String = url.trim_start_matches("blob:").split('/').take(3).collect::<Vec<_>>().join("/").chars().take(80).collect();
                        let origin = if origin.starts_with("http") { origin } else { "(기타)".to_owned() };
                        tracing::warn!(%origin, "Colab 브라우저의 다른 다운로드를 막음");
                        false
                    }
                }
            })
            .with_download_completed_handler(move |_, path, success| {
                tracing::info!(success, "Colab 결과 받기 끝");
                done_link.finish(path.as_deref(), success);
            })
            .build_as_child(frame)
            .map_err(|e| e.to_string())?;
        // 실패해도 탐색기 창으로 직접 고를 수 있으므로 계속한다
        let file_chooser = super::file_chooser::install(&webview.webview(), file_link)
            .inspect_err(|e| tracing::warn!(error = %e, "Colab 파일 자동 선택을 쓸 수 없음"))
            .ok();
        tracing::info!("Colab 브라우저 열림");
        Ok(Self { webview, visible: true, bounds: None, file_chooser })
    }

    pub fn set_bounds(&mut self, rect: egui::Rect, ppp: f32) {
        let key = [rect.min.x, rect.min.y, rect.width(), rect.height()].map(|v| (v * ppp).round() as i32);
        if self.bounds != Some(key) {
            self.bounds = Some(key);
            let _ = self.webview.set_bounds(to_wry(rect, ppp));
        }
    }

    pub fn set_visible(&mut self, visible: bool) {
        if self.visible != visible {
            self.visible = visible;
            let _ = self.webview.set_visible(visible);
            if !visible {
                let _ = self.webview.focus_parent();
            }
        }
    }

    pub fn navigate(&self, url: &str) {
        if allowed_navigation(url) {
            let _ = self.webview.load_url(url);
        }
    }

    /// 노트북을 실행하고, 음성 파일을 기다리면 준비한 음성을 올린다 (Colab 용).
    pub fn drive_notebook(&self, stem: &str) -> Option<(super::NotebookState, std::time::Duration, bool)> {
        let chooser = self.file_chooser.as_ref()?;
        let progress = chooser.drive(stem);
        chooser.click_upload();
        Some(progress)
    }

    pub fn stop_notebook(&self) {
        if let Some(chooser) = &self.file_chooser {
            chooser.stop();
        }
    }

    pub fn back(&self) {
        let _ = self.webview.evaluate_script("history.back()");
    }

    pub fn forward(&self) {
        let _ = self.webview.evaluate_script("history.forward()");
    }

    pub fn reload(&self) {
        let _ = self.webview.reload();
    }

    /// 키보드 입력을 앱으로 돌려받는다 (브라우저 밖을 눌렀을 때)
    pub fn focus_app(&self) {
        let _ = self.webview.focus_parent();
    }
}

impl Drop for BrowserView {
    fn drop(&mut self) {
        tracing::info!("앱 안 브라우저 닫힘");
    }
}

fn to_wry(rect: egui::Rect, ppp: f32) -> wry::Rect {
    let px = |v: f32| (v * ppp).round().max(0.0);
    wry::Rect {
        position: wry::dpi::PhysicalPosition::new(px(rect.min.x) as i32, px(rect.min.y) as i32).into(),
        size: wry::dpi::PhysicalSize::new(px(rect.width()).max(1.0) as u32, px(rect.height()).max(1.0) as u32).into(),
    }
}

/// 응답을 받을 때마다 미디어 요청인지 보고 `shared` 에 넣는다.
unsafe fn watch_responses(webview: &WebView, shared: Arc<Mutex<CaptureState>>, ctx: egui::Context) -> windows::core::Result<()> {
    unsafe {
        let core = webview.webview().cast::<ICoreWebView2_2>()?;
        let mut token = 0i64;
        core.add_WebResourceResponseReceived(
            &WebResourceResponseReceivedEventHandler::create(Box::new(move |_, args| {
                let Some(args) = args else { return Ok(()) };
                let request = args.Request()?;
                let response = args.Response()?;
                let mut uri = PWSTR::null();
                request.Uri(&mut uri)?;
                let url = take_pwstr(uri);
                if !url.starts_with("http") {
                    return Ok(());
                }
                let mut status = 0;
                response.StatusCode(&mut status)?;
                let res_headers = response.Headers()?;
                let header = |name: windows::core::PCWSTR| {
                    let mut v = PWSTR::null();
                    if res_headers.GetHeader(name, &mut v).is_ok() { take_pwstr(v) } else { String::new() }
                };
                let content_type = header(windows::core::w!("Content-Type"));
                // 미디어가 아니면 요청 헤더(쿠키 포함)는 읽지도 않는다
                if super::capture::classify(&url, &content_type).is_none() {
                    return Ok(());
                }
                let content_range = header(windows::core::w!("Content-Range"));
                let content_length = header(windows::core::w!("Content-Length"));
                let request_headers = request_headers(&request.Headers()?).unwrap_or_default();
                let added = lock(&shared).record(Response {
                    url,
                    status,
                    content_type: &content_type,
                    content_range: &content_range,
                    content_length: &content_length,
                    request_headers,
                });
                if added {
                    tracing::info!("앱 안 브라우저에서 영상 요청 감지");
                    ctx.request_repaint();
                }
                Ok(())
            })),
            &mut token,
        )
    }
}

/// 요청 헤더 (이름, 값) 목록
unsafe fn request_headers(headers: &ICoreWebView2HttpRequestHeaders) -> windows::core::Result<Vec<(String, String)>> {
    let mut out = Vec::new();
    unsafe {
        let it = headers.GetIterator()?;
        let mut has = BOOL::default();
        it.HasCurrentHeader(&mut has)?;
        while has.as_bool() && out.len() < 100 {
            let (mut name, mut value) = (PWSTR::null(), PWSTR::null());
            it.GetCurrentHeader(&mut name, &mut value)?;
            out.push((take_pwstr(name), take_pwstr(value)));
            let mut next = BOOL::default();
            it.MoveNext(&mut next)?;
            has = next;
        }
    }
    Ok(out)
}
