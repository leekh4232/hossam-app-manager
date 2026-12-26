//! 트레이 메뉴와 오른쪽 클릭 메뉴.

use std::{
    path::{Path, PathBuf},
    rc::Rc,
    time::Instant,
};

use hossam_app_manager::{
    catalog::{self, Entry, Kind},
    model::OpenWith,
    sync::Mode,
};
use windows::Win32::Foundation::HWND;

use super::{
    app::{Action, Shared},
    canvas::{Align, Font, Gfx, rect},
    surface::{Surface, glyph},
    theme::Theme,
};

const PAD: f32 = 4.0;
const MAX_HEIGHT: f32 = 700.0;

#[derive(Clone, PartialEq)]
pub enum Content {
    Tray,
    List(Kind),
    Context(String),
    /// 저장소 표의 한 줄.
    /// 동기화할 수 있으면 저장소의 위치도 있다.
    Repo(usize, Option<PathBuf>),
}

pub struct Menu {
    pub ui: Surface,
    pub content: Content,
    /// 다른 곳을 눌러 닫힌 시각. 트레이 아이콘을 다시 눌러 닫을 때 곧바로 또 열리지 않게 한다.
    pub closed: Option<Instant>,
    /// 스크롤되는 위쪽 줄.
    rows: Vec<Row>,
    /// 고정된 아래쪽 줄.
    pinned: Vec<Row>,
    scroll: f32,
    view: f32,
}

enum Row {
    Entry(Entry),
    Line,
    Note(&'static str),
    Command {
        icon: &'static str,
        text: &'static str,
        /// 하위 목록이 있다.
        more: bool,
        action: Action,
    },
}

impl Row {
    fn height(&self) -> f32 {
        match self {
            Row::Entry(_) => 30.0,
            Row::Line => 9.0,
            Row::Note(_) | Row::Command { .. } => 34.0,
        }
    }

    fn action(&self) -> Option<Action> {
        match self {
            Row::Entry(entry) => Some(Action::Open {
                id: entry.id.clone(),
                tile: false,
            }),
            Row::Command { action, .. } => Some(action.clone()),
            _ => None,
        }
    }
}

fn command(icon: &'static str, text: &'static str, action: Action) -> Row {
    let more = matches!(action, Action::Submenu(Some(_)));
    Row::Command {
        icon,
        text,
        more,
        action,
    }
}

impl Menu {
    pub fn new(gfx: Rc<Gfx>, hwnd: HWND, theme: Theme) -> Self {
        Self {
            ui: Surface::new(gfx, hwnd, theme),
            content: Content::Tray,
            closed: None,
            rows: Vec::new(),
            pinned: Vec::new(),
            scroll: 0.0,
            view: 0.0,
        }
    }

    /// 내용을 바꾸고 필요한 너비와 높이를 돌려준다.
    pub fn set(&mut self, content: Content, shared: &Shared) -> (f32, f32) {
        self.scroll = 0.0;
        self.ui.focus = None;
        self.ui.hover = None;
        let mut width = 300.0;
        (self.rows, self.pinned) = match &content {
            Content::Tray => tray_rows(shared),
            Content::List(kind) => list_rows(shared, *kind),
            Content::Context(id) => {
                width = 230.0;
                (context_rows(shared, id), Vec::new())
            }
            Content::Repo(index, path) => {
                width = 230.0;
                (repo_rows(shared, *index, path.as_deref()), Vec::new())
            }
        };
        self.content = content;
        let mut height = total(&self.rows) + PAD * 2.0;
        if !self.pinned.is_empty() {
            height += total(&self.pinned) + PAD * 2.0;
        }
        (width, height.min(MAX_HEIGHT))
    }

    /// 다시 그려야 하면 `true`.
    pub fn draw(&mut self, shared: &Shared) -> bool {
        let background = self.ui.theme.bg;
        if self.ui.canvas.begin(background).is_err() {
            return false;
        }
        self.ui.hits.clear();
        let (width, height) = self.ui.canvas.size();
        let split = if self.pinned.is_empty() {
            height
        } else {
            height - total(&self.pinned) - PAD * 2.0
        };
        self.view = (split - PAD * 2.0).max(0.0);
        self.wheel(0.0);

        self.ui.clip(Some(rect(0.0, PAD, width, self.view)));
        let top = PAD - self.scroll;
        draw_rows(&mut self.ui, shared, &self.rows, top, width, split);
        self.ui.clip(None);
        if !self.pinned.is_empty() {
            self.ui.line(0.0, split, width);
            let top = split + PAD;
            draw_rows(&mut self.ui, shared, &self.pinned, top, width, height);
        }
        self.ui.canvas.end()
    }

