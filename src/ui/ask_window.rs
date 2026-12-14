//! AI의 요청을 허용할지 묻는 창의 내용.

use std::rc::Rc;

use windows::Win32::Foundation::HWND;

use super::{
    app::{Action, EXE_ICON, Shared},
    canvas::{Align, Font, Gfx, Rect, rect},
    surface::{Surface, glyph},
    theme::Theme,
    widgets,
};

pub const WIDTH: f32 = 400.0;
/// 답을 기다리는 시간(초).
pub const LIMIT: f32 = 60.0;
const TITLE_HEIGHT: f32 = 40.0;
const FOOTER: f32 = 59.0;
/// 카드 안쪽 글의 왼쪽 끝과 오른쪽 여백.
const INNER: f32 = 30.0;

pub struct Ask {
    pub client: String,
    pub title: String,
    pub note: String,
    /// 제목 옆에 보일 그림의 id.
    pub icon: Option<String>,
    pub rows: Vec<Row>,
    pub warning: String,
    /// 다시 묻지 않는 선택의 글과 지금 값.
    pub remember: Option<(String, bool)>,
    pub yes: &'static str,
}

pub enum Row {
    Field {
        name: &'static str,
        text: String,
        code: bool,
        warn: bool,
    },
    App {
        id: String,
        name: String,
        detail: String,
        warn: bool,
    },
    Change {
        name: &'static str,
        before: String,
        after: String,
        code: bool,
    },
}

pub struct AskWindow {
    pub ui: Surface,
    pub ask: Option<Ask>,
    /// 남은 시간(초).
    pub left: f32,
    /// 몇 개 중 몇 번째인지.
    pub place: (usize, usize),
}

impl AskWindow {
    pub fn new(gfx: Rc<Gfx>, hwnd: HWND, theme: Theme) -> Self {
        Self {
            ui: Surface::new(gfx, hwnd, theme),
            ask: None,
            left: LIMIT,
            place: (1, 1),
        }
    }

    /// 새 요청을 넣고 창의 높이를 돌려준다.
    pub fn set(&mut self, ask: Ask, shared: &Shared) -> f32 {
        self.ui.focus = None;
        self.ui.hover = None;
        self.left = LIMIT;
        // 그림판이 없으면 자리만 재고 그리지 않는다.
        self.ui.canvas.release();
        let bottom = draw_body(&mut self.ui, &ask, shared);
        self.ui.hits.clear();
        self.ask = Some(ask);
        bottom + FOOTER
    }

    /// 다시 그려야 하면 `true`.
    pub fn draw(&mut self, shared: &Shared) -> bool {
        let theme = self.ui.theme;
        if self.ui.canvas.begin(theme.bg).is_err() {
            return false;
        }
        self.ui.hits.clear();
        let (width, height) = self.ui.canvas.size();
        self.draw_title(shared, width);
        if let Some(ask) = &self.ask {
            // 배율이 바뀌는 사이에도 내용이 단추를 덮지 않게 한다.
            let ui = &mut self.ui;
            ui.clip(Some(rect(
                0.0,
                TITLE_HEIGHT,
                width,
                height - TITLE_HEIGHT - FOOTER,
            )));
            draw_body(ui, ask, shared);
            ui.clip(None);
            let y = height - FOOTER;
            let bar = |size: f32| rect(0.0, y, size, 3.0);
            ui.canvas.fill(bar(width), 0.0, theme.line);
            let part = (self.left / LIMIT).clamp(0.0, 1.0);
            ui.canvas.fill(bar(width * part), 0.0, theme.accent);
            let yes = ui.button_width(ask.yes).max(76.0);
            let button = |x: f32, size: f32| rect(x, y + 15.0, size, 32.0);
            // Tab 키로 거부에 먼저 닿게 왼쪽부터 그린다.
            let left = width - 24.0 - yes - 76.0;
            ui.button(button(left, 76.0), "거부", false, Action::Answer(false));
            let area = button(width - 16.0 - yes, yes);
            ui.button(area, ask.yes, true, Action::Answer(true));
            let text = format!("{}초 뒤 자동으로 거부", self.left.ceil().max(0.0));
            let area = rect(16.0, y + 15.0, left - 24.0, 32.0);
            ui.canvas
                .text(&text, Font::Note, area, theme.sub, Align::Left);
        }
        // Windows 10에서는 바탕이 같은 색인 창과 경계가 보이지 않는다.
        let edge = rect(0.0, 0.0, width, height);
        let radius = if self.ui.theme.dark { 8.0 } else { 7.0 };
        self.ui.canvas.border(edge, radius, 1.0, theme.line);
        self.ui.canvas.end()
    }

