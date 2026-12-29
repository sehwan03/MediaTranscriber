use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::engine_selector::BenchmarkResult;
use crate::utils::error::AppError;

/// 음성 인식 실행 모드.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum EngineMode {
    #[default]
    Auto,
    Local,
    Cloud,
}


/// 로컬 Whisper 모델 (whisper.cpp ggml 형식).
///
/// settings.json 에는 변형 이름(`"Base"`, `"LargeV3TurboQ5"` 등)으로 저장된다.
/// 새 변형은 뒤에만 추가하고 기존 이름은 바꾸지 않는다 (이전 설정 파일 호환).
/// 선언 순서는 UI 표시 순서일 뿐 메모리/품질 순서가 아니다 — 대체 모델은 [`Self::fallbacks`] 참고.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum WhisperModel {
    Tiny,
    #[default]
    Base,
    Small,
    Medium,
    /// large-v3-turbo q5_0 양자화 (인코더 32층 / 디코더 4층). Medium 보다 작고 빠르면서 더 정확하다.
    LargeV3TurboQ5,
    /// large-v3-turbo 원본 fp16
    LargeV3Turbo,
}

impl WhisperModel {
    pub const ALL: [Self; 6] =
        [Self::Tiny, Self::Base, Self::Small, Self::Medium, Self::LargeV3TurboQ5, Self::LargeV3Turbo];

    /// [`Self::ALL`] 안의 위치 (모델별 상태 배열 인덱스).
    pub fn index(self) -> usize {
        match self {
            Self::Tiny => 0,
            Self::Base => 1,
            Self::Small => 2,
            Self::Medium => 3,
            Self::LargeV3TurboQ5 => 4,
            Self::LargeV3Turbo => 5,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Tiny => "Tiny",
            Self::Base => "Base",
            Self::Small => "Small",
            Self::Medium => "Medium",
            Self::LargeV3TurboQ5 => "Large-v3 Turbo (Q5)",
            Self::LargeV3Turbo => "Large-v3 Turbo",
        }
    }

    /// 추론 시 예상 메모리 사용량 (MiB, whisper.cpp README 기준 근사값).
    /// large-v3-turbo 는 README 에 값이 없어 모델 파일 크기 + 로드 로그의 KV 캐시·계산 버퍼(약 400 MB)로 잡은 근사값.
    pub fn approx_memory_mb(self) -> u32 {
        match self {
            Self::Tiny => 273,
            Self::Base => 388,
            Self::Small => 852,
            Self::Medium => 2100,
            Self::LargeV3TurboQ5 => 1000,
            Self::LargeV3Turbo => 2000,
        }
    }

    /// 메모리가 부족할 때 시도할 순서 (자신 포함, 정확도 높은 것부터, 메모리 사용량은 줄어드는 순).
    /// Medium 은 turbo-q5 보다 메모리를 더 쓰므로 turbo 계열의 대체 후보에서 빠진다.
    pub fn fallbacks(self) -> &'static [Self] {
        match self {
            Self::Tiny => &[Self::Tiny],
            Self::Base => &[Self::Base, Self::Tiny],
            Self::Small => &[Self::Small, Self::Base, Self::Tiny],
            Self::Medium => &[Self::Medium, Self::LargeV3TurboQ5, Self::Small, Self::Base, Self::Tiny],
            Self::LargeV3TurboQ5 => &[Self::LargeV3TurboQ5, Self::Small, Self::Base, Self::Tiny],
            Self::LargeV3Turbo => {
                &[Self::LargeV3Turbo, Self::LargeV3TurboQ5, Self::Small, Self::Base, Self::Tiny]
            }
        }
    }
}

/// 인식 언어.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Language {
    #[default]
    Auto,
    Korean,
    English,
}

impl Language {
    pub const ALL: [Self; 3] = [Self::Auto, Self::Korean, Self::English];

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "자동 감지",
            Self::Korean => "한국어",
            Self::English => "English",
        }
    }

    /// Whisper / OpenAI API 에 전달할 ISO-639-1 코드. 자동 감지는 None.
    pub fn code(self) -> Option<&'static str> {
        match self {
            Self::Auto => None,
            Self::Korean => Some("ko"),
            Self::English => Some("en"),
        }
    }
}

/// Cloud 음성 인식 공급자.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CloudProvider {
    #[default]
    OpenAi,
    Gemini,
    /// 사용자의 Google Colab GPU. API Key 없이 앱 안 브라우저에서 노트북을 실행한다.
    Colab,
}

impl CloudProvider {
    /// 화면 표시 순서
    pub const ALL: [Self; 3] = [Self::Colab, Self::OpenAi, Self::Gemini];

