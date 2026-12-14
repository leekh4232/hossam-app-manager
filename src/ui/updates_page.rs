//! 주 창의 업데이트 화면. 확인과 설치는 별도 스레드에서 한다.

use std::{
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use hossam_app_manager::{
    exe,
    install::{self, Busy},
    model::{self, Installed, Release, State},
    paths, selfupdate,
    store::Store,
    update::{self, Checked, Target},
};

use super::{
    app::{Action, Event, Notifier, Shared},
    canvas::{Align, Font, rect},
    surface::{Surface, glyph},
    widgets::{self, Scroll},
};

const ROW: f32 = 54.0;
const HEADING: f32 = 34.0;
/// 동시에 확인하는 앱의 수.
const WORKERS: usize = 4;
/// 닫으라고 알린 앱을 기다리는 시간. 저장할지 묻는 창에 답할 시간을 준다.
const CLOSING: Duration = Duration::from_secs(60);

/// 앱 하나를 설치한 결과.
pub enum Outcome {
    Done(install::Done),
    Busy,
    Failed(String),
}

pub struct UpdatesPage {
    base: PathBuf,
    pub checks: HashMap<String, Result<Checked, String>>,
    pub notes: HashMap<String, Note>,
    /// 처음 상태에서 반대로 바꾼 선택.
    toggled: HashSet<String>,
    /// 업데이트를 맡는 앱.
    ids: HashSet<String>,
    /// 이전 버전을 보관하고 있는 앱.
    kept: HashSet<String>,
    /// 출처를 몰라 공식 페이지만 열어 주는 앱의 id와 버전.
    manual: HashMap<String, String>,
    work: Option<Work>,
    pub scroll: Scroll,
    rows: Vec<(f32, Row)>,
}

pub struct Note {
    pub text: String,
    pub warn: bool,
    /// 켜져 있어 건너뛰었다. 닫고 업데이트하는 단추를 보여 준다.
    pub busy: bool,
}

struct Work {
    job: Job,
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

enum Job {
    /// `quiet`는 하루에 한 번 저절로 하는 확인이다.
    Check {
        done: usize,
        total: usize,
        quiet: bool,
    },
    Install {
        ids: Vec<String>,
        waiting: Vec<String>,
        /// 설치하는 앱과 받은 크기, 전체 크기.
        now: Option<(String, u64, u64)>,
    },
}

enum Row {
    Heading(&'static str),
    App(Line),
}

struct Line {
    id: String,
    name: String,
    detail: String,
    warn: bool,
    picked: Option<bool>,
    progress: Option<f32>,
    button: Option<(&'static str, Action)>,
}

/// 1970년부터의 초.
pub fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_secs())
}

/// "3시간 전"
pub fn ago(time: u64) -> String {
    let minutes = now().saturating_sub(time) / 60;
    match minutes {
        0 => "방금".into(),
        1..60 => format!("{minutes}분 전"),
        60..1440 => format!("{}시간 전", minutes / 60),
        1440..43200 => format!("{}일 전", minutes / 1440),
        43200..525600 => format!("{}달 전", minutes / 43200),
        _ => format!("{}년 전", minutes / 525600),
    }
}

/// 새 버전이 있고 되돌린 적이 없는 앱.
pub fn fresh(state: &State) -> Vec<String> {
    let found = state.found.iter();
    found
        .filter(|(id, release)| !skipped(state, id, release))
        .map(|(id, _)| id.clone())
        .collect()
}

fn skipped(state: &State, id: &str, release: &Release) -> bool {
    let app = state.apps.get(id);
    app.is_some_and(|app| app.skipped == release.version)
}

fn installed(state: &State, id: &str) -> Option<Installed> {
    state.apps.get(id)?.installed.clone()
}

impl UpdatesPage {
    pub fn new(base: &Path) -> Self {
        Self {
            base: base.into(),
            checks: HashMap::new(),
            notes: HashMap::new(),
            toggled: HashSet::new(),
            ids: HashSet::new(),
            kept: HashSet::new(),
            manual: HashMap::new(),
            work: None,
            scroll: Scroll::default(),
            rows: Vec::new(),
        }
    }

    /// 파일에서 읽는 정보. 화면을 열거나 작업을 마쳤을 때 부른다.
    pub fn refresh(&mut self, shared: &Shared) {
        let store = Store::new(&self.base);
        let targets = update::targets(&self.base, &shared.config);
        self.ids = targets.into_iter().map(|target| target.id).collect();
        self.kept.clear();
        self.manual.clear();
        for app in model::apps(&shared.config.items) {
            if !self.ids.contains(&app.id) {
                let path = paths::resolve(&self.base, &app.path);
                let version = exe::version(&path).unwrap_or_default();
                self.manual.insert(app.id.clone(), version);
            } else if install::can_revert(&store, &app.id) {
                self.kept.insert(app.id.clone());
            }
        }
    }

    pub fn idle(&self) -> bool {
        self.work.is_none()
    }

    pub fn installing(&self) -> bool {
        matches!(&self.work, Some(work) if matches!(work.job, Job::Install { .. }))
    }

    pub fn is_picked(&self, state: &State, id: &str) -> bool {
        let Some(release) = state.found.get(id) else {
            return false;
        };
        !skipped(state, id, release) ^ self.toggled.contains(id)
    }

    pub fn toggle(&mut self, id: &str) {
        if !self.toggled.remove(id) {
            self.toggled.insert(id.into());
        }
    }

    pub fn picked(&self, state: &State) -> Vec<String> {
        let ids = state.found.keys();
        ids.filter(|id| self.is_picked(state, id))
            .cloned()
            .collect()
    }

    // ── 작업 ───────────────────────────────────────────

    fn begin(&mut self, job: Job, f: impl FnOnce(&AtomicBool) + Send + 'static) {
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let thread = thread::spawn(move || f(&stop));
        self.work = Some(Work {
            job,
            cancel,
            thread,
        });
    }

    pub fn check(&mut self, shared: &Shared, quiet: bool, notifier: Notifier) {
        if !self.idle() {
            return;
        }
        let targets: Vec<(Target, Option<Installed>)> = update::targets(&self.base, &shared.config)
            .into_iter()
            .map(|target| {
                let installed = installed(&shared.state, &target.id);
                (target, installed)
            })
            .collect();
        let job = Job::Check {
            done: 0,
            total: targets.len() + 1,
            quiet,
        };
        self.notes.clear();
        self.begin(job, move |_| {
            let send = |id: &str, result: anyhow::Result<Checked>| {
                let result = result.map_err(|error| format!("{error:#}"));
                notifier.send(Event::Checked(id.into(), result));
            };
            let next = AtomicUsize::new(0);
            thread::scope(|scope| {
                for _ in 0..WORKERS {
                    scope.spawn(|| {
                        while let Some((target, installed)) =
                            targets.get(next.fetch_add(1, Ordering::Relaxed))
                        {
                            send(&target.id, update::check(target, installed.as_ref()));
                        }
                    });
                }
                let own = update::check_self().map(|found| Checked {
                    current: env!("CARGO_PKG_VERSION").into(),
                    found,
                });
                send(selfupdate::ID, own);
            });
            notifier.send(Event::CheckDone);
        });
    }

    /// 고른 앱을 차례로 바꾼다. `close`면 켜져 있는 앱에 먼저 닫으라고 알린다.
    pub fn install(&mut self, shared: &Shared, ids: &[String], close: bool, notifier: Notifier) {
        if !self.idle() {
            return;
        }
        let state = &shared.state;
        let tasks: Vec<(Target, Release, Option<Installed>)> = model::apps(&shared.config.items)
            .into_iter()
            .filter(|app| ids.contains(&app.id))
            .filter_map(|app| {
                let release = state.found.get(&app.id)?.clone();
                let target = update::target(&self.base, app)?;
                Some((target, release, installed(state, &app.id)))
            })
            .collect();
        // 이 프로그램은 다시 시작해야 해서 마지막에 바꾼다.
        let own = state.found.get(selfupdate::ID);
        let own = own
            .filter(|_| ids.iter().any(|id| id == selfupdate::ID))
            .cloned();
        let mut waiting: Vec<String> = tasks.iter().map(|task| task.0.id.clone()).collect();
        waiting.extend(own.iter().map(|_| selfupdate::ID.to_string()));
        if waiting.is_empty() {
            return;
        }
        for id in &waiting {
            self.notes.remove(id);
        }
        let store = Store::new(&self.base);
        let job = Job::Install {
            ids: waiting.clone(),
            waiting,
            now: None,
        };
        self.begin(job, move |stop| {
            let mut last = Instant::now();
            let mut progress = |id: &str, size: u64, done: u64, total: u64| {
                if done == 0 || done == total || last.elapsed() > Duration::from_millis(100) {
                    last = Instant::now();
                    let total = if total == 0 { size } else { total };
                    notifier.send(Event::Installing(id.into(), done, total));
                }
                !stop.load(Ordering::Relaxed)
            };
            for (target, release, before) in tasks {
                let id = &*target.id;
                if !progress(id, 0, 0, 0) {
                    break;
                }
                if close && !exe::close(|path| install::blocks(&target, path), CLOSING) {
                    let text = "닫히지 않아 건너뛰었습니다. 직접 닫고 다시 해 보세요.";
                    notifier.send(Event::Installed(id.into(), Outcome::Failed(text.into())));
                    continue;
                }
                let mut report = |done, total| progress(id, release.size, done, total);
                let result =
                    install::install(&store, &target, &release, before.as_ref(), &mut report);
                let outcome = match result {
                    Ok(done) => Outcome::Done(done),
                    Err(error) if error.is::<Busy>() => Outcome::Busy,
                    Err(error) => Outcome::Failed(format!("{error:#}")),
                };
                notifier.send(Event::Installed(id.into(), outcome));
            }
            let mut ready = None;
            if let Some(release) = own
                && progress(selfupdate::ID, 0, 0, 0)
            {
                let mut report = |done, total| progress(selfupdate::ID, release.size, done, total);
                match selfupdate::download(&store, &release, &mut report) {
                    Ok(()) => ready = Some(release.version),
                    Err(error) => {
                        let outcome = Outcome::Failed(format!("{error:#}"));
                        notifier.send(Event::Installed(selfupdate::ID.into(), outcome));
                    }
                }
            }
            notifier.send(Event::InstallDone(ready));
        });
    }

    pub fn revert(&mut self, shared: &Shared, id: &str, notifier: Notifier) {
        let apps = model::apps(&shared.config.items);
        let app = apps.into_iter().find(|app| app.id == id);
        let Some(target) = app.and_then(|app| update::target(&self.base, app)) else {
            return;
        };
        if !self.idle() {
            return;
        }
        self.notes.remove(id);
        let job = Job::Install {
            ids: vec![id.into()],
            waiting: Vec::new(),
            now: Some((id.into(), 0, 0)),
        };
        let store = Store::new(&self.base);
        self.begin(job, move |_| {
            let result = install::revert(&store, &target).map_err(|error| {
                if error.is::<Busy>() {
                    "켜져 있어 되돌리지 못했습니다. 닫고 다시 해 보세요.".into()
                } else {
                    format!("{error:#}")
                }
            });
            notifier.send(Event::Reverted(target.id, result));
            notifier.send(Event::InstallDone(None));
        });
    }

    pub fn checked(&mut self, id: String, result: Result<Checked, String>) {
        if let Some(Work {
            job: Job::Check { done, .. },
            ..
        }) = &mut self.work
        {
            *done += 1;
        }
        self.checks.insert(id, result);
    }

    /// 저절로 한 확인이었으면 `true`.
    pub fn check_done(&mut self) -> bool {
        self.toggled.clear();
        self.work
            .take()
            .is_some_and(|work| matches!(work.job, Job::Check { quiet: true, .. }))
    }

    pub fn set_progress(&mut self, id: String, done: u64, total: u64) {
        if let Some(Work {
            job: Job::Install { waiting, now, .. },
            ..
        }) = &mut self.work
        {
            waiting.retain(|x| *x != id);
            *now = Some((id, done, total));
        }
    }

    /// 설치하거나 되돌린 앱의 개수와 그 가운데 실패한 개수.
    pub fn install_done(&mut self) -> (usize, usize) {
        let Some(Work {
            job: Job::Install { ids, .. },
            ..
        }) = self.work.take()
        else {
            return (0, 0);
        };
        let notes = ids.iter().filter_map(|id| self.notes.get(id));
        let bad = notes.clone().filter(|note| note.warn).count();
        (notes.count() - bad, bad)
    }

    pub fn stop(&self) {
        if let Some(work) = &self.work {
            work.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 프로그램을 끝내기 전에 부른다. 파일을 바꾸는 중이면 마칠 때까지 기다린다.
    pub fn stop_and_wait(&mut self) {
        self.stop();
        if self.installing()
            && let Some(work) = self.work.take()
        {
            let _ = work.thread.join();
        }
    }

    // ── 그리기 ─────────────────────────────────────────

    fn lines(&self, shared: &Shared) -> Vec<Row> {
        let (mut new, mut failed) = (Vec::new(), Vec::new());
        let (mut latest, mut manual) = (Vec::new(), Vec::new());
        let mut add = |id: &str, name: &str| {
            let line = self.line(shared, id, name);
            if shared.state.found.contains_key(id) {
                new.push(line);
            } else if matches!(self.checks.get(id), Some(Err(_))) {
                failed.push(line);
            } else {
                latest.push(line);
            }
        };
        for app in model::apps(&shared.config.items) {
            match self.manual.get(&app.id) {
                None => add(&app.id, &app.name),
                Some(version) if !app.website.is_empty() => manual.push(Line {
                    id: app.id.clone(),
                    name: app.name.clone(),
                    detail: version.clone(),
                    warn: false,
                    picked: None,
                    progress: None,
                    button: Some(("페이지 열기", Action::OpenPage(app.id.clone()))),
                }),
                Some(_) => {}
            }
        }
        add(selfupdate::ID, "Hossam App Manager");

        let mut rows = Vec::new();
        for (heading, lines) in [
            ("새 버전", new),
            ("확인하지 못한 앱", failed),
            ("최신 버전", latest),
            ("직접 확인할 앱", manual),
        ] {
            if !lines.is_empty() {
                rows.push(Row::Heading(heading));
                rows.extend(lines.into_iter().map(Row::App));
            }
        }
        rows
    }

    fn line(&self, shared: &Shared, id: &str, name: &str) -> Line {
        let mut line = Line {
            id: id.into(),
            name: name.into(),
            detail: String::new(),
            warn: false,
            picked: None,
            progress: None,
            button: None,
        };
        let check = self.checks.get(id);
        let current = match check {
            Some(Ok(checked)) => &*checked.current,
            _ => "",
        };
        if self.idle() && self.kept.contains(id) {
            line.button = Some(("되돌리기", Action::Revert(id.into())));
        }
        if let Some(release) = shared.state.found.get(id) {
            line.picked = Some(self.is_picked(&shared.state, id));
            line.detail = if current.is_empty() {
                release.version.clone()
            } else {
                format!("{current} → {}", release.version)
            };
            if release.size > 0 {
                line.detail += &format!(", {}", short_size(release.size));
            }
            if skipped(&shared.state, id, release) {
                line.detail += ", 되돌린 버전";
            }
        } else {
            line.warn = matches!(check, Some(Err(_)));
            line.detail = match check {
                None => "아직 확인하지 않았습니다".into(),
                Some(Err(error)) => error.lines().next().unwrap_or_default().into(),
                Some(Ok(_)) if current.is_empty() => "버전 정보가 없는 파일입니다".into(),
                Some(Ok(_)) => current.into(),
            };
        }
        if let Some(note) = self.notes.get(id) {
            line.detail = note.text.clone();
            line.warn = note.warn;
            if note.busy && self.idle() {
                line.button = Some(("닫고 업데이트", Action::CloseAndUpdate(id.into())));
            }
            return line;
        }
        if let Some(Work {
            job: Job::Install { waiting, now, .. },
            ..
        }) = &self.work
        {
            if waiting.iter().any(|x| x == id) {
                line.detail = "기다리는 중".into();
                line.warn = false;
            }
            if let Some((_, done, total)) = now.as_ref().filter(|now| now.0 == id) {
                line.warn = false;
                line.detail = match (*done, *total) {
                    (0, _) => "준비하는 중".into(),
                    (done, total) if done >= total => "설치하는 중".into(),
                    (done, total) => {
                        format!("내려받는 중, {} / {}", short_size(done), short_size(total))
                    }
                };
                line.progress = Some(*done as f32 / (*total).max(1) as f32);
            }
        }
        line
    }

    /// 화면 읽기 프로그램에 알릴 글.
    pub fn describe(&self, id: &str) -> String {
        let mut lines = self.rows.iter().filter_map(|(_, row)| match row {
            Row::App(line) if line.id == id => Some(line),
            _ => None,
        });
        lines
            .next()
            .map_or_else(String::new, |x| format!("{}, {}", x.name, x.detail))
    }

    pub fn title(&self, state: &State) -> String {
        let count = state.found.len();
        match self.work.as_ref().map(|work| &work.job) {
            Some(Job::Check { .. }) => "새 버전을 확인하는 중".into(),
            Some(Job::Install { .. }) => "업데이트하는 중".into(),
            None if count > 0 => format!("새 버전 {count}개"),
            None if self.checks.values().any(Result::is_err) => "찾은 새 버전이 없습니다".into(),
            None if self.ids.iter().all(|id| self.checks.contains_key(id)) => {
                "모두 최신 버전입니다".into()
            }
            None => "업데이트".into(),
        }
    }

    pub fn draw(&mut self, ui: &mut Surface, shared: &Shared, width: f32, height: f32) {
        let note = match shared.state.checked {
            _ if self.installing() => "창을 닫아도 계속 진행합니다.".into(),
            Some(time) => format!("마지막 확인: {}", ago(time)),
            None => "아직 확인한 적이 없습니다.".into(),
        };
        widgets::heading(ui, &self.title(&shared.state), &note, width);

        let mut y = 0.0;
        self.rows = self
            .lines(shared)
            .into_iter()
            .map(|row| {
                let top = y;
                y += row.height();
                (top, row)
            })
            .collect();
        let top = 112.0;
        let area = rect(8.0, top, width - 16.0, (height - 57.0 - top).max(0.0));
        self.scroll.place(area, y + 8.0);
        ui.clip(Some(area));
        for (y, row) in &self.rows {
            let y = area.top + y - self.scroll.offset;
            if y >= area.bottom || y + row.height() <= area.top {
                continue;
            }
            match row {
                Row::Heading(text) => widgets::label(ui, text, y + 10.0, width),
                Row::App(line) => draw_line(ui, shared, line, y, width),
            }
        }
        ui.clip(None);
        self.scroll.draw(ui, width);
        self.draw_footer(ui, &shared.state, width, height);
    }

    fn draw_footer(&self, ui: &mut Surface, state: &State, width: f32, height: f32) {
        let picked = self.picked(state);
        let start = format!("{}개 업데이트", picked.len());
        let check = ("다시 확인", false, Action::CheckUpdates);
        let mut note = String::new();
        let buttons = match self.work.as_ref().map(|work| &work.job) {
            Some(Job::Check { done, total, .. }) => {
                note = format!("{total}개 중 {done}개 확인함");
                vec![]
            }
            Some(Job::Install { .. }) => vec![("중지", false, Action::StopUpdate)],
            None if picked.is_empty() => vec![check],
            None => {
                if picked.iter().any(|id| id == selfupdate::ID) {
                    note = "이 앱은 마지막에 바꾸고 다시 시작합니다.".into();
                }
                vec![(&*start, true, Action::StartUpdate), check]
            }
        };
        let note = (&*note, ui.theme.sub);
        widgets::footer(ui, width, height, note, &buttons);
    }

    /// 화살표 키로 오르내릴 자리.
    pub fn stops(&self) -> Vec<(f32, f32, Action)> {
        let mut stops = Vec::new();
        for (y, row) in &self.rows {
            if let Row::App(line) = row {
                let pick = line.picked.map(|_| Action::PickUpdate(line.id.clone()));
                let button = line.button.as_ref().map(|button| button.1.clone());
                let actions = pick.into_iter().chain(button);
                stops.extend(actions.map(|action| (*y, ROW, action)));
            }
        }
        stops
    }
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Heading(_) => HEADING,
            Row::App(_) => ROW,
        }
    }
}

fn draw_line(ui: &mut Surface, shared: &Shared, line: &Line, y: f32, width: f32) {
    let theme = ui.theme;
    let mut left = 16.0;
    if let Some(on) = line.picked {
        let area = rect(8.0, y, width - 16.0, ROW);
        ui.hot(area, 6.0, Action::PickUpdate(line.id.clone()), false);
        widgets::check_mark(ui, rect(16.0, y + 18.0, 18.0, 18.0), on, false);
        left = 46.0;
    }
    let icon = rect(left, y + 15.0, 24.0, 24.0);
    match shared.icons.get(&line.id) {
        Some(pixels) => ui.canvas.image(&line.id, pixels, icon),
        None => ui.glyph(glyph::FILE, Font::IconLarge, icon, theme.sub),
    }
    left += 36.0;
    let mut right = width - 16.0;
    if let Some((text, action)) = &line.button {
        let size = ui.button_width(text) - 8.0;
        let area = rect(right - size, y + 12.0, size, 30.0);
        ui.button(area, text, false, action.clone());
        right -= size + 10.0;
    }
    let area = rect(left, y + 8.0, right - left, 20.0);
    ui.canvas
        .text(&line.name, Font::Body, area, theme.ink, Align::Left);
    let color = if line.warn { theme.warn } else { theme.sub };
    let area = rect(left, y + 28.0, right - left, 16.0);
    ui.canvas
        .text(&line.detail, Font::Small, area, color, Align::Left);
    if let Some(ratio) = line.progress {
        let full = right - left;
        let bar = |size: f32| rect(left, y + 48.0, size, 3.0);
        ui.canvas.fill(bar(full), 1.5, theme.line);
        let done = full * ratio.clamp(0.0, 1.0);
        ui.canvas.fill(bar(done), 1.5, theme.accent);
    }
}

fn short_size(bytes: u64) -> String {
    let size = bytes as f64 / (1u64 << 20) as f64;
    if size < 10.0 {
        format!("{size:.1} MB")
    } else {
        format!("{size:.0} MB")
    }
}
