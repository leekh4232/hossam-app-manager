//! AI의 요청을 받아 승인을 묻고 실행한다. AI 제어 설정 화면의 동작도 여기에 있다.

use std::{
    collections::{HashSet, VecDeque},
    fs::File,
    path::{Path, PathBuf},
    sync::{
        atomic::{AtomicU64, Ordering},
        mpsc::{RecvTimeoutError, Sender, channel},
    },
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use hossam_app_manager::{
    ai::{self, Call, Grade, Record, Reply, Request, Task},
    catalog::{self, Entry, Kind},
    connect::{self, Client, Places, State},
    edit::{self, Draft},
    exe, install, launch, mcp,
    model::{self, Permit},
    paths,
    pipe::{self, Listener},
    selfupdate,
    update::{self, Target},
};
use serde_json::{Value, json};
use windows::Win32::{
    Foundation::{HWND, LPARAM, LRESULT, POINT, RECT, WPARAM},
    Graphics::Gdi::{ScreenToClient, ValidateRect},
    UI::{
        Controls::WM_MOUSELEAVE,
        Input::KeyboardAndMouse::{
            GetKeyState, SetFocus, VIRTUAL_KEY, VK_ESCAPE, VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT,
            VK_SPACE, VK_TAB,
        },
        WindowsAndMessaging::*,
    },
};

use super::{
    super::{
        ask_window::{Ask, LIMIT, Row, WIDTH},
        canvas::scale,
        panel::Page,
        updates_page,
    },
    Action, App, Event, Notifier, access, action_at, copy, manage, mouse_moved, perform, point,
    record_open, redraw, report, sync_edits, updates, with, work_area,
};
use crate::dialog;

/// 기다리는 요청이 이만큼이면 더 받지 않는다.
const QUEUE: usize = 10;
/// 창이 뜨는 순간에 하던 클릭이 답이 되지 않게 이 시간 동안은 누름을 무시한다.
const GUARD: Duration = Duration::from_millis(700);
const TIMER: usize = 1;
const CLOSING: Duration = Duration::from_secs(60);
const REQUEST_LIMIT: usize = 64 << 10;
/// 승인 창에 줄로 보여 주는 앱의 수. 나머지는 이름만 적는다.
const SHOWN: usize = 7;

/// 파이프로 막 도착한 요청.
pub struct Arrival {
    ticket: u64,
    call: Call,
    request: Result<Request>,
    /// 등록하려는 파일에 서명한 곳.
    signer: Option<String>,
    reply: Sender<Reply>,
}

/// 요청 하나의 답과 기록을 남길 곳.
pub struct Job {
    client: String,
    what: String,
    /// 어떻게 허용되었는지.
    how: &'static str,
    grade: Grade,
    reply: Sender<Reply>,
}

/// AI에게 보낼 글과 기록에 남길 짧은 글.
pub type Done = Result<(String, String)>;

struct Pending {
    ticket: u64,
    session: String,
    request: Request,
    /// 창에 띄우면 창으로 옮긴다.
    ask: Option<Ask>,
    /// 묻기 전의 항목. 답을 기다리는 동안 바뀌었는지 본다.
    before: Option<Draft>,
    job: Job,
}

enum Wait {
    Check(Job),
    Install(Job, Vec<String>),
}

#[derive(Default)]
pub struct Ai {
    /// 맨 앞의 요청이 창에 떠 있다.
    queue: VecDeque<Pending>,
    shown: Option<Instant>,
    /// 창이 떠 있는 동안 이미 답한 개수.
    answered: usize,
    /// AI 프로그램을 끌 때까지 묻지 않고 닫기로 한 앱(세션, id).
    granted: HashSet<(String, String)>,
    /// 새 버전 확인이나 설치가 끝나기를 기다리는 요청.
    waits: Vec<Wait>,
    serving: bool,
}

impl Ai {
    /// 답을 기다리는 AI가 있다.
    pub fn busy(&self) -> bool {
        !self.queue.is_empty() || !self.waits.is_empty()
    }
}

// ── 연결 ───────────────────────────────────────────────

/// AI 제어를 켰으면 연결을 받기 시작한다.
pub fn start_server() {
    let ready = with(|app| {
        if app.ai.serving || !app.shared.config.settings.ai.enabled {
            return None;
        }
        app.ai.serving = true;
        Some((app.store.base().to_path_buf(), app.notifier.clone()))
    });
    let Some((base, notifier)) = ready.flatten() else {
        return;
    };
    thread::spawn(move || {
        let name = pipe::name(&base);
        // 자체 업데이트로 막 바뀌었으면 이전 버전이 아직 이름을 쓰고 있다.
        let mut listener = loop {
            match Listener::new(&name) {
                Ok(listener) => break listener,
                Err(_) => thread::sleep(Duration::from_millis(500)),
            }
        };
        loop {
            match listener.accept() {
                Ok(pipe) => {
                    let (base, notifier) = (base.clone(), notifier.clone());
                    thread::spawn(move || talk(&pipe, &base, &notifier));
                }
                Err(_) => thread::sleep(Duration::from_millis(200)),
            }
        }
    });
}

/// 요청 하나를 화면 스레드에 넘기고 답을 돌려보낸다.
fn talk(pipe: &File, base: &Path, notifier: &Notifier) {
    static TICKET: AtomicU64 = AtomicU64::new(0);
    let start = Instant::now();
    let keep = || start.elapsed() < Duration::from_secs(10);
    let Ok(Some(line)) = pipe::read_line(pipe, REQUEST_LIMIT, keep) else {
        return;
    };
    let Ok(mut call) = serde_json::from_str::<Call>(&line) else {
        return;
    };
    call.client = ai::client_name(&call.client);
    let request = Request::parse(&call.tool, &call.arguments);
    // 큰 파일은 서명을 확인하는 데 오래 걸려 화면 스레드에서 하지 않는다.
    let file = request.as_ref().ok().and_then(|x| x.file(base));
    let (reply, answer) = channel();
    let ticket = TICKET.fetch_add(1, Ordering::Relaxed);
    notifier.send(Event::Ask(Box::new(Arrival {
        ticket,
        call,
        request,
        signer: file.and_then(|file| exe::publisher(&file)),
        reply,
    })));
    loop {
        match answer.recv_timeout(Duration::from_millis(100)) {
            Ok(reply) => {
                if let Ok(text) = serde_json::to_string(&reply) {
                    // 받는 쪽이 다 읽을 때까지 기다린다. 먼저 닫으면 남은 글이 버려진다.
                    let _ = pipe::write_line(pipe, &text).and_then(|()| Ok(pipe.sync_all()?));
                }
                return;
            }
            Err(RecvTimeoutError::Timeout) if !pipe::connected(pipe) => {
                notifier.send(Event::AskGone(ticket));
                return;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}

// ── 요청 ───────────────────────────────────────────────

pub fn arrived(arrival: Arrival) {
    let Arrival {
        ticket,
        call,
        request,
        signer,
        reply,
    } = arrival;
    let ai = with(|app| app.shared.config.settings.ai).unwrap_or_default();
    if !ai.enabled {
        let _ = reply.send(Reply::bad(mcp::OFF));
        return;
    }
    let plan = request.and_then(|request| {
        let (what, ask, before) = look(|app| plan(app, &call.client, &request, signer))?;
        Ok((request, what, ask, before))
    });
    let (request, what, ask, before) = match plan {
        Ok(plan) => plan,
        Err(error) => {
            let _ = reply.send(Reply::bad(format!("{error:#}")));
            return;
        }
    };
    let mut job = Job {
        client: call.client,
        what,
        how: "묻지 않고 허용",
        grade: Grade::Auto,
        reply,
    };
    let granted = match &request {
        Request::Close(id) => {
            let key = (call.session.clone(), id.clone());
            with(|app| app.ai.granted.contains(&key)) == Some(true)
        }
        _ => false,
    };
    match request.task().permit(&ai) {
        Permit::Deny => {
            let text = "사용자가 설정에서 이 일을 거부해 두었습니다.";
            deny(job, "설정에서 거부함", text);
        }
        Permit::Allow => run(request, None, job),
        Permit::Ask if granted => {
            job.how = "다시 묻지 않기로 함";
            run(request, None, job);
        }
        Permit::Ask => {
            job.how = "허용함";
            job.grade = Grade::Allowed;
            let pending = Pending {
                ticket,
                session: call.session,
                request,
                ask: Some(ask),
                before,
                job,
            };
            let full = with(|app| {
                if app.ai.queue.len() < QUEUE {
                    app.ai.queue.push_back(pending);
                    None
                } else {
                    Some(pending.job)
                }
            });
            if let Some(job) = full.flatten() {
                let text = "승인을 기다리는 요청이 너무 많습니다. 사용자가 답한 뒤에 다시 하세요.";
                deny(job, "요청이 너무 많아 거부함", text);
            }
            refresh();
        }
    }
}

fn deny(job: Job, short: &str, text: &str) {
    log(&job, short.into(), Grade::Denied);
    let _ = job.reply.send(Reply::bad(text));
}

/// 실행을 마쳤다. 기록하고 AI에게 알린다.
pub fn finish(job: Job, done: Done) {
    let reply = match done {
        Ok((text, short)) => {
            log(&job, format!("{}, {short}", job.how), job.grade);
            Reply::good(text)
        }
        Err(error) => {
            let text = format!("{error:#}");
            let first = text.lines().next().unwrap_or_default();
            log(&job, format!("{}, {first}", job.how), Grade::Failed);
            Reply::bad(text)
        }
    };
    let _ = job.reply.send(reply);
}

fn log(job: &Job, result: String, grade: Grade) {
    let record = Record {
        time: launch::now(),
        client: job.client.clone(),
        what: job.what.clone(),
        result,
        grade,
    };
    with(|app| {
        // 기록하지 못해도 요청을 막거나 알림 창을 띄우지 않는다.
        if let Ok(list) = ai::add_log(&app.store, record) {
            app.panel.ai.count(&list);
            if app.panel.page == Page::AiLog {
                app.panel.ai_log.list = list;
            }
        }
    });
}

/// `with`와 같지만 실패를 하나로 합친다.
fn look<T>(f: impl FnOnce(&mut App) -> Result<T>) -> Result<T> {
    with(f).context("화면을 준비하는 중입니다.")?
}

fn entry(app: &App, id: &str) -> Result<Entry> {
    let mut list = app.shared.list.iter();
    let found = list.find(|entry| entry.id == id).cloned();
    found.with_context(|| format!("등록되지 않은 항목입니다: {id}. list_items로 확인하세요."))
}

fn app_entry(app: &App, id: &str) -> Result<Entry> {
    let entry = entry(app, id)?;
    if entry.kind != Kind::App {
        bail!("앱이 아닙니다: {id}");
    }
    Ok(entry)
}

/// 실제 경로나 주소.
fn target(app: &App, entry: &Entry) -> String {
    match entry.kind {
        Kind::Site => entry.target.clone(),
        _ => paths::resolve(app.store.base(), &entry.target)
            .display()
            .to_string(),
    }
}

fn place_name(kind: Kind) -> &'static str {
    match kind {
        Kind::App => "파일",
        Kind::Folder => "폴더",
        Kind::Site => "주소",
    }
}

fn field(name: &'static str, text: impl Into<String>, code: bool) -> Row {
    Row::Field {
        name,
        text: text.into(),
        code,
        warn: false,
    }
}

/// 요청을 확인하고 기록에 남길 이름과 승인 창의 내용을 만든다.
fn plan(
    app: &App,
    client: &str,
    request: &Request,
    signer: Option<String>,
) -> Result<(String, Ask, Option<Draft>)> {
    let mut before = None;
    let mut ask = Ask {
        client: client.into(),
        title: String::new(),
        note: String::new(),
        icon: None,
        rows: Vec::new(),
        warning: String::new(),
        remember: None,
        yes: "허용",
    };
    match request {
        Request::List(_) => {
            ask.title = "목록 보기".into();
            ask.note = "등록된 앱, 폴더, 사이트의 이름과 위치를 알려 줍니다.".into();
        }
        Request::Check => {
            ask.title = "새 버전 확인".into();
            ask.note = "등록된 앱의 새 버전을 인터넷에서 찾습니다. 설치하지는 않습니다.".into();
        }
        Request::Open(id) => {
            let entry = entry(app, id)?;
            ask.title = format!("{} 열기", entry.name);
            ask.note = "등록된 내용 그대로 엽니다.".into();
            ask.rows = vec![field(place_name(entry.kind), target(app, &entry), true)];
            ask.icon = Some(id.clone());
            ask.yes = "열기";
        }
        Request::Focus(id) => {
            let entry = app_entry(app, id)?;
            ask.title = format!("{} 창 보기", entry.name);
            ask.note = "켜져 있는 창을 맨 앞으로 가져옵니다.".into();
            ask.icon = Some(id.clone());
        }
        Request::Close(id) => {
            let entry = app_entry(app, id)?;
            ask.title = format!("{} 닫기", entry.name);
            ask.note =
                "창을 닫으라고 알립니다. 저장하지 않은 내용이 있으면 그 앱이 먼저 묻습니다.".into();
            ask.icon = Some(id.clone());
            let text = format!("{client} 종료 전까지 {} 닫기는 묻지 않기", entry.name);
            ask.remember = Some((text, false));
        }
        Request::Update(ids) => return plan_update(app, ids, ask),
        Request::Revert(id) => {
            let entry = app_entry(app, id)?;
            if !install::can_revert(&app.store, id) {
                bail!("{}은(는) 되돌릴 이전 버전이 없습니다.", entry.name);
            }
            ask.title = format!("{} 되돌리기", entry.name);
            ask.note = "마지막으로 업데이트하기 전의 버전으로 바꿉니다.".into();
            ask.icon = Some(id.clone());
            ask.yes = "되돌리기";
        }
        Request::Remove(id) => {
            let entry = entry(app, id)?;
            before = Draft::load(&app.shared.config, id);
            ask.title = format!("{} 삭제", entry.name);
            ask.note = "목록에서만 뺍니다. 실제 파일이나 폴더는 지우지 않습니다.".into();
            ask.rows = vec![field(place_name(entry.kind), target(app, &entry), true)];
            ask.icon = Some(id.clone());
            ask.yes = "삭제";
        }
        Request::Add(fields) => {
            let after = preview(app, &fields.draft(app.store.base(), &app.shared.config)?)?;
            plan_add(app, &after, signer, &mut ask);
            let what = format!("{} 등록", after.name);
            return Ok((what, ask, None));
        }
        Request::Edit(id, fields) => {
            let entry = entry(app, id)?;
            before = Draft::load(&app.shared.config, id);
            let after = preview(app, &fields.draft(app.store.base(), &app.shared.config)?)?;
            ask.title = format!("{} 편집", entry.name);
            ask.note = "바뀌는 항목만 보여 줍니다.".into();
            ask.icon = Some(id.clone());
            ask.yes = "편집";
            let before = before.as_ref().context("등록되지 않은 항목입니다.")?;
            plan_edit(app, before, &after, signer, &mut ask);
            if ask.rows.is_empty() {
                bail!("바뀌는 내용이 없습니다.");
            }
        }
    }
    Ok((ask.title.clone(), ask, before))
}

/// 저장하지 않고 적용해 보고, 저장될 내용을 그대로 돌려준다. 잘못된 요청은 묻기 전에 거른다.
fn preview(app: &App, draft: &Draft) -> Result<Draft> {
    let mut config = app.shared.config.clone();
    let id = draft.apply(app.store.base(), &mut config)?;
    Draft::load(&config, &id).context("항목을 만들지 못했습니다.")
}

fn real(app: &App, draft: &Draft) -> PathBuf {
    paths::resolve(app.store.base(), &draft.target)
}

/// 파일을 믿을 수 있는지 판단하는 데 필요한 줄과 경고를 넣는다.
fn add_origin(app: &App, draft: &Draft, signer: Option<String>, ask: &mut Ask) {
    let unsigned = signer.is_none();
    ask.rows.push(Row::Field {
        name: "만든 곳",
        text: signer.unwrap_or_else(|| "확인할 수 없음 (파일에 서명 없음)".into()),
        code: false,
        warn: unsigned,
    });
    let stored = paths::to_stored(app.store.base(), &real(app, draft));
    if Path::new(&stored).is_absolute() || stored.starts_with('%') {
        ask.warning = "앱 폴더 밖에 있는 파일입니다. 직접 받은 파일이 맞는지 확인하세요.".into();
    }
}

fn plan_add(app: &App, after: &Draft, signer: Option<String>, ask: &mut Ask) {
    let open = app.shared.config.settings.ai.open;
    ask.title = match after.kind {
        Kind::App => "새 앱 등록",
        Kind::Folder => "새 폴더 등록",
        Kind::Site => "새 사이트 등록",
    }
    .into();
    ask.note = if open == Permit::Allow {
        "등록하면 AI가 묻지 않고 열 수 있습니다."
    } else {
        "목록에 등록합니다. 파일을 옮기거나 바꾸지 않습니다."
    }
    .into();
    ask.yes = "등록";
    let place = match after.kind {
        Kind::Site => after.target.clone(),
        _ => real(app, after).display().to_string(),
    };
    ask.rows.push(field("이름", &*after.name, false));
    ask.rows.push(field(place_name(after.kind), place, true));
    for (name, text, code) in [
        ("실행 인자", &after.args, true),
        ("그룹", &after.group, false),
        ("단축키", &after.hotkey, false),
    ] {
        if !text.is_empty() {
            ask.rows.push(field(name, &**text, code));
        }
    }
    if after.kind == Kind::App {
        add_origin(app, after, signer, ask);
    }
}

fn plan_edit(app: &App, before: &Draft, after: &Draft, signer: Option<String>, ask: &mut Ask) {
    let place = |draft: &Draft| match draft.kind {
        Kind::Site => draft.target.clone(),
        _ => real(app, draft).display().to_string(),
    };
    let text = |text: &str| match text {
        "" => "없음".to_string(),
        text => text.into(),
    };
    for (name, before, after, code) in [
        ("이름", before.name.clone(), after.name.clone(), false),
        (place_name(after.kind), place(before), place(after), true),
        ("실행 인자", before.args.clone(), after.args.clone(), true),
        ("그룹", before.group.clone(), after.group.clone(), false),
        ("단축키", before.hotkey.clone(), after.hotkey.clone(), false),
    ] {
        if before != after {
            ask.rows.push(Row::Change {
                name,
                before: text(&before),
                after: text(&after),
                code,
            });
        }
    }
    if after.kind == Kind::App && before.target != after.target {
        add_origin(app, after, signer, ask);
    }
}

/// 새 버전을 찾아 둔 앱. `ids`가 비어 있으면 모두.
fn fresh(app: &App, ids: &[String]) -> Result<Vec<Target>> {
    let targets = update::targets(app.store.base(), &app.shared.config);
    let found = if ids.is_empty() {
        updates_page::fresh(&app.shared.state)
    } else {
        for id in ids {
            let name = app_entry(app, id)?.name;
            if !app.shared.state.found.contains_key(id) {
                bail!("{name}은(는) 찾아 둔 새 버전이 없습니다. check_updates로 먼저 확인하세요.");
            }
        }
        ids.to_vec()
    };
    let list: Vec<Target> = targets
        .into_iter()
        .filter(|target| found.contains(&target.id))
        .collect();
    if list.is_empty() {
        bail!("찾아 둔 새 버전이 없습니다. check_updates로 먼저 확인하세요.");
    }
    Ok(list)
}

fn plan_update(app: &App, ids: &[String], mut ask: Ask) -> Result<(String, Ask, Option<Draft>)> {
    let list = fresh(app, ids)?;
    let names: Vec<&str> = list.iter().map(|target| &*target.name).collect();
    let what = format!("{} 업데이트", names.join(", "));
    ask.title = match &*names {
        [name] => format!("{name} 업데이트"),
        names => format!("앱 {}개 업데이트", names.len()),
    };
    ask.note = "이전 버전은 보관하므로 되돌릴 수 있습니다.".into();
    ask.yes = "업데이트";
    let running = exe::running();
    for target in list.iter().take(SHOWN) {
        let busy = running
            .iter()
            .any(|(_, path)| install::blocks(target, path));
        let state = &app.shared.state;
        let new = state.found.get(&target.id).map(|x| &*x.version);
        let checks = &app.panel.updates.checks;
        let now = match checks.get(&target.id) {
            Some(Ok(checked)) => checked.current.clone(),
            _ => exe::version(&target.exe).unwrap_or_default(),
        };
        ask.rows.push(Row::App {
            id: target.id.clone(),
            name: target.name.clone(),
            detail: if busy {
                "켜져 있어 건너뜁니다".into()
            } else {
                let now = if now.is_empty() {
                    "버전 모름"
                } else {
                    &now
                };
                format!("{now} → {}", new.unwrap_or_default())
            },
            warn: busy,
        });
    }
    if names.len() > SHOWN {
        ask.rows
            .push(field("그 밖의 앱", names[SHOWN..].join(", "), false));
    }
    Ok((what, ask, None))
}

// ── 실행 ───────────────────────────────────────────────

/// 허용된 요청을 실행한다. 오래 걸리는 일은 다른 스레드에서 하고 `Event::AiDone`으로 돌아온다.
fn run(request: Request, before: Option<Draft>, job: Job) {
    let done = match &request {
        Request::List(filter) => {
            let Some((entries, notifier)) = with(|app| {
                let list = app.shared.list.iter();
                let list = list.filter(|entry| {
                    filter.kind.is_none_or(|kind| entry.kind == kind.into())
                        && (filter.query.trim().is_empty()
                            || catalog::matches(entry, &filter.query))
                });
                let found = &app.shared.state.found;
                let list = list.map(|entry| {
                    let new = found.get(&entry.id).map(|new| new.version.clone());
                    (entry.clone(), target(app, entry), new)
                });
                (list.collect::<Vec<_>>(), app.notifier.clone())
            }) else {
                return;
            };
            // 버전을 읽으려면 파일을 모두 열어야 한다.
            thread::spawn(move || notifier.send(Event::AiDone(Box::new(job), describe(entries))));
            return;
        }
        Request::Open(id) => open(id),
        Request::Focus(id) => focus(id),
        Request::Close(id) => {
            let found = look(|app| {
                let entry = app_entry(app, id)?;
                Ok((
                    PathBuf::from(target(app, &entry)),
                    entry.name,
                    app.notifier.clone(),
                ))
            });
            match found {
                Ok((path, name, notifier)) => {
                    thread::spawn(move || {
                        notifier.send(Event::AiDone(Box::new(job), close(&path, &name)));
                    });
                    return;
                }
                Err(error) => Err(error),
            }
        }
        Request::Check => {
            let busy = with(|app| {
                if app.panel.updates.installing() {
                    return Some(job);
                }
                // 이미 확인하는 중이면 그 결과를 함께 받는다.
                if app.panel.updates.idle() {
                    app.check(false);
                }
                app.ai.waits.push(Wait::Check(job));
                None
            });
            if let Some(job) = busy.flatten() {
                finish(job, Err(anyhow::anyhow!(BUSY)));
            }
            return;
        }
        Request::Update(ids) => return install(job, |app| install_fresh(app, ids)),
        Request::Revert(id) => {
            return install(job, |app| {
                app_entry(app, id)?;
                let notifier = app.notifier.clone();
                app.panel.updates.revert(&app.shared, id, notifier);
                Ok(vec![id.clone()])
            });
        }
        Request::Add(_) | Request::Edit(..) | Request::Remove(_) => change(&request, before),
    };
    finish(job, done);
    if let Some(panel) = with(|app| app.panel.ui.hwnd) {
        redraw(panel);
    }
}

const BUSY: &str = "다른 업데이트 작업을 하는 중입니다. 끝난 뒤에 다시 하세요.";

fn describe(entries: Vec<(Entry, String, Option<String>)>) -> Done {
    let running = exe::running();
    let list: Vec<Value> = entries
        .iter()
        .map(|(entry, target, new)| {
            let mut item = json!({
                "id": entry.id,
                "kind": match entry.kind {
                    Kind::App => "app",
                    Kind::Folder => "folder",
                    Kind::Site => "site",
                },
                "name": entry.name,
                "target": target,
            });
            if !entry.group.is_empty() {
                item["group"] = entry.group.clone().into();
            }
            if entry.kind != Kind::Site && !Path::new(target).exists() {
                item["missing"] = true.into();
            }
            if entry.kind == Kind::App {
                let path = Path::new(target);
                let on = running.iter().any(|(_, x)| exe::same_path(x, path));
                item["running"] = on.into();
                if let Some(version) = exe::version(Path::new(target)) {
                    item["version"] = version.into();
                }
            }
            if let Some(new) = new {
                item["newVersion"] = new.clone().into();
            }
            item
        })
        .collect();
    let count = list.len();
    let text = serde_json::to_string(&json!({"items": list}))?;
    Ok((text, format!("{count}개를 알려 줌")))
}

fn open(id: &str) -> Done {
    let (base, config, name) = look(|app| {
        let name = entry(app, id)?.name;
        Ok((
            app.store.base().to_path_buf(),
            app.shared.config.clone(),
            name,
        ))
    })?;
    if !updates::open_repos(id) && !launch::open(&base, &config, id, false)? {
        bail!("사용자가 Windows의 확인 창에서 취소했습니다.");
    }
    // 실행 횟수는 잃어도 되는 정보라 실패를 알리지 않는다.
    record_open(id);
    Ok((format!("{name}을(를) 열었습니다."), "열었음".into()))
}

fn focus(id: &str) -> Done {
    let (path, name) = look(|app| {
        let entry = app_entry(app, id)?;
        Ok((PathBuf::from(target(app, &entry)), entry.name))
    })?;
    if !exe::raise(|running| exe::same_path(running, &path)) {
        bail!("{name}은(는) 켜져 있지 않거나 창이 없습니다.");
    }
    let text = format!("{name}의 창을 맨 앞으로 가져왔습니다.");
    Ok((text, "앞으로 가져옴".into()))
}

fn close(path: &Path, name: &str) -> Done {
    let is_it = |running: &Path| exe::same_path(running, path);
    if !exe::running().iter().any(|(_, running)| is_it(running)) {
        bail!("{name}은(는) 켜져 있지 않습니다.");
    }
    if !exe::close(is_it, CLOSING) {
        bail!(
            "{name}이(가) 아직 닫히지 않았습니다. 저장할지 묻는 창에 사용자가 답해야 할 수 있습니다."
        );
    }
    Ok((format!("{name}을(를) 닫았습니다."), "닫힘".into()))
}

/// 설치나 되돌리기를 시작하고 끝나기를 기다리게 한다.
fn install(job: Job, start: impl FnOnce(&mut App) -> Result<Vec<String>>) {
    let failed = with(|app| {
        let result = if app.panel.backup.running() {
            Err(anyhow::anyhow!(
                "폴더를 백업하는 중입니다. 끝난 뒤에 다시 하세요."
            ))
        } else if !app.panel.updates.idle() {
            Err(anyhow::anyhow!(BUSY))
        } else {
            start(app)
        };
        match result {
            Ok(_) if app.panel.updates.idle() => {
                Some((job, anyhow::anyhow!("설치를 시작하지 못했습니다.")))
            }
            Ok(ids) => {
                app.ai.waits.push(Wait::Install(job, ids));
                None
            }
            Err(error) => Some((job, error)),
        }
    });
    if let Some((job, error)) = failed.flatten() {
        finish(job, Err(error));
    }
}

fn install_fresh(app: &mut App, ids: &[String]) -> Result<Vec<String>> {
    let list = fresh(app, ids)?;
    let ids: Vec<String> = list.into_iter().map(|target| target.id).collect();
    app.install(&ids, false);
    Ok(ids)
}

fn change(request: &Request, before: Option<Draft>) -> Done {
    manage::change(|base, config| {
        let check = |config: &model::Config, id: &str| {
            if Draft::load(config, id) != before {
                bail!("승인을 기다리는 동안 항목이 바뀌었습니다. 다시 요청하세요.");
            }
            Ok(())
        };
        match request {
            Request::Add(fields) => {
                let id = fields.draft(base, config)?.apply(base, config)?;
                Ok((format!("등록했습니다. id는 {id}입니다."), "등록함".into()))
            }
            Request::Edit(id, fields) => {
                check(config, id)?;
                fields.draft(base, config)?.apply(base, config)?;
                Ok(("바꿨습니다.".into(), "바꿈".into()))
            }
            Request::Remove(id) => {
                check(config, id)?;
                edit::remove(config, id);
                Ok(("목록에서 뺐습니다.".into(), "삭제함".into()))
            }
            _ => bail!("항목을 바꾸는 요청이 아닙니다."),
        }
    })
    .inspect(|_| {
        if let Request::Remove(id) = request {
            let _ = manage::forget(id);
        }
    })
}

/// 새 버전 확인이 끝났다.
pub fn check_done() {
    answer_waits(
        |wait| matches!(wait, Wait::Check(_)),
        |app, _| {
            let checks = &app.panel.updates.checks;
            let name = |id: &str| entry(app, id).map(|entry| entry.name).unwrap_or_default();
            let mut lines = Vec::new();
            for id in updates_page::fresh(&app.shared.state) {
                let new = &app.shared.state.found[&id].version;
                let now = match checks.get(&id) {
                    Some(Ok(checked)) if !checked.current.is_empty() => &*checked.current,
                    _ => "버전 모름",
                };
                if id == selfupdate::ID {
                    lines.push(format!(
                        "Hossam App Manager 자신: {now} → {new} (사용자가 앱에서 직접 업데이트)"
                    ));
                } else {
                    lines.push(format!("{id} ({}): {now} → {new}", name(&id)));
                }
            }
            let count = lines.len();
            let failed = checks.iter().filter(|(_, result)| result.is_err());
            let failed: Vec<String> = failed
                .filter(|(id, _)| *id != selfupdate::ID)
                .map(|(id, _)| name(id))
                .collect();
            if checks.values().all(Result::is_err) {
                bail!("새 버전을 확인하지 못했습니다. 인터넷 연결을 확인하세요.");
            }
            if lines.is_empty() {
                lines.push("새 버전이 있는 앱이 없습니다.".into());
            }
            if !failed.is_empty() {
                lines.push(format!("확인하지 못한 앱: {}", failed.join(", ")));
            }
            Ok((lines.join("\n"), format!("새 버전 {count}개")))
        },
    );
}

/// 설치나 되돌리기가 끝났다.
pub fn install_done() {
    answer_waits(
        |wait| matches!(wait, Wait::Install(..)),
        |app, ids| {
            let notes = &app.panel.updates.notes;
            let (mut good, mut bad) = (0, 0);
            let mut lines = Vec::new();
            for id in ids {
                let name = entry(app, id).map(|x| x.name).unwrap_or_default();
                let text = match notes.get(id) {
                    Some(note) => {
                        if note.warn {
                            bad += 1;
                        } else {
                            good += 1;
                        }
                        &*note.text
                    }
                    None => {
                        bad += 1;
                        "중지되어 하지 않았습니다"
                    }
                };
                lines.push(format!("{name}: {text}"));
            }
            let text = lines.join("\n");
            match (good, bad) {
                (0, _) => bail!("{text}"),
                (good, 0) => Ok((text, format!("{good}개 완료"))),
                (good, bad) => Ok((text, format!("{good}개 완료, {bad}개 건너뜀"))),
            }
        },
    );
}

fn answer_waits(which: impl Fn(&Wait) -> bool, result: impl Fn(&App, &[String]) -> Done) {
    let done = with(|app| {
        let (done, rest): (Vec<Wait>, Vec<Wait>) = std::mem::take(&mut app.ai.waits)
            .into_iter()
            .partition(which);
        app.ai.waits = rest;
        let done = done.into_iter().map(|wait| match wait {
            Wait::Check(job) => (job, result(app, &[])),
            Wait::Install(job, ids) => (job, result(app, &ids)),
        });
        done.collect::<Vec<_>>()
    });
    for (job, done) in done.unwrap_or_default() {
        finish(job, done);
    }
}

// ── 승인 창 ────────────────────────────────────────────

/// 기다리는 요청에 맞춰 창을 띄우거나 숨긴다.
fn refresh() {
    let next = with(|app| {
        let App {
            ai, ask, shared, ..
        } = app;
        let window = ask.ui.hwnd;
        ask.place = (ai.answered + 1, ai.answered + ai.queue.len());
        if ai.shown.is_some() {
            return (window, None, false);
        }
        let Some(front) = ai.queue.front_mut() else {
            ai.answered = 0;
            ask.ask = None;
            return (window, None, true);
        };
        let shown = front.ask.take().map(|content| {
            ai.shown = Some(Instant::now());
            let text = format!("AI 요청, {}의 요청, {}", content.client, content.title);
            (ask.set(content, shared), text)
        });
        (window, shown, false)
    });
    let Some((window, shown, hide)) = next else {
        return;
    };
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        if hide {
            let _ = KillTimer(Some(window), TIMER);
            let _ = ShowWindow(window, SW_HIDE);
            with(|app| app.ask.ui.canvas.release());
            return;
        }
        if let Some((height, text)) = shown {
            if !place(window, height) {
                return too_tall();
            }
            SetTimer(Some(window), TIMER, 250, None);
            access::announce_on(window, &text);
        }
    }
    redraw(window);
}

/// 작업 표시줄 위 오른쪽 아래에 놓는다. 쓰던 창의 입력 위치는 그대로 둔다.
/// 화면에 다 들어가지 않으면 띄우지 않고 `false`.
fn place(window: HWND, height: f32) -> bool {
    let work = work_area(POINT::default());
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        // 모니터마다 배율이 다를 수 있어 먼저 옮긴 뒤에 크기를 잰다.
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(window, None, work.left, work.top, 0, 0, flags);
        let factor = scale(window);
        let px = |value: f32| (value * factor).round() as i32;
        let gap = px(12.0);
        let (width, height) = (px(WIDTH), px(height));
        if height > work.bottom - work.top - gap * 2 {
            return false;
        }
        let _ = SetWindowPos(
            window,
            Some(HWND_TOPMOST),
            work.right - gap - width,
            work.bottom - gap - height,
            width,
            height,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        );
    }
    true
}

/// 보이지 않는 내용을 허용하게 되므로 묻지 않고 거부한다.
fn too_tall() {
    let taken = with(|app| {
        app.ai.shown = None;
        app.ask.ask = None;
        app.ai.queue.pop_front()
    });
    refresh();
    if let Some(pending) = taken.flatten() {
        deny(
            pending.job,
            "내용이 길어 거부함",
            "내용이 길어 승인 창에 다 보여 줄 수 없습니다. 한 번에 한 항목씩 나누어 요청하세요.",
        );
    }
}

/// 사용자가 단추를 눌렀다.
pub fn answer(yes: bool) {
    let early = with(|app| app.ai.shown.is_none_or(|shown| shown.elapsed() < GUARD));
    if early == Some(false) {
        decide(Some(yes));
    }
}

/// 맨 앞의 요청을 끝낸다. 답이 없었으면 `None`.
fn decide(answer: Option<bool>) {
    let taken = with(|app| {
        app.ai.shown.take()?;
        let pending = app.ai.queue.pop_front()?;
        app.ai.answered += 1;
        let ask = app.ask.ask.take();
        let remember = ask.and_then(|ask| ask.remember).is_some_and(|x| x.1);
        if let (Some(true), true, Request::Close(id)) = (answer, remember, &pending.request) {
            let key = (pending.session.clone(), id.clone());
            app.ai.granted.insert(key);
        }
        Some(pending)
    });
    let Some(pending) = taken.flatten() else {
        return;
    };
    refresh();
    match answer {
        Some(true) => run(pending.request, pending.before, pending.job),
        Some(false) => deny(
            pending.job,
            "거부함",
            "사용자가 거부했습니다. 같은 요청을 다시 보내지 마세요.",
        ),
        None => deny(
            pending.job,
            "답이 없어 거부함",
            "사용자가 1분 동안 답하지 않아 거부했습니다. 사용자에게 먼저 알린 뒤에 다시 요청하세요.",
        ),
    }
}

/// AI가 요청을 취소했거나 꺼졌다.
pub fn gone(ticket: u64) {
    let job = with(|app| {
        let ai = &mut app.ai;
        let index = ai.queue.iter().position(|x| x.ticket == ticket)?;
        if index == 0 {
            ai.shown = None;
            app.ask.ask = None;
        }
        ai.queue.remove(index).map(|pending| pending.job)
    });
    if let Some(job) = job.flatten() {
        log(&job, "답하기 전에 AI가 거둠".into(), Grade::Failed);
        refresh();
    }
}

pub fn toggle_remember() {
    with(|app| {
        let ask = app.ask.ask.as_mut();
        if let Some((_, on)) = ask.and_then(|ask| ask.remember.as_mut()) {
            *on = !*on;
        }
    });
}

pub extern "system" fn ask_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    // SAFETY: Windows가 넘긴 인자는 이 함수가 끝날 때까지 유효하다.
    unsafe {
        match message {
            WM_PAINT => {
                let again = with(|app| app.ask.draw(&app.shared));
                let _ = ValidateRect(Some(window), None);
                if again == Some(true) {
                    redraw(window);
                }
            }
            WM_ERASEBKGND => return LRESULT(1),
            WM_NCHITTEST => {
                let mut at = point(lparam);
                let _ = ScreenToClient(window, &mut at);
                let title = (at.y as f32) < 40.0 * scale(window);
                let free = action_at(window, at).is_none();
                return LRESULT(if title && free { HTCAPTION } else { HTCLIENT } as isize);
            }
            WM_DPICHANGED => {
                let area = &*(lparam.0 as *const RECT);
                let (width, height) = (area.right - area.left, area.bottom - area.top);
                let flags = SWP_NOZORDER | SWP_NOACTIVATE;
                let _ = SetWindowPos(window, None, area.left, area.top, width, height, flags);
                redraw(window);
            }
            WM_ACTIVATE => {
                let active = wparam.0 as u16 != WA_INACTIVE as u16;
                with(|app| app.ask.ui.focus = active.then_some(Action::Answer(false)));
                if active {
                    let _ = SetFocus(Some(window));
                }
                redraw(window);
            }
            WM_KEYDOWN => {
                key(VIRTUAL_KEY(wparam.0 as u16));
                redraw(window);
                access::focus_changed(window);
            }
            WM_MOUSEMOVE => mouse_moved(window, point(lparam)),
            WM_MOUSELEAVE => {
                with(|app| app.ask.ui.set_hover(None));
                redraw(window);
            }
            WM_LBUTTONUP => {
                if let Some(action) = action_at(window, point(lparam)) {
                    perform(action);
                    redraw(window);
                }
            }
            WM_TIMER => {
                let over = with(|app| {
                    let shown = app.ai.shown?;
                    app.ask.left = LIMIT - shown.elapsed().as_secs_f32();
                    Some(app.ask.left <= 0.0)
                });
                if over.flatten() == Some(true) {
                    decide(None);
                }
                redraw(window);
            }
            // Alt+F4로 닫아도 거부로 본다.
            WM_CLOSE => answer(false),
            WM_GETOBJECT => {
                return access::get_object(window, wparam, lparam).unwrap_or_else(default);
            }
            _ => return default(),
        }
    }
    LRESULT(0)
}

