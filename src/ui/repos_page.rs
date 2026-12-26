//! 주 창의 저장소 표. 폴더 안의 git 저장소를 한눈에 보고 동기화한다.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    thread,
};

use hossam_app_manager::{
    git::{self, Repo, Status},
    sync::{self, Grade, Mode, Outcome, Stop},
};

use super::{
    app::{Action, Event, Notifier},
    canvas::{Align, Font, rect},
    surface::Surface,
    updates_page::ago,
    widgets::{self, Scroll},
};

const ROW: f32 = 50.0;
const TOP: f32 = 146.0;
const WORKERS: usize = 8;
/// 동시에 동기화하는 저장소의 수.
const SYNC_WORKERS: usize = 4;

#[derive(Default)]
pub struct ReposPage {
    pub id: String,
    name: String,
    home: PathBuf,
    pub repos: Vec<Repo>,
    /// 원격을 확인하지 못한 이유나 동기화한 결과. 경고면 `true`.
    notes: HashMap<usize, (String, bool)>,
    /// 동기화하는 중이면 중지하는 신호.
    syncing: Option<Arc<Stop>>,
    /// 이번 동기화에서 건너뛴 저장소의 개수.
    skipped: usize,
    /// 마지막 동기화의 결과.
    result: String,
    /// 동기화한 결과를 사용자가 아직 보지 않았다.
    unseen: bool,
    /// 아직 저장소를 찾는 중이다.
    finding: bool,
    /// 아직 읽지 않은 저장소의 개수.
    left: usize,
    /// 읽거나 동기화할 저장소의 개수.
    total: usize,
    fetching: bool,
    /// 지금 작업의 번호. 앞서 시작한 작업이 늦게 보낸 결과를 버린다.
    round: usize,
    /// 줄마다 위치와 높이.
    rows: Vec<(f32, f32)>,
    /// 다음에 그릴 때 보이게 할 저장소.
    reveal: Option<usize>,
    pub scroll: Scroll,
}

#[derive(Clone, Copy, PartialEq)]
pub enum Load {
    Show,
    /// 원격의 새 커밋도 확인한다.
    Fetch,
    /// 다 읽으면 동기화할지 묻는다.
    Sync,
}

pub enum News {
    Found(Vec<Repo>),
    /// 저장소의 자리, 상태, 원격을 확인하지 못한 이유.
    Read(usize, Result<Status, String>, Option<String>),
    Started(usize),
    Synced(usize, Outcome, Result<Status, String>),
}

impl ReposPage {
    pub fn open(&mut self, id: &str, name: &str, home: PathBuf, notifier: Notifier) {
        // 동기화하는 중이면 다른 폴더를 골라도 진행 상황을 보여 준다.
        if self.syncing.is_some() {
            return;
        }
        let same = self.id == id && self.home == home;
        if same && std::mem::take(&mut self.unseen) {
            return;
        }
        if !same {
            *self = Self {
                id: id.into(),
                home,
                round: self.round,
                ..Self::default()
            };
        }
        self.name = name.into();
        self.load(Load::Show, notifier);
    }

    pub fn load(&mut self, load: Load, notifier: Notifier) {
        if self.syncing.is_some() {
            return;
        }
        let fetch = load == Load::Fetch;
        self.result.clear();
        self.round += 1;
        self.finding = true;
        self.fetching = fetch;
        let (round, home) = (self.round, self.home.clone());
        thread::spawn(move || {
            let paths = git::find(&home);
            let repos = paths.iter().map(|path| Repo {
                name: git::name(&home, path),
                path: path.clone(),
                status: None,
            });
            notifier.send(Event::Repos(round, News::Found(repos.collect())));
            let next = AtomicUsize::new(0);
            let work = || {
                loop {
                    let index = next.fetch_add(1, Ordering::Relaxed);
                    let Some(path) = paths.get(index) else {
                        break;
                    };
                    let text = |error: anyhow::Error| format!("{error:#}");
                    let error = fetch.then(|| git::fetch(path).err()).flatten();
                    let status = git::status(path).map_err(text);
                    let news = News::Read(index, status, error.map(text));
                    notifier.send(Event::Repos(round, news));
                }
            };
            thread::scope(|scope| {
                for _ in 0..WORKERS.min(paths.len()) {
                    scope.spawn(work);
                }
            });
            if load == Load::Sync {
                notifier.send(Event::AskSync(round));
            }
        });
    }

