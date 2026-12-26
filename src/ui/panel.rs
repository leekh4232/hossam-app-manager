//! 주 창의 내용.

pub mod drag;

use std::rc::Rc;

use hossam_app_manager::catalog::{self, Entry, Kind};
use windows::Win32::Foundation::HWND;

use super::{
    ai_page::{AiLogPage, AiPage},
    app::{Action, EXE_ICON, Shared},
    backup_page::BackupPage,
    canvas::{Align, Font, Gfx, Rect, rect},
    feedback_page::{self, FeedbackPage},
    form_page::FormPage,
    import_page::ImportPage,
    repos_page::ReposPage,
    settings_page::SettingsPage,
    surface::{Surface, glyph},
    theme::Theme,
    updates_page::{self, UpdatesPage},
    widgets::{self, Scroll},
};

pub const TITLE_HEIGHT: f32 = 40.0;
/// 제목 줄 오른쪽의 단추 두 개. 이 자리는 창을 끄는 데 쓰지 않는다.
pub const TITLE_BUTTONS: f32 = 92.0;

/// "자주 쓰는 앱"의 한 줄에 놓는 개수와 줄의 높이.
const COLUMNS: usize = 5;
const TILE: f32 = 80.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Main,
    Backup,
    Form,
    Settings,
    Import,
    Updates,
    Repos,
    Ai,
    AiLog,
    Feedback,
}

pub struct Panel {
    pub ui: Surface,
    pub page: Page,
    pub backup: BackupPage,
    /// 추가나 편집 화면을 연 적이 있을 때만 있다.
    pub form: Option<FormPage>,
    pub settings: SettingsPage,
    pub import: ImportPage,
    pub updates: UpdatesPage,
    pub repos: ReposPage,
    pub ai: AiPage,
    pub ai_log: AiLogPage,
    pub feedback: FeedbackPage,
    pub tab: Kind,
    query: String,
    scroll: Scroll,
    rows: Vec<Row>,
    /// 다음에 그릴 때 이 항목을 고르고 보이게 한다.
    reveal: Option<String>,
    /// "자주 쓰는 앱"을 마지막으로 그린 자리.
    tiles: Rect,
    drag: Option<drag::Drag>,
}

struct Row {
    y: f32,
    height: f32,
    kind: RowKind,
}

enum RowKind {
    Heading(String),
    Line,
    Entry(Entry),
}

fn open(entry: &Entry, tile: bool) -> Action {
    Action::Open {
        id: entry.id.clone(),
        tile,
    }
}

impl Panel {
    pub fn new(
        gfx: Rc<Gfx>,
        hwnd: HWND,
        theme: Theme,
        backup: BackupPage,
        settings: SettingsPage,
        updates: UpdatesPage,
    ) -> Self {
        Self {
            ui: Surface::new(gfx, hwnd, theme),
            page: Page::Main,
            backup,
            form: None,
            settings,
            import: ImportPage::default(),
            updates,
            repos: ReposPage::default(),
            ai: AiPage::default(),
            ai_log: AiLogPage::default(),
            feedback: FeedbackPage::new(),
            tab: Kind::App,
            query: String::new(),
            scroll: Scroll::default(),
            rows: Vec::new(),
            reveal: None,
            tiles: Rect::default(),
            drag: None,
        }
    }

    fn idle(&self) -> bool {
        self.query.trim().is_empty()
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.ui.focus = None;
        self.scroll.offset = 0.0;
    }

    pub fn open(&mut self, page: Page) {
        self.page = page;
        self.ui.focus = None;
    }

    /// 목록으로 돌아가 이 항목을 골라 둔다.
    pub fn reveal(&mut self, kind: Kind, id: String) {
        self.open(Page::Main);
        self.tab = kind;
        self.reveal = Some(id);
    }

    pub fn set_tab(&mut self, tab: Kind) {
        self.tab = tab;
        self.scroll.offset = 0.0;
    }

    /// 지금 화면에 보일 입력 칸의 번호와 자리.
    pub fn edits(&self) -> Vec<(usize, Rect)> {
        let (width, height) = self.ui.canvas.size();
        let mut edits = match (self.page, &self.form) {
            (Page::Main, _) => return vec![(0, rect(50.0, 54.0, width - 74.0, 20.0))],
            (Page::Form, Some(form)) => form.edits(&self.ui, width, height),
            (Page::Feedback, _) => self.feedback.edits(&self.ui, width, height),
            _ => Vec::new(),
        };
        for (_, area) in &mut edits {
            let (width, height) = (area.right - area.left, area.bottom - area.top);
            *area = rect(area.left + 9.0, area.top + 7.0, width - 18.0, height - 14.0);
        }
        edits
    }

