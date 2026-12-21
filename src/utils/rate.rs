//! 전송/처리 속도와 남은 시간 추정 (모델 다운로드·검증 진행 표시용).
//!
//! - 속도는 시간 가중 지수이동평균(EMA)으로 부드럽게 만든다. 순간 속도만 쓰면 남은 시간이 크게 흔들린다.
//! - 시작 직후(연결·TLS·서버 응답 지연)는 속도가 왜곡되므로 [`WARMUP`] 동안은 추정하지 않는다.
//! - 네트워크 상황에 따라 달라지는 "예상"일 뿐이므로 UI 에서는 "약 … 남음" 으로 표시한다.

use std::time::{Duration, Instant};

/// 이 시간이 지나기 전에는 속도/남은 시간을 보여주지 않는다.
pub const WARMUP: Duration = Duration::from_secs(2);
/// EMA 시간 상수 (초). 클수록 부드럽지만 속도 변화에 늦게 반응한다.
const TAU_SECS: f64 = 5.0;
/// 너무 짧은 간격의 샘플은 모아서 계산한다 (진행 이벤트가 몰려 오는 경우 대비).
const MIN_SAMPLE_SECS: f64 = 0.2;

#[derive(Debug, Clone)]
pub struct RateEstimator {
    started: Instant,
    last: (Instant, u64),
    /// 바이트/초
    rate: Option<f64>,
}

impl RateEstimator {
    pub fn new(now: Instant) -> Self {
        Self { started: now, last: (now, 0), rate: None }
    }

    /// 누적 처리량 `done` 을 기록한다.
    pub fn update(&mut self, now: Instant, done: u64) {
        let (t, bytes) = self.last;
        let dt = now.saturating_duration_since(t).as_secs_f64();
        if dt < MIN_SAMPLE_SECS {
            return;
        }
        let instant = done.saturating_sub(bytes) as f64 / dt;
        let alpha = 1.0 - (-dt / TAU_SECS).exp();
        self.rate = Some(match self.rate {
            Some(r) => r + alpha * (instant - r),
            None => instant,
        });
        self.last = (now, done);
    }

    /// 평균 속도 (바이트/초). 준비 시간 전이거나 샘플이 없으면 None.
    pub fn rate(&self, now: Instant) -> Option<f64> {
        if now.saturating_duration_since(self.started) < WARMUP {
            return None;
        }
        self.rate.filter(|r| *r > 0.0)
    }

    /// 남은 예상 시간.
    pub fn remaining(&self, now: Instant, done: u64, total: u64) -> Option<Duration> {
        let rate = self.rate(now)?;
        if total == 0 || done >= total {
            return None;
        }
        Duration::try_from_secs_f64((total - done) as f64 / rate).ok()
    }
}

/// 진행률(0~1) 기반 남은 시간 추정 (변환 작업용).
///
/// whisper.cpp 진행률은 구간마다 5% 단위로 드문드문 오고 구간별 처리 시간 차이도 커서,
/// 순간 속도 대신 "측정 시작 이후 전체 평균 속도" 를 쓴다: 남은 시간 = 경과 × 남은 진행 / 진행된 양.
#[derive(Debug, Clone, Default)]
pub struct ProgressEta {
    /// 측정 시작 시점과 그때의 진행률
    start: Option<(Instant, f32)>,
    /// 마지막 진행 보고 시점과 진행률
    last: Option<(Instant, f32)>,
}

impl ProgressEta {
    /// 측정 시작 후 이 시간이 지나야 표시한다.
    const MIN_ELAPSED: Duration = Duration::from_secs(5);
    /// 측정 시작 후 이만큼은 진행돼야 표시한다 (전체의 1%).
    const MIN_PROGRESS: f32 = 0.01;

    pub fn observe(&mut self, now: Instant, progress: f32) {
        if self.start.is_none() {
            self.start = Some((now, progress));
        }
        self.last = Some((now, progress));
    }

    pub fn is_started(&self) -> bool {
        self.start.is_some()
    }

    /// 남은 예상 시간. 마지막 보고 이후 흐른 시간만큼 줄여서 보고 사이에도 자연스럽게 줄어든다.
    pub fn remaining(&self, now: Instant) -> Option<Duration> {
        let ((t0, p0), (t1, p1)) = (self.start?, self.last?);
        let elapsed = t1.saturating_duration_since(t0);
        let advanced = p1 - p0;
        if elapsed < Self::MIN_ELAPSED || advanced < Self::MIN_PROGRESS || p1 >= 1.0 {
            return None;
        }
        let at_last = elapsed.as_secs_f64() * f64::from(1.0 - p1) / f64::from(advanced);
        let since = now.saturating_duration_since(t1).as_secs_f64();
        // 보고가 늦어져도 0 으로 떨어뜨리지 않는다 (마지막 수 초는 "약 1초" 로 유지)
        Duration::try_from_secs_f64((at_last - since).max(1.0)).ok()
    }
}

