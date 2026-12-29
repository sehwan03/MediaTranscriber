//! Colab 노트북 자동 진행: 「모두 실행」을 누르고, 「파일 선택」이 나오면 준비한 음성을 넣는다 (탐색기 창 없음).
//!
//! 파일 선택 버튼은 다른 도메인의 iframe 안에 있어 스크립트로는 닿을 수 없으므로 DevTools 프로토콜을 쓴다.
//! 기다리는 작업이 있을 때 그 음성 하나만 넣고, 실행은 작업마다·업로드는 버튼마다 한 번만 누른다.
//! 이 노트북이 GitHub 에서 왔다는 경고는 전송 동의를 받은 뒤 대신 확인한다. 로그인과 다른 확인 창은 건드리지 않는다. 자동으로 안 되면 사용자가 같은 버튼을 눌러도 된다.
//! 넣지 못하면 가로채기를 꺼서, 사용자가 누를 때 평소의 탐색기 창이 열리게 한다.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use webview2_com::Microsoft::Web::WebView2::Win32::{
    ICoreWebView2, ICoreWebView2_11, ICoreWebView2DevToolsProtocolEventReceivedEventArgs2,
};
use webview2_com::{CallDevToolsProtocolMethodCompletedHandler, DevToolsProtocolEventReceivedEventHandler, take_pwstr};
use windows::core::{HSTRING, Interface, PWSTR, Result};

use crate::task::colab::{ColabLink, NOTEBOOK_URL};

/// 노트북 출력 영역에 새로 나온 업로드 버튼을 한 번 누른다 (`files.upload()` 의 input 은 id 가 `files-` 로 시작)
const CLICK_UPLOAD: &str = r#"
(() => {
  if (!location.hostname.endsWith('.googleusercontent.com')) return false;
  const input = document.querySelector('input[type=file][id^="files-"]:not(:disabled):not([data-mt-clicked])');
  if (!input) return false;
  input.dataset.mtClicked = '1';
  input.click();
  return true;
})()
"#;

/// 노트북을 작업(`STEM`)마다 한 번 실행하고, 지금 상태를 [`NotebookState`] 의 이름으로 돌려준다.
///
/// - 새로 연 페이지는 이전 런타임에 다시 붙는다. 그 전에 실행하면 남은 실행 뒤에서 끝없이 기다리므로 상태가 3초 동안
///   그대로일 때까지 둔다.
/// - 이전 실행이 남아 있으면 중단하고, 그래도 안 멈추면 세션을 다시 시작한다.
/// - 런타임 상태를 읽을 수 없으면(Colab 이 바뀌면) 바로 실행 버튼만 누른다.
const DRIVE: &str = r#"
((stem) => {
  if (location.hostname !== 'colab.research.google.com' || !location.pathname.endsWith('/MediaTranscriber.ipynb')) return 'other';
  const account = document.querySelector('#gb');
  const button = document.querySelector('colab-notebook-toolbar-run-button')?.shadowRoot?.querySelector('#toolbar-run-button');
  if (!account || !button || !document.querySelector('.cell')) return 'loading';
  if (account.querySelector('a[href*="ServiceLogin"]')) return 'login';
  const dialogs = [...document.querySelectorAll('md-dialog[open], mwc-dialog[open]')];
  if (dialogs.length) {
    // 앱이 실행한 노트북이 GitHub 에서 왔다는 경고만 넘긴다. 다른 창은 사용자가 판단한다.
    const [dialog] = dialogs;
    const mt = window.mt;
    const source = NOTEBOOK.replace('https://colab.research.google.com/github/', 'https://github.com/');
    const ours = dialogs.length === 1 && mt?.ran === stem && location.href.startsWith(NOTEBOOK)
      && dialog.querySelector('#external-notebook-authored-dialog a')?.href === source;
    const ok = ours && dialog.querySelector('[slot=actions] [value=ok]');
    if (!ok) return 'confirm';
    // 열리는 중에는 눌러도 무시되므로 잠깐 두었다가 누르고, 남아 있으면 몇 번 더 누른다
    if (mt.warned !== stem) Object.assign(mt, { warned: stem, warnedAt: Date.now(), clicks: 0 });
    if (Date.now() - mt.warnedAt < 1000) return 'running';
    if (++mt.clicks > 5) return 'confirm';
    ok.click();
    return 'running';
  }
  const kernel = window.colab?.global?.notebook?.kernel;
  const state = String(kernel?.getState?.() ?? 'unknown');
  const now = Date.now();
  const mt = window.mt ??= { state: '', since: now, tries: 0 };
  if (mt.state !== state) { mt.state = state; mt.since = now; }
  const busy = state === 'busy';
  if (mt.ran === stem) {
    if (busy) mt.worked = true;
    if (busy || state === 'unknown') return 'running';
    if (!['connected', 'kernel idle'].includes(state)) return 'connecting';
    return mt.worked && now - mt.since > 5000 ? 'ended' : 'running';
  }
  if (mt.next !== stem) { mt.next = stem; mt.seen = now; }
  if (busy) {
    if (now - mt.seen < 3000) return 'connecting'; // 바로 앞 변환이 마무리되는 중일 수 있다
    if (!mt.asked || now - mt.asked > 5000) {
      mt.asked = now;
      if (++mt.tries <= 3) kernel.interrupt(); else kernel.restart();
    }
    return 'clearing';
  }
  if (!['connect', 'connected', 'kernel idle', 'unknown'].includes(state)) return 'connecting';
  if (now - mt.since < 3000) return mt.tries ? 'clearing' : 'connecting';
  Object.assign(mt, { ran: stem, worked: false, tries: 0, asked: 0 });
  button.click();
  return 'running';
})(STEM)
"#;

