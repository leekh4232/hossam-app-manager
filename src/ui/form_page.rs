//! 주 창의 항목 추가와 편집 화면.

use hossam_app_manager::{
    catalog::{Entry, Kind},
    edit::Draft,
    model::{Browser, OpenWith},
    update,
};

use super::{
    app::{Action, Shared, Slot},
    canvas::{Align, Font, Rect, rect},
    surface::Surface,
    widgets,
};

// 입력 칸의 번호. 0은 주 창의 검색 칸이다.
pub const TARGET: usize = 1;
pub const NAME: usize = 2;
pub const ARGS: usize = 3;
pub const GROUP: usize = 4;
pub const SOURCE: usize = 5;

/// 이보다 낮은 창에서는 큰 제목을 빼고 줄을 좁힌다. 화면 배율이 클 때 창이 낮아진다.
const LOW: f32 = 580.0;

pub struct FormPage {
    pub draft: Draft,
    /// 화면을 열 때의 내용. 바꾼 것이 있는지 본다.
    pub opened: Draft,
    pub error: String,
    /// 이미 쓰는 그룹 이름. 종류마다 따로 보여 준다.
    groups: Vec<(Kind, String)>,
}

struct Layout {
    target: Rect,
    browse: Option<Rect>,
    name: Rect,
    args: Option<Rect>,
    group: Rect,
    source: Option<Rect>,
    opener: Option<Rect>,
    hotkey: Rect,
    /// 선택 칸 첫 줄의 위치와 한 줄의 높이.
    checks: (f32, f32),
}

impl FormPage {
    pub fn new(draft: Draft, error: &str, list: &[Entry]) -> Self {
        let mut groups: Vec<(Kind, String)> = Vec::new();
        for entry in list.iter().filter(|entry| !entry.group.is_empty()) {
            let group = (entry.kind, entry.group.clone());
            if !groups.contains(&group) {
                groups.push(group);
            }
        }
        Self {
            opened: draft.clone(),
            draft,
            error: error.into(),
            groups,
        }
    }

    /// 저장하지 않은 내용이 있다. 새 항목의 종류만 바꾼 것은 세지 않는다.
    pub fn dirty(&self) -> bool {
        let kind = self.draft.kind;
        self.draft
            != Draft {
                kind,
                ..self.opened.clone()
            }
    }