fn key(key: VIRTUAL_KEY) {
    // SAFETY: 조회만 한다.
    let back = unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
    match key {
        VK_ESCAPE => answer(false),
        VK_TAB | VK_LEFT | VK_RIGHT => {
            with(|app| {
                let ui = &mut app.ask.ui;
                let back = key == VK_LEFT || key == VK_TAB && back;
                ui.tab(back);
                if ui.focus.is_none() {
                    ui.tab(back);
                }
            });
        }
        VK_RETURN | VK_SPACE => {
            if let Some(action) = with(|app| app.ask.ui.focus.clone()).flatten() {
                perform(action);
            }
        }
        _ => {}
    }
}

// ── 설정과 기록 화면 ───────────────────────────────────

pub fn show() {
    let found = with(|app| {
        app.panel.open(Page::Ai);
        app.panel.ai.copied = false;
        app.panel.ai.fresh = None;
        let list = ai::load_log(&app.store);
        app.panel.ai.count(&list);
        (app.panel.settings.exe.clone(), app.notifier.clone())
    });
    sync_edits();
    // Claude Code의 설정 파일은 클 수 있어 화면 스레드에서 읽지 않는다.
    if let Some((exe, notifier)) = found {
        thread::spawn(move || notifier.send(Event::AiLinks(Places::system().find(&exe))));
    }
}

