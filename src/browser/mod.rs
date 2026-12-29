//! 앱 안 브라우저: 로그인한 뒤 재생해야 영상 주소가 나오는 페이지(학교 LMS 등)를 앱 창 안에서 열고,
//! 재생할 때 나가는 영상 요청을 감지해 URL 변환 목록에 넣는다.
//!
//! - DRM 으로 보호된 영상은 감지만 하고 처리하지 않는다 (우회하지 않음).
//! - 쿠키 등 요청 헤더는 메모리에만 두고 로그·설정 파일에 남기지 않는다.

pub mod capture;
#[cfg(windows)]
mod file_chooser;
#[cfg(windows)]
pub mod profile;
#[cfg(windows)]
mod view;

#[cfg(windows)]
pub use file_chooser::NotebookState;
#[cfg(windows)]
pub use view::{BrowserView, runtime_version};

/// WebView2 런타임 설치 안내 주소 (Microsoft 공식)
pub const WEBVIEW2_DOWNLOAD_URL: &str = "https://developer.microsoft.com/microsoft-edge/webview2/";