    fn draw_title(&mut self, shared: &Shared, width: f32) {
        let ui = &mut self.ui;
        let theme = ui.theme;
        if let Some(pixels) = shared.icons.get(EXE_ICON) {
            let area = rect(14.0, 11.0, 18.0, 18.0);
            ui.canvas.image(EXE_ICON, pixels, area);
        }
        let area = rect(40.0, 0.0, 120.0, TITLE_HEIGHT);
        ui.canvas
            .text("AI 요청", Font::Note, area, theme.ink, Align::Left);
        let (now, all) = self.place;
        if all > 1 {
            let area = rect(width - 190.0, 0.0, 136.0, TITLE_HEIGHT);
            let text = format!("{all}개 중 {now}번째");
            ui.canvas
                .text(&text, Font::Small, area, theme.sub, Align::Right);
        }
        let area = rect(width - 46.0, 0.0, 46.0, 36.0);
        ui.hot(area, 0.0, Action::DismissAsk, false);
        ui.glyph(glyph::CLOSE, Font::IconSmall, area, theme.ink);
    }
}

/// 제목 줄과 단추 사이의 내용. 아래쪽 끝을 돌려준다.
fn draw_body(ui: &mut Surface, ask: &Ask, shared: &Shared) -> f32 {
    let theme = ui.theme;
    let mut y = TITLE_HEIGHT + 6.0;
    let area = rect(16.0, y, 18.0, 20.0);
    ui.glyph(glyph::ROBOT, Font::Icon, area, theme.sub);
    let size = ui.canvas.text_width(&ask.client, Font::Label) + 1.0;
    let size = size.min(WIDTH - 110.0);
    let area = rect(40.0, y, size, 20.0);
    ui.canvas
        .text(&ask.client, Font::Label, area, theme.ink, Align::Left);
    let area = rect(40.0 + size, y, 60.0, 20.0);
    ui.canvas
        .text("의 요청", Font::Note, area, theme.sub, Align::Left);
    y += 30.0;

    let mut left = 16.0;
    let icon = ask
        .icon
        .as_ref()
        .and_then(|id| shared.list.iter().find(|entry| entry.id == *id));
    if let Some(entry) = icon {
        ui.entry_icon(shared, entry, left, y, 36.0);
        left += 48.0;
    }
    let size = WIDTH - 16.0 - left;
    let tall = ui.canvas.height(&ask.title, Font::Title, size);
    let top = y + ((36.0 - tall) / 2.0).max(0.0);
    let area = rect(left, top, size, tall + 4.0);
    ui.canvas
        .paragraph(&ask.title, Font::Title, area, theme.ink);
    y += tall.max(36.0) + 8.0;
    y += block(
        ui,
        &ask.note,
        Font::Body,
        (16.0, y, WIDTH - 32.0),
        theme.sub,
    ) + 14.0;

    if !ask.rows.is_empty() {
        // 카드의 바탕을 먼저 그려야 해서 높이부터 잰다.
        let tall: f32 = ask.rows.iter().map(|row| row.height(ui)).sum();
        let card = rect(16.0, y, WIDTH - 32.0, tall);
        ui.canvas.fill(card, 8.0, theme.card);
        ui.canvas.border(card, 8.0, 1.0, theme.line);
        for (index, row) in ask.rows.iter().enumerate() {
            if index > 0 {
                ui.line(17.0, y, WIDTH - 34.0);
            }
            row.draw(ui, shared, y);
            y += row.height(ui);
        }
        y += 14.0;
    }
    if !ask.warning.is_empty() {
        ui.glyph(
            glyph::WARNING,
            Font::Icon,
            rect(16.0, y, 18.0, 18.0),
            theme.warn,
        );
        let place = (42.0, y, WIDTH - 58.0);
        y += block(ui, &ask.warning, Font::Note, place, theme.warn) + 14.0;
    }
    if let Some((text, on)) = &ask.remember {
        let tall = ui.canvas.height(text, Font::Body, WIDTH - 60.0).max(20.0);
        let area = rect(12.0, y - 4.0, WIDTH - 24.0, tall + 8.0);
        ui.hot(area, 6.0, Action::Remember, false);
        widgets::check_mark(ui, rect(16.0, y + 1.0, 18.0, 18.0), *on, false);
        y += block(ui, text, Font::Body, (44.0, y, WIDTH - 60.0), theme.ink) + 14.0;
    }
    y
}

