//! 여러 화면이 함께 쓰는 부품.

use super::{
    app::{Action, Shared, Slot},
    canvas::{Align, Color, Font, Rect, rect},
    surface::{Surface, glyph},
};

/// 화면 맨 위의 큰 제목과 설명.
pub fn heading(ui: &Surface, title: &str, note: &str, width: f32) {
    let line = |y: f32, height: f32| rect(16.0, y, width - 32.0, height);
    ui.canvas.text(
        title,
        Font::Title,
        line(48.0, 32.0),
        ui.theme.ink,
        Align::Left,
    );
    ui.canvas.text(
        note,
        Font::Body,
        line(82.0, 20.0),
        ui.theme.sub,
        Align::Left,
    );
}

pub fn label(ui: &Surface, text: &str, y: f32, width: f32) {
    let area = rect(16.0, y, width - 32.0, 20.0);
    ui.canvas
        .text(text, Font::Label, area, ui.theme.sub, Align::Left);
}

/// 목록 한 줄의 아래쪽에 적는 작은 글의 높이. 문제를 알리는 글은 해결 방법까지 보이게 여러 줄로 적는다.
pub fn detail_height(ui: &Surface, (text, warn): (&str, bool), width: f32) -> f32 {
    let tall = if warn {
        ui.canvas.height(text, Font::Small, width)
    } else {
        0.0
    };
    tall.max(16.0)
}

pub fn detail(ui: &Surface, (text, warn): (&str, bool), area: Rect) {
    if warn {
        ui.canvas.paragraph(text, Font::Small, area, ui.theme.warn);
    } else {
        ui.canvas
            .text(text, Font::Small, area, ui.theme.sub, Align::Left);
    }
}

/// 아래쪽 단추 줄. 단추는 오른쪽부터 적는다.
pub fn footer(
    ui: &mut Surface,
    width: f32,
    height: f32,
    (note, color): (&str, Color),
    buttons: &[(&str, bool, Action)],
) {
    let y = height - 57.0;
    ui.line(0.0, y, width);
    let mut right = width - 16.0;
    for (text, primary, action) in buttons {
        let size = ui.button_width(text);
        let area = rect(right - size, y + 13.0, size, 32.0);
        ui.button(area, text, *primary, action.clone());
        right -= size + 8.0;
    }
    let area = rect(16.0, y + 9.0, right - 20.0, 40.0);
    ui.canvas.note(note, area, color);
}

/// 하던 일을 멈추는 단추만 있는 아래쪽 줄. 멈추면 `footer`의 단추가 바로 나오므로, 연달아 눌러도
/// 다시 시작하지 않게 그 단추들이 오지 않는 왼쪽 끝에 둔다.
pub fn stop_footer(
    ui: &mut Surface,
    width: f32,
    height: f32,
    note: &str,
    text: &str,
    action: Action,
) {
    let y = height - 57.0;
    ui.line(0.0, y, width);
    let size = ui.button_width(text);
    ui.button(rect(16.0, y + 13.0, size, 32.0), text, false, action);
    let left = 16.0 + size + 12.0;
    let area = rect(left, y + 9.0, width - 16.0 - left, 40.0);
    ui.canvas.note(note, area, ui.theme.sub);
}

/// 여러 값 가운데 하나를 고르는 줄.
pub fn segments(ui: &mut Surface, area: Rect, items: &[(&str, bool, Action)]) {
    let theme = ui.theme;
    ui.canvas.fill(area, 7.0, theme.hover);
    let count = items.len() as f32;
    let each = (area.right - area.left - 6.0 - (count - 1.0) * 3.0) / count;
    for (index, (text, on, action)) in items.iter().enumerate() {
        let x = area.left + 3.0 + (each + 3.0) * index as f32;
        let place = rect(x, area.top + 3.0, each, area.bottom - area.top - 6.0);
        if *on {
            ui.canvas.fill(place, 5.0, theme.card);
            ui.touch(place, 5.0, action.clone(), false);
        } else {
            ui.hot(place, 5.0, action.clone(), false);
        }
        let font = if *on { Font::Strong } else { Font::Body };
        let inner = rect(x + 4.0, place.top, each - 8.0, place.bottom - place.top);
        ui.canvas.text(text, font, inner, theme.ink, Align::Center);
    }
}

/// 입력 칸의 테두리. 글자는 이 위에 놓인 Windows 입력 컨트롤이 그린다.
pub fn field(ui: &mut Surface, area: Rect, index: usize) {
    let theme = ui.theme;
    ui.canvas.fill(area, 4.0, theme.card);
    ui.canvas.border(area, 4.0, 1.0, theme.line);
    ui.touch(area, 4.0, Action::Field(index), false);
}

/// 누르면 다음에 누르는 키를 단축키로 받는 칸.
pub fn hotkey_field(ui: &mut Surface, shared: &Shared, area: Rect, text: &str, slot: Slot) {
    let theme = ui.theme;
    let capturing = shared.capturing == Some(slot);
    ui.canvas.fill(area, 4.0, theme.card);
    ui.canvas.border(area, 4.0, 1.0, theme.line);
    ui.touch(area, 4.0, Action::Capture(slot), false);
    let (text, color) = if capturing {
        ui.canvas.border(area, 4.0, 2.0, theme.accent);
        ("키를 누르세요", theme.accent)
    } else if text.is_empty() {
        ("없음", theme.sub)
    } else if shared.blocked.contains(text) {
        (text, theme.warn)
    } else {
        (text, theme.ink)
    };
    let inner = rect(
        area.left + 10.0,
        area.top,
        area.right - area.left - 20.0,
        area.bottom - area.top,
    );
    ui.canvas.text(text, Font::Body, inner, color, Align::Left);
}