    /// API Key 로 접속하는 공급자인지
    pub fn uses_api_key(self) -> bool {
        self != Self::Colab
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::OpenAi => "OpenAI",
            Self::Gemini => "Google Gemini",
            Self::Colab => "Google Colab",
        }
    }

    pub fn index(self) -> usize {
        match self {
            Self::OpenAi => 0,
            Self::Gemini => 1,
            Self::Colab => 2,
        }
    }

    /// API Key 입력란 힌트
    pub fn key_hint(self) -> &'static str {
        match self {
            Self::OpenAi => "sk-...",
            Self::Gemini => "AIza...",
            Self::Colab => "",
        }
    }
}

/// 공급자별 기본값.
/// - OpenAI: 2026-11 문서 기준 신규 권장 모델 `gpt-transcribe`
///   (whisper-1 / gpt-4o-*-transcribe 는 2027-02-26 종료 예정)
/// - Gemini: 2026-11 문서 기준 무료 등급·오디오 입력이 확인된 가장 저렴/빠른 안정 모델
pub const DEFAULT_OPENAI_BASE_URL: &str = "https://api.openai.com/v1";
pub const DEFAULT_OPENAI_MODEL: &str = "gpt-transcribe";
pub const DEFAULT_GEMINI_BASE_URL: &str = "https://generativelanguage.googleapis.com/v1beta";
pub const DEFAULT_GEMINI_MODEL: &str = "gemini-3.5-flash-lite";
/// 노트북(colab/MediaTranscriber.ipynb)이 쓰는 모델 (표시용)
const COLAB_MODEL: &str = "large-v3-turbo";

/// 공급자 하나의 접속 설정.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ProviderSettings {
    pub base_url: String,
    pub model: String,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self::defaults(CloudProvider::OpenAi)
    }
}

impl ProviderSettings {
    pub fn defaults(provider: CloudProvider) -> Self {
        let (base_url, model) = match provider {
            CloudProvider::OpenAi => (DEFAULT_OPENAI_BASE_URL, DEFAULT_OPENAI_MODEL),
            CloudProvider::Gemini => (DEFAULT_GEMINI_BASE_URL, DEFAULT_GEMINI_MODEL),
            CloudProvider::Colab => ("", COLAB_MODEL),
        };
        Self { base_url: base_url.to_owned(), model: model.to_owned() }
    }
}

fn default_gemini() -> ProviderSettings {
    ProviderSettings::defaults(CloudProvider::Gemini)
}

/// Cloud API 관련 설정. 모델명/주소/제한값은 코드에 흩어 두지 않고 여기서 관리한다.
/// API Key 는 이 파일에 절대 저장하지 않는다 (config::secret 참고).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CloudSettings {
    pub provider: CloudProvider,
    pub openai: ProviderSettings,
    #[serde(default = "default_gemini")]
    pub gemini: ProviderSettings,
    /// 바꿀 수 있는 값이 없어 저장하지 않는다
    #[serde(skip)]
    pub colab: ProviderSettings,
    pub max_concurrent_requests: u32,
    /// 업로드 구간 길이(초). 16 kHz mono 48 kbps MP3 기준 600초 ≈ 3.6 MB
    /// (OpenAI 파일당 25 MB, Gemini 요청당 20 MB 제한).
    pub chunk_seconds: u32,
}

impl Default for CloudSettings {
    fn default() -> Self {
        Self {
            provider: CloudProvider::OpenAi,
            openai: ProviderSettings::defaults(CloudProvider::OpenAi),
            gemini: ProviderSettings::defaults(CloudProvider::Gemini),
            colab: ProviderSettings::defaults(CloudProvider::Colab),
            max_concurrent_requests: 2,
            chunk_seconds: 600,
        }
    }
}

impl CloudSettings {
    pub fn provider_settings(&self, provider: CloudProvider) -> &ProviderSettings {
        match provider {
            CloudProvider::OpenAi => &self.openai,
            CloudProvider::Gemini => &self.gemini,
            CloudProvider::Colab => &self.colab,
        }
    }

    pub fn provider_settings_mut(&mut self, provider: CloudProvider) -> &mut ProviderSettings {
        match provider {
            CloudProvider::OpenAi => &mut self.openai,
            CloudProvider::Gemini => &mut self.gemini,
            CloudProvider::Colab => &mut self.colab,
        }
    }

    pub fn active(&self) -> &ProviderSettings {
        self.provider_settings(self.provider)
    }
}

