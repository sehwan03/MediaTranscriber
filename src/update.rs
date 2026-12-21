//! 새 버전 알림: GitHub 최신 릴리즈를 확인해 지금 버전보다 새로우면 알린다.
//!
//! 다운로드·설치는 하지 않는다. 사용자가 알림을 누르면 릴리즈 페이지를 브라우저로 연다.
//! 보내는 것은 GitHub API 요청 1회뿐이며 사용자 정보는 포함하지 않는다.

use std::time::Duration;

const LATEST_RELEASE_API: &str = "https://api.github.com/repos/sehwan03/MediaTranscriber/releases/latest";
/// 열어도 되는 릴리즈 페이지 주소 접두사 (응답에 엉뚱한 주소가 와도 열지 않는다)
const RELEASES_PAGE_PREFIX: &str = "https://github.com/sehwan03/MediaTranscriber/releases/";

/// 지금보다 새 버전의 릴리즈
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NewRelease {
    /// 표시용 버전 (`0.4.0`)
    pub version: String,
    /// 릴리즈 페이지
    pub url: String,
}

/// 최신 릴리즈를 확인한다 (블로킹). 지금 버전이 최신이면 Ok(None).
pub fn check_latest(current: &str) -> Result<Option<NewRelease>, String> {
    let client = reqwest::blocking::Client::builder()
        .connect_timeout(Duration::from_secs(5))
        .timeout(Duration::from_secs(10))
        .user_agent(concat!("MediaTranscriber/", env!("CARGO_PKG_VERSION")))
        .build()
        .map_err(|e| e.to_string())?;
    let response = client
        .get(LATEST_RELEASE_API)
        .header("Accept", "application/vnd.github+json")
        .send()
        .map_err(|e| e.to_string())?;
    if !response.status().is_success() {
        return Err(format!("HTTP {}", response.status().as_u16()));
    }
    let body: serde_json::Value = response.json().map_err(|e| e.to_string())?;
    Ok(parse_release(&body, current))
}

/// GitHub 릴리즈 응답에서 지금보다 새 버전을 고른다. 초안·사전 릴리즈·형식이 다른 응답은 무시한다.
fn parse_release(body: &serde_json::Value, current: &str) -> Option<NewRelease> {
    if body["draft"].as_bool() == Some(true) || body["prerelease"].as_bool() == Some(true) {
        return None;
    }
    let tag = body["tag_name"].as_str()?;
    let url = body["html_url"].as_str()?;
    if !url.starts_with(RELEASES_PAGE_PREFIX) {
        return None;
    }
    let latest = parse_version(tag)?;
    (latest > parse_version(current)?).then(|| NewRelease {
        version: tag.trim_start_matches(['v', 'V']).to_owned(),
        url: url.to_owned(),
    })
}

/// `v0.3.0` / `0.3.0` → (0, 3, 0). 숫자 세 개가 아니면 None.
fn parse_version(s: &str) -> Option<(u64, u64, u64)> {
    let mut parts = s.trim().trim_start_matches(['v', 'V']).split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let v = (next()?, next()?, next()?);
    parts.next().is_none().then_some(v)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn release(tag: &str) -> serde_json::Value {
        json!({
            "tag_name": tag,
            "html_url": format!("https://github.com/sehwan03/MediaTranscriber/releases/tag/{tag}"),
            "draft": false,
            "prerelease": false,
        })
    }

    #[test]
    fn versions_parse() {
        assert_eq!(parse_version("v0.3.0"), Some((0, 3, 0)));
        assert_eq!(parse_version("1.10.2"), Some((1, 10, 2)));
        assert_eq!(parse_version("0.3"), None);
        assert_eq!(parse_version("0.4.0-beta"), None);
        assert_eq!(parse_version("0.3.0.1"), None);
    }

    #[test]
    fn only_newer_release_is_reported() {
        let r = parse_release(&release("v0.4.0"), "0.3.0").expect("newer");
        assert_eq!(r.version, "0.4.0");
        assert!(r.url.ends_with("/tag/v0.4.0"));
        assert_eq!(parse_release(&release("v0.10.0"), "0.9.5").map(|r| r.version).as_deref(), Some("0.10.0"));
        assert!(parse_release(&release("v0.3.0"), "0.3.0").is_none());
        assert!(parse_release(&release("v0.2.9"), "0.3.0").is_none());
    }

    #[test]
    fn suspicious_or_unfinished_releases_are_ignored() {
        let mut pre = release("v0.4.0");
        pre["prerelease"] = json!(true);
        assert!(parse_release(&pre, "0.3.0").is_none());
        let mut other = release("v0.4.0");
        other["html_url"] = json!("https://example.com/MediaTranscriber/releases/tag/v0.4.0");
        assert!(parse_release(&other, "0.3.0").is_none());
        assert!(parse_release(&json!({"message": "Not Found"}), "0.3.0").is_none());
    }
}