    pub fn title(&self) -> &'static str {
        if self.draft.id.is_some() {
            "편집"
        } else {
            "추가"
        }
    }

    /// 입력 칸의 내용이 바뀌었다.
    pub fn set_field(&mut self, index: usize, text: String) {
        let place = match index {
            TARGET => &mut self.draft.target,
            NAME => &mut self.draft.name,
            ARGS => &mut self.draft.args,
            GROUP => &mut self.draft.group,
            SOURCE => &mut self.draft.source,
            _ => return,
        };
        if *place != text {
            *place = text;
            self.error.clear();
        }
    }

    /// 비어 있는 입력 칸의 안내 글.
    pub fn cue(&self, index: usize) -> String {
        if index == SOURCE {
            // 따로 적지 않아도 되는 앱이면 자동으로 연결한 곳을 보여 준다.
            return match update::known_text(&self.draft.target) {
                Some(text) => format!("자동: {text}"),
                None => "소유자/저장소".into(),
            };
        }
        let text = match (index, self.draft.kind) {
            (TARGET, Kind::App) => "파일을 창에 끌어다 놓아도 됩니다",
            (TARGET, Kind::Folder) => "폴더를 창에 끌어다 놓아도 됩니다",
            (TARGET, Kind::Site) => "예: hossam.kr",
            (NAME, Kind::App) => "비우면 파일 이름을 씁니다",
            (NAME, Kind::Folder) => "비우면 폴더 이름을 씁니다",
            (NAME, Kind::Site) => "비우면 주소를 씁니다",
            (ARGS, _) | (GROUP, Kind::App) => "없으면 비워 두기",
            _ => "비우면 그룹에 넣지 않습니다",
        };
        text.into()
    }

    fn layout(&self, width: f32, height: f32, browse: f32) -> Layout {
        let app = self.draft.kind == Kind::App;
        let new = self.draft.id.is_none();
        let low = height < LOW;
        let (top, block) = match (low, new) {
            (false, true) => (136.0, 66.0),
            (false, false) => (90.0, 66.0),
            (true, true) => (86.0, 55.0),
            (true, false) => (46.0, 55.0),
        };
        let full = width - 32.0;
        let half = (full - 12.0) / 2.0;
        let line = |index: f32| top + block * index + 22.0;
        let area = |index: f32| rect(16.0, line(index), full, 34.0);
        let mut target = area(0.0);
        let browse = (self.draft.kind != Kind::Site).then(|| {
            target.right -= browse + 8.0;
            rect(width - 16.0 - browse, target.top, browse, 34.0)
        });
        // 그룹 칸 아래에는 이미 쓰는 그룹 이름이 한 줄 더 있다.
        let after = |index: f32| line(index) + 32.0;
        if app {
            Layout {
                target,
                browse,
                name: area(1.0),
                args: Some(rect(16.0, line(2.0), half, 34.0)),
                hotkey: rect(28.0 + half, line(2.0), half, 34.0),
                group: rect(16.0, line(3.0), half, 34.0),
                source: Some(rect(28.0 + half, line(3.0), half, 34.0)),
                opener: None,
                checks: if low {
                    (after(3.0) + 33.0, 29.0)
                } else {
                    (after(3.0) + 38.0, 34.0)
                },
            }
        } else {
            Layout {
                target,
                browse,
                name: area(1.0),
                args: None,
                group: area(2.0),
                source: None,
                opener: Some(rect(16.0, after(3.0), full, 38.0)),
                hotkey: rect(16.0, after(4.0) + 4.0, half, 34.0),
                checks: (0.0, 0.0),
            }
        }
    }

    /// 입력 컨트롤을 놓을 자리.
    pub fn edits(&self, ui: &Surface, width: f32, height: f32) -> Vec<(usize, Rect)> {
        let layout = self.layout(width, height, ui.button_width("찾아보기"));
        let mut edits = vec![
            (TARGET, layout.target),
            (NAME, layout.name),
            (GROUP, layout.group),
        ];
        edits.extend(layout.args.map(|area| (ARGS, area)));
        edits.extend(layout.source.map(|area| (SOURCE, area)));
        edits
    }

    pub fn draw(&self, ui: &mut Surface, shared: &Shared, width: f32, height: f32) {
        let draft = &self.draft;
        let kind = draft.kind;
        let title = match (draft.id.is_some(), kind) {
            (false, _) => "새 항목 추가",
            (true, Kind::App) => "앱 편집",
            (true, Kind::Folder) => "폴더 편집",
            (true, Kind::Site) => "사이트 편집",
        };
        let low = height < LOW;
        if !low {
            widgets::heading(ui, title, "", width);
        }
        if draft.id.is_none() {
            let tabs = [
                ("앱", Kind::App),
                ("폴더", Kind::Folder),
                ("사이트", Kind::Site),
            ];
            let tabs = tabs.map(|(text, tab)| (text, tab == kind, Action::FormKind(tab)));
            let y = if low { 43.0 } else { 88.0 };
            widgets::segments(ui, rect(16.0, y, width - 32.0, 38.0), &tabs);
        }

        let layout = self.layout(width, height, ui.button_width("찾아보기"));
        let target = match kind {
            Kind::App => "실행 파일",
            Kind::Folder => "폴더 위치",
            Kind::Site => "주소",
        };
        self.field(ui, layout.target, target, TARGET);
        if let Some(area) = layout.browse {
            ui.button(area, "찾아보기", false, Action::Browse);
        }
        self.field(ui, layout.name, "이름", NAME);
        if let Some(area) = layout.args {
            self.field(ui, area, "실행 인자", ARGS);
        }
        if kind == Kind::App {
            self.draw_hotkey(ui, shared, layout.hotkey);
        }
        self.field(ui, layout.group, "그룹", GROUP);
        if let Some(area) = layout.source {
            self.field(ui, area, "업데이트 출처(GitHub)", SOURCE);
        }
        self.draw_groups(ui, layout.group.bottom + 5.0, width);

        if let Some(area) = layout.opener {
            let (text, items) = self.openers();
            caption(ui, area, text);
            widgets::segments(ui, area, &items);
            self.draw_hotkey(ui, shared, layout.hotkey);
        } else {
            let checks = [
                (
                    "이 프로그램을 켤 때 함께 실행",
                    draft.run_on_startup,
                    Action::ToggleAutoRun,
                ),
                (
                    "트레이 메뉴에서 숨기기",
                    draft.hide_from_tray,
                    Action::ToggleHidden,
                ),
                (
                    "새 버전이 나오면 묻지 않고 설치",
                    draft.auto_update,
                    Action::ToggleAutoUpdate,
                ),
            ];
            for (index, (text, on, action)) in checks.into_iter().enumerate() {
                let (top, step) = layout.checks;
                let y = top + step * index as f32;
                let area = rect(10.0, y, width - 20.0, step - 2.0);
                ui.hot(area, 4.0, action, false);
                widgets::check_mark(ui, rect(16.0, y + step / 2.0 - 10.0, 18.0, 18.0), on, false);
                let area = rect(44.0, y, width - 60.0, step - 2.0);
                ui.canvas
                    .text(text, Font::Body, area, ui.theme.ink, Align::Left);
            }
        }

        let save = if draft.id.is_some() {
            "저장"
        } else {
            "추가"
        };
        let buttons = [(save, true, Action::Save), ("취소", false, Action::Back)];
        let note = (&*self.error, ui.theme.warn);
        widgets::footer(ui, width, height, note, &buttons);
    }

    fn field(&self, ui: &mut Surface, area: Rect, text: &str, index: usize) {
        caption(ui, area, text);
        widgets::field(ui, area, index);
    }

    fn draw_hotkey(&self, ui: &mut Surface, shared: &Shared, area: Rect) {
        caption(ui, area, "단축키");
        widgets::hotkey_field(ui, shared, area, &self.draft.hotkey, Slot::Item);
    }

    /// 이미 쓰는 그룹을 눌러서 고를 수 있게 한다. 한 줄에 들어가는 만큼만 보여 준다.
    fn draw_groups(&self, ui: &mut Surface, y: f32, width: f32) {
        let theme = ui.theme;
        let mut x = 16.0;
        for (kind, name) in &self.groups {
            if *kind != self.draft.kind {
                continue;
            }
            let size = ui.canvas.text_width(name, Font::Small) + 20.0;
            if x + size > width - 16.0 {
                break;
            }
            let area = rect(x, y, size, 24.0);
            let color = if *name == self.draft.group.trim() {
                theme.accent
            } else {
                theme.line
            };
            ui.hot(area, 12.0, Action::Group(name.clone()), false);
            ui.canvas.border(area, 12.0, 1.0, color);
            ui.canvas
                .text(name, Font::Small, area, theme.ink, Align::Center);
            x += size + 6.0;
        }
    }

    fn openers(&self) -> (&'static str, Vec<(&'static str, bool, Action)>) {
        if self.draft.kind == Kind::Folder {
            let items = [
                ("탐색기", OpenWith::Explorer),
                ("VS Code", OpenWith::VsCode),
                ("터미널", OpenWith::Terminal),
                ("저장소 표", OpenWith::Repos),
            ];
            let items = items.map(|(text, value)| {
                (text, self.draft.open_with == value, Action::OpenWith(value))
            });
            ("여는 방법", items.into())
        } else {
            let items = [
                ("기본 브라우저", Browser::Default),
                ("Chrome", Browser::Chrome),
                ("Edge", Browser::Edge),
            ];
            let items = items
                .map(|(text, value)| (text, self.draft.browser == value, Action::Browser(value)));
            ("여는 브라우저", items.into())
        }
    }
}