    /// 비어 있는 입력 칸의 안내 글.
    pub fn cue(&self, index: usize) -> String {
        match &self.form {
            _ if index >= feedback_page::TITLE => self.feedback.cue(index).into(),
            Some(form) if index > 0 => form.cue(index),
            _ => "앱, 폴더, 사이트 검색".into(),
        }
    }

    /// 다시 그려야 하면 `true`.
    pub fn draw(&mut self, shared: &Shared) -> bool {
        let background = self.ui.theme.bg;
        if self.ui.canvas.begin(background).is_err() {
            return false;
        }
        self.ui.hits.clear();
        let (width, height) = self.ui.canvas.size();
        self.draw_title(shared, width);
        match self.page {
            Page::Main => self.draw_main(shared, width, height),
            Page::Backup => self.backup.draw(&mut self.ui, width, height),
            Page::Form => {
                if let Some(form) = &self.form {
                    form.draw(&mut self.ui, shared, width, height);
                }
            }
            Page::Settings => self.settings.draw(&mut self.ui, shared, width, height),
            Page::Import => self.import.draw(&mut self.ui, width, height),
            Page::Updates => self.updates.draw(&mut self.ui, shared, width, height),
            Page::Repos => self.repos.draw(&mut self.ui, width, height),
            Page::Ai => self.ai.draw(&mut self.ui, shared, width, height),
            Page::AiLog => self.ai_log.draw(&mut self.ui, width, height),
            Page::Feedback => self.feedback.draw(&mut self.ui, width, height),
        }
        self.ui.canvas.end()
    }

