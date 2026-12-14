//! 주 창의 AI 제어 설정과 AI 요청 기록.

use hossam_app_manager::{
    ai::{Grade, LOG_LIMIT, Record, Task},
    connect::{Client, State},
    launch,
    model::Permit,
};

use super::{
    app::{Action, Shared},
    canvas::{Align, Color, Font, rect},
    surface::Surface,
    widgets::{self, Choice, Scroll},
};

const TOP: f32 = 112.0;
const ROW: f32 = 60.0;

#[derive(Default)]
pub struct AiPage {
    /// 설치된 AI 프로그램. 아직 읽지 않았으면 `None`.
    pub links: Option<Vec<(Client, State)>>,
    /// 등록하거나 해제하는 중인 AI 프로그램.
    pub busy: Option<Client>,
    /// 방금 등록한 AI 프로그램.
    pub fresh: Option<Client>,
    pub copied: bool,
    /// 오늘 온 요청과 거부한 요청의 개수.
    pub today: (usize, usize),
    pub scroll: Scroll,
}

impl AiPage {
    pub fn count(&mut self, log: &[Record]) {
        let now = launch::now();
        let today = || log.iter().filter(|x| x.time.get(..10) == now.get(..10));
        let denied = today().filter(|x| x.grade == Grade::Denied).count();
        self.today = (today().count(), denied);
    }

    pub fn draw(&mut self, ui: &mut Surface, shared: &Shared, width: f32, height: f32) {
        let theme = ui.theme;
        let ai = shared.config.settings.ai;
        let note = "AI 프로그램이 등록된 앱을 찾고 실행하게 합니다.";
        widgets::heading(ui, "AI 제어", note, width);
        let area = rect(0.0, TOP, width, (height - 57.0 - TOP).max(0.0));
        ui.clip(Some(area));
        let start = TOP - self.scroll.offset;

        let items = vec![Choice {
            title: "AI 제어 켜기",
            detail: "이 PC 안에서만 연결됩니다",
            on: ai.enabled,
            warn: false,
            action: Action::ToggleAi,
        }];
        let y = widgets::choices(ui, width, start, false, items);

        widgets::label(ui, "AI 프로그램 연결", y + 16.0, width);
        let y = self.draw_links(ui, y + 42.0, width);

        widgets::label(ui, "AI가 할 수 있는 일", y + 16.0, width);
        let top = y + 42.0;
        card(ui, top, Task::ALL.len(), width);
        for (index, task) in Task::ALL.into_iter().enumerate() {
            let y = top + ROW * index as f32;
            let now = task.permit(&ai);
            let all = [
                ("허용", Permit::Allow),
                ("묻기", Permit::Ask),
                ("거부", Permit::Deny),
            ];
            // 항목 변경은 허용할 수 없다.
            let all = if task == Task::Edit {
                &all[1..]
            } else {
                &all[..]
            };
            let items: Vec<(&str, bool, Action)> = all
                .iter()
                .map(|(text, permit)| (*text, *permit == now, Action::Permit(task, *permit)))
                .collect();
            let size = 3.0 + 55.0 * items.len() as f32;
            let left = width - 24.0 - size;
            widgets::segments(ui, rect(left, y + 13.0, size, 34.0), &items);
            let detail = (task.detail(), theme.sub);
            words(ui, task.title(), detail, y, left - 34.0);
        }
        let y = top + ROW * Task::ALL.len() as f32 + 10.0;
        let text = "항목 변경은 새 프로그램을 실행하는 길이 되므로 항상 묻습니다. \
            관리자 권한 실행은 AI에게 제공하지 않습니다.";
        let size = width - 32.0;
        let tall = ui.canvas.height(text, Font::Note, size);
        let place = rect(16.0, y, size, tall + 4.0);
        ui.canvas.paragraph(text, Font::Note, place, theme.sub);
        ui.clip(None);

        self.scroll.place(area, y + tall + 14.0 - start);
        self.scroll.draw(ui, width);
        let (all, denied) = self.today;
        let note = match (all, denied) {
            (0, _) => "오늘 온 요청이 없습니다.".into(),
            (all, 0) => format!("오늘 요청 {all}개"),
            (all, denied) => format!("오늘 요청 {all}개, 거부 {denied}개"),
        };
        let buttons = [("기록 보기", false, Action::ShowAiLog)];
        widgets::footer(ui, width, height, (&note, theme.sub), &buttons);
    }

