//! Google Colab 작업: 음성을 MP3 로 준비하고, 사용자가 앱 안 브라우저의 노트북에서 변환한 TXT 를 받는다.
//!
//! - 로그인은 사용자가 하고, 노트북 실행과 음성 올리기는 브라우저 쪽이 한다.
//! - 한 번에 하나씩 처리한다. 기다리는 작업의 파일 이름과 맞는 TXT 만 받는다.
//! - 브라우저(GUI 스레드)와 작업 스레드는 [`ColabLink`] 로만 주고받는다.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::mpsc::{Receiver, Sender};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use super::job::{JobEngine, JobError, Notify, Stage, TRANSCRIBE_END, TaskEvent, TranscribeJob, finish_event};
use crate::config::Language;
use crate::media::{FfmpegTools, audio};
use crate::output::txt;
use crate::speech::Transcript;
use crate::speech::engine::Segment;
use crate::utils::tempfile::TempDir;

/// 공개 저장소의 노트북을 Colab 에서 여는 주소.
///
/// 앱이 Google 의 "작성자 확인" 경고를 대신 넘기므로 `main` 이 아니라 확인한 커밋으로 고정한다
/// (저장소가 바뀌어도 이미 배포한 앱은 이 내용만 실행한다). 노트북을 고치면 먼저 푸시하고 이 값을 바꾼다.
pub const NOTEBOOK_URL: &str = concat!(
    "https://colab.research.google.com/github/sehwan03/MediaTranscriber/blob/",
    "57b5fc239d0d18d779505619dc7b8580f4a7dfe2",
    "/colab/MediaTranscriber.ipynb"
);

/// 받을 TXT 크기 상한 (글자만 있으므로 넉넉한 값)
const MAX_RESULT_BYTES: u64 = 50 * 1024 * 1024;
const POLL: Duration = Duration::from_millis(200);

/// 노트북 결과를 기다리는 작업
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ColabWait {
    /// 업로드할 파일 이름(확장자 제외). 결과 TXT 이름도 이것으로 시작한다.
    pub stem: String,
    /// 노트북에 올릴 MP3
    pub audio: PathBuf,
    /// 브라우저가 TXT 를 저장할 위치
    result: PathBuf,
}

#[derive(Default)]
struct LinkState {
    waiting: Option<ColabWait>,
    received: bool,
    /// 마지막 작업이 결과를 받고 끝났는지 (아니면 노트북 실행을 멈춰야 한다)
    delivered: bool,
    /// 새 창 요청을 같은 창에서 열기 위한 주소
    pending_nav: Option<String>,
}

/// 작업 스레드와 브라우저를 잇는 공유 상태
#[derive(Default)]
pub struct ColabLink(Mutex<LinkState>);

impl ColabLink {
    fn lock(&self) -> MutexGuard<'_, LinkState> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn waiting(&self) -> Option<ColabWait> {
        self.lock().waiting.clone()
    }

    /// 다운로드 요청이 기다리는 결과면 저장할 위치를 돌려준다. 아니면 None (막아야 함).
    pub fn accept(&self, url: &str, file_name: &str) -> Option<PathBuf> {
        if !is_colab_download(url) {
            return None;
        }
        let state = self.lock();
        let wait = state.waiting.as_ref()?;
        // 같은 파일을 다시 올리면 Colab 이 이름 뒤에 " (1)" 을 붙이므로 그것까지 허용한다
        let rest = file_name.strip_prefix(&wait.stem)?.strip_suffix(".txt")?;
        (rest.is_empty() || rest.starts_with(" (")).then(|| wait.result.clone())
    }

    /// 다운로드가 끝났음을 알린다. 실패하면 계속 기다린다 (노트북에서 다시 받을 수 있다).
    pub fn finish(&self, path: Option<&Path>, success: bool) {
        let mut state = self.lock();
        if success && state.waiting.as_ref().is_some_and(|w| path == Some(w.result.as_path())) {
            state.received = true;
            state.delivered = true;
        }
    }

    pub fn request_nav(&self, url: String) {
        self.lock().pending_nav = Some(url);
    }

    pub fn take_nav(&self) -> Option<String> {
        self.lock().pending_nav.take()
    }

    fn begin(&self, wait: ColabWait) -> WaitGuard<'_> {
        let mut state = self.lock();
        state.received = false;
        state.delivered = false;
        state.waiting = Some(wait);
        WaitGuard(self)
    }

    pub fn take_delivered(&self) -> bool {
        std::mem::take(&mut self.lock().delivered)
    }

    fn received(&self) -> bool {
        self.lock().received
    }
}