    /// 아직 이 작업을 하는 중인가. 그사이 다시 읽기 시작했으면 앞의 물음을 버린다.
    pub fn is_round(&self, round: usize) -> bool {
        round == self.round
    }

    /// 동기화할 수 있는 저장소와, 그중에서 새로 커밋할 저장소의 이름과 파일 수.
    pub fn plan(&self) -> (Vec<PathBuf>, Vec<(String, usize)>) {
        let paths = self.repos.iter().map(|repo| repo.path.clone()).collect();
        let dirty = self.repos.iter().filter_map(|repo| {
            let status = repo.status.as_ref()?.as_ref().ok()?;
            let ready = status.problem().is_none() && status.changes > 0;
            ready.then(|| (repo.name.clone(), status.changes))
        });
        (paths, dirty.collect())
    }

    /// 저장소 여러 개를 함께 동기화한다.
    pub fn sync(&mut self, paths: &[PathBuf], mode: Mode, message: String, notifier: Notifier) {
        if self.busy() {
            return;
        }
        let repos = self.repos.iter().enumerate();
        let jobs: Vec<(usize, PathBuf)> = repos
            .filter(|(_, repo)| paths.contains(&repo.path))
            .map(|(index, repo)| (index, repo.path.clone()))
            .collect();
        if jobs.is_empty() {
            return;
        }
        self.round += 1;
        self.left = jobs.len();
        self.total = jobs.len();
        self.skipped = 0;
        self.notes.clear();
        self.result.clear();
        let stop = Arc::new(Stop::default());
        self.syncing = Some(stop.clone());
        let round = self.round;
        thread::spawn(move || {
            let next = AtomicUsize::new(0);
            let work = || {
                while !stop.stopped() {
                    let Some((index, path)) = jobs.get(next.fetch_add(1, Ordering::Relaxed)) else {
                        break;
                    };
                    notifier.send(Event::Repos(round, News::Started(*index)));
                    let outcome = sync::sync(path, mode, &message, &stop);
                    let status = git::status(path).map_err(|error| format!("{error:#}"));
                    let news = News::Synced(*index, outcome, status);
                    notifier.send(Event::Repos(round, news));
                }
            };
            thread::scope(|scope| {
                for _ in 0..SYNC_WORKERS.min(jobs.len()) {
                    scope.spawn(work);
                }
            });
            notifier.send(Event::SyncDone);
        });
    }

    pub fn syncing(&self) -> bool {
        self.syncing.is_some()
    }

    pub fn stop(&self) {
        if let Some(stop) = &self.syncing {
            stop.stop();
        }
    }

    /// 프로그램을 끝내기 전에 부른다. 병합이나 커밋을 하는 중이면 마칠 때까지 기다린다.
    pub fn stop_and_wait(&self) {
        if let Some(stop) = &self.syncing {
            stop.wait();
        }
    }

    /// 동기화를 마쳤을 때 부른다. 결과를 알리는 글과, 확인할 저장소가 있는지를 돌려준다.
    pub fn synced(&mut self, seen: bool) -> (String, bool) {
        let stopped = self.syncing.take().is_some_and(|stop| stop.stopped());
        let rest = std::mem::take(&mut self.left);
        self.unseen = !seen;
        let bad = self.notes.values().filter(|note| note.1).count();
        let good = self.notes.len() - bad - self.skipped;
        let mut text = if stopped {
            format!("중지함, 완료 {good}개")
        } else {
            format!("동기화 완료 {good}개")
        };
        for (name, count) in [("확인 필요", bad), ("건너뜀", self.skipped), ("남음", rest)]
        {
            if count > 0 {
                text += &format!(", {name} {count}개");
            }
        }
        // 확인할 저장소가 화면 밖에 있으면 놓치기 쉽다.
        let first = self.notes.iter().filter(|(_, note)| note.1);
        if let Some(index) = first.map(|(index, _)| *index).min() {
            self.reveal = Some(index);
        }
        self.result.clone_from(&text);
        (text, bad > 0)
    }

