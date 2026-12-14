//! 주 창의 저장소 표. 폴더 안의 git 저장소를 한눈에 본다.

use std::{
    collections::HashMap,
    path::PathBuf,
    sync::atomic::{AtomicUsize, Ordering},
    thread,
};

use hossam_app_manager::git::{self, Repo, Status};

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

#[derive(Default)]
pub struct ReposPage {
    pub id: String,
    name: String,
    home: PathBuf,
    pub repos: Vec<Repo>,
    /// 원격을 확인하지 못한 저장소와 이유.
    failed: HashMap<usize, String>,
    /// 아직 저장소를 찾는 중이다.
    finding: bool,
    /// 아직 읽지 않은 저장소의 개수.
    left: usize,
    fetching: bool,
    /// 지금 작업의 번호. 앞서 시작한 작업이 늦게 보낸 결과를 버린다.
    round: usize,
    pub scroll: Scroll,
}

pub enum News {
    Found(Vec<Repo>),
    /// 저장소의 자리, 상태, 원격을 확인하지 못한 이유.
    Read(usize, Result<Status, String>, Option<String>),
}

impl ReposPage {
    pub fn open(&mut self, id: &str, name: &str, home: PathBuf, notifier: Notifier) {
        if self.id != id || self.home != home {
            *self = Self {
                id: id.into(),
                home,
                round: self.round,
                ..Self::default()
            };
        }
        self.name = name.into();
        self.load(false, notifier);
    }

    /// `fetch`면 원격의 새 커밋도 확인한다.
    pub fn load(&mut self, fetch: bool, notifier: Notifier) {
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
        });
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
                self.repos = repos;
                self.finding = false;
                self.failed.clear();
            }
            News::Read(index, status, error) => {
                self.left -= 1;
                self.repos[index].status = Some(status);
                self.failed.extend(error.map(|error| (index, error)));
            }
        }
    }

    pub fn busy(&self) -> bool {
        self.finding || self.left > 0
    }

    /// 이름 아래의 작은 글과, 그 글이 문제를 알리는지.
    fn note(&self, index: usize) -> (String, bool) {
        let status = match &self.repos[index].status {
            None => return ("읽는 중".into(), false),
            Some(Err(error)) => return (first_line(error), true),
            Some(Ok(status)) => status,
        };
        if let Some(error) = self.failed.get(&index) {
            let text = format!("원격을 확인하지 못했습니다: {}", first_line(error));
            return (text, true);
        }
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
        let total = self.repos.len();
        if self.left > 0 {
            let text = if self.fetching {
                "원격을 확인하는 중"
            } else {
                "상태를 읽는 중"
            };
            return format!("{text}, {} / {total}", total - self.left);
        }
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
        self.scroll.place(area, ROW * self.repos.len() as f32 + 8.0);
        ui.clip(Some(area));
        for index in 0..self.repos.len() {
            let y = area.top + ROW * index as f32 - self.scroll.offset;
            if y < area.bottom && y + ROW > area.top {
                let area = rect(8.0, y, width - 16.0, ROW);
                ui.hot(area, 6.0, Action::Repo(index), true);
                self.draw_row(ui, index, y, &columns);
            }
        }
        ui.clip(None);
        self.scroll.draw(ui, width);

        let fetch = [("원격 확인", true, Action::Fetch)];
        let shown = !self.busy() && !self.repos.is_empty();
        let buttons = if shown { &fetch[..] } else { &[] };
        let note = self.summary();
        widgets::footer(ui, width, height, (&note, theme.sub), buttons);
    }

    fn draw_row(&self, ui: &Surface, index: usize, y: f32, columns: &Columns) {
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
        let color = if warn { theme.warn } else { theme.sub };
        let (left, right) = (columns.name.0, columns.behind.1);
        let area = rect(left, y + 27.0, right - left, 16.0);
        ui.canvas.text(&note, Font::Small, area, color, Align::Left);
    }

    /// 화살표 키로 오르내릴 자리.
    pub fn stops(&self) -> Vec<(f32, f32, Action)> {
        (0..self.repos.len())
            .map(|index| (ROW * index as f32, ROW, Action::Repo(index)))
            .collect()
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
