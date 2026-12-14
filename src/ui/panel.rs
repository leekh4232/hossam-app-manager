//! 주 창의 내용.

use std::rc::Rc;

use hossam_app_manager::catalog::{self, Entry, Kind};
use windows::Win32::Foundation::HWND;

use super::{
    app::{Action, EXE_ICON, Shared},
    backup_page::BackupPage,
    canvas::{Align, Font, Gfx, Rect, rect},
    surface::{Surface, glyph},
    theme::Theme,
};

pub const TITLE_HEIGHT: f32 = 40.0;
/// 제목 줄 오른쪽의 단추 두 개. 이 자리는 창을 끄는 데 쓰지 않는다.
pub const TITLE_BUTTONS: f32 = 92.0;

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    Main,
    Backup,
}

pub struct Panel {
    pub ui: Surface,
    pub page: Page,
    pub backup: BackupPage,
    tab: Kind,
    query: String,
    scroll: f32,
    /// 마지막으로 그린 목록의 자리와 전체 높이.
    list: Rect,
    content: f32,
    rows: Vec<Row>,
    /// 스크롤 막대를 끄는 중이면 잡은 위치.
    grab: Option<f32>,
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
    pub fn new(gfx: Rc<Gfx>, hwnd: HWND, theme: Theme, backup: BackupPage) -> Self {
        Self {
            ui: Surface::new(gfx, hwnd, theme),
            page: Page::Main,
            backup,
            tab: Kind::App,
            query: String::new(),
            scroll: 0.0,
            list: Rect::default(),
            content: 0.0,
            rows: Vec::new(),
            grab: None,
        }
    }

    fn idle(&self) -> bool {
        self.query.trim().is_empty()
    }

    pub fn set_query(&mut self, query: String) {
        self.query = query;
        self.ui.focus = None;
        self.scroll = 0.0;
    }

    pub fn set_tab(&mut self, tab: Kind) {
        self.tab = tab;
        self.scroll = 0.0;
    }