pub fn links(list: Vec<(Client, State)>) {
    with(|app| app.panel.ai.links = Some(list));
}

pub fn show_log() {
    with(|app| {
        app.panel.open(Page::AiLog);
        app.panel.ai_log.list = ai::load_log(&app.store);
        app.panel.ai_log.scroll.offset = 0.0;
    });
    sync_edits();
}

pub fn clear_log() {
    if !dialog::confirm("AI 요청 기록을 모두 지울까요?\n\n지운 기록은 되돌릴 수 없습니다.")
    {
        return;
    }
    let done = with(|app| {
        ai::clear_log(&app.store)?;
        app.panel.ai_log.list.clear();
        app.panel.ai.count(&[]);
        Ok(())
    });
    done.and_then(report);
}

pub fn toggle() {
    report(manage::change(|_, config| {
        config.settings.ai.enabled ^= true;
        Ok(())
    }));
    start_server();
}

pub fn set_permit(task: Task, permit: Permit) {
    report(manage::change(|_, config| {
        task.set(&mut config.settings.ai, permit);
        Ok(())
    }));
}

/// AI 프로그램의 설정에 이 앱을 넣거나 뺀다.
pub fn connect(client: Client, add: bool) {
    let ready = with(|app| {
        let page = &mut app.panel.ai;
        if page.busy.is_some() {
            return None;
        }
        page.busy = Some(client);
        page.fresh = None;
        Some((app.panel.settings.exe.clone(), app.notifier.clone()))
    });
    let Some((exe, notifier)) = ready.flatten() else {
        return;
    };
    thread::spawn(move || {
        let places = Places::system();
        let result = if add {
            places.add(client, &exe)
        } else {
            places.remove(client)
        };
        notifier.send(Event::AiConnected(client, add, result));
        notifier.send(Event::AiLinks(places.find(&exe)));
    });
}

pub fn connected(client: Client, add: bool, result: Result<()>) {
    let good = result.is_ok();
    with(|app| {
        app.panel.ai.busy = None;
        app.panel.ai.fresh = (good && add).then_some(client);
    });
    if report(result).is_none() {
        return;
    }
    if !add {
        access::announce("해제했습니다");
        return;
    }
    // 등록만 하고 꺼 두면 AI는 거절만 받는다.
    let enabled = report(manage::change(|_, config| {
        let before = config.settings.ai.enabled;
        config.settings.ai.enabled = true;
        Ok(before)
    }));
    start_server();
    access::announce(if enabled == Some(false) {
        "등록하고 AI 제어를 켰습니다"
    } else {
        "등록했습니다"
    });
}

pub fn copy_config(panel: HWND) {
    let exe = with(|app| app.panel.settings.exe.clone());
    let text = connect::snippet(&exe.unwrap_or_default());
    if report(copy(panel, &text)).is_some() {
        with(|app| app.panel.ai.copied = true);
        access::announce("복사했습니다");
    }
}
