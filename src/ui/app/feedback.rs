//! 「불편한 점 보내기」 화면의 동작. 통신과 자격 증명 저장소는 다른 스레드에서 다룬다.

use std::{sync::Arc, thread};

use hossam_app_manager::{
    feedback::{self, Failure, Github, Issue, Login, REVOKE_PAGE, Step},
    launch,
    store::Store,
};
use windows::Win32::{
    Foundation::{HWND, WPARAM},
    UI::{Controls::EM_SETREADONLY, WindowsAndMessaging::SendMessageW},
};

use super::{
    super::{
        feedback_page::{BODY, Link, SIGN_IN, TITLE},
        panel::Page,
    },
    App, Event, access, copy, manage, report, sync_edits, with,
};

/// 다른 스레드가 보낸 소식. 번호는 몇 번째 보내기인지다.
pub enum News {
    Step(usize, Step),
    Done(usize, Result<Issue, Failure>),
    Login(Login),
    /// 이 PC의 로그인 정보를 지웠는지.
    SignedOut(bool),
}

/// 화면의 상태를 바꾼 뒤 입력 칸의 자리와 잠금을 맞추고 소리로도 알린다.
fn change<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    let (result, edits, busy, status) = with(|app| {
        let before = app.panel.feedback.status.clone();
        let result = f(app);
        let page = &app.panel.feedback;
        let status = (page.status != before).then(|| page.status.clone());
        (result, app.edits, page.busy(), status)
    })?;
    for index in [TITLE, BODY] {
        // SAFETY: 이 스레드의 창이다.
        unsafe {
            let lock = WPARAM(busy.into());
            SendMessageW(edits[index], EM_SETREADONLY, Some(lock), None);
        }
    }
    sync_edits();
    if let Some(status) = status {
        access::announce(&status);
    }
    Some(result)
}

pub fn show() {
    let loaded = change(|app| {
        app.panel.open(Page::Feedback);
        app.panel.feedback.open(&app.store)
    });
    if loaded == Some(true) {
        fill();
    }
    manage::focus_field(TITLE);
    check_login();
}

/// 입력 칸의 글을 쓰던 글로 바꾼다.
fn fill() {
    let draft = with(|app| app.panel.feedback.draft.clone()).unwrap_or_default();
    manage::set_field(TITLE, &draft.title);
    manage::set_field(BODY, &draft.body.replace('\n', "\r\n"));
}

fn check_login() {
    with(|app| {
        let (account, notifier) = (
            Arc::clone(&app.panel.feedback.account),
            app.notifier.clone(),
        );
        thread::spawn(move || notifier.send(Event::Feedback(News::Login(account.status()))));
    });
}

/// `again`이면 이미 등록됐을 수 있는 글도 묻지 않고 보낸다.
pub fn send(again: bool) {
    let empty = change(|app| {
        let page = &mut app.panel.feedback;
        if page.busy() {
            return false;
        }
        if page.draft.title.trim().is_empty() {
            page.say("제목을 적어 주세요.");
            return true;
        }
        if page.draft.uncertain && !again {
            page.asking = true;
            page.say("");
            return false;
        }
        let job = page.start(&app.store);
        let (round, account) = (page.round, Arc::clone(&page.account));
        let (draft, about) = (page.draft.clone(), page.about.clone());
        let (store, notifier) = (Store::new(app.store.base()), app.notifier.clone());
        thread::spawn(move || {
            let step = |step| notifier.send(Event::Feedback(News::Step(round, step)));
            let result = feedback::send(&Github, &account, &job, &store, &draft, &about, &step);
            notifier.send(Event::Feedback(News::Done(round, result)));
        });
        false
    });
    if empty == Some(true) {
        manage::focus_field(TITLE);
    }
}

pub fn arrived(news: News) {
    let current = |round| {
        with(|app| app.panel.feedback.busy() && app.panel.feedback.round == round) == Some(true)
    };
    match news {
        News::Step(round, step) if current(round) => {
            let code = match &step {
                Step::Login(code) => Some(code.clone()),
                Step::Posting => None,
            };
            change(|app| app.panel.feedback.step(step));
            if let Some(code) = code {
                access::announce(&format!("{SIGN_IN} {}", code.user_code));
                open(&code.url);
            }
        }
        News::Done(round, result) if current(round) => {
            if change(|app| app.panel.feedback.done(result)) == Some(true) {
                fill();
            }
            check_login();
        }
        // 취소한 보내기의 소식이다.
        News::Step(..) | News::Done(..) => {}
        News::Login(login) => {
            with(|app| app.panel.feedback.login = Some(login));
        }
        News::SignedOut(good) => {
            change(|app| {
                let page = &mut app.panel.feedback;
                page.status = format!(
                    "{} 앱에 준 허용까지 거두려면 GitHub 설정에서 해제하세요.",
                    if good {
                        "이 PC의 로그인 정보를 지웠습니다."
                    } else {
                        "이 PC의 자격 증명 저장소에서 로그인 정보를 지우지 못했습니다."
                    }
                );
                page.link = Some(Link {
                    text: "GitHub 설정 열기".into(),
                    url: REVOKE_PAGE.into(),
                });
            });
            check_login();
        }
    }
}

/// 앞서 보낸 글이 등록된 것을 확인했다.
pub fn clear() {
    change(|app| {
        let page = &mut app.panel.feedback;
        page.draft = Default::default();
        page.say("");
        page.stop(&app.store);
    });
    fill();
}

/// 다시 보낼지 묻는 것을 그만둔다.
pub fn dismiss() {
    change(|app| app.panel.feedback.asking = false);
}

/// 취소했으면 `true`. 이미 보내기 시작했으면 까닭을 보여 준다.
pub fn stop() -> bool {
    let stopped = change(|app| {
        let page = &mut app.panel.feedback;
        let (busy, stopped) = (page.busy(), page.stop(&app.store));
        if !stopped {
            page.say("이미 GitHub에 보내는 중입니다. 결과를 받은 뒤에 닫을 수 있습니다.");
        } else if busy {
            page.say("취소했습니다. 쓴 글은 그대로 있습니다.");
        }
        stopped
    });
    stopped != Some(false)
}

/// 화면을 닫아도 되면 `true`. 진행 중인 로그인은 취소하고 쓰던 글을 남긴다.
pub fn leave() -> bool {
    let open = with(|app| app.panel.page == Page::Feedback) == Some(true);
    !open || stop()
}

pub fn copy_code(owner: HWND) {
    let code = with(|app| Some(app.panel.feedback.code()?.user_code.clone()));
    if let Some(code) = code.flatten()
        && report(copy(owner, &code)).is_some()
    {
        change(|app| {
            let text = "코드를 복사했습니다. 브라우저에서 로그인을 마치기를 기다리는 중…";
            app.panel.feedback.say(text);
        });
    }
}

pub fn open(url: &str) {
    report(launch::open_page(url));
}

pub fn sign_out() {
    with(|app| {
        let (account, notifier) = (
            Arc::clone(&app.panel.feedback.account),
            app.notifier.clone(),
        );
        thread::spawn(move || {
            let good = account.sign_out().is_ok();
            notifier.send(Event::Feedback(News::SignedOut(good)));
        });
    });
}