    /// 검색 입력 칸의 자리. 다른 화면에서는 숨긴다.
    pub fn edit_area(&self) -> Option<Rect> {
        let (width, _) = self.ui.canvas.size();
        (self.page == Page::Main).then(|| rect(50.0, 54.0, width - 74.0, 20.0))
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
        }
        self.ui.canvas.end()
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
            Page::Backup => {
                let area = rect(4.0, 4.0, 40.0, 32.0);
                self.ui.hot(area, 4.0, Action::Back, false);
                self.ui.glyph(glyph::BACK, Font::IconSmall, area, ink);
                ("폴더 백업", 52.0)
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
        if self.idle() {
            self.draw_tabs(shared, width, y);
            y += 38.0;
            if self.tab == Kind::App {
                y = self.draw_frequent(shared, width, y);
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
            self.heading(&heading, y + 14.0, width);
            y += 38.0;
        }

        let bar = height - 49.0;
        self.list = rect(8.0, y, width - 16.0, (bar - y).max(0.0));
        self.set_scroll(self.scroll);
        self.draw_rows(shared, width);
        self.draw_bar(bar, width);
    }

    fn draw_bar(&mut self, y: f32, width: f32) {
        let ink = self.ui.theme.ink;
        self.ui.line(0.0, y, width);
        let area = rect(8.0, y + 5.0, width - 16.0, 40.0);
        self.ui.hot(area, 4.0, Action::ShowBackup, false);
        let text = if self.backup.running() {
            "백업하는 중"
        } else {
            "폴더 백업"
        };
        let size = self.ui.canvas.text_width(text, Font::Body) + 2.0;
        let left = (width - size - 26.0) / 2.0;
        let icon = rect(left, y + 5.0, 18.0, 40.0);
        self.ui.glyph(glyph::PACKAGE, Font::Icon, icon, ink);
        let area = rect(left + 26.0, y + 5.0, size, 40.0);
        self.ui
            .canvas
            .text(text, Font::Body, area, ink, Align::Left);
    }

    fn heading(&self, text: &str, y: f32, width: f32) {
        let area = rect(16.0, y, width - 32.0, 20.0);
        self.ui
            .canvas
            .text(text, Font::Label, area, self.ui.theme.sub, Align::Left);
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

    fn draw_frequent(&mut self, shared: &Shared, width: f32, y: f32) -> f32 {
        let ink = self.ui.theme.ink;
        let top = catalog::frequent(&shared.list, &shared.state, 5);
        if top.is_empty() {
            return y;
        }
        self.heading("자주 쓰는 앱", y + 16.0, width);
        let y = y + 40.0;
        let each = (width - 36.0) / 5.0;
        for (index, entry) in top.into_iter().enumerate() {
            let x = 10.0 + (each + 4.0) * index as f32;
            let area = rect(x, y, each, 76.0);
            self.ui.hot(area, 8.0, open(entry, true), false);
            let left = x + (each - 36.0) / 2.0;
            self.ui.entry_icon(shared, entry, left, y + 10.0, 36.0);
            let area = rect(x + 2.0, y + 52.0, each - 4.0, 16.0);
            self.ui
                .canvas
                .text(&entry.name, Font::Small, area, ink, Align::Center);
        }
        y + 76.0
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
        self.content = rows.last().map_or(0.0, |row| row.y + row.height + 8.0);
        self.rows = rows;
    }

    fn draw_rows(&mut self, shared: &Shared, width: f32) {
        let theme = self.ui.theme;
        let list = self.list;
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
            let y = list.top + row.y - self.scroll;
            if y >= list.bottom || y + row.height <= list.top {
                continue;
            }
            match &row.kind {
                RowKind::Heading(text) => self.heading(text, y + 12.0, width),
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

        if let Some(thumb) = self.thumb() {
            let mut color = theme.sub;
            color.a = if self.grab.is_some() { 0.8 } else { 0.4 };
            let area = rect(width - 7.0, thumb.top, 4.0, thumb.bottom - thumb.top);
            self.ui.canvas.fill(area, 2.0, color);
        }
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
            ("대상 없음", theme.warn)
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

    fn view(&self) -> f32 {
        self.list.bottom - self.list.top
    }

    fn set_scroll(&mut self, value: f32) {
        self.scroll = value.clamp(0.0, (self.content - self.view()).max(0.0));
    }

    pub fn wheel(&mut self, amount: f32) {
        self.set_scroll(self.scroll - amount);
    }

    fn thumb(&self) -> Option<Rect> {
        let view = self.view();
        if self.page != Page::Main || self.content <= view || view <= 0.0 {
            return None;
        }
        let size = (view * view / self.content).max(32.0);
        let y = (view - size) * self.scroll / (self.content - view);
        Some(rect(self.list.right, self.list.top + y, 8.0, size))
    }

    /// 스크롤 막대를 잡았으면 `true`.
    pub fn grab(&mut self, x: f32, y: f32) -> bool {
        self.grab = self
            .thumb()
            .filter(|thumb| x >= thumb.left && y >= thumb.top && y < thumb.bottom)
            .map(|thumb| y - thumb.top);
        self.grab.is_some()
    }

    pub fn drag(&mut self, y: f32) -> bool {
        let (Some(offset), Some(thumb)) = (self.grab, self.thumb()) else {
            return false;
        };
        let track = self.view() - (thumb.bottom - thumb.top);
        if track > 0.0 {
            let ratio = (y - offset - self.list.top) / track;
            self.set_scroll(ratio * (self.content - self.view()));
        }
        true
    }

    pub fn release(&mut self) -> bool {
        self.grab.take().is_some()
    }

    /// 화살표 키로 목록을 오르내린다. 고른 줄이 보이게 스크롤한다.
    pub fn step(&mut self, delta: isize) {
        if self.page != Page::Main {
            return;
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
            self.set_scroll(0.0);
        } else if *y < self.scroll {
            self.set_scroll(*y);
        } else if y + height > self.scroll + self.view() {
            self.set_scroll(y + height - self.view());
        }
        self.ui.focus = Some(action.clone());
    }

    /// Enter를 눌렀을 때 할 일.
    pub fn enter(&self) -> Option<Action> {
        if self.ui.focus.is_some() || self.idle() || self.page != Page::Main {
            return self.ui.focus.clone();
        }
        self.rows.iter().find_map(|row| match &row.kind {
            RowKind::Entry(entry) => Some(open(entry, false)),
            _ => None,
        })
    }
}