/// 사용자 설정. 누락된 필드는 기본값으로 채워 이전 버전 설정 파일과 호환된다.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub engine_mode: EngineMode,
    pub whisper_model: WhisperModel,
    pub language: Language,
    /// None 이면 기본 출력 경로 사용.
    pub output_dir: Option<PathBuf>,
    /// FFmpeg 폴더 (ffmpeg.exe / ffprobe.exe). None 이면 자동 탐색.
    pub ffmpeg_dir: Option<PathBuf>,
    pub cloud: CloudSettings,
    /// 로컬 성능 측정 결과 (모델별 최신 1개)
    pub benchmarks: Vec<BenchmarkResult>,
    /// URL 변환: 로그인이 필요한 페이지용 인증 방법 (쿠키 내용은 저장하지 않음 — 브라우저 이름/파일 경로만)
    pub url_auth: crate::url::UrlAuth,
    /// 영상 파일 받기 (부가 기능, 기본 꺼짐)
    pub video_download: bool,
    /// 시작할 때 GitHub 에 새 버전이 있는지 확인 (알림만, 기본 켜짐)
    pub check_updates: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            engine_mode: EngineMode::Auto,
            whisper_model: WhisperModel::Base,
            language: Language::Auto,
            output_dir: None,
            ffmpeg_dir: None,
            cloud: CloudSettings::default(),
            benchmarks: Vec::new(),
            url_auth: crate::url::UrlAuth::None,
            video_download: false,
            check_updates: true,
        }
    }
}

impl Settings {
    /// 설정 파일을 읽는다. 파일이 없거나 손상된 경우 기본값을 사용하고 경고를 남긴다.
    pub fn load_or_default(path: &Path) -> Self {
        match Self::load(path) {
            Ok(Some(settings)) => {
                tracing::info!(path = %path.display(), "설정 파일 로드");
                settings
            }
            Ok(None) => {
                tracing::info!("설정 파일이 없어 기본 설정 사용");
                Self::default()
            }
            Err(err) => {
                tracing::warn!(error = %err, "설정 파일 로드 실패, 기본 설정 사용");
                Self::default()
            }
        }
    }

    fn load(path: &Path) -> Result<Option<Self>, AppError> {
        let bytes = match std::fs::read(path) {
            Ok(b) => b,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(AppError::io(path, e)),
        };
        // 메모장/PowerShell 5.1 등은 UTF-8 BOM 을 붙여 저장하므로 허용한다.
        let json = bytes.strip_prefix(b"\xEF\xBB\xBF").unwrap_or(&bytes);
        match serde_json::from_slice(json) {
            Ok(s) => Ok(Some(s)),
            Err(source) => {
                // 다음 저장 때 덮어쓰기 전에 원본을 남기고, 읽을 수 있는 항목은 살린다
                let backup = path.with_extension("json.bak");
                if let Err(e) = std::fs::copy(path, &backup) {
                    tracing::warn!(error = %e, "설정 원본 보관 실패");
                }
                match Self::salvage(json) {
                    Some(s) => {
                        tracing::warn!(error = %source, backup = %backup.display(), "설정 일부를 읽지 못해 기본값으로 바꿈");
                        Ok(Some(s))
                    }
                    None => Err(AppError::ConfigParse { path: path.to_path_buf(), source }),
                }
            }
        }
    }

    /// 항목 하나가 잘못돼도 나머지는 그대로 쓴다 (새 버전의 모델 이름, 손으로 고친 값 등).
    fn salvage(json: &[u8]) -> Option<Self> {
        let serde_json::Value::Object(saved) = serde_json::from_slice(json).ok()? else { return None };
        let mut good = serde_json::Map::new();
        for (key, value) in saved {
            good.insert(key.clone(), value);
            if serde_json::from_value::<Self>(good.clone().into()).is_err() {
                good.remove(&key);
            }
        }
        serde_json::from_value(good.into()).ok()
    }

