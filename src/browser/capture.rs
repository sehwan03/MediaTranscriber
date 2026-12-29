//! 앱 안 브라우저에서 잡은 미디어 요청 정리 (화면·플랫폼과 무관한 부분).
//!
//! - 재생 중 나가는 요청 중 영상·오디오·HLS·DASH 응답만 남긴다 (HLS 조각, 플레이어 부속 영상, 작은 파일 제외).
//! - 같은 영상의 구간 요청은 하나로 합치고, 서명 쿼리가 바뀌면 새 주소·헤더로 갱신한다.
//! - 요청 헤더는 FFmpeg 로 넘길 4가지(Cookie · Referer · User-Agent · Origin)만 메모리에 둔다.
//!   쿠키 값은 로그·설정 파일에 남기지 않는다.

use std::time::Duration;

use crate::url::safety::{clean_header, redact_url, validate_url};
use crate::url::{DirectMedia, RequestOpts, UrlVideo};

/// 잡아 둘 최대 개수
const MAX_ITEMS: usize = 50;
/// 크기를 알 때 이보다 작은 영상은 버린다 (짧은 효과음·반복 배경 영상 등)
const MIN_MEDIA_BYTES: u64 = 256 * 1024;
/// 조각 단위로만 요청이 나가 미디어 주소로는 받을 수 없는 곳 (페이지 주소로 찾아야 한다)
const SEGMENTED_HOSTS: &[&str] = &["googlevideo.com", "akamaihd.net/hds", "vimeocdn.com"];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaKind {
    Hls,
    Dash,
    Video,
    Audio,
}

impl MediaKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hls => "HLS",
            Self::Dash => "DASH",
            Self::Video => "영상",
            Self::Audio => "오디오",
        }
    }
}

/// 잡은 미디어 요청 하나
#[derive(Clone)]
pub struct Captured {
    pub url: String,
    pub kind: MediaKind,
    /// FFmpeg 로 넘길 요청 헤더 (허용 목록·값 검증을 통과한 것만)
    pub headers: Vec<(String, String)>,
    /// 잡을 때의 페이지 제목과 주소
    pub title: String,
    pub page_url: String,
    /// 전체 크기 (응답에서 알 수 있을 때)
    pub size: Option<u64>,
}

impl std::fmt::Debug for Captured {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Captured")
            .field("url", &redact_url(&self.url))
            .field("kind", &self.kind)
            .field("headers", &self.headers.iter().map(|(n, _)| n.as_str()).collect::<Vec<_>>())
            .field("size", &self.size)
            .finish()
    }
}

/// 브라우저 창과 화면이 함께 보는 상태 (WebView2 이벤트가 채우고, 화면이 읽는다)
#[derive(Debug, Default)]
pub struct CaptureState {
    pub items: Vec<Captured>,
    /// 지금 페이지가 DRM 재생(EME)을 요청했으면 그 방식 이름 (페이지를 옮기면 지운다)
    pub drm: Option<String>,
    /// DRM 재생을 요청한 페이지들 (쿼리 제외 주소). 이 페이지에서 잡은 영상은 처리하지 않는다.
    pub drm_pages: Vec<String>,
    pub page_url: String,
    pub title: String,
    pub loading: bool,
    /// 새 창으로 열려던 주소 (같은 창에서 연다)
    pub pending_nav: Option<String>,
}

/// 응답 하나의 정보
pub struct Response<'a> {
    pub url: String,
    pub status: i32,
    pub content_type: &'a str,
    pub content_range: &'a str,
    pub content_length: &'a str,
    pub request_headers: Vec<(String, String)>,
}

/// 주소·응답 형식으로 미디어 종류를 정한다. HLS·DASH 조각은 None.
pub fn classify(url: &str, content_type: &str) -> Option<MediaKind> {
    let path = url.split(['?', '#']).next().unwrap_or(url).to_ascii_lowercase();
    let ct = content_type.to_ascii_lowercase();
    let ends = |exts: &[&str]| exts.iter().any(|e| path.ends_with(e));
    if ends(&[".ts", ".m4s", ".m4f", ".aac.part"]) || ct.contains("mp2t") || ct.contains("iso.segment") {
        return None;
    }
    if ends(&[".m3u8"]) || ct.contains("mpegurl") {
        Some(MediaKind::Hls)
    } else if ends(&[".mpd"]) || ct.contains("dash+xml") {
        Some(MediaKind::Dash)
    } else if ct.starts_with("video/") || ends(&[".mp4", ".webm", ".mov", ".m4v", ".mkv"]) {
        Some(MediaKind::Video)
    } else if ct.starts_with("audio/") || ends(&[".m4a", ".mp3", ".aac", ".ogg", ".opus", ".wav", ".flac"]) {
        Some(MediaKind::Audio)
    } else {
        None
    }
}