/// 성공·실패·취소 어떻게 끝나도 대기 상태를 지운다
struct WaitGuard<'a>(&'a ColabLink);

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        let mut state = self.0.lock();
        state.waiting = None;
        state.received = false;
    }
}

/// Colab 페이지(또는 출력 영역)가 만든 다운로드인지
fn is_colab_download(url: &str) -> bool {
    let url = url.strip_prefix("blob:").unwrap_or(url);
    let Some(rest) = url.strip_prefix("https://") else { return false };
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    host == "colab.research.google.com" || host.ends_with(".googleusercontent.com")
}

/// 노트북은 이름의 언어(ko/en/auto)를 읽어 인식 언어로 쓴다.
fn upload_stem(language: Language, id: u64) -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs());
    format!("mt-{}-{secs}-{id}", language.code().unwrap_or("auto"))
}

pub(super) fn run(rx: Receiver<Box<TranscribeJob>>, tx: Sender<TaskEvent>, notify: Notify) {
    for job in rx {
        let started = Instant::now();
        let result = process(&job, &tx, &notify);
        if tx.send(finish_event(&job, result, started.elapsed())).is_err() {
            break; // GUI 종료
        }
        notify();
    }
}

fn process(job: &TranscribeJob, tx: &Sender<TaskEvent>, notify: &Notify) -> Result<PathBuf, JobError> {
    let JobEngine::Colab { link, temp_dir } = &job.engine else {
        return Err(JobError::Failed("Colab 작업이 아닙니다".to_owned()));
    };
    let cancelled = || job.cancel.load(Ordering::Relaxed);
    if cancelled() {
        return Err(JobError::Cancelled);
    }
    let raw = |stage: Stage, progress: f32| {
        let _ = tx.send(TaskEvent::Progress { id: job.id, stage, progress });
        notify();
    };
    let io = |e: std::io::Error| JobError::Failed(format!("임시 파일을 만들 수 없습니다: {e}"));

    let tools = FfmpegTools::locate(job.ffmpeg_dir.as_deref())?;
    let input = super::input::prepare(job, &tools, &raw)?;
    raw(Stage::Decoding, if job.url.is_some() { super::input::remap_url(0.0) } else { 0.0 });
    let mp3 = audio::encode_segment_mp3(&tools, input.path(), Duration::ZERO, None, &job.cancel)?;

    let dir = TempDir::new_in(temp_dir, "colab").map_err(io)?;
    let stem = upload_stem(job.language, job.id);
    let wait = ColabWait { audio: dir.path().join(format!("{stem}.mp3")), result: dir.path().join("result.txt"), stem };
    std::fs::write(&wait.audio, &mp3).map_err(io)?;
    tracing::info!(id = job.id, bytes = mp3.len(), "Colab 업로드용 음성 준비 완료");
    drop(mp3);

    let result = wait.result.clone();
    let _guard = link.begin(wait);
    raw(Stage::Colab, 0.5);
    while !link.received() {
        if cancelled() {
            return Err(JobError::Cancelled);
        }
        std::thread::sleep(POLL);
    }
    raw(Stage::Saving, TRANSCRIBE_END);
    let transcript = read_result(&result)?;
    Ok(txt::save_result(&job.output_dir, &input.output_stem, &transcript)?)
}