    fn draw_links(&self, ui: &mut Surface, top: f32, width: f32) -> f32 {
        let theme = ui.theme;
        let links = self.links.as_deref().unwrap_or_default();
        card(ui, top, links.len() + 1, width);
        let mut y = top;
        for (client, state) in links {
            let (detail, color, button) = self.link(*client, *state, theme.sub, theme.warn);
            let mut right = width - 24.0;
            if let Some((text, primary, action)) = button {
                let size = ui.button_width(text);
                let area = rect(right - size, y + 14.0, size, 32.0);
                ui.button(area, text, primary, action);
                right -= size + 10.0;
            }
            words(ui, client.title(), (detail, color), y, right - 26.0);
            y += ROW;
        }
        let text = if self.copied {
            "복사했습니다. 그 프로그램의 MCP 설정에 붙여 넣으세요"
        } else if self.links.is_none() {
            "설치된 AI 프로그램을 찾는 중입니다"
        } else {
            "MCP 설정에 붙여 넣을 내용"
        };
        let size = ui.button_width("설정 복사");
        let area = rect(width - 24.0 - size, y + 14.0, size, 32.0);
        ui.button(area, "설정 복사", false, Action::CopyAiConfig);
        let space = width - 60.0 - size;
        words(ui, "그 밖의 AI 프로그램", (text, theme.sub), y, space);
        y + ROW
    }

    #[allow(clippy::type_complexity)]
    fn link(
        &self,
        client: Client,
        state: State,
        sub: Color,
        warn: Color,
    ) -> (&'static str, Color, Option<(&'static str, bool, Action)>) {
        let add = |text| Some((text, true, Action::ConnectAi(client)));
        match state {
            _ if self.busy == Some(client) => ("설정을 바꾸는 중입니다", sub, None),
            // 한 번에 하나씩 한다.
            _ if self.busy.is_some() => ("기다리는 중", sub, None),
            State::No => ("아직 등록하지 않았습니다", sub, add("등록")),
            State::Elsewhere => ("다른 폴더의 앱이 등록되어 있습니다", warn, add("바꾸기")),
            State::Yes => {
                let text = match client {
                    _ if self.fresh != Some(client) => "등록되어 있습니다",
                    Client::ClaudeCode => "등록했습니다. 새 대화부터 쓸 수 있습니다",
                    _ => "등록했습니다. 그 프로그램을 다시 켜세요",
                };
                let button = ("해제", false, Action::DisconnectAi(client));
                (text, sub, Some(button))
            }
        }
    }
}

/// 줄이 `count`개인 카드의 바탕.
fn card(ui: &Surface, top: f32, count: usize, width: f32) {
    let theme = ui.theme;
    let card = rect(12.0, top, width - 24.0, ROW * count as f32);
    ui.canvas.fill(card, 8.0, theme.card);
    ui.canvas.border(card, 8.0, 1.0, theme.line);
    for index in 1..count {
        ui.line(13.0, top + ROW * index as f32, width - 26.0);
    }
}

fn words(ui: &Surface, title: &str, (detail, color): (&str, Color), y: f32, size: f32) {
    let line = |y: f32| rect(26.0, y, size, 20.0);
    let ink = ui.theme.ink;
    ui.canvas
        .text(title, Font::Body, line(y + 10.0), ink, Align::Left);
    ui.canvas
        .text(detail, Font::Small, line(y + 30.0), color, Align::Left);
}

// ── 기록 ───────────────────────────────────────────────

#[derive(Default)]
pub struct AiLogPage {
    /// 오래된 것이 앞에 있다.
    pub list: Vec<Record>,
    pub scroll: Scroll,
}

const LABEL: f32 = 36.0;