/// `Content-Range: bytes 0-1/12345` 또는 `Content-Length` 에서 전체 크기
pub fn total_size(status: i32, content_range: &str, content_length: &str) -> Option<u64> {
    if let Some((_, total)) = content_range.rsplit_once('/') {
        return total.trim().parse().ok();
    }
    if status == 200 {
        return content_length.trim().parse().ok();
    }
    None
}

fn segmented_host(url: &str) -> bool {
    let lower = redact_url(url).to_ascii_lowercase();
    SEGMENTED_HOSTS.iter().any(|h| lower.contains(h))
}

impl CaptureState {
    /// 응답 하나를 살펴 미디어면 목록에 넣는다. 새로 넣었으면 true.
    pub fn record(&mut self, r: Response<'_>) -> bool {
        if !(200..300).contains(&r.status) {
            return false;
        }
        let Ok(url) = validate_url(&r.url) else { return false };
        let Some(kind) = classify(&url, r.content_type) else { return false };
        let path = redact_url(&url);
        if segmented_host(&url) || crate::url::page::is_ignored_media(&path) {
            return false;
        }
        let size = total_size(r.status, r.content_range, r.content_length);
        if matches!(kind, MediaKind::Video | MediaKind::Audio) && size.is_some_and(|s| s < MIN_MEDIA_BYTES) {
            return false;
        }
        let headers: Vec<(String, String)> = r
            .request_headers
            .iter()
            .filter_map(|(n, v)| clean_header(n, v))
            .map(|(n, v)| (n.to_owned(), v))
            .collect();
        // 같은 영상(쿼리 제외 주소)이면 최신 주소·헤더로 갱신 (서명이 새로 발급되었을 수 있다)
        if let Some(existing) = self.items.iter_mut().find(|c| redact_url(&c.url) == path) {
            existing.url = url;
            existing.headers = headers;
            existing.size = size.or(existing.size);
            return false;
        }
        if self.items.len() >= MAX_ITEMS {
            return false;
        }
        self.items.push(Captured {
            url,
            kind,
            headers,
            title: self.title.clone(),
            page_url: self.page_url.clone(),
            size,
        });
        true
    }

    /// 페이지가 DRM 재생을 요청함
    pub fn mark_drm(&mut self, key_system: &str) {
        self.drm = Some(key_system.to_owned());
        let page = redact_url(&self.page_url);
        if !self.drm_pages.contains(&page) {
            self.drm_pages.push(page);
        }
    }

    /// 새 페이지로 이동 시작
    pub fn page_started(&mut self, url: String) {
        self.drm = None;
        self.loading = true;
        self.page_url = url;
    }

    /// 이 영상을 잡은 페이지가 DRM 재생을 요청했는지
    pub fn is_drm(&self, item: &Captured) -> bool {
        self.drm_pages.contains(&redact_url(&item.page_url))
    }

    /// 목록에 넣을 수 있는(DRM 이 아닌) 영상 수
    pub fn usable_count(&self) -> usize {
        self.items.iter().filter(|c| !self.is_drm(c)).count()
    }

