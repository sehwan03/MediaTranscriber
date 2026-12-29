//! Auto 모드 엔진 추천.
//!
//! 판단 순서
//! 1. 메모리: 선택 모델이 현재 사용 가능 RAM 에 들어가는지 (안 되면 들어가는 더 작은 모델 제안)
//!    1-1. 품질: 한국어(또는 자동 감지)에서 Base/Small/Medium 을 고른 경우, 사양이 충분하고
//!    large-v3-turbo-q5_0 이 설치돼 있으면 그것을 우선 사용한다 (Medium 보다 작고 빠르며 더 정확).
//!    설치돼 있지 않으면 바꾸지 않고 다운로드를 권하는 이유만 남긴다 (무단 대용량 다운로드 없음).
//! 2. 설치/디스크: 모델이 없으면 다운로드 가능한 공간이 있는지
//! 3. 속도: 측정값(없으면 추정치) 기준 실시간보다 느리면 Cloud 를 추천
//! 4. Cloud 는 API Key 가 있을 때만 추천한다. 없으면 Local 로 진행하되 이유를 보여준다.
//!
//! 추천은 시작 시점에 한 번 결정하며, 처리 도중 네트워크 상태에 따라 몰래 바꾸지 않는다.

use std::time::Duration;

use super::analyzer::{self, BenchmarkResult, SpeedSource};
use crate::config::{Language, WhisperModel};
use crate::system::SystemProfile;

/// 이 배속보다 느리면 "로컬이 너무 느림"으로 본다 (1.0 = 실시간).
const MIN_LOCAL_RTF: f32 = 1.0;
/// 한국어 품질을 위해 Base/Small 에서 turbo-q5 로 올릴 때 필요한 최소 배속.
/// 실시간보다 여유가 있어야 긴 파일에서도 체감 속도 저하가 적다.
const MIN_UPGRADE_RTF: f32 = 1.5;
/// 한국어 품질 우선 추천 모델
const QUALITY_MODEL: WhisperModel = WhisperModel::LargeV3TurboQ5;

#[derive(Debug, Clone, PartialEq)]
pub enum Choice {
    Local { model: WhisperModel },
    Cloud,
    /// 로컬도 Cloud 도 사용할 수 없음
    Unavailable,
}

#[derive(Debug, Clone, PartialEq)]
pub struct LocalEstimate {
    pub model: WhisperModel,
    pub rtf: f32,
    pub source: SpeedSource,
    pub total_time: Option<Duration>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Recommendation {
    pub choice: Choice,
    /// 사용자에게 보여줄 판단 근거
    pub reasons: Vec<String>,
    pub local: Option<LocalEstimate>,
    /// Local 을 고른 경우 모델 다운로드가 먼저 필요한지
    pub needs_download: bool,
}

pub struct SelectorInput<'a> {
    pub profile: &'a SystemProfile,
    pub benchmarks: &'a [BenchmarkResult],
    pub preferred_model: WhisperModel,
    /// 인식 언어 (한국어 품질 우선 추천 판단에 사용)
    pub language: Language,
    pub is_installed: &'a dyn Fn(WhisperModel) -> bool,
    pub model_size: &'a dyn Fn(WhisperModel) -> u64,
    /// 변환할 파일들의 총 길이 / 가장 긴 파일 길이 (없으면 0)
    pub total_audio: Duration,
    pub longest_audio: Duration,
    pub cloud_ready: bool,
    pub cloud_name: &'a str,
    /// 사용자가 직접 실행해야 하는 공급자(Colab)라 Auto 가 고르지 않는지
    pub cloud_manual: bool,
}