    pub fn wheel(&mut self, amount: f32) {
        let limit = (total(&self.rows) - self.view).max(0.0);
        self.scroll = (self.scroll - amount).clamp(0.0, limit);
    }

    /// 화살표 키. 끝에서 반대쪽 끝으로 돈다.
    pub fn step(&mut self, delta: isize) {
        let mut places = Vec::new();
        for (pinned, rows) in [(false, &self.rows), (true, &self.pinned)] {
            let mut y = 0.0;
            for row in rows {
                if let Some(action) = row.action() {
                    places.push((pinned, y, row.height(), action));
                }
                y += row.height();
            }
        }
        if places.is_empty() {
            return;
        }
        let now = places
            .iter()
            .position(|place| Some(&place.3) == self.ui.focus.as_ref());
        let count = places.len() as isize;
        let next = match now {
            Some(index) => (index as isize + delta).rem_euclid(count),
            None if delta > 0 => 0,
            None => count - 1,
        };
        let (pinned, y, height, action) = places.swap_remove(next as usize);
        if !pinned {
            if y < self.scroll {
                self.scroll = y;
            } else if y + height > self.scroll + self.view {
                self.scroll = y + height - self.view;
            }
        }
        self.ui.focus = Some(action);
    }
}

fn draw_rows(ui: &mut Surface, shared: &Shared, rows: &[Row], top: f32, width: f32, bottom: f32) {
    let theme = ui.theme;
    let mut y = top;
    for row in rows {
        let height = row.height();
        let from = y;
        y += height;
        if y <= 0.0 || from >= bottom {
            continue;
        }
        if let Some(action) = row.action() {
            let area = rect(PAD, from, width - PAD * 2.0, height);
            ui.hot(area, 4.0, action, true);
        }
        let icon = rect(14.0, from + (height - 18.0) / 2.0, 18.0, 18.0);
        let text = rect(44.0, from, width - 58.0, height);
        match row {
            Row::Line => ui.line(12.0, from + 4.0, width - 24.0),
            Row::Note(note) => {
                ui.canvas
                    .text(note, Font::Body, text, theme.sub, Align::Left);
            }
            Row::Entry(entry) => {
                ui.entry_icon(shared, entry, icon.left, icon.top, 18.0);
                ui.canvas
                    .text(&entry.name, Font::Body, text, theme.ink, Align::Left);
            }
            Row::Command {
                icon: image,
                text: label,
                more,
                ..
            } => {
                ui.glyph(image, Font::Icon, icon, theme.ink);
                ui.canvas
                    .text(label, Font::Body, text, theme.ink, Align::Left);
                if *more {
                    let area = rect(width - 30.0, from, 16.0, height);
                    ui.glyph(glyph::RIGHT, Font::IconSmall, area, theme.sub);
                }
            }
        }
    }
}

fn total(rows: &[Row]) -> f32 {
    rows.iter().map(Row::height).sum()
}

fn tray_rows(shared: &Shared) -> (Vec<Row>, Vec<Row>) {
    let mut rows = Vec::new();
    for entry in shared.list.iter().filter(|entry| entry.kind == Kind::App) {
        if !entry.hide_from_tray {
            rows.push(Row::Entry(entry.clone()));
        }
        if entry.line_after && matches!(rows.last(), Some(Row::Entry(_))) {
            rows.push(Row::Line);
        }
    }
    if matches!(rows.last(), Some(Row::Line)) {
        rows.pop();
    }
    if rows.is_empty() {
        rows.push(Row::Note("등록한 앱이 없습니다."));
    }
    let pinned = vec![
        command(glyph::FOLDER, "폴더", Action::Submenu(Some(Kind::Folder))),
        command(glyph::GLOBE, "사이트", Action::Submenu(Some(Kind::Site))),
        Row::Line,
        command(glyph::WINDOW, "창 열기", Action::ShowPanel),
        command(glyph::HELP, "도움말", Action::ShowHelp),
        command(glyph::POWER, "종료", Action::Quit),
    ];
    (rows, pinned)
}

fn list_rows(shared: &Shared, kind: Kind) -> (Vec<Row>, Vec<Row>) {
    let mut rows: Vec<Row> = Vec::new();
    let mut group: Option<&str> = None;
    for entry in shared.list.iter().filter(|entry| entry.kind == kind) {
        if group.is_some_and(|group| group != entry.group) {
            rows.push(Row::Line);
        }
        group = Some(&entry.group);
        rows.push(Row::Entry(entry.clone()));
    }
    if rows.is_empty() {
        rows.push(Row::Note(if kind == Kind::Folder {
            "등록한 폴더가 없습니다."
        } else {
            "등록한 사이트가 없습니다."
        }));
    }
    let back = command(glyph::BACK, "뒤로", Action::Submenu(None));
    (rows, vec![back])
}

fn repo_rows(shared: &Shared, index: usize, path: Option<&Path>) -> Vec<Row> {
    let open = |way: OpenWith| Action::OpenRepo(index, way);
    let mut rows = vec![
        command(glyph::CODE, "VS Code로 열기", open(OpenWith::VsCode)),
        command(glyph::FOLDER, "탐색기로 열기", open(OpenWith::Explorer)),
        command(glyph::TERMINAL, "터미널로 열기", open(OpenWith::Terminal)),
        command(glyph::GLOBE, "웹 페이지 열기", Action::OpenRepoPage(index)),
    ];
    if let Some(path) = path {
        let sync = |mode: Mode| Action::SyncRepo(path.into(), mode);
        rows.push(Row::Line);
        rows.push(command(glyph::UPDATE, "동기화", sync(Mode::Sync)));
        rows.push(command(glyph::DOWN, "받기만", sync(Mode::Pull)));
    }
    // 충돌처럼 여기서 풀지 못하는 일은 전용 프로그램에서 한다.
    let mut apps = shared.list.iter().filter(|x| x.kind == Kind::App);
    if let Some(app) = apps.find(|app| app.target.to_lowercase().contains("hossam-repo-sync")) {
        let open = Action::Open {
            id: app.id.clone(),
            tile: false,
        };
        rows.push(Row::Line);
        rows.push(command(glyph::WINDOW, "hossam-repo-sync 열기", open));
    }
    rows
}

fn context_rows(shared: &Shared, id: &str) -> Vec<Row> {
    let Some(entry) = shared.list.iter().find(|entry| entry.id == id) else {
        return Vec::new();
    };
    let open = Action::Open {
        id: id.into(),
        tile: false,
    };
    let (location, copy) = (
        Action::OpenLocation(id.into()),
        Action::CopyTarget(id.into()),
    );
    let edit = [
        Row::Line,
        command(glyph::EDIT, "편집", Action::Edit(id.into())),
        command(glyph::UP, "위로 옮기기", Action::Shift(id.into(), -1)),
        command(glyph::DOWN, "아래로 옮기기", Action::Shift(id.into(), 1)),
    ];
    let mut rows = match entry.kind {
        Kind::App => vec![
            command(glyph::WINDOW, "실행", open),
            command(
                glyph::SHIELD,
                "관리자 권한으로 실행",
                Action::RunAsAdmin(id.into()),
            ),
            command(glyph::FOLDER, "파일 위치 열기", location),
            command(glyph::FILE, "경로 복사", copy),
        ],
        Kind::Folder => vec![
            command(glyph::WINDOW, "열기", open),
            command(glyph::FOLDER, "탐색기로 열기", location),
            command(glyph::LIST, "저장소 표 보기", Action::ShowRepos(id.into())),
            command(glyph::FILE, "경로 복사", copy),
        ],
        Kind::Site => vec![
            command(glyph::GLOBE, "열기", open),
            command(glyph::FILE, "주소 복사", copy),
        ],
    };
    rows.extend(edit);
    if entry.kind == Kind::App {
        let text = if entry.line_after {
            "아래 구분선 빼기"
        } else {
            "아래에 구분선 넣기"
        };
        rows.push(command(glyph::REMOVE, text, Action::ToggleLine(id.into())));
        let frequent = catalog::frequent(&shared.list, &shared.config.frequent, &shared.state);
        rows.push(Row::Line);
        rows.push(if frequent.iter().any(|entry| entry.id == id) {
            let action = Action::Unpin(id.into());
            command(glyph::UNPIN, "자주 쓰는 앱에서 빼기", action)
        } else {
            command(glyph::PIN, "자주 쓰는 앱에 등록", Action::Pin(id.into()))
        });
    }
    rows.push(Row::Line);
    rows.push(command(glyph::DELETE, "삭제", Action::Delete(id.into())));
    rows
}