    /// 잡은 미디어를 URL 화면의 영상 목록 항목으로 바꾼다.
    pub fn to_videos(&self) -> Vec<UrlVideo> {
        let total = self.items.len();
        self.items
            .iter()
            .enumerate()
            .map(|(i, c)| {
                let name = redact_url(&c.url).rsplit('/').next().unwrap_or_default().to_owned();
                let base = if c.title.trim().is_empty() { name.clone() } else { c.title.trim().to_owned() };
                let title = if total > 1 { format!("{base} ({})", i + 1) } else { base };
                let ext = match c.kind {
                    MediaKind::Hls => "HLS".to_owned(),
                    MediaKind::Dash => "DASH".to_owned(),
                    _ => name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).filter(|e| e.len() <= 4).unwrap_or_else(|| "mp4".to_owned()),
                };
                let referer = c
                    .headers
                    .iter()
                    .find(|(n, _)| n == "Referer")
                    .map(|(_, v)| v.clone())
                    .unwrap_or_else(|| c.page_url.clone());
                UrlVideo {
                    source_url: if c.page_url.is_empty() { redact_url(&c.url) } else { c.page_url.clone() },
                    playlist_index: None,
                    id: name,
                    title,
                    duration: None::<Duration>,
                    ext,
                    resolution: None,
                    has_video: c.kind != MediaKind::Audio,
                    is_live: false,
                    drm: self.is_drm(c),
                    extractor: "browser".to_owned(),
                    media_url: Some(c.url.clone()),
                    direct: Some(DirectMedia {
                        url: c.url.clone(),
                        referer,
                        headers: c.headers.iter().filter(|(n, _)| n != "Referer").cloned().collect(),
                        browser: true,
                    }),
                    request: RequestOpts::default(),
                }
            })
            .collect()
    }

    /// 브라우저를 닫을 때: 잡은 주소·헤더를 모두 지운다
    pub fn clear(&mut self) {
        *self = Self::default();
    }
}

/// HLS 목록을 받아 정리한다 (백그라운드에서).
/// - 마스터 목록이면 그 안의 화질별 목록(같이 잡혔을 수 있음)을 목록에서 뺀다 (마스터 하나로 최고 화질을 받는다).
/// - DRM 방식 암호화(SAMPLE-AES, Widevine·PlayReady·FairPlay 키)면 DRM 으로 표시한다.
pub fn refine_hls(videos: &mut Vec<UrlVideo>, cancel: &std::sync::atomic::AtomicBool) {
    let Ok(http) = reqwest::blocking::Client::builder()
        .timeout(Duration::from_secs(15))
        .redirect(reqwest::redirect::Policy::limited(5))
        .build()
    else {
        return;
    };
    let mut variants: Vec<String> = Vec::new();
    for v in videos.iter_mut().filter(|v| v.ext == "HLS") {
        if cancel.load(std::sync::atomic::Ordering::Relaxed) {
            return;
        }
        let Some(direct) = &v.direct else { continue };
        let Some(text) = fetch_playlist(&http, direct) else { continue };
        if hls_has_drm(&text) {
            v.drm = true;
        }
        if text.contains("#EXT-X-STREAM-INF") {
            variants.extend(hls_variants(&text, &direct.url));
            // 화질별 목록 하나를 열어 생방송인지 본다
            let first = text.lines().map(str::trim).find(|l| !l.is_empty() && !l.starts_with('#'));
            let media = first.and_then(|l| reqwest::Url::parse(&direct.url).ok()?.join(l).ok()).and_then(|url| {
                let mut one = direct.clone();
                one.url = url.into();
                fetch_playlist(&http, &one)
            });
            v.is_live = media.is_some_and(|m| hls_is_live(&m));
        } else {
            v.is_live = hls_is_live(&text);
        }
    }
    if !variants.is_empty() {
        videos.retain(|v| !(v.ext == "HLS" && v.direct.as_ref().is_some_and(|d| variants.contains(&redact_url(&d.url)))));
    }
}

fn fetch_playlist(http: &reqwest::blocking::Client, direct: &DirectMedia) -> Option<String> {
    let mut req = http.get(&direct.url);
    let mut all = vec![("Referer".to_owned(), direct.referer.clone())];
    all.extend(direct.headers.iter().cloned());
    for (n, v) in &all {
        if let Some((name, value)) = clean_header(n, v) {
            req = req.header(name, value);
        }
    }
    let resp = req.send().ok()?.error_for_status().ok()?;
    if resp.content_length().is_some_and(|l| l > 2 * 1024 * 1024) {
        return None;
    }
    let text = resp.text().ok()?;
    text.trim_start().starts_with("#EXTM3U").then_some(text)
}

/// 끝 표시가 없는 목록은 계속 늘어나는 생방송이다 (받으면 방송이 끝날 때까지 끝나지 않는다)
pub fn hls_is_live(text: &str) -> bool {
    text.contains("#EXTINF") && !text.contains("#EXT-X-ENDLIST") && !text.contains("#EXT-X-PLAYLIST-TYPE:VOD")
}