pub fn recommend(input: &SelectorInput<'_>) -> Recommendation {
    let mut reasons = Vec::new();
    let profile = input.profile;

    // 1. 메모리: 선호 모델부터 메모리를 덜 쓰는 대체 모델 순으로 들어가는 것을 찾는다.
    let fitting = input
        .preferred_model
        .fallbacks()
        .iter()
        .copied()
        .find(|m| analyzer::fits_in_memory(*m, profile, input.longest_audio));

    let local_model = match fitting {
        Some(m) if m == input.preferred_model => {
            reasons.push(format!(
                "사용 가능 RAM {:.1} GB 로 {} 모델(약 {} MB) 실행 가능",
                gb(profile.available_ram),
                m.label(),
                m.approx_memory_mb()
            ));
            Some(m)
        }
        Some(m) => {
            reasons.push(format!(
                "사용 가능 RAM {:.1} GB 가 부족해 {} 대신 {} 모델을 사용",
                gb(profile.available_ram),
                input.preferred_model.label(),
                m.label()
            ));
            Some(m)
        }
        None => {
            reasons.push(format!(
                "사용 가능 RAM {:.1} GB 로는 로컬 모델을 실행하기 어려움",
                gb(profile.available_ram)
            ));
            None
        }
    };

    // 1-1. 한국어 품질 우선
    let local_model = local_model.map(|m| quality_upgrade(m, input, &mut reasons));

    // 2. 설치/디스크
    let (local_model, needs_download) = match local_model {
        Some(m) if (input.is_installed)(m) => (Some(m), false),
        Some(m) if analyzer::can_download((input.model_size)(m), profile) => {
            reasons.push(format!("{} 모델이 설치되어 있지 않아 먼저 다운로드가 필요", m.label()));
            (Some(m), true)
        }
        Some(m) => {
            reasons.push(format!("{} 모델을 내려받을 디스크 공간이 부족", m.label()));
            (None, false)
        }
        None => (None, false),
    };

    // 3. 속도
    let local = local_model.map(|model| {
        let (rtf, source) = analyzer::local_speed(model, profile, input.benchmarks);
        let total_time = (!input.total_audio.is_zero()).then(|| analyzer::estimate_time(input.total_audio, rtf));
        LocalEstimate { model, rtf, source, total_time }
    });
    let too_slow = local.as_ref().is_some_and(|l| l.rtf < MIN_LOCAL_RTF);
    if let Some(l) = &local {
        reasons.push(format!("로컬 처리 속도 약 {:.1}배속 ({})", l.rtf, l.source.label()));
        if too_slow {
            reasons.push("실시간보다 느려 긴 파일은 오래 걸릴 수 있음".to_owned());
        }
    }

    // 4. 결정
    let choice = match (&local, too_slow, input.cloud_ready) {
        (Some(l), false, _) => Choice::Local { model: l.model },
        (_, _, true) => {
            reasons.push(format!("{} Cloud 사용 권장 (전송 전 동의 필요)", input.cloud_name));
            Choice::Cloud
        }
        (Some(l), true, false) => {
            reasons.push(if input.cloud_manual {
                format!("더 빠르게 하려면 Cloud 에서 {} 선택", input.cloud_name)
            } else {
                format!("Cloud 를 쓰려면 {} API Key 가 필요 — 로컬로 진행", input.cloud_name)
            });
            Choice::Local { model: l.model }
        }
        (None, _, false) => {
            reasons.push(if input.cloud_manual {
                format!("로컬 실행 불가, Cloud 에서 {} 선택", input.cloud_name)
            } else {
                format!("로컬 실행 불가, Cloud 는 {} API Key 가 필요", input.cloud_name)
            });
            Choice::Unavailable
        }
    };
    let needs_download = needs_download && matches!(choice, Choice::Local { .. });
    Recommendation { choice, reasons, local, needs_download }
}