    pub fn receive(&mut self, round: usize, news: News) {
        if round != self.round {
            return;
        }
        match news {
            News::Found(mut repos) => {
                // 다시 읽는 동안 숫자가 사라졌다 나타나지 않게 앞의 것을 이어서 보여 준다.
                for repo in &mut repos {
                    let old = self.repos.iter_mut().find(|old| old.path == repo.path);
                    repo.status = old.and_then(|old| old.status.take());
                }
                self.left = repos.len();
                self.total = repos.len();
                self.repos = repos;
                self.finding = false;
                self.notes.clear();
            }
            News::Read(index, status, error) => {
                self.left -= 1;
                self.repos[index].status = Some(status);
                let text = |error| format!("원격을 확인하지 못했습니다: {error}");
                let note = error.map(|error| (index, (text(error), true)));
                self.notes.extend(note);
            }
            News::Started(index) => {
                let note = ("동기화하는 중".into(), false);
                self.notes.insert(index, note);
            }
            News::Synced(index, outcome, status) => {
                self.left -= 1;
                self.repos[index].status = Some(status);
                self.skipped += usize::from(outcome.grade == Grade::Skipped);
                let warn = outcome.grade == Grade::Trouble;
                self.notes.insert(index, (outcome.text, warn));
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.finding || self.left > 0
    }

    /// 이름 아래의 작은 글과, 그 글이 문제를 알리는지.
    fn note(&self, index: usize) -> (String, bool) {
        if let Some((text, warn)) = self.notes.get(&index) {
            return (first_line(text), *warn);
        }
        let status = match &self.repos[index].status {
            None => return ("읽는 중".into(), false),
            Some(Err(error)) => return (first_line(error), true),
            Some(Ok(status)) => status,
        };
        if let Some(text) = status.problem() {
            return (text, true);
        }
        match &status.last {
            Some((time, subject)) => (format!("{}, {subject}", ago(*time)), false),
            None => ("커밋이 없습니다".into(), false),
        }
    }

    /// 화면 읽기 프로그램에 알릴 글.
    pub fn describe(&self, index: usize) -> String {
        let Some(repo) = self.repos.get(index) else {
            return String::new();
        };
        let mut text = repo.name.clone();
        if let Some(Ok(status)) = &repo.status {
            if let Some(branch) = &status.branch {
                text += &format!(", 브랜치 {branch}");
            }
            for (name, count) in [
                ("변경", changes(status)),
                ("올릴 커밋", status.ahead),
                ("받을 커밋", status.behind),
            ] {
                if count > 0 {
                    text += &format!(", {name} {count}개");
                }
            }
        }
        format!("{text}, {}", self.note(index).0)
    }

    pub fn summary(&self) -> String {
        if self.finding {
            return "저장소를 찾는 중".into();
        }
        let total = self.total;
        if self.left > 0 {
            let text = if let Some(stop) = &self.syncing {
                if stop.stopped() {
                    "하던 일을 마치는 중"
                } else {
                    "동기화하는 중"
                }
            } else if self.fetching {
                "원격을 확인하는 중"
            } else {
                "상태를 읽는 중"
            };
            return format!("{text}, {} / {total}", total - self.left);
        }
        if !self.result.is_empty() {
            return self.result.clone();
        }
        let total = self.repos.len();
        let count = |f: fn(&Status) -> bool| {
            let status = self.repos.iter().filter_map(|repo| repo.status.as_ref());
            status.filter(|x| x.as_ref().is_ok_and(f)).count()
        };
        let mut text = format!("저장소 {total}개");
        for (name, count) in [
            ("변경", count(|x| changes(x) > 0)),
            ("올릴 것", count(|x| x.ahead > 0)),
            ("받을 것", count(|x| x.behind > 0)),
        ] {
            if count > 0 {
                text += &format!(", {name} {count}개");
            }
        }
        text
    }

    pub fn draw(&mut self, ui: &mut Surface, width: f32, height: f32) {
        let theme = ui.theme;
        widgets::heading(ui, &self.name, &self.home.display().to_string(), width);

        let columns = Columns::new(width);
        for (text, (left, right), align) in [
            ("저장소", columns.name, Align::Left),
            ("브랜치", columns.branch, Align::Left),
            ("변경", columns.changes, Align::Right),
            ("올릴 것", columns.ahead, Align::Right),
            ("받을 것", columns.behind, Align::Right),
        ] {
            let area = rect(left, TOP - 30.0, right - left, 24.0);
            ui.canvas.text(text, Font::Small, area, theme.sub, align);
        }
        ui.line(16.0, TOP - 5.0, width - 32.0);

        if self.repos.is_empty() && !self.finding {
            let area = rect(16.0, TOP + 20.0, width - 32.0, 20.0);
            let text = "이 폴더에서 git 저장소를 찾지 못했습니다.";
            ui.canvas
                .text(text, Font::Body, area, theme.sub, Align::Center);
        }
        let area = rect(8.0, TOP, width - 16.0, (height - 57.0 - TOP).max(0.0));
        let mut bottom = 0.0;
        self.rows = (0..self.repos.len())
            .map(|index| {
                let (note, warn) = self.note(index);
                let size = columns.behind.1 - columns.name.0;
                let tall = ROW - 16.0 + widgets::detail_height(ui, (&note, warn), size);
                bottom += tall;
                (bottom - tall, tall)
            })
            .collect();
        self.scroll.place(area, bottom + 8.0);
        if let Some((y, tall)) = self.reveal.take().and_then(|index| self.rows.get(index)) {
            self.scroll.reveal(*y, *tall);
        }
        ui.clip(Some(area));
        for (index, (y, tall)) in self.rows.iter().enumerate() {
            let y = area.top + y - self.scroll.offset;
            if y < area.bottom && y + tall > area.top {
                let area = rect(8.0, y, width - 16.0, *tall);
                ui.hot(area, 6.0, Action::Repo(index), true);
                self.draw_row(ui, index, (y, *tall), &columns);
            }
        }
        ui.clip(None);
        self.scroll.draw(ui, width);

        let note = self.summary();
        if self.syncing.as_ref().is_some_and(|stop| !stop.stopped()) {
            return widgets::stop_footer(ui, width, height, &note, "중지", Action::StopSync);
        }
        let idle = [
            ("동기화", true, Action::Sync),
            ("원격 확인", false, Action::Fetch),
        ];
        let buttons = if self.syncing() || self.busy() || self.repos.is_empty() {
            &[]
        } else {
            &idle[..]
        };
        widgets::footer(ui, width, height, (&note, theme.sub), buttons);
    }

    fn draw_row(&self, ui: &Surface, index: usize, (y, tall): (f32, f32), columns: &Columns) {
        let theme = ui.theme;
        let repo = &self.repos[index];
        let cell = |(left, right): (f32, f32)| rect(left, y + 6.0, right - left, 20.0);
        let area = cell(columns.name);
        ui.canvas
            .text(&repo.name, Font::Body, area, theme.ink, Align::Left);
        if let Some(Ok(status)) = &repo.status {
            let branch = status.branch.as_deref().unwrap_or("없음");
            let area = cell(columns.branch);
            ui.canvas
                .text(branch, Font::Body, area, theme.sub, Align::Left);
            for (count, place) in [
                (changes(status), columns.changes),
                (status.ahead, columns.ahead),
                (status.behind, columns.behind),
            ] {
                // 할 일이 있는 숫자만 눈에 띄게 한다.
                let (font, color) = if count > 0 {
                    (Font::Strong, theme.accent)
                } else {
                    (Font::Body, theme.sub)
                };
                ui.canvas
                    .text(&count.to_string(), font, cell(place), color, Align::Right);
            }
        }
        let (note, warn) = self.note(index);
        let (left, right) = (columns.name.0, columns.behind.1);
        let area = rect(left, y + 27.0, right - left, tall - ROW + 16.0);
        widgets::detail(ui, (&note, warn), area);
    }

    /// 화살표 키로 오르내릴 자리.
    pub fn stops(&self) -> Vec<(f32, f32, Action)> {
        let rows = self.rows.iter().enumerate();
        rows.map(|(index, (y, tall))| (*y, *tall, Action::Repo(index)))
            .collect()
    }
}

impl ReposPage {
    /// 오른쪽 메뉴에서 동기화할 저장소. 다른 일을 하는 중이면 없다.
    pub fn target(&self, index: usize) -> Option<&Path> {
        let repo = self.repos.get(index).filter(|_| !self.busy())?;
        Some(&repo.path)
    }
}

/// 충돌한 파일도 사용자가 손봐야 하는 변경이다.
fn changes(status: &Status) -> usize {
    status.changes + status.conflicts
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().into()
}

/// 각 열의 왼쪽과 오른쪽.
struct Columns {
    name: (f32, f32),
    branch: (f32, f32),
    changes: (f32, f32),
    ahead: (f32, f32),
    behind: (f32, f32),
}

impl Columns {
    fn new(width: f32) -> Self {
        let right = width - 18.0;
        let behind = (right - 44.0, right);
        let ahead = (behind.0 - 48.0, behind.0 - 4.0);
        let changes = (ahead.0 - 36.0, ahead.0 - 4.0);
        // 창을 넓히면 이름과 브랜치가 함께 넓어진다.
        let split = 16.0 + (changes.0 - 16.0) * 0.66;
        Self {
            name: (16.0, split - 8.0),
            branch: (split, changes.0 - 4.0),
            changes,
            ahead,
            behind,
        }
    }
}