    pub fn title(&self) -> &'static str {
        match self.page {
            Page::Main => "Hossam App Manager",
            Page::Backup => "폴더 백업",
            Page::Form => self.form.as_ref().map_or("", FormPage::title),
            Page::Settings => "설정",
            Page::Import => "가져오기",
            Page::Updates => "업데이트",
            Page::Repos => "저장소",
            Page::Ai => "AI 제어",
            Page::AiLog => "AI 요청 기록",
            Page::Feedback => "불편한 점 보내기",
        }
    }

    fn draw_title(&mut self, shared: &Shared, width: f32) {
        let ink = self.ui.theme.ink;
        let (text, left) = match self.page {
            Page::Main => {
                if let Some(pixels) = shared.icons.get(EXE_ICON) {
                    let area = rect(12.0, 11.0, 18.0, 18.0);
                    self.ui.canvas.image(EXE_ICON, pixels, area);
                }
                ("Hossam App Manager", 38.0)
            }
            _ => {
                let area = rect(4.0, 4.0, 40.0, 32.0);
                self.ui.hot(area, 4.0, Action::Back, false);
                self.ui.glyph(glyph::BACK, Font::IconSmall, area, ink);
                (self.title(), 52.0)
            }
        };
        let area = rect(left, 0.0, width - left - TITLE_BUTTONS, TITLE_HEIGHT);
        self.ui
            .canvas
            .text(text, Font::Note, area, ink, Align::Left);
        for (index, icon, action) in [
            (2.0, glyph::MINIMIZE, Action::Minimize),
            (1.0, glyph::CLOSE, Action::Close),
        ] {
            let area = rect(width - 46.0 * index, 0.0, 46.0, 36.0);
            self.ui.hot(area, 0.0, action, false);
            self.ui.glyph(icon, Font::IconSmall, area, ink);
        }
    }

    fn draw_main(&mut self, shared: &Shared, width: f32, height: f32) {
        let theme = self.ui.theme;
        let search = rect(12.0, 44.0, width - 24.0, 40.0);
        self.ui.canvas.fill(search, 6.0, theme.card);
        self.ui.canvas.border(search, 6.0, 1.0, theme.line);
        let underline = rect(16.0, 82.0, width - 32.0, 2.0);
        self.ui.canvas.fill(underline, 1.0, theme.accent);
        let area = rect(22.0, 44.0, 20.0, 38.0);
        self.ui.glyph(glyph::SEARCH, Font::Icon, area, theme.sub);

        let mut y = 94.0;
        self.tiles = Rect::default();
        if self.idle() {
            self.draw_tabs(shared, width, y);
            y += 38.0;
            if self.tab == Kind::App {
                y = self.draw_news(shared, width, y);
                y = self.draw_frequent(shared, width, y, height);
            }
        }

        self.layout_rows(shared);
        let heading = match (self.idle(), self.tab) {
            (false, _) => format!("검색 결과 {}개", self.rows.len()),
            (true, Kind::App) => "모든 앱".into(),
            _ => String::new(),
        };
        if heading.is_empty() {
            y += 4.0;
        } else {
            widgets::label(&self.ui, &heading, y + 14.0, width);
            y += 38.0;
        }

        let bar = height - 49.0;
        let list = rect(8.0, y, width - 16.0, (bar - y).max(0.0));
        let content = self.rows.last().map_or(0.0, |row| row.y + row.height + 8.0);
        self.scroll.place(list, content);
        self.reveal_row();
        self.draw_rows(shared, width);
        self.draw_bar(bar, width);
        self.draw_drag(shared, width);
    }

    fn reveal_row(&mut self) {
        let Some(id) = self.reveal.take() else {
            return;
        };
        for row in &self.rows {
            if let RowKind::Entry(entry) = &row.kind
                && entry.id == id
            {
                self.scroll.reveal(row.y, row.height);
                self.ui.focus = Some(open(entry, false));
            }
        }
    }

    fn draw_bar(&mut self, y: f32, width: f32) {
        let ink = self.ui.theme.ink;
        self.ui.line(0.0, y, width);
        let add = match self.tab {
            Kind::App => "앱 추가",
            Kind::Folder => "폴더 추가",
            Kind::Site => "사이트 추가",
        };
        let middle = if self.tab == Kind::Site {
            (glyph::IMPORT, "가져오기", Action::ShowImport)
        } else if self.backup.running() {
            (glyph::PACKAGE, "백업하는 중", Action::ShowBackup)
        } else {
            (glyph::PACKAGE, "폴더 백업", Action::ShowBackup)
        };
        let mut cells = vec![
            (glyph::ADD, add, Action::Add(self.tab)),
            middle,
            (glyph::GEAR, "설정", Action::ShowSettings),
        ];
        if self.tab == Kind::App {
            let text = if self.updates.installing() {
                "설치하는 중"
            } else {
                "업데이트"
            };
            cells.insert(1, (glyph::UPDATE, text, Action::ShowUpdates));
        }
        // 글이 긴 칸이 잘리지 않게 남는 너비만 똑같이 나눈다.
        let sizes: Vec<f32> = cells
            .iter()
            .map(|cell| self.ui.canvas.text_width(cell.1, Font::Body) + 2.0)
            .collect();
        let count = cells.len() as f32;
        let used: f32 = sizes.iter().map(|size| size + 24.0).sum();
        let spare = (width - 16.0 - (count - 1.0) * 4.0 - used) / count;
        let mut x = 8.0;
        for ((icon, text, action), size) in cells.into_iter().zip(sizes) {
            let each = size + 24.0 + spare;
            self.ui
                .hot(rect(x, y + 5.0, each, 40.0), 4.0, action, false);
            let left = x + spare / 2.0;
            x += each + 4.0;
            let area = rect(left, y + 5.0, 18.0, 40.0);
            self.ui.glyph(icon, Font::Icon, area, ink);
            let area = rect(left + 24.0, y + 5.0, size, 40.0);
            self.ui
                .canvas
                .text(text, Font::Body, area, ink, Align::Left);
        }
    }

    fn draw_tabs(&mut self, shared: &Shared, width: f32, y: f32) {
        let theme = self.ui.theme;
        let track = rect(12.0, y, width - 24.0, 38.0);
        self.ui.canvas.fill(track, 7.0, theme.hover);
        let each = (width - 36.0) / 3.0;
        let tabs = [
            (Kind::App, "앱"),
            (Kind::Folder, "폴더"),
            (Kind::Site, "사이트"),
        ];
        for (index, (kind, text)) in tabs.into_iter().enumerate() {
            let x = 15.0 + (each + 3.0) * index as f32;
            let area = rect(x, y + 3.0, each, 32.0);
            let on = self.tab == kind;
            if on {
                self.ui.canvas.fill(area, 5.0, theme.card);
                self.ui.touch(area, 5.0, Action::Tab(kind), false);
            } else {
                self.ui.hot(area, 5.0, Action::Tab(kind), false);
            }
            let font = if on { Font::Strong } else { Font::Body };
            let count = shared.list.iter().filter(|x| x.kind == kind).count();
            let count = count.to_string();
            let first = self.ui.canvas.text_width(text, font) + 2.0;
            let second = self.ui.canvas.text_width(&count, Font::Small) + 2.0;
            let left = x + (each - first - second - 4.0) / 2.0;
            let area = rect(left, y + 3.0, first, 32.0);
            self.ui
                .canvas
                .text(text, font, area, theme.ink, Align::Left);
            let area = rect(left + first + 4.0, y + 3.0, second, 32.0);
            self.ui
                .canvas
                .text(&count, Font::Small, area, theme.sub, Align::Left);
        }
    }

    /// 새 버전이 있을 때만 나오는 줄.
    fn draw_news(&mut self, shared: &Shared, width: f32, y: f32) -> f32 {
        let count = updates_page::fresh(&shared.state).len();
        if count == 0 {
            return y;
        }
        let theme = self.ui.theme;
        let area = rect(12.0, y + 10.0, width - 24.0, 38.0);
        self.ui.canvas.fill(area, 7.0, theme.card);
        self.ui.canvas.border(area, 7.0, 1.0, theme.line);
        self.ui.hot(area, 7.0, Action::ShowUpdates, false);
        let icon = rect(20.0, area.top, 24.0, 38.0);
        self.ui.glyph(glyph::UPDATE, Font::Icon, icon, theme.accent);
        let text = format!("새 버전이 {count}개 있습니다");
        let place = rect(52.0, area.top, width - 100.0, 38.0);
        self.ui
            .canvas
            .text(&text, Font::Body, place, theme.ink, Align::Left);
        let icon = rect(width - 40.0, area.top, 20.0, 38.0);
        self.ui
            .glyph(glyph::RIGHT, Font::IconSmall, icon, theme.sub);
        y + 48.0
    }

    fn draw_frequent(&mut self, shared: &Shared, width: f32, y: f32, full: f32) -> f32 {
        let theme = self.ui.theme;
        if !shared.list.iter().any(|entry| entry.kind == Kind::App) {
            return y;
        }
        let mut top = catalog::frequent(&shared.list, &shared.config.frequent, &shared.state);
        // 화면 배율이 커서 창이 낮으면 아래 목록이 보이게 한 줄만 둔다.
        if full < 580.0 {
            top.truncate(COLUMNS);
        }
        widgets::label(&self.ui, "자주 쓰는 앱", y + 16.0, width);
        // 비어 있어도 앱을 끌어다 놓을 자리는 남긴다.
        let height = TILE * top.len().div_ceil(COLUMNS).max(1) as f32;
        self.tiles = rect(8.0, y, width - 16.0, 40.0 + height);
        let start = y + 40.0;
        if top.is_empty() {
            let area = rect(12.0, start, width - 24.0, TILE - 4.0);
            let text = "아래 목록의 앱을 여기로 끌어다 놓으세요.";
            self.ui.canvas.border(area, 8.0, 1.0, theme.line);
            self.ui
                .canvas
                .text(text, Font::Body, area, theme.sub, Align::Center);
        }
        let pitch = self.tile_pitch();
        let each = pitch - 4.0;
        for (index, entry) in top.into_iter().enumerate() {
            let x = 10.0 + pitch * (index % COLUMNS) as f32;
            let y = start + TILE * (index / COLUMNS) as f32;
            let area = rect(x, y, each, TILE - 4.0);
            self.ui.hot(area, 8.0, open(entry, true), false);
            let left = x + (each - 36.0) / 2.0;
            self.ui.entry_icon(shared, entry, left, y + 10.0, 36.0);
            let area = rect(x + 2.0, y + 52.0, each - 4.0, 16.0);
            self.ui
                .canvas
                .text(&entry.name, Font::Small, area, theme.ink, Align::Center);
        }
        start + height - 4.0
    }

    fn layout_rows(&mut self, shared: &Shared) {
        let idle = self.idle();
        let mut rows: Vec<Row> = Vec::new();
        let mut y = 0.0;
        let mut push = |kind: RowKind, height: f32| {
            rows.push(Row { y, height, kind });
            y += height;
        };
        let mut group: Option<&str> = None;
        for entry in &shared.list {
            let shown = if idle {
                entry.kind == self.tab
            } else {
                catalog::matches(entry, &self.query)
            };
            if !shown {
                continue;
            }
            if idle && group != Some(&entry.group) {
                let name = match (&*entry.group, entry.kind) {
                    ("", Kind::Folder) => "즐겨찾는 폴더",
                    ("", Kind::Site) => "즐겨찾는 사이트",
                    (name, _) => name,
                };
                if !name.is_empty() {
                    push(RowKind::Heading(name.into()), 36.0);
                } else if group.is_some() {
                    push(RowKind::Line, 13.0);
                }
                group = Some(&entry.group);
            }
            let height = if entry.kind == Kind::App { 40.0 } else { 48.0 };
            push(RowKind::Entry(entry.clone()), height);
            if idle && entry.line_after {
                push(RowKind::Line, 13.0);
            }
        }
        // 마지막 구분선 아래에는 아무것도 없다.
        if matches!(rows.last(), Some(row) if matches!(row.kind, RowKind::Line)) {
            rows.pop();
        }
        self.rows = rows;
    }

    fn draw_rows(&mut self, shared: &Shared, width: f32) {
        let theme = self.ui.theme;
        let list = self.scroll.area;
        if self.rows.is_empty() {
            let text = match (self.idle(), self.tab) {
                (false, _) => "찾는 항목이 없습니다.",
                (true, Kind::App) => "등록한 앱이 없습니다.",
                (true, Kind::Folder) => "등록한 폴더가 없습니다.",
                (true, Kind::Site) => "등록한 사이트가 없습니다.",
            };
            let area = rect(12.0, list.top + 24.0, width - 24.0, 20.0);
            self.ui
                .canvas
                .text(text, Font::Body, area, theme.sub, Align::Center);
            return;
        }
        self.ui.clip(Some(list));
        let rows = std::mem::take(&mut self.rows);
        for (index, row) in rows.iter().enumerate() {
            let y = list.top + row.y - self.scroll.offset;
            if y >= list.bottom || y + row.height <= list.top {
                continue;
            }
            match &row.kind {
                RowKind::Heading(text) => widgets::label(&self.ui, text, y + 12.0, width),
                RowKind::Line => self.ui.line(16.0, y + 6.0, width - 32.0),
                RowKind::Entry(entry) => {
                    let area = rect(8.0, y, width - 16.0, row.height);
                    let first = index == 0 && !self.idle() && self.ui.focus.is_none();
                    self.draw_entry(shared, entry, area, first);
                }
            }
        }
        self.rows = rows;
        self.ui.clip(None);

        self.scroll.draw(&self.ui, width);
    }

    /// `first`는 검색 결과의 첫 줄. 바로 Enter를 누르면 실행되는 항목이다.
    fn draw_entry(&mut self, shared: &Shared, entry: &Entry, area: Rect, first: bool) {
        let theme = self.ui.theme;
        let (y, height) = (area.top, area.bottom - area.top);
        if first {
            self.ui.canvas.fill(area, 6.0, theme.hover);
        }
        self.ui.hot(area, 6.0, open(entry, false), true);
        let top = y + (height - 24.0) / 2.0;
        self.ui.entry_icon(shared, entry, 16.0, top, 24.0);

        let (note, color) = if shared.missing.contains(&entry.id) {
            ("경로 고치기", theme.warn)
        } else if first && entry.kind == Kind::App {
            ("Enter로 실행", theme.sub)
        } else if first {
            ("Enter로 열기", theme.sub)
        } else {
            ("", theme.sub)
        };
        let mut right = area.right - 10.0;
        if !note.is_empty() {
            let size = self.ui.canvas.text_width(note, Font::Small) + 2.0;
            let area = rect(right - size, y, size, height);
            self.ui
                .canvas
                .text(note, Font::Small, area, color, Align::Right);
            right -= size + 12.0;
        }
        let detail = entry.detail();
        let (name_top, name_height) = if detail.is_empty() {
            (y, height)
        } else {
            (y + 6.0, 20.0)
        };
        let area = rect(52.0, name_top, right - 52.0, name_height);
        self.ui
            .canvas
            .text(&entry.name, Font::Body, area, theme.ink, Align::Left);
        let area = rect(52.0, y + 26.0, right - 52.0, 16.0);
        self.ui
            .canvas
            .text(&detail, Font::Small, area, theme.sub, Align::Left);
    }

    /// 지금 화면에서 스크롤되는 목록.
    pub fn scroll(&mut self) -> Option<&mut Scroll> {
        match self.page {
            Page::Main => Some(&mut self.scroll),
            Page::Import => Some(&mut self.import.scroll),
            Page::Updates => Some(&mut self.updates.scroll),
            Page::Repos => Some(&mut self.repos.scroll),
            Page::Settings => Some(&mut self.settings.scroll),
            Page::Ai => Some(&mut self.ai.scroll),
            Page::Backup => Some(&mut self.backup.scroll),
            Page::AiLog => Some(&mut self.ai_log.scroll),
            _ => None,
        }
    }

    /// Tab 키로 고른 자리가 스크롤에 가려져 있으면 보이게 한다.
    pub fn reveal_focus(&mut self) {
        if !matches!(self.page, Page::Settings | Page::Ai | Page::Backup) {
            return;
        }
        let mut hits = self.ui.hits.iter();
        let hit = hits.find(|hit| Some(&hit.action) == self.ui.focus.as_ref());
        let full = hit.filter(|hit| hit.full != hit.area).map(|hit| hit.full);
        if let (Some(full), Some(scroll)) = (full, self.scroll()) {
            let top = full.top - scroll.area.top + scroll.offset;
            scroll.reveal(top - 8.0, full.bottom - full.top + 16.0);
        }
    }

    /// 화살표 키로 목록을 오르내린다. 고른 줄이 보이게 스크롤한다.
    pub fn step(&mut self, delta: isize) {
        match self.page {
            Page::Main => {}
            Page::Import => {
                self.ui.focus = self.import.step(&self.ui.focus, delta);
                return;
            }
            Page::Updates => {
                let stops = self.updates.stops();
                let scroll = &mut self.updates.scroll;
                self.ui.focus = scroll.step(&stops, &self.ui.focus, delta);
                return;
            }
            Page::Repos => {
                let stops = self.repos.stops();
                let scroll = &mut self.repos.scroll;
                self.ui.focus = scroll.step(&stops, &self.ui.focus, delta);
                return;
            }
            Page::AiLog => {
                let offset = self.ai_log.scroll.offset;
                self.ai_log.scroll.set(offset + 60.0 * delta as f32);
                return;
            }
            _ => return,
        }
        let items: Vec<(f32, f32, Action)> = self
            .rows
            .iter()
            .filter_map(|row| match &row.kind {
                RowKind::Entry(entry) => Some((row.y, row.height, open(entry, false))),
                _ => None,
            })
            .collect();
        let Some(last) = items.len().checked_sub(1) else {
            return;
        };
        let now = items
            .iter()
            .position(|item| Some(&item.2) == self.ui.focus.as_ref());
        let next = match now {
            Some(index) => index.saturating_add_signed(delta).min(last),
            // 검색 중에는 첫 줄이 이미 골라져 있다.
            None if delta > 0 => usize::from(!self.idle()).min(last),
            None => last,
        };
        let (y, height, action) = &items[next];
        if next == 0 {
            // 첫 줄 위의 제목까지 보여 준다.
            self.scroll.set(0.0);
        } else {
            self.scroll.reveal(*y, *height);
        }
        self.ui.focus = Some(action.clone());
    }

    /// Enter를 눌렀을 때 할 일.
    pub fn enter(&self) -> Option<Action> {
        if self.page == Page::Form && matches!(self.ui.focus, None | Some(Action::Field(_))) {
            return Some(Action::Save);
        }
        if self.ui.focus == Some(Action::Field(feedback_page::TITLE)) {
            return Some(Action::Field(feedback_page::BODY));
        }
        if self.ui.focus.is_some() || self.idle() || self.page != Page::Main {
            return self.ui.focus.clone();
        }
        self.rows.iter().find_map(|row| match &row.kind {
            RowKind::Entry(entry) => Some(open(entry, false)),
            _ => None,
        })
    }
}
