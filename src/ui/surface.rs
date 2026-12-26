//! 창 하나에 그리면서 누를 수 있는 자리를 함께 기록한다. 패널과 메뉴가 같이 쓴다.

use std::rc::Rc;

use windows::Win32::Foundation::HWND;

use hossam_app_manager::catalog::{Entry, Kind};

use super::{
    app::{Action, Shared},
    canvas::{Align, Canvas, Color, Font, Gfx, Rect, contains, rect},
    theme::{self, Theme},
};

/// Segoe Fluent Icons와 Segoe MDL2 Assets에 함께 있는 그림.
pub mod glyph {
    pub const SEARCH: &str = "\u{e721}";
    pub const BACK: &str = "\u{e72b}";
    pub const MINIMIZE: &str = "\u{e921}";
    pub const CLOSE: &str = "\u{e8bb}";
    pub const FOLDER: &str = "\u{e8b7}";
    pub const FILE: &str = "\u{e8a5}";
    pub const WARNING: &str = "\u{e7ba}";
    pub const GLOBE: &str = "\u{e774}";
    pub const RIGHT: &str = "\u{e76c}";
    pub const HELP: &str = "\u{e897}";
    pub const POWER: &str = "\u{e7e8}";
    pub const WINDOW: &str = "\u{e737}";
    pub const PACKAGE: &str = "\u{e7b8}";
    pub const CHECK: &str = "\u{e73e}";
    pub const ADD: &str = "\u{e710}";
    pub const REMOVE: &str = "\u{e738}";
    pub const GEAR: &str = "\u{e713}";
    pub const IMPORT: &str = "\u{e8b5}";
    pub const EDIT: &str = "\u{e70f}";
    pub const DELETE: &str = "\u{e74d}";
    pub const UP: &str = "\u{e74a}";
    pub const DOWN: &str = "\u{e74b}";
    pub const UPDATE: &str = "\u{e72c}";
    pub const LIST: &str = "\u{e8fd}";
    pub const CODE: &str = "\u{e943}";
    pub const TERMINAL: &str = "\u{e756}";
    pub const ROBOT: &str = "\u{e99a}";
    pub const PIN: &str = "\u{e718}";
    pub const UNPIN: &str = "\u{e77a}";
    pub const SHIELD: &str = "\u{ea18}";
}

pub struct Hit {
    pub area: Rect,
    /// 스크롤에 가려진 부분까지의 자리.
    pub full: Rect,
    pub action: Action,
    /// 목록의 줄. Tab 키로는 목록 전체를 한 자리로 센다.
    pub row: bool,
}

pub struct Surface {
    pub hwnd: HWND,
    pub canvas: Canvas,
    pub theme: Theme,
    pub hits: Vec<Hit>,
    pub hover: Option<Action>,
    /// 키보드로 고른 자리.
    pub focus: Option<Action>,
    clip: Option<Rect>,
}

impl Surface {
    pub fn new(gfx: Rc<Gfx>, hwnd: HWND, theme: Theme) -> Self {
        Self {
            hwnd,
            canvas: Canvas::new(gfx, hwnd),
            theme,
            hits: Vec::new(),
            hover: None,
            focus: None,
            clip: None,
        }
    }

    pub fn at(&self, x: f32, y: f32) -> Option<&Action> {
        // 나중에 그린 것이 위에 있다.
        let hit = self.hits.iter().rev().find(|hit| contains(&hit.area, x, y));
        hit.map(|hit| &hit.action)
    }

    /// 달라졌으면 `true`.
    pub fn set_hover(&mut self, action: Option<Action>) -> bool {
        let changed = self.hover != action;
        self.hover = action;
        changed
    }

    /// Tab 키의 다음 자리. 끝에서는 `None`(검색창)으로 돌아간다.
    pub fn tab(&mut self, back: bool) {
        let mut stops: Vec<&Hit> = Vec::new();
        for hit in &self.hits {
            let focused = Some(&hit.action) == self.focus.as_ref();
            match stops.last_mut() {
                Some(last) if last.row && hit.row => {
                    if focused {
                        *last = hit;
                    }
                }
                _ => stops.push(hit),
            }
        }
        let now = stops
            .iter()
            .position(|hit| Some(&hit.action) == self.focus.as_ref());
        let next = match (now, back) {
            (None, false) => Some(0),
            (None, true) => stops.len().checked_sub(1),
            (Some(index), false) => Some(index + 1),
            (Some(index), true) => index.checked_sub(1),
        };
        self.focus = next
            .and_then(|index| stops.get(index))
            .map(|hit| hit.action.clone());
    }