/// DRM 방식 암호화 표시가 있는지 (일반 AES-128 은 표준 암호화라 DRM 이 아니다)
pub fn hls_has_drm(text: &str) -> bool {
    let upper = text.to_ascii_uppercase();
    upper.lines().filter(|l| l.starts_with("#EXT-X-KEY") || l.starts_with("#EXT-X-SESSION-KEY")).any(|l| {
        l.contains("SAMPLE-AES")
            || l.contains("EDEF8BA9-79D6-4ACE-A3C8-27DCD51D21ED") // Widevine
            || l.contains("9A04F079-9840-4286-AB92-E65BE0885F95") // PlayReady
            || l.contains("COM.APPLE.STREAMINGKEYDELIVERY")
            || l.contains("COM.WIDEVINE")
            || l.contains("COM.MICROSOFT.PLAYREADY")
    })
}

/// 마스터 목록 안의 화질별 목록 주소 (쿼리 제외)
pub fn hls_variants(text: &str, base: &str) -> Vec<String> {
    let Ok(base) = reqwest::Url::parse(base) else { return Vec::new() };
    let mut out = Vec::new();
    let mut next_is_variant = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with("#EXT-X-STREAM-INF") {
            next_is_variant = true;
        } else if let Some(uri) = line.strip_prefix("#EXT-X-MEDIA:").and_then(|l| attr(l, "URI")) {
            if let Ok(u) = base.join(&uri) {
                out.push(redact_url(u.as_str()));
            }
        } else if next_is_variant && !line.is_empty() && !line.starts_with('#') {
            next_is_variant = false;
            if let Ok(u) = base.join(line) {
                out.push(redact_url(u.as_str()));
            }
        }
    }
    out
}