/// 노트북이 만든 TXT (한 줄에 한 문장, UTF-8)
fn read_result(path: &Path) -> Result<Transcript, JobError> {
    let fail = |e: std::io::Error| JobError::Failed(format!("Colab 결과를 읽을 수 없습니다: {e}"));
    if std::fs::metadata(path).map_err(fail)?.len() > MAX_RESULT_BYTES {
        return Err(JobError::Failed("Colab 결과 파일이 너무 큽니다".to_owned()));
    }
    let text = std::fs::read_to_string(path).map_err(fail)?;
    let segments = text
        .trim_start_matches('\u{feff}')
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .map(|l| Segment { start: Duration::ZERO, end: Duration::ZERO, text: l.to_owned() })
        .collect();
    Ok(Transcript { segments, language: None })
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, mpsc};

    use super::*;

    const BLOB: &str = "blob:https://abc-0-colab.googleusercontent.com/1234";

    fn link_waiting() -> ColabLink {
        let link = ColabLink::default();
        let wait = ColabWait { stem: "mt-ko-1-2".to_owned(), audio: "a.mp3".into(), result: "r.txt".into() };
        std::mem::forget(link.begin(wait));
        link
    }

    #[test]
    fn only_the_awaited_txt_from_colab_is_accepted() {
        let link = link_waiting();
        assert_eq!(link.accept(BLOB, "mt-ko-1-2.txt"), Some("r.txt".into()));
        assert_eq!(link.accept(BLOB, "mt-ko-1-2 (1).txt"), Some("r.txt".into()));
        assert_eq!(link.accept(BLOB, "mt-ko-1-20.txt"), None);
        assert_eq!(link.accept(BLOB, "mt-ko-1-2.exe"), None);
        assert_eq!(link.accept(BLOB, "other.txt"), None);
        assert_eq!(link.accept("https://evil.example/x", "mt-ko-1-2.txt"), None);
        assert_eq!(link.accept("blob:https://googleusercontent.com.evil.example/x", "mt-ko-1-2.txt"), None);
        assert_eq!(ColabLink::default().accept(BLOB, "mt-ko-1-2.txt"), None);
    }

    #[test]
    fn failed_download_keeps_waiting() {
        let link = link_waiting();
        link.finish(None, false);
        link.finish(Some(Path::new("elsewhere.txt")), true);
        assert!(!link.received());
        link.finish(Some(Path::new("r.txt")), true);
        assert!(link.received());
    }

    #[test]
    fn language_is_in_the_file_name() {
        assert!(upload_stem(Language::Korean, 7).starts_with("mt-ko-"));
        assert!(upload_stem(Language::Auto, 7).starts_with("mt-auto-"));
    }

    /// 음성 준비 → 대기 → TXT 수신 → 저장, 그리고 대기 중 취소
    #[test]
    fn job_saves_received_text_and_can_be_cancelled() {
        let Ok(tools) = FfmpegTools::locate(None) else {
            eprintln!("FFmpeg 없음 - 건너뜀");
            return;
        };
        let root = std::env::temp_dir().join(format!("media_transcriber_colab_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).expect("mkdir");
        let input = root.join("강의 1.wav");
        let ok = tools
            .ffmpeg_command()
            .args(["-loglevel", "error", "-f", "lavfi", "-i", "sine=duration=2"])
            .arg(&input)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok);

        let link = Arc::new(ColabLink::default());
        let (job_tx, job_rx) = mpsc::channel();
        let (tx, events) = mpsc::channel();
        std::thread::spawn(move || run(job_rx, tx, Arc::new(|| {})));
        let submit = |id| {
            let cancel = Arc::new(AtomicBool::new(false));
            let job = TranscribeJob {
                id,
                input: input.clone(),
                url: None,
                duration: None,
                output_dir: root.join("out"),
                engine: JobEngine::Colab { link: Arc::clone(&link), temp_dir: root.join("tmp") },
                language: Language::Korean,
                ffmpeg_dir: None,
                cancel: Arc::clone(&cancel),
            };
            job_tx.send(Box::new(job)).expect("send");
            cancel
        };
        let next_end = || loop {
            match events.recv_timeout(Duration::from_secs(30)).expect("event") {
                TaskEvent::Progress { .. } => {}
                other => return other,
            }
        };
        let wait_ready = || {
            let started = Instant::now();
            loop {
                if let Some(w) = link.waiting() {
                    return w;
                }
                assert!(started.elapsed() < Duration::from_secs(30));
                std::thread::sleep(Duration::from_millis(20));
            }
        };

        submit(1);
        let wait = wait_ready();
        assert!(std::fs::metadata(&wait.audio).expect("mp3").len() > 0);
        let target = link.accept(BLOB, &format!("{}.txt", wait.stem)).expect("accept");
        std::fs::write(&target, "안녕하세요.\n끝\n").expect("write");
        link.finish(Some(&target), true);
        let TaskEvent::Completed { output, .. } = next_end() else { panic!("완료되어야 함") };
        assert_eq!(output.file_name().and_then(|n| n.to_str()), Some("강의 1.txt"));
        assert_eq!(std::fs::read_to_string(&output).expect("read"), "안녕하세요.\n끝\n");
        assert!(link.waiting().is_none());
        assert!(!wait.audio.exists(), "임시 음성은 지워져야 함");

        let cancel = submit(2);
        wait_ready();
        cancel.store(true, Ordering::Relaxed);
        assert!(matches!(next_end(), TaskEvent::Cancelled { id: 2 }));
        assert!(link.waiting().is_none());
        let _ = std::fs::remove_dir_all(&root);
    }
}