impl AiLogPage {
    pub fn draw(&mut self, ui: &mut Surface, width: f32, height: f32) {
        let theme = ui.theme;
        let note = "요청과 결과를 이 PC에만 남깁니다.";
        widgets::heading(ui, "AI 요청 기록", note, width);
        let area = rect(0.0, TOP, width, (height - 57.0 - TOP).max(0.0));
        if self.list.is_empty() {
            let place = rect(12.0, TOP + 24.0, width - 24.0, 20.0);
            let text = "아직 기록이 없습니다.";
            ui.canvas
                .text(text, Font::Body, place, theme.sub, Align::Center);
        }
        ui.clip(Some(area));
        let now = launch::now();
        let mut y = 0.0;
        // 새 것부터, 날짜와 AI가 같은 것끼리 묶는다.
        let list: Vec<&Record> = self.list.iter().rev().collect();
        for group in list.chunk_by(|a, b| a.client == b.client && day(a) == day(b)) {
            let top = TOP + y - self.scroll.offset;
            let tall = ROW * group.len() as f32;
            y += LABEL + tall;
            if top > area.bottom || top + LABEL + tall < area.top {
                continue;
            }
            let title = format!("{}, {}", day_name(day(group[0]), &now), group[0].client);
            widgets::label(ui, &title, top + 10.0, width);
            card(ui, top + LABEL, group.len(), width);
            for (index, record) in group.iter().enumerate() {
                let y = top + LABEL + ROW * index as f32;
                if y > area.bottom || y + ROW < area.top {
                    continue;
                }
                let time = record.time.get(11..16).unwrap_or_default();
                let place = rect(26.0, y + 10.0, 42.0, 20.0);
                ui.canvas
                    .text(time, Font::Note, place, theme.sub, Align::Left);
                let line = |dy: f32| rect(74.0, y + dy, width - 100.0, 20.0);
                ui.canvas
                    .text(&record.what, Font::Body, line(10.0), theme.ink, Align::Left);
                let color = match record.grade {
                    Grade::Auto => theme.sub,
                    Grade::Allowed => theme.good,
                    Grade::Denied | Grade::Failed => theme.warn,
                };
                ui.canvas
                    .text(&record.result, Font::Note, line(30.0), color, Align::Left);
            }
        }
        ui.clip(None);
        self.scroll.place(area, y + 12.0);
        self.scroll.draw(ui, width);
        let note = format!("최근 {LOG_LIMIT}개까지 보관합니다.");
        let button = ("기록 지우기", false, Action::ClearAiLog);
        let buttons = if self.list.is_empty() {
            vec![]
        } else {
            vec![button]
        };
        widgets::footer(ui, width, height, (&note, theme.sub), &buttons);
    }
}

fn day(record: &Record) -> &str {
    record.time.get(..10).unwrap_or_default()
}

/// `2026-12-14`를 "오늘", "어제", "12월 14일"로 바꾼다.
fn day_name(day: &str, now: &str) -> String {
    let parse = |text: &str| -> Option<(i64, i64, i64)> {
        let mut parts = text.get(..10)?.split('-').map(|part| part.parse().ok());
        Some((parts.next()??, parts.next()??, parts.next()??))
    };
    // 3월을 첫 달로 세면 윤일이 한 해의 끝에 온다.
    let number = |(year, month, day): (i64, i64, i64)| {
        let (year, month) = if month > 2 {
            (year, month - 3)
        } else {
            (year - 1, month + 9)
        };
        365 * year + year / 4 - year / 100 + year / 400 + (153 * month + 2) / 5 + day
    };
    let (Some(then), Some(today)) = (parse(day), parse(now)) else {
        return day.into();
    };
    match number(today) - number(then) {
        0 => "오늘".into(),
        1 => "어제".into(),
        _ if then.0 == today.0 => format!("{}월 {}일", then.1, then.2),
        _ => format!("{}년 {}월 {}일", then.0, then.1, then.2),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 날짜를_읽기_쉽게_바꾼다() {
        let name = |day, now| day_name(day, now);
        assert_eq!(name("2026-12-14", "2026-12-14T09:00:00"), "오늘");
        assert_eq!(name("2026-12-31", "2027-01-01T00:00:00"), "어제");
        assert_eq!(name("2028-02-29", "2028-03-01T00:00:00"), "어제");
        assert_eq!(name("2027-02-28", "2027-03-01T00:00:00"), "어제");
        assert_eq!(name("2026-12-12", "2026-12-14T09:00:00"), "12월 12일");
        assert_eq!(
            name("2025-12-14", "2026-12-14T09:00:00"),
            "2025년 12월 14일"
        );
        assert_eq!(name("", "2026-12-14T09:00:00"), "");
    }
}