fn attr(line: &str, name: &str) -> Option<String> {
    let key = format!("{name}=\"");
    let start = line.find(&key)? + key.len();
    let end = line[start..].find('"')? + start;
    Some(line[start..end].to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(url: &str, ct: &'static str, headers: &[(&str, &str)]) -> Response<'static> {
        Response {
            url: url.to_owned(),
            status: 206,
            content_type: ct,
            content_range: "bytes 0-1/90000000",
            content_length: "2",
            request_headers: headers.iter().map(|(n, v)| ((*n).to_owned(), (*v).to_owned())).collect(),
        }
    }

    #[test]
    fn classifies_media_and_skips_segments() {
        assert_eq!(classify("https://a/x/index.m3u8?t=1", ""), Some(MediaKind::Hls));
        assert_eq!(classify("https://a/manifest", "application/dash+xml"), Some(MediaKind::Dash));
        assert_eq!(classify("https://a/v.mp4", "application/octet-stream"), Some(MediaKind::Video));
        assert_eq!(classify("https://a/play", "audio/mpeg"), Some(MediaKind::Audio));
        assert_eq!(classify("https://a/seg1.ts", "video/mp2t"), None);
        assert_eq!(classify("https://a/chunk.m4s", "video/iso.segment"), None);
        assert_eq!(classify("https://a/page.html", "text/html"), None);
    }

    #[test]
    fn total_size_from_range_or_length() {
        assert_eq!(total_size(206, "bytes 0-1/12345", ""), Some(12345));
        assert_eq!(total_size(200, "", "777"), Some(777));
        assert_eq!(total_size(206, "", "2"), None);
    }

    #[test]
    fn record_dedups_filters_and_keeps_only_safe_headers() {
        let mut s = CaptureState { title: "3주차 강의".to_owned(), page_url: "https://lms.example/lecture".to_owned(), ..Default::default() };
        let headers = [
            ("Cookie", "session=abc"),
            ("Referer", "https://lms.example/lecture"),
            ("User-Agent", "Mozilla/5.0"),
            ("Authorization", "Bearer secret"),
            ("X-Evil", "a\r\nInjected: 1"),
        ];
        assert!(s.record(resp("https://cdn.example/v/lec.mp4?sig=1", "video/mp4", &headers)));
        // 같은 영상의 다음 구간 요청 + 새 서명 → 하나로 합치고 주소 갱신
        assert!(!s.record(resp("https://cdn.example/v/lec.mp4?sig=2", "video/mp4", &headers)));
        assert_eq!(s.items.len(), 1);
        assert!(s.items[0].url.ends_with("sig=2"));
        let names: Vec<&str> = s.items[0].headers.iter().map(|(n, _)| n.as_str()).collect();
        assert_eq!(names, ["Cookie", "Referer", "User-Agent"]);
        // 플레이어 부속 영상, 조각, 실패 응답, 작은 파일, 조각 단위 호스트는 버린다
        assert!(!s.record(resp("https://cdn.example/uniplayer/intro.mp4", "video/mp4", &[])));
        assert!(!s.record(resp("https://cdn.example/seg0.ts", "video/mp2t", &[])));
        let mut small = resp("https://cdn.example/bg.mp4", "video/mp4", &[]);
        small.content_range = "bytes 0-1/1000";
        assert!(!s.record(small));
        let mut denied = resp("https://cdn.example/other.mp4", "video/mp4", &[]);
        denied.status = 403;
        assert!(!s.record(denied));
        assert!(!s.record(resp("https://rr1.googlevideo.com/videoplayback?x=1", "video/mp4", &[])));
        assert_eq!(s.items.len(), 1);
    }

    #[test]
    fn rejects_header_injection_values() {
        let mut s = CaptureState::default();
        s.record(resp("https://cdn.example/a.m3u8", "application/vnd.apple.mpegurl", &[("Cookie", "a=1\r\nX: y"), ("Referer", "javascript:alert(1)")]));
        assert!(s.items[0].headers.is_empty());
    }

    #[test]
    fn converts_to_videos_with_browser_direct_media() {
        let mut s = CaptureState { title: "강의".to_owned(), page_url: "https://lms.example/p".to_owned(), ..Default::default() };
        s.record(resp("https://cdn.example/a.mp4?sig=1", "video/mp4", &[("Cookie", "s=1"), ("Referer", "https://lms.example/p")]));
        s.record(resp("https://cdn.example/b/index.m3u8", "application/vnd.apple.mpegurl", &[]));
        let v = s.to_videos();
        assert_eq!(v.len(), 2);
        assert_eq!(v[0].title, "강의 (1)");
        assert_eq!(v[0].ext, "mp4");
        assert_eq!(v[1].ext, "HLS");
        let d = v[0].direct.as_ref().expect("direct");
        assert!(d.browser);
        assert_eq!(d.referer, "https://lms.example/p");
        assert_eq!(d.headers, vec![("Cookie".to_owned(), "s=1".to_owned())]);
        assert_eq!(d.header_block(), "Referer: https://lms.example/p\r\nCookie: s=1\r\n");
        // Debug 출력에는 쿠키 값·서명 쿼리가 나오지 않는다
        let dbg = format!("{:?}", v[0]);
        assert!(!dbg.contains("s=1") && !dbg.contains("sig=1"), "{dbg}");
        // 서명이 바뀌어도 같은 영상으로 본다
        assert_eq!(v[0].key(), "browser:https://cdn.example/a.mp4");
        // DRM 을 요청한 페이지에서 잡은 영상만 막는다
        s.page_url = "https://lms.example/drm".to_owned();
        s.mark_drm("com.widevine.alpha");
        assert!(s.to_videos()[0].unsupported_reason().is_none());
        s.record(resp("https://cdn.example/c.mp4", "video/mp4", &[]));
        let v = s.to_videos();
        assert!(v[2].unsupported_reason().is_some());
        assert_eq!(s.usable_count(), 2);
        // 다른 페이지로 옮기면 지금 페이지의 DRM 표시는 지운다
        s.page_started("https://lms.example/next".to_owned());
        assert!(s.drm.is_none() && s.is_drm(&s.items[2]));
    }

    #[test]
    fn hls_master_variants_and_drm() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\n720p/index.m3u8?t=1\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",URI=\"audio/en.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=400000\nhttps://other.example/360p.m3u8\n";
        let v = hls_variants(master, "https://cdn.example/v/master.m3u8?sig=9");
        assert_eq!(v, ["https://cdn.example/v/720p/index.m3u8", "https://cdn.example/v/audio/en.m3u8", "https://other.example/360p.m3u8"]);
        assert!(hls_is_live("#EXTM3U\n#EXTINF:6,\na.ts\n"));
        assert!(!hls_is_live("#EXTM3U\n#EXTINF:6,\na.ts\n#EXT-X-ENDLIST\n"));
        assert!(!hls_is_live("#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=1\nv.m3u8\n"));
        assert!(!hls_has_drm("#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"key.bin\"\n"));
        assert!(hls_has_drm("#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\",KEYFORMAT=\"com.apple.streamingkeydelivery\"\n"));
    }
}
