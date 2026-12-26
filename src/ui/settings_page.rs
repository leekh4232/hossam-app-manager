//! 주 창의 설정 화면. 바꾸는 즉시 저장한다.

use std::path::PathBuf;

use hossam_app_manager::{
    autostart::{self, Registered},
    model::UpdateCheck,
};

use super::{
    app::{Action, Shared, Slot},
    canvas::{Align, Font, rect},
    surface::{Surface, glyph},
    widgets::{self, Choice, Scroll},
};

pub struct SettingsPage {
    pub exe: PathBuf,
    pub login: Registered,
    pub scroll: Scroll,
}

impl SettingsPage {
    pub fn new(exe: PathBuf) -> Self {
        Self {
            exe,
            login: Registered::No,
            scroll: Scroll::default(),
        }
    }

    /// 작업 관리자 등에서 바꿨을 수 있어 화면을 열 때마다 다시 읽는다.
    pub fn refresh(&mut self) {
        self.login = autostart::registered(&self.exe);
    }

    pub fn draw(&mut self, ui: &mut Surface, shared: &Shared, width: f32, height: f32) {
        let theme = ui.theme;
        let settings = &shared.config.settings;
        widgets::heading(ui, "설정", "바꾸면 바로 저장합니다.", width);
        let area = rect(0.0, 112.0, width, (height - 57.0 - 112.0).max(0.0));
        ui.clip(Some(area));
        let start = area.top - self.scroll.offset;

        widgets::label(ui, "기본 동작", start + 6.0, width);
        let elsewhere = self.login == Registered::Elsewhere;
        let items = vec![
            Choice {
                title: "Windows에 로그인할 때 켜기",
                detail: if elsewhere {
                    "다른 폴더의 앱이 등록되어 있습니다. 켜면 바꿉니다"
                } else {
                    "이 PC에만 적용합니다"
                },
                on: self.login == Registered::Yes,
                warn: elsewhere,
                action: Action::ToggleLogin,
            },
            Choice {
                title: "켤 때 창 열기",
                detail: "끄면 트레이에서 조용히 시작합니다",
                on: settings.show_panel_on_startup,
                warn: false,
                action: Action::ToggleShowPanel,
            },
            Choice {
                title: "하루에 한 번 새 버전 확인하기",
                detail: "찾으면 알려 주고, 설치는 직접 고릅니다",
                on: settings.update_check == UpdateCheck::Daily,
                warn: false,
                action: Action::ToggleDaily,
            },
            Choice {
                title: "켤 때 모두 업데이트하기",
                detail: "이 프로그램도 포함합니다. 켜져 있는 앱은 건너뜁니다",
                on: settings.update_on_startup,
                warn: false,
                action: Action::ToggleUpdateOnStartup,
            },
        ];
        let bottom = widgets::choices(ui, width, start + 32.0, false, items);

        widgets::label(ui, "단축키", bottom + 16.0, width);
        let top = bottom + 42.0;
        let card = rect(12.0, top, width - 24.0, 128.0);
        ui.canvas.fill(card, 8.0, theme.card);
        ui.canvas.border(card, 8.0, 1.0, theme.line);
        ui.line(13.0, top + 64.0, width - 26.0);
        let rows = [
            (
                "창 열기",
                "한 번 더 누르면 닫습니다",
                &settings.panel_hotkey,
                Slot::Panel,
            ),
            (
                "트레이 메뉴 열기",
                "마우스 위치에 엽니다",
                &settings.menu_hotkey,
                Slot::Menu,
            ),
        ];
        for (index, (title, detail, value, slot)) in rows.into_iter().enumerate() {
            let y = top + 64.0 * index as f32;
            let value = value.as_deref().unwrap_or("");
            let (detail, color) = if shared.capturing == Some(slot) {
                ("Esc 취소, Delete 지우기", theme.sub)
            } else if shared.blocked.contains(value) {
                ("다른 프로그램이 쓰고 있습니다", theme.warn)
            } else {
                (detail, theme.sub)
            };
            let text = |dy: f32| rect(26.0, y + dy, width - 208.0, 20.0);
            ui.canvas
                .text(title, Font::Body, text(12.0), theme.ink, Align::Left);
            ui.canvas
                .text(detail, Font::Note, text(32.0), color, Align::Left);
            let area = rect(width - 176.0, y + 15.0, 152.0, 34.0);
            widgets::hotkey_field(ui, shared, area, value, slot);
        }

        let ai = if settings.ai.enabled {
            "켜져 있습니다. 허용할 일과 기록을 봅니다"
        } else {
            "꺼져 있습니다. AI 프로그램을 등록하고 켭니다"
        };
        let help = "그림으로 배우는 설명서를 브라우저에서 엽니다";
        let links = [
            ("AI", "AI 제어", ai, Action::ShowAi),
            ("도움말", "사용법", help, Action::ShowHelp),
        ];
        let mut bottom = top + 128.0;
        for (label, title, detail, action) in links {
            widgets::label(ui, label, bottom + 16.0, width);
            let top = bottom + 42.0;
            let card = rect(12.0, top, width - 24.0, 64.0);
            ui.canvas.fill(card, 8.0, theme.card);
            ui.hot(card, 8.0, action, false);
            ui.canvas.border(card, 8.0, 1.0, theme.line);
            let text = |dy: f32| rect(26.0, top + dy, width - 90.0, 20.0);
            ui.canvas
                .text(title, Font::Body, text(12.0), theme.ink, Align::Left);
            ui.canvas
                .text(detail, Font::Note, text(32.0), theme.sub, Align::Left);
            let icon = rect(width - 46.0, top, 20.0, 64.0);
            ui.glyph(glyph::RIGHT, Font::IconSmall, icon, theme.sub);
            bottom = top + 64.0;
        }
        ui.clip(None);
        self.scroll.place(area, bottom + 14.0 - start);
        self.scroll.draw(ui, width);

        let version = format!("버전 {}", env!("CARGO_PKG_VERSION"));
        let buttons = [
            ("데이터 폴더 열기", false, Action::OpenData),
            ("불편한 점 보내기", false, Action::ShowFeedback),
        ];
        widgets::footer(ui, width, height, (&version, theme.sub), &buttons);
    }
}
