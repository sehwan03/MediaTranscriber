pub mod secret;
pub mod settings;

use std::path::PathBuf;

use directories::ProjectDirs;

pub use settings::{CloudProvider, EngineMode, Language, Settings, WhisperModel};

/// 애플리케이션이 사용하는 사용자별 경로 모음.
///
/// - 설정: `%APPDATA%\MediaTranscriber\config\settings.json`
/// - 로그: `%LOCALAPPDATA%\MediaTranscriber\data\logs`
/// - 모델: `%LOCALAPPDATA%\MediaTranscriber\data\models`
#[derive(Debug, Clone)]
pub struct AppPaths {
    pub settings_file: PathBuf,
    pub log_dir: PathBuf,
    pub models_dir: PathBuf,
    /// 앱이 자동 설치한 FFmpeg 폴더
    pub ffmpeg_dir: PathBuf,
    /// 앱이 자동 설치한 yt-dlp 폴더
    pub ytdlp_dir: PathBuf,
    /// 강의용 앱 안 브라우저 데이터 (InPrivate 라 로그인은 남지 않는다)
    pub browser_dir: PathBuf,
    /// Colab 용 브라우저 데이터 (Google 로그인 유지)
    pub colab_dir: PathBuf,
    /// URL 변환용 임시 오디오 폴더 (작업 후 자동 삭제)
    pub temp_dir: PathBuf,
    /// 저장 폴더에 쓸 수 없을 때 결과를 남기는 곳
    pub rescue_dir: PathBuf,
    /// 출력 경로를 지정하지 않았을 때 사용할 기본 위치 (문서\MediaTranscriber)
    pub default_output_dir: PathBuf,
}

impl AppPaths {
    pub fn resolve() -> Option<Self> {
        let dirs = ProjectDirs::from("", "", crate::APP_NAME)?;
        let default_output_dir = directories::UserDirs::new()
            .and_then(|u| u.document_dir().map(|d| d.join(crate::APP_NAME)))
            .unwrap_or_else(|| dirs.data_local_dir().join("output"));

        Some(Self {
            settings_file: dirs.config_dir().join("settings.json"),
            log_dir: dirs.data_local_dir().join("logs"),
            models_dir: dirs.data_local_dir().join("models"),
            ffmpeg_dir: dirs.data_local_dir().join("ffmpeg"),
            ytdlp_dir: dirs.data_local_dir().join("yt-dlp"),
            browser_dir: dirs.data_local_dir().join("browser"),
            colab_dir: dirs.data_local_dir().join("colab"),
            rescue_dir: dirs.data_local_dir().join("output"),
            temp_dir: dirs.data_local_dir().join("tmp"),
            default_output_dir,
        })
    }
}