/// 한국어(또는 자동 감지)에서 사양이 충분하면 `current` 대신 [`QUALITY_MODEL`] 을 고른다.
///
/// - Medium: turbo-q5 가 메모리를 덜 쓰고 더 정확하므로, 속도가 Medium 이상이면 교체
/// - Base/Small: turbo-q5 가 [`MIN_UPGRADE_RTF`] 배속 이상일 때만 교체 (속도를 크게 잃지 않는 사양)
/// - Tiny 는 속도를 위해 고른 것으로 보고, 영어는 기존 선택을 존중해 바꾸지 않는다.
/// - turbo-q5 가 설치돼 있지 않으면 바꾸지 않고 다운로드를 권하는 이유만 남긴다.
fn quality_upgrade(current: WhisperModel, input: &SelectorInput<'_>, reasons: &mut Vec<String>) -> WhisperModel {
    let eligible_lang = matches!(input.language, Language::Korean | Language::Auto);
    let eligible_model = matches!(current, WhisperModel::Base | WhisperModel::Small | WhisperModel::Medium);
    if !eligible_lang || !eligible_model {
        return current;
    }
    let profile = input.profile;
    if !analyzer::fits_in_memory(QUALITY_MODEL, profile, input.longest_audio) {
        return current;
    }
    let (target_rtf, _) = analyzer::local_speed(QUALITY_MODEL, profile, input.benchmarks);
    let fast_enough = if current == WhisperModel::Medium {
        let (current_rtf, _) = analyzer::local_speed(current, profile, input.benchmarks);
        target_rtf >= current_rtf || target_rtf >= MIN_UPGRADE_RTF
    } else {
        target_rtf >= MIN_UPGRADE_RTF
    };
    if !fast_enough {
        return current;
    }
    if (input.is_installed)(QUALITY_MODEL) {
        reasons.push(format!(
            "한국어 정확도를 위해 {} 대신 {} 사용",
            current.label(),
            QUALITY_MODEL.label()
        ));
        QUALITY_MODEL
    } else {
        reasons.push(format!(
            "한국어는 {} 권장 (미설치)",
            QUALITY_MODEL.label()
        ));
        current
    }
}

