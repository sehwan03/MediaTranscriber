//! WebView2 데이터 폴더 관리: 로그인(쿠키)은 두고, 쌓이기만 하는 파일을 지운다.
//!
//! - 오류 보고(메모리 덤프)는 항상 지운다. 크기가 크고, 그때의 메모리 내용이 들어 있을 수 있다.
//! - 캐시는 합계가 [`CACHE_LIMIT`] 를 넘을 때만 지운다 (매번 지우면 페이지가 느리게 열린다).
//! - 다른 창이 쓰고 있는 폴더는 건드리지 않는다.

use std::path::{Path, PathBuf};

const CACHE_LIMIT: u64 = 150 * 1024 * 1024;
const CACHES: [&str; 6] = [
    "Default/Cache",
    "Default/Code Cache",
    "Default/GPUCache",
    "GrShaderCache",
    "ShaderCache",
    "GPUPersistentCache",
];

fn dir_size(dir: &Path) -> u64 {
    let Ok(entries) = std::fs::read_dir(dir) else { return 0 };
    entries
        .filter_map(Result::ok)
        .filter_map(|e| e.metadata().ok().map(|m| (e, m))) // 링크는 따라가지 않는다
        .map(|(e, m)| if m.is_dir() { dir_size(&e.path()) } else { m.len() })
        .sum()
}

fn remove(dir: &Path) {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => {
            tracing::warn!(error = %e, "브라우저 임시 파일 삭제 실패");
        }
        _ => {}
    }
}

/// 브라우저를 열기 직전에 부른다. `data_dir` 은 WebView2 에 넘기는 폴더.
pub fn trim(data_dir: &Path) {
    trim_over(data_dir, CACHE_LIMIT);
}

fn trim_over(data_dir: &Path, limit: u64) {
    let root = data_dir.join("EBWebView");
    // 쓰는 중이면 브라우저가 이 파일을 잡고 있어 지울 수 없다
    match std::fs::remove_file(root.join("lockfile")) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return,
        _ => {}
    }
    remove(&root.join("Crashpad").join("reports"));
    let caches: Vec<PathBuf> = CACHES.iter().map(|c| root.join(c)).collect();
    if caches.iter().map(|c| dir_size(c)).sum::<u64>() > limit {
        caches.iter().for_each(|c| remove(c));
        tracing::info!("브라우저 캐시 정리");
    }
}

/// 0.4.0 까지 강의용 브라우저가 실행 파일 옆에 만들던 폴더를 지운다 (InPrivate 라 로그인은 없다).
pub fn remove_legacy() {
    let Ok(exe) = std::env::current_exe() else { return };
    let mut name = exe.into_os_string();
    name.push(".WebView2");
    let dir = PathBuf::from(name);
    if dir.is_dir() {
        remove(&dir);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dumps_and_large_caches_go_but_login_stays() {
        let dir = std::env::temp_dir().join(format!("media_transcriber_profile_{}", std::process::id()));
        let root = dir.join("EBWebView");
        let put = |p: &str| {
            let p = root.join(p);
            std::fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
            std::fs::write(&p, [0u8; 100]).expect("write");
            p
        };
        let cookies = put("Default/Network/Cookies");
        let state = put("Local State");
        let dump = put("Crashpad/reports/a.dmp");
        let cache = put("Default/Cache/Cache_Data/data_1");

        trim_over(&dir, 1000);
        assert!(!dump.exists());
        assert!(cache.exists(), "작은 캐시는 남긴다");
        trim_over(&dir, 50);
        assert!(!cache.exists());
        assert!(cookies.exists() && state.exists(), "로그인은 남아야 함");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn folder_in_use_is_left_alone() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("media_transcriber_profile_lock_{}", std::process::id()));
        let dump = dir.join("EBWebView/Crashpad/reports/a.dmp");
        std::fs::create_dir_all(dump.parent().expect("parent")).expect("mkdir");
        std::fs::write(&dump, b"x").expect("write");
        let lock = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .share_mode(0)
            .open(dir.join("EBWebView/lockfile"))
            .expect("lock");
        trim(&dir);
        assert!(dump.exists());
        drop(lock);
        trim(&dir);
        assert!(!dump.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