pub fn check_mark(ui: &Surface, mark: Rect, on: bool, radio: bool) {
    let theme = ui.theme;
    let radius = if radio { 9.0 } else { 4.0 };
    if !on {
        ui.canvas.border(mark, radius, 1.0, theme.sub);
        return;
    }
    ui.canvas.fill(mark, radius, theme.accent);
    if radio {
        let dot = rect(mark.left + 5.0, mark.top + 5.0, 8.0, 8.0);
        ui.canvas.fill(dot, 4.0, theme.on_accent);
    } else {
        ui.glyph(glyph::CHECK, Font::IconSmall, mark, theme.on_accent);
    }
}

pub struct Choice<'a> {
    pub title: &'a str,
    pub detail: &'a str,
    pub on: bool,
    /// 설명이 경고다.
    pub warn: bool,
    pub action: Action,
}

/// 선택지를 카드 하나에 쌓고 카드 아래쪽 위치를 돌려준다.
pub fn choices(ui: &mut Surface, width: f32, top: f32, radio: bool, items: Vec<Choice>) -> f32 {
    const ROW: f32 = 64.0;
    let theme = ui.theme;
    let bottom = top + ROW * items.len() as f32;
    let card = rect(12.0, top, width - 24.0, bottom - top);
    ui.canvas.fill(card, 8.0, theme.card);
    for (index, item) in items.into_iter().enumerate() {
        let y = top + ROW * index as f32;
        ui.hot(rect(12.0, y, width - 24.0, ROW), 8.0, item.action, false);
        if index > 0 {
            ui.line(13.0, y, width - 26.0);
        }
        check_mark(ui, rect(26.0, y + 13.0, 18.0, 18.0), item.on, radio);
        let text = |dy: f32| rect(56.0, y + dy, width - 80.0, 20.0);
        ui.canvas
            .text(item.title, Font::Body, text(12.0), theme.ink, Align::Left);
        let color = if item.warn { theme.warn } else { theme.sub };
        ui.canvas
            .text(item.detail, Font::Note, text(32.0), color, Align::Left);
    }
    ui.canvas.border(card, 8.0, 1.0, theme.line);
    bottom
}

/// 위아래로 움직이는 목록의 위치.
#[derive(Default)]
pub struct Scroll {
    pub offset: f32,
    /// 마지막으로 그린 자리와 내용 전체의 높이.
    pub area: Rect,
    pub content: f32,
    /// 스크롤 막대를 끄는 중이면 잡은 위치.
    grab: Option<f32>,
}

impl Scroll {
    fn view(&self) -> f32 {
        self.area.bottom - self.area.top
    }

    pub fn set(&mut self, value: f32) {
        self.offset = value.clamp(0.0, (self.content - self.view()).max(0.0));
    }

    /// 자리와 높이가 바뀌었을 때 넘치지 않게 맞춘다.
    pub fn place(&mut self, area: Rect, content: f32) {
        self.area = area;
        self.content = content;
        self.set(self.offset);
    }

    /// `y`부터 `height`만큼이 보이게 한다.
    pub fn reveal(&mut self, y: f32, height: f32) {
        if y < self.offset {
            self.set(y);
        } else if y + height > self.offset + self.view() {
            self.set(y + height - self.view());
        }
    }

    /// 화살표 키로 다음에 고를 자리. 그 자리가 보이게 스크롤한다. 자리는 (위치, 높이, 동작)이다.
    pub fn step(
        &mut self,
        stops: &[(f32, f32, Action)],
        focus: &Option<Action>,
        delta: isize,
    ) -> Option<Action> {
        let last = stops.len().checked_sub(1)?;
        let now = stops
            .iter()
            .position(|stop| Some(&stop.2) == focus.as_ref());
        let next = now.map_or(0, |now| now.saturating_add_signed(delta).min(last));
        let (y, height, action) = &stops[next];
        self.reveal(*y, *height);
        Some(action.clone())
    }

    fn thumb(&self) -> Option<Rect> {
        let view = self.view();
        if self.content <= view || view <= 0.0 {
            return None;
        }
        let size = (view * view / self.content).max(32.0);
        let y = (view - size) * self.offset / (self.content - view);
        Some(rect(self.area.right, self.area.top + y, 8.0, size))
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
            let ratio = (y - offset - self.area.top) / track;
            self.set(ratio * (self.content - self.view()));
        }
        true
    }

    pub fn release(&mut self) -> bool {
        self.grab.take().is_some()
    }

    pub fn draw(&self, ui: &Surface, width: f32) {
        if let Some(thumb) = self.thumb() {
            let mut color = ui.theme.sub;
            color.a = if self.grab.is_some() { 0.8 } else { 0.4 };
            let area = rect(width - 7.0, thumb.top, 4.0, thumb.bottom - thumb.top);
            ui.canvas.fill(area, 2.0, color);
        }
    }
}

#[cfg(test)]
mod tests {
    use windows::Win32::Foundation::HWND;

    use super::*;
    use crate::ui::{canvas::Gfx, theme::Theme};

    #[test]
    fn 문제를_알리는_글만_여러_줄로_적는다() {
        let ui = Surface::new(Gfx::new().unwrap(), HWND::default(), Theme::system());
        let text = "원격 저장소에 로그인하지 못했습니다. 터미널에서 git fetch를 한 번 실행해 로그인하세요.";
        assert!(detail_height(&ui, (text, true), 280.0) >= 30.0);
        assert_eq!(detail_height(&ui, (text, false), 280.0), 16.0);
        assert_eq!(detail_height(&ui, ("", true), 280.0), 16.0);
    }
}