fn gb(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0 * 1024.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine_selector::analyzer::tests::profile;

    /// 기존 동작 검증용: 영어(품질 우선 교체 대상 아님)
    fn run(
        p: &SystemProfile,
        benches: &[BenchmarkResult],
        preferred: WhisperModel,
        installed: &dyn Fn(WhisperModel) -> bool,
        cloud_ready: bool,
    ) -> Recommendation {
        run_lang(p, benches, preferred, Language::English, installed, cloud_ready)
    }

    fn run_lang(
        p: &SystemProfile,
        benches: &[BenchmarkResult],
        preferred: WhisperModel,
        language: Language,
        installed: &dyn Fn(WhisperModel) -> bool,
        cloud_ready: bool,
    ) -> Recommendation {
        recommend(&SelectorInput {
            profile: p,
            benchmarks: benches,
            preferred_model: preferred,
            language,
            is_installed: installed,
            model_size: &|_| 500 * 1024 * 1024,
            total_audio: Duration::from_secs(1800),
            longest_audio: Duration::from_secs(1800),
            cloud_ready,
            cloud_name: "OpenAI",
            cloud_manual: false,
        })
    }

    #[test]
    fn high_end_pc_uses_local() {
        let r = run(&profile(16, 16), &[], WhisperModel::Small, &|_| true, true);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Small });
        let est = r.local.expect("estimate");
        assert_eq!(est.source, SpeedSource::Estimated);
        // 30분 / 3배속 = 10분
        assert_eq!(est.total_time, Some(Duration::from_secs(600)));
    }

    #[test]
    fn low_memory_falls_back_to_smaller_model() {
        // 1.2 GB 사용 가능 → Medium(2.1GB) 불가, Small(0.85GB)+여유 불가, Base 가능
        let mut p = profile(8, 1);
        p.available_ram = 1200 * 1024 * 1024;
        let r = run(&p, &[], WhisperModel::Medium, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Base });
        assert!(r.reasons.iter().any(|s| s.contains("대신")));
    }

    #[test]
    fn slow_pc_prefers_cloud_when_key_available() {
        let p = profile(2, 4);
        let slow = [BenchmarkResult {
            model: WhisperModel::Small,
            realtime_factor: 0.4,
            threads: 2,
            real_audio: true,
            measured_at: 1,
        }];
        let r = run(&p, &slow, WhisperModel::Small, &|_| true, true);
        assert_eq!(r.choice, Choice::Cloud);
        // 키가 없으면 로컬로 진행하되 이유를 남긴다 (무단 Cloud 전송 없음)
        let r = run(&p, &slow, WhisperModel::Small, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Small });
        assert!(r.reasons.iter().any(|s| s.contains("API Key")));
    }

    #[test]
    fn missing_model_requires_download_or_disk() {
        let p = profile(16, 16);
        let r = run(&p, &[], WhisperModel::Base, &|_| false, false);
        assert!(r.needs_download);
        let mut full = profile(16, 16);
        full.models_disk_free = Some(10 * 1024 * 1024);
        let r = run(&full, &[], WhisperModel::Base, &|_| false, false);
        assert_eq!(r.choice, Choice::Unavailable);
        let r = run(&full, &[], WhisperModel::Base, &|_| false, true);
        assert_eq!(r.choice, Choice::Cloud);
    }

    #[test]
    fn korean_prefers_turbo_q5_when_installed_and_fast_enough() {
        let p = profile(16, 16);
        for preferred in [WhisperModel::Base, WhisperModel::Small, WhisperModel::Medium] {
            for lang in [Language::Korean, Language::Auto] {
                let r = run_lang(&p, &[], preferred, lang, &|_| true, true);
                assert_eq!(r.choice, Choice::Local { model: WhisperModel::LargeV3TurboQ5 }, "{preferred:?} {lang:?}");
                assert!(!r.needs_download);
                assert!(r.reasons.iter().any(|s| s.contains("한국어 정확도를 위해")));
            }
        }
        // Tiny(속도 우선 선택)와 영어는 그대로 둔다
        let r = run_lang(&p, &[], WhisperModel::Tiny, Language::Korean, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Tiny });
        let r = run_lang(&p, &[], WhisperModel::Small, Language::English, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Small });
    }

    #[test]
    fn korean_suggests_download_without_switching_when_turbo_missing() {
        let p = profile(16, 16);
        let installed = |m: WhisperModel| m != WhisperModel::LargeV3TurboQ5;
        let r = run_lang(&p, &[], WhisperModel::Small, Language::Korean, &installed, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Small });
        assert!(!r.needs_download);
        assert!(r.reasons.iter().any(|s| s.contains("권장 (미설치)")));
    }

    #[test]
    fn slow_cpu_keeps_small_model_for_korean() {
        // 4 스레드 추정: turbo-q5 0.8배속 < 1.5 → 교체하지 않음
        let r = run_lang(&profile(4, 16), &[], WhisperModel::Small, Language::Korean, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::Small });
        // 실측으로 Small 이 매우 빠르면 환산값으로 교체
        let fast = [BenchmarkResult {
            model: WhisperModel::Small,
            realtime_factor: 6.0,
            threads: 4,
            real_audio: true,
            measured_at: 1,
        }];
        let r = run_lang(&profile(4, 16), &fast, WhisperModel::Small, Language::Korean, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::LargeV3TurboQ5 });
    }

    #[test]
    fn medium_without_enough_ram_falls_back_to_turbo_q5() {
        // 1.6 GB: Medium(2.1GB+여유) 불가, turbo-q5(1.0GB+여유) 가능
        let mut p = profile(8, 1);
        p.available_ram = 1600 * 1024 * 1024;
        let r = run(&p, &[], WhisperModel::Medium, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::LargeV3TurboQ5 });
        // fp16 turbo 도 같은 대체 경로를 탄다
        let r = run(&p, &[], WhisperModel::LargeV3Turbo, &|_| true, false);
        assert_eq!(r.choice, Choice::Local { model: WhisperModel::LargeV3TurboQ5 });
    }
}