    /// 임시 파일에 쓴 뒤 교체하여, 저장 중 종료되어도 설정 파일이 깨지지 않도록 한다.
    pub fn save(&self, path: &Path) -> Result<(), AppError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| AppError::io(parent, e))?;
        }
        let json = serde_json::to_vec_pretty(self)
            .map_err(|source| AppError::ConfigParse { path: path.to_path_buf(), source })?;
        let tmp = path.with_extension("json.tmp");
        std::fs::write(&tmp, json).map_err(|e| AppError::io(&tmp, e))?;
        std::fs::rename(&tmp, path).map_err(|e| AppError::io(path, e))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("media_transcriber_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    #[test]
    fn save_and_load_roundtrip_with_korean_path() {
        let root = temp_dir("roundtrip");
        let path = root.join("한글 경로").join("settings.json");
        let settings = Settings {
            engine_mode: EngineMode::Local,
            whisper_model: WhisperModel::Small,
            language: Language::Korean,
            output_dir: Some(PathBuf::from(r"C:\결과 폴더")),
            ffmpeg_dir: Some(PathBuf::from(r"D:\도구\ff mpeg")),
            cloud: CloudSettings::default(),
            benchmarks: Vec::new(),
            url_auth: crate::url::UrlAuth::Browser(crate::url::Browser::Edge),
            video_download: true,
            check_updates: false,
        };
        settings.save(&path).expect("save");
        let loaded = Settings::load(&path).expect("load").expect("exists");
        assert_eq!(settings, loaded);
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn one_bad_value_keeps_the_rest_and_the_original() {
        let dir = temp_dir("salvage");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("settings.json");
        let text = r#"{"whisper_model":"FutureModel","engine_mode":"Local","output_dir":"D:\\결과","check_updates":false}"#;
        std::fs::write(&path, text).expect("write");
        let s = Settings::load(&path).expect("load").expect("exists");
        assert_eq!(s.whisper_model, WhisperModel::Base);
        assert_eq!(s.engine_mode, EngineMode::Local);
        assert_eq!(s.output_dir.as_deref(), Some(Path::new(r"D:\결과")));
        assert!(!s.check_updates);
        assert_eq!(std::fs::read_to_string(dir.join("settings.json.bak")).expect("bak"), text);
        std::fs::write(&path, "{ broken").expect("write");
        assert!(Settings::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn missing_file_gives_none_and_partial_json_uses_defaults() {
        let dir = temp_dir("partial");
        assert!(Settings::load(&dir.join("nope.json")).expect("ok").is_none());

        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("settings.json");
        std::fs::write(&path, r#"{"engine_mode":"Cloud"}"#).expect("write");
        let loaded = Settings::load(&path).expect("load").expect("exists");
        assert_eq!(loaded.engine_mode, EngineMode::Cloud);
        assert_eq!(loaded.whisper_model, WhisperModel::Base);
        // 이전 버전 설정 파일에는 없는 항목: 기본값(켜짐)
        assert!(loaded.check_updates);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn whisper_model_names_are_stable_and_new_models_roundtrip() {
        // 이전 버전이 저장한 이름은 그대로 읽혀야 한다.
        for (json, model) in [
            (r#"{"whisper_model":"Tiny"}"#, WhisperModel::Tiny),
            (r#"{"whisper_model":"Base"}"#, WhisperModel::Base),
            (r#"{"whisper_model":"Small"}"#, WhisperModel::Small),
            (r#"{"whisper_model":"Medium"}"#, WhisperModel::Medium),
        ] {
            let s: Settings = serde_json::from_str(json).expect("parse");
            assert_eq!(s.whisper_model, model);
        }
        for model in WhisperModel::ALL {
            let s = Settings { whisper_model: model, ..Settings::default() };
            let back: Settings = serde_json::from_str(&serde_json::to_string(&s).expect("ser")).expect("de");
            assert_eq!(back.whisper_model, model);
        }
        assert_eq!(serde_json::to_string(&WhisperModel::LargeV3TurboQ5).expect("ser"), r#""LargeV3TurboQ5""#);
    }

    #[test]
    fn cloud_providers_roundtrip_and_old_files_load() {
        for provider in CloudProvider::ALL {
            let mut s = Settings::default();
            s.cloud.provider = provider;
            let back: Settings = serde_json::from_str(&serde_json::to_string(&s).expect("ser")).expect("de");
            assert_eq!(back, s);
        }
        let old: Settings = serde_json::from_str(r#"{"cloud":{"provider":"Gemini"}}"#).expect("parse");
        assert_eq!(old.cloud.provider, CloudProvider::Gemini);
        assert_eq!(old.cloud, CloudSettings { provider: CloudProvider::Gemini, ..CloudSettings::default() });
    }

    #[test]
    fn model_index_and_fallbacks_are_consistent() {
        for (i, model) in WhisperModel::ALL.into_iter().enumerate() {
            assert_eq!(model.index(), i);
            let chain = model.fallbacks();
            assert_eq!(chain[0], model);
            // 대체 후보는 메모리를 점점 덜 쓴다
            assert!(chain.windows(2).all(|w| w[0].approx_memory_mb() > w[1].approx_memory_mb()), "{model:?}");
        }
    }

    #[test]
    fn utf8_bom_is_accepted() {
        let dir = temp_dir("bom");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("settings.json");
        std::fs::write(&path, b"\xEF\xBB\xBF{\"language\":\"Korean\"}").expect("write");
        let loaded = Settings::load(&path).expect("load").expect("exists");
        assert_eq!(loaded.language, Language::Korean);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupted_file_is_error() {
        let dir = temp_dir("corrupt");
        std::fs::create_dir_all(&dir).expect("mkdir");
        let path = dir.join("settings.json");
        std::fs::write(&path, "{not json").expect("write");
        assert!(Settings::load(&path).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