/// 칸 위의 이름표.
pub fn caption(ui: &Surface, area: Rect, text: &str) {
    let area = rect(area.left, area.top - 22.0, area.right - area.left, 20.0);
    ui.canvas
        .text(text, Font::Note, area, ui.theme.ink, Align::Left);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 바꾼_내용이_있을_때만_나가기_전에_묻는다() {
        let mut form = FormPage::new(Draft::new(Kind::App, String::new()), "", &[]);
        assert!(!form.dirty());
        form.draft.kind = Kind::Site;
        assert!(!form.dirty());
        form.set_field(NAME, "이름".into());
        assert!(form.dirty());
        form.set_field(NAME, String::new());
        assert!(!form.dirty());
    }

    #[test]
    fn 낮은_창에서도_모든_칸이_아래쪽_단추_위에_있다() {
        // 1080p 모니터의 배율 100%(최소 크기)와 200%.
        for height in [584.0, 484.0] {
            for kind in [Kind::App, Kind::Folder, Kind::Site] {
                for id in [None, Some("a".to_string())] {
                    let mut form = FormPage::new(Draft::new(kind, String::new()), "", &[]);
                    form.draft.id = id;
                    let layout = form.layout(380.0, height, 80.0);
                    let (top, step) = layout.checks;
                    let bottom = layout.hotkey.bottom.max(top + step * 3.0);
                    assert!(bottom <= height - 57.0 + 2.0, "{kind:?} {height} {bottom}");
                    let lines = [layout.target, layout.name, layout.group];
                    for pair in lines.windows(2) {
                        // 이름표가 들어갈 자리.
                        assert!(pair[1].top - pair[0].bottom >= 20.0);
                    }
                }
            }
        }
    }
}