/// "약 40초 남음" / "약 3분 20초 남음" / "약 1시간 5분 남음"
pub fn format_remaining(d: Duration) -> String {
    let secs = d.as_secs_f64().ceil() as u64;
    if secs < 60 {
        format!("약 {}초 남음", secs.max(1))
    } else if secs < 3600 {
        // 1분 이상은 5초 단위로 반올림해 숫자가 덜 흔들리게 한다
        let secs = secs.div_ceil(5) * 5;
        let (m, s) = (secs / 60, secs % 60);
        if s == 0 { format!("약 {m}분 남음") } else { format!("약 {m}분 {s}초 남음") }
    } else {
        let mins = secs.div_ceil(60);
        let (h, m) = (mins / 60, mins % 60);
        if m == 0 { format!("약 {h}시간 남음") } else { format!("약 {h}시간 {m}분 남음") }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const MB: u64 = 1024 * 1024;

    #[test]
    fn steady_rate_gives_accurate_eta_after_warmup() {
        let t0 = Instant::now();
        let mut est = RateEstimator::new(t0);
        // 초당 10 MB 로 3초간
        for i in 1..=30u64 {
            est.update(t0 + Duration::from_millis(i * 100), i * MB);
            if i * 100 < 2000 {
                assert!(est.rate(t0 + Duration::from_millis(i * 100)).is_none(), "warmup {i}");
            }
        }
        let now = t0 + Duration::from_secs(3);
        let rate = est.rate(now).expect("rate");
        assert!((rate - 10.0 * MB as f64).abs() < 1.0, "{rate}");
        let eta = est.remaining(now, 30 * MB, 130 * MB).expect("eta");
        assert_eq!(eta.as_secs(), 10);
        assert!(est.remaining(now, 130 * MB, 130 * MB).is_none());
    }

    #[test]
    fn rate_follows_speed_change_smoothly() {
        let t0 = Instant::now();
        let mut est = RateEstimator::new(t0);
        let mut done = 0;
        for s in 1..=10u64 {
            done += 10 * MB;
            est.update(t0 + Duration::from_secs(s), done);
        }
        // 속도가 2 MB/s 로 떨어진 직후: 즉시 2가 되지 않고 그 사이 값
        done += 2 * MB;
        est.update(t0 + Duration::from_secs(11), done);
        let r = est.rate(t0 + Duration::from_secs(11)).expect("rate") / MB as f64;
        assert!(r > 2.0 && r < 10.0, "{r}");
    }

    #[test]
    fn progress_eta_uses_average_speed_and_counts_down() {
        let t0 = Instant::now();
        let mut eta = ProgressEta::default();
        eta.observe(t0, 0.10);
        assert!(eta.remaining(t0).is_none());
        // 20초 동안 0.10 → 0.30 진행: 남은 0.70 은 약 70초
        eta.observe(t0 + Duration::from_secs(20), 0.30);
        let left = eta.remaining(t0 + Duration::from_secs(20)).expect("eta");
        assert!((left.as_secs_f64() - 70.0).abs() < 0.01, "{left:?}");
        // 다음 보고 전 10초 뒤에는 약 60초
        let left = eta.remaining(t0 + Duration::from_secs(30)).expect("eta");
        assert!((left.as_secs_f64() - 60.0).abs() < 0.01, "{left:?}");
        // 보고가 크게 늦어져도 0 이 되지 않는다
        assert_eq!(eta.remaining(t0 + Duration::from_secs(500)).expect("eta").as_secs(), 1);
    }

    #[test]
    fn progress_eta_waits_for_enough_data() {
        let t0 = Instant::now();
        let mut eta = ProgressEta::default();
        eta.observe(t0, 0.0);
        eta.observe(t0 + Duration::from_secs(3), 0.2);
        assert!(eta.remaining(t0 + Duration::from_secs(3)).is_none(), "5초 전");
        eta.observe(t0 + Duration::from_secs(10), 0.005);
        assert!(eta.remaining(t0 + Duration::from_secs(10)).is_none(), "1% 미만");
        eta.observe(t0 + Duration::from_secs(20), 1.0);
        assert!(eta.remaining(t0 + Duration::from_secs(20)).is_none(), "완료");
    }

    #[test]
    fn remaining_text() {
        assert_eq!(format_remaining(Duration::from_millis(300)), "약 1초 남음");
        assert_eq!(format_remaining(Duration::from_secs(42)), "약 42초 남음");
        assert_eq!(format_remaining(Duration::from_secs(201)), "약 3분 25초 남음");
        assert_eq!(format_remaining(Duration::from_secs(120)), "약 2분 남음");
        assert_eq!(format_remaining(Duration::from_secs(3900)), "약 1시간 5분 남음");
    }
}