    pub fn clip(&mut self, area: Option<Rect>) {
        match area {
            Some(area) => self.canvas.push_clip(area),
            None => self.canvas.pop_clip(),
        }
        self.clip = area;
    }

    /// 누를 수 있는 자리를 만들고 마우스나 키보드가 있으면 표시한다. 내용보다 먼저 부른다.
    pub fn hot(&mut self, area: Rect, radius: f32, action: Action, row: bool) {
        if self.hover.as_ref() == Some(&action) {
            self.canvas.fill(area, radius, self.theme.hover);
        }
        self.touch(area, radius, action, row);
    }

    /// `hot`과 같지만 마우스가 올라와도 바탕을 바꾸지 않는다.
    pub fn touch(&mut self, area: Rect, radius: f32, action: Action, row: bool) {
        if self.focus.as_ref() == Some(&action) {
            self.canvas.border(area, radius, 2.0, self.theme.accent);
        }
        let mut visible = area;
        if let Some(clip) = self.clip {
            visible.top = visible.top.max(clip.top);
            visible.bottom = visible.bottom.min(clip.bottom);
        }
        self.hits.push(Hit {
            area: visible,
            full: area,
            action,
            row,
        });
    }

    pub fn button_width(&self, text: &str) -> f32 {
        self.canvas.text_width(text, Font::Strong) + 30.0
    }

    pub fn button(&mut self, area: Rect, text: &str, primary: bool, action: Action) {
        let theme = self.theme;
        let hover = self.hover.as_ref() == Some(&action);
        if primary {
            let mut color = theme.accent;
            color.a = if hover { 0.9 } else { 1.0 };
            self.canvas.fill(area, 4.0, color);
        } else {
            let color = if hover { theme.hover } else { theme.card };
            self.canvas.fill(area, 4.0, color);
            self.canvas.border(area, 4.0, 1.0, theme.line);
        }
        let (font, color) = if primary {
            (Font::Strong, theme.on_accent)
        } else {
            (Font::Body, theme.ink)
        };
        self.canvas.text(text, font, area, color, Align::Center);
        // 강조색 버튼 위에서도 보이도록 바깥쪽에 테두리를 그린다.
        let ring = rect(
            area.left - 3.0,
            area.top - 3.0,
            area.right - area.left + 6.0,
            area.bottom - area.top + 6.0,
        );
        self.touch(ring, 6.0, action, false);
    }

    /// 항목의 그림. 아이콘을 아직 못 읽었으면 종류를 나타내는 그림을 쓴다.
    pub fn entry_icon(&mut self, shared: &Shared, entry: &Entry, x: f32, y: f32, size: f32) {
        let area = rect(x, y, size, size);
        let theme = self.theme;
        let font = if size > 20.0 {
            Font::IconLarge
        } else {
            Font::Icon
        };
        if shared.missing.contains(&entry.id) {
            return self.glyph(glyph::WARNING, font, area, theme.warn);
        }
        match entry.kind {
            Kind::App => match shared.icons.get(&entry.id) {
                Some(pixels) => self.canvas.image(&entry.id, pixels, area),
                None => self.glyph(glyph::FILE, font, area, theme.sub),
            },
            Kind::Folder => self.glyph(glyph::FOLDER, font, area, theme.warn),
            Kind::Site => {
                self.canvas
                    .fill(area, size / 5.0, theme::tile(&entry.detail()));
                let letter: String = entry
                    .name
                    .chars()
                    .take(1)
                    .flat_map(char::to_uppercase)
                    .collect();
                let font = if size > 20.0 {
                    Font::Label
                } else {
                    Font::Small
                };
                self.canvas
                    .text(&letter, font, area, theme::tile_ink(), Align::Center);
            }
        }
    }

    pub fn glyph(&self, glyph: &str, font: Font, area: Rect, color: Color) {
        self.canvas.text(glyph, font, area, color, Align::Center);
    }

    pub fn line(&self, x: f32, y: f32, width: f32) {
        self.canvas
            .fill(rect(x, y, width, 1.0), 0.0, self.theme.line);
    }
}