/// 줄을 바꾸는 글을 그리고 높이를 돌려준다. 자리는 왼쪽, 위, 너비다.
fn block(
    ui: &Surface,
    text: &str,
    font: Font,
    (x, y, width): (f32, f32, f32),
    color: super::canvas::Color,
) -> f32 {
    let tall = ui.canvas.height(text, font, width);
    let area = rect(x, y, width, tall + 4.0);
    ui.canvas.paragraph(text, font, area, color);
    tall
}

impl Row {
    fn font(code: bool) -> Font {
        if code { Font::Code } else { Font::Body }
    }

    fn height(&self, ui: &Surface) -> f32 {
        match self {
            Self::App { .. } => 56.0,
            Self::Field { text, code, .. } => {
                let tall = ui.canvas.height(text, Self::font(*code), Self::value().1);
                tall.max(20.0) + 18.0
            }
            Self::Change {
                before,
                after,
                code,
                ..
            } => {
                let tall = |text: &str| {
                    let tall = ui.canvas.height(text, Self::font(*code), Self::change().1);
                    tall.max(20.0)
                };
                38.0 + tall(before) + tall(after)
            }
        }
    }

    /// 값이 놓이는 자리의 왼쪽과 너비.
    fn value() -> (f32, f32) {
        (INNER + 76.0, WIDTH - INNER * 2.0 - 76.0)
    }

    fn change() -> (f32, f32) {
        (INNER + 52.0, WIDTH - INNER * 2.0 - 52.0)
    }

    fn draw(&self, ui: &mut Surface, shared: &Shared, y: f32) {
        let theme = ui.theme;
        let label = |ui: &Surface, text: &str, font: Font, y: f32, color| {
            let area: Rect = rect(INNER, y, 72.0, 20.0);
            ui.canvas.text(text, font, area, color, Align::Left);
        };
        match self {
            Self::Field {
                name,
                text,
                code,
                warn,
            } => {
                label(ui, name, Font::Note, y + 9.0, theme.sub);
                let color = if *warn { theme.warn } else { theme.ink };
                let (x, size) = Self::value();
                block(ui, text, Self::font(*code), (x, y + 10.0, size), color);
            }
            Self::App {
                id,
                name,
                detail,
                warn,
            } => {
                if let Some(entry) = shared.list.iter().find(|entry| entry.id == *id) {
                    ui.entry_icon(shared, entry, INNER, y + 16.0, 24.0);
                }
                let line = |y: f32| rect(INNER + 36.0, y, WIDTH - INNER * 2.0 - 36.0, 20.0);
                ui.canvas
                    .text(name, Font::Body, line(y + 8.0), theme.ink, Align::Left);
                let color = if *warn { theme.warn } else { theme.sub };
                ui.canvas
                    .text(detail, Font::Note, line(y + 28.0), color, Align::Left);
            }
            Self::Change {
                name,
                before,
                after,
                code,
            } => {
                label(ui, name, Font::Note, y + 8.0, theme.sub);
                let (x, size) = Self::change();
                let font = Self::font(*code);
                let y = y + 28.0;
                label(ui, "지금", Font::Note, y, theme.sub);
                let tall = block(ui, before, font, (x, y + 1.0, size), theme.sub);
                let y = y + tall.max(20.0);
                label(ui, "변경", Font::Label, y, theme.accent);
                block(ui, after, font, (x, y + 1.0, size), theme.ink);
            }
        }
    }
}