/// 앱이 시작한 실행을 멈춘다. 그대로 두면 다음 실행이 그 뒤에서 기다린다.
const STOP: &str = r#"
(() => {
  const kernel = window.colab?.global?.notebook?.kernel;
  if (!window.mt?.ran) return;
  window.mt.ran = null;
  if (kernel?.getState?.() === 'busy') kernel.interrupt();
})()
"#;

/// 노트북 진행 상태
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NotebookState {
    #[default]
    Loading,
    Login,
    /// Colab 이 띄운 확인 창(경고 등). 사용자가 직접 판단하도록 누르지 않는다.
    Confirm,
    Connecting,
    /// 이전 실행을 중단하는 중
    Clearing,
    Running,
    /// 실행이 끝났는데 결과가 오지 않음
    Ended,
}

impl NotebookState {
    fn parse(name: &str) -> Self {
        match name {
            "login" => Self::Login,
            "confirm" => Self::Confirm,
            "connecting" => Self::Connecting,
            "clearing" => Self::Clearing,
            "running" => Self::Running,
            "ended" => Self::Ended,
            _ => Self::Loading,
        }
    }
}

struct Progress {
    state: NotebookState,
    since: Instant,
    /// 음성을 넣은 작업
    uploaded: Option<String>,
}

/// 연결된 iframe 목록
type Sessions = Rc<RefCell<Vec<String>>>;

/// 업로드 버튼을 찾아 누르는 쪽 (GUI 스레드에서만 쓴다)
pub(super) struct FileChooser {
    core: ICoreWebView2,
    sessions: Sessions,
    progress: Rc<RefCell<Progress>>,
}

impl FileChooser {
    /// 노트북을 실행하고 상태를 갱신한다. 반환: (직전에 확인한 상태, 이어진 시간, 음성을 넣었는지)
    pub fn drive(&self, stem: &str) -> (NotebookState, Duration, bool) {
        let progress = Rc::clone(&self.progress);
        let expression = DRIVE.replace("NOTEBOOK", &json!(NOTEBOOK_URL).to_string()).replace("(STEM)", &format!("({})", json!(stem)));
        let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, json| {
            if result.is_ok() {
                let value: Value = serde_json::from_str(&json).unwrap_or_default();
                let state = NotebookState::parse(value["result"]["value"].as_str().unwrap_or_default());
                let mut p = progress.borrow_mut();
                if p.state != state {
                    tracing::info!(?state, "Colab 노트북 상태");
                    (p.state, p.since) = (state, Instant::now());
                }
            }
            Ok(())
        }));
        let params = json!({ "expression": expression, "userGesture": true, "returnByValue": true });
        let params = HSTRING::from(params.to_string());
        if let Err(e) = unsafe { self.core.CallDevToolsProtocolMethod(&HSTRING::from("Runtime.evaluate"), &params, &handler) } {
            tracing::debug!(error = %e, "Colab 상태 확인 실패");
        }
        let p = self.progress.borrow();
        (p.state, p.since.elapsed(), p.uploaded.as_deref() == Some(stem))
    }

    /// 앱이 시작한 실행을 멈춘다 (취소하거나 앱을 닫을 때)
    pub fn stop(&self) {
        tracing::info!("Colab 실행 중단");
        if let Err(e) = call(&self.core, "", "Runtime.evaluate", &json!({ "expression": STOP }), || {}) {
            tracing::warn!(error = %e, "Colab 실행 중단 실패");
        }
    }

    /// 새 업로드 버튼이 있으면 누른다. 음성은 `Page.fileChooserOpened` 에서 넣는다.
    pub fn click_upload(&self) {
        let params = json!({ "expression": CLICK_UPLOAD, "userGesture": true });
        for session in self.sessions.borrow().iter() {
            if let Err(e) = call(&self.core, session, "Runtime.evaluate", &params, || {}) {
                tracing::debug!(error = %e, "Colab 업로드 버튼 확인 실패");
            }
        }
    }
}

/// `session` 이 비어 있으면 맨 위 페이지, 아니면 그 iframe 에 명령을 보낸다.
fn call(
    core: &ICoreWebView2,
    session: &str,
    method: &'static str,
    params: &Value,
    on_error: impl FnOnce() + 'static,
) -> Result<()> {
    let handler = CallDevToolsProtocolMethodCompletedHandler::create(Box::new(move |result, _| {
        if let Err(e) = result {
            tracing::warn!(method, error = %e, "Colab 브라우저 명령 실패");
            on_error();
        }
        Ok(())
    }));
    let (method, params) = (HSTRING::from(method), HSTRING::from(params.to_string()));
    unsafe {
        if session.is_empty() {
            core.CallDevToolsProtocolMethod(&method, &params, &handler)
        } else {
            core.cast::<ICoreWebView2_11>()?.CallDevToolsProtocolMethodForSession(
                &HSTRING::from(session),
                &method,
                &params,
                &handler,
            )
        }
    }
}

fn intercept(core: &ICoreWebView2, session: &str, enabled: bool) -> Result<()> {
    call(core, session, "Page.setInterceptFileChooserDialog", &json!({ "enabled": enabled }), || {})
}

/// 페이지(또는 iframe)의 파일 선택을 가로채고, 그 안에 생길 iframe 도 이어서 연결한다.
fn attach(core: &ICoreWebView2, session: &str) -> Result<()> {
    call(core, session, "Page.enable", &json!({}), || {})?;
    intercept(core, session, true)?;
    let auto = json!({ "autoAttach": true, "waitForDebuggerOnStart": false, "flatten": true });
    call(core, session, "Target.setAutoAttach", &auto, || {})
}

fn on_event(
    core: &ICoreWebView2,
    name: &'static str,
    handle: impl Fn(&ICoreWebView2, &str, &Value) -> Result<()> + 'static,
) -> Result<()> {
    let mut token = 0i64;
    unsafe {
        core.GetDevToolsProtocolEventReceiver(&HSTRING::from(name))?.add_DevToolsProtocolEventReceived(
            &DevToolsProtocolEventReceivedEventHandler::create(Box::new(move |sender, args| {
                let (Some(core), Some(args)) = (sender, args) else { return Ok(()) };
                let (mut params, mut session) = (PWSTR::null(), PWSTR::null());
                args.ParameterObjectAsJson(&mut params)?;
                args.cast::<ICoreWebView2DevToolsProtocolEventReceivedEventArgs2>()?.SessionId(&mut session)?;
                let params = serde_json::from_str(&take_pwstr(params)).unwrap_or_default();
                handle(&core, &take_pwstr(session), &params)
            })),
            &mut token,
        )
    }
}

pub(super) fn install(core: &ICoreWebView2, link: Arc<ColabLink>) -> Result<FileChooser> {
    let sessions = Sessions::default();
    let progress = Rc::new(RefCell::new(Progress { state: NotebookState::Loading, since: Instant::now(), uploaded: None }));
    let uploads = Rc::clone(&progress);
    let attached = Rc::clone(&sessions);
    on_event(core, "Target.attachedToTarget", move |core, _, params| {
        match (params["targetInfo"]["type"].as_str(), params["sessionId"].as_str()) {
            (Some("iframe"), Some(session)) => {
                attached.borrow_mut().push(session.to_owned());
                attach(core, session)
            }
            _ => Ok(()),
        }
    })?;
    let detached = Rc::clone(&sessions);
    on_event(core, "Target.detachedFromTarget", move |_, _, params| {
        detached.borrow_mut().retain(|s| Some(s.as_str()) != params["sessionId"].as_str());
        Ok(())
    })?;
    on_event(core, "Page.fileChooserOpened", move |core, session, params| {
        let Some(wait) = link.waiting() else { return Ok(()) };
        // 다른 사이트로 옮겨 간 상태면 음성을 넘기지 않는다
        let mut page = PWSTR::null();
        unsafe { core.Source(&mut page)? };
        if !take_pwstr(page).starts_with("https://colab.research.google.com/") {
            return Ok(());
        }
        let files = json!({ "files": [wait.audio], "backendNodeId": params["backendNodeId"] });
        tracing::info!("Colab 파일 선택에 음성을 넣음");
        uploads.borrow_mut().uploaded = Some(wait.stem.clone());
        let (fallback, target) = (core.clone(), session.to_owned());
        call(core, session, "DOM.setFileInputFiles", &files, move || {
            let _ = intercept(&fallback, &target, false);
        })
    })?;
    attach(core, "")?;
    Ok(FileChooser { core: core.clone(), sessions, progress })
}
