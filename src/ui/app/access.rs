//! 화면 읽기 프로그램에 창의 내용을 알려 준다(UI Automation).
//!
//! 화면을 직접 그리므로 Windows는 단추와 목록이 있는지 모른다. 그릴 때 기록한 누름 영역(`hits`)을
//! 요소로 보여 준다. 입력 칸은 Windows 컨트롤이라 이름만 붙인다.

// match에서 쓰는 Windows 상수의 이름이 Rust 관례와 다르다.
#![allow(non_upper_case_globals)]

use std::hash::{DefaultHasher, Hash, Hasher};

use hossam_app_manager::{
    autostart::Registered,
    catalog::Kind,
    connect::State,
    model::{Browser, OpenWith, Permit, UpdateCheck},
    sync::Mode,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, POINT, WPARAM},
        Graphics::Gdi::ScreenToClient,
        System::{
            Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, SAFEARRAY},
            Ole::{SafeArrayCreateVector, SafeArrayPutElement},
            Variant::{VARIANT, VT_I4},
        },
        UI::{
            Accessibility::*,
            WindowsAndMessaging::{CHILDID_SELF, OBJID_CLIENT},
        },
    },
    core::{BSTR, Error, HSTRING, IUnknown, Interface, Result, implement},
};
use windows_core::IUnknownImpl;

use super::{Action, App, Event, Slot, handles, redraw, to_screen, with};
use crate::ui::{
    canvas::scale,
    feedback_page::{BODY, TITLE},
    form_page::{ARGS, GROUP, NAME, SOURCE, TARGET},
    panel::Page,
};

enum Role {
    Button,
    Item,
    Check(bool),
}

/// "해당하는 것이 없음"을 나타낸다. 성공이지만 값이 비어 있다.
fn none<T>() -> Result<T> {
    Err(Error::empty())
}

pub fn get_object(window: HWND, wparam: WPARAM, lparam: LPARAM) -> Option<LRESULT> {
    if lparam.0 as i32 != UiaRootObjectId {
        return None;
    }
    let root: IRawElementProviderSimple = Root {
        window: window.0 as isize,
    }
    .into();
    // SAFETY: WM_GETOBJECT로 받은 인자를 그대로 넘긴다.
    Some(unsafe { UiaReturnRawElementProvider(window, wparam, lparam, &root) })
}

/// 키보드로 고른 자리가 바뀌었다.
pub fn focus_changed(window: HWND) {
    // SAFETY: 조회만 한다.
    if !unsafe { UiaClientsAreListening() }.as_bool() {
        return;
    }
    let focus = with(|app| app.surface(window).focus.clone()).flatten();
    if let Some(action) = focus.filter(|action| !matches!(action, Action::Field(_))) {
        let node: IRawElementProviderSimple = Node {
            window: window.0 as isize,
            action,
        }
        .into();
        // SAFETY: 이 스레드의 창에 있는 요소다.
        let _ = unsafe { UiaRaiseAutomationEvent(&node, UIA_AutomationFocusChangedEventId) };
    }
}

/// 화면에만 나타나는 소식을 소리로도 알린다.
pub fn announce(text: &str) {
    if let Some((window, ..)) = handles() {
        announce_on(window, text);
    }
}

pub fn announce_on(window: HWND, text: &str) {
    // SAFETY: 이 스레드의 창이고 문자열은 호출이 끝날 때까지 살아 있다.
    unsafe {
        if text.is_empty() || !UiaClientsAreListening().as_bool() {
            return;
        }
        let root: IRawElementProviderSimple = Root {
            window: window.0 as isize,
        }
        .into();
        let _ = UiaRaiseNotificationEvent(
            &root,
            NotificationKind_Other,
            NotificationProcessing_ImportantMostRecent,
            &BSTR::from(text),
            &BSTR::from("HossamAppManager"),
        );
    }
}

/// 입력 칸의 이름. 그린 이름표와 컨트롤이 이어져 있지 않아 따로 알려 준다.
pub fn name_edits() {
    let Some((edits, kind)) = with(|app| {
        let kind = app.panel.form.as_ref().map(|form| form.draft.kind);
        (app.edits, kind)
    }) else {
        return;
    };
    let target = match kind {
        Some(Kind::Folder) => "폴더 위치",
        Some(Kind::Site) => "주소",
        _ => "실행 파일",
    };
    let mut names = [""; super::EDITS];
    names[0] = "앱, 폴더, 사이트 검색";
    names[TARGET] = target;
    names[NAME] = "이름";
    names[ARGS] = "실행 인자";
    names[GROUP] = "그룹";
    names[SOURCE] = "업데이트 출처";
    names[TITLE] = "제목";
    names[BODY] = "내용";
    // SAFETY: COM을 켠 화면 스레드이고 문자열은 호출이 끝날 때까지 살아 있다.
    unsafe {
        let service: Result<IAccPropServices> =
            CoCreateInstance(&CAccPropServices, None, CLSCTX_INPROC_SERVER);
        let Ok(service) = service else { return };
        for (edit, name) in edits.into_iter().zip(names) {
            let _ = service.SetHwndPropStr(
                edit,
                OBJID_CLIENT.0 as u32,
                CHILDID_SELF,
                PROPID_ACC_NAME,
                &HSTRING::from(name),
            );
        }
    }
}

/// 요소들. 같은 일을 하는 단추가 둘이면 하나만 보여 준다.
fn children(window: HWND) -> Vec<Action> {
    with(|app| {
        let mut actions: Vec<Action> = Vec::new();
        for hit in &app.surface(window).hits {
            if !matches!(hit.action, Action::Field(_)) && !actions.contains(&hit.action) {
                actions.push(hit.action.clone());
            }
        }
        actions
    })
    .unwrap_or_default()
}

fn describe(app: &App, action: &Action) -> (String, Role) {
    let button = |text: &str| (text.to_string(), Role::Button);
    // 여러 값 가운데 고른 값은 이름으로 알린다.
    let chosen = |text: String, on: bool| {
        let text = if on { text + ", 선택됨" } else { text };
        (text, Role::Button)
    };
    let draft = app.panel.form.as_ref().map(|form| &form.draft);
    let backup = &app.panel.backup;
    let settings = &app.shared.config.settings;
    let count = |kind: Kind| app.shared.list.iter().filter(|x| x.kind == kind).count();
    match action {
        Action::Open { id, .. } => {
            let Some(entry) = app.shared.list.iter().find(|entry| entry.id == *id) else {
                return button("");
            };
            let mut name = entry.name.clone();
            if app.shared.missing.contains(id) {
                name += ", 대상 없음";
            }
            let detail = entry.detail();
            if !detail.is_empty() {
                name = format!("{name}, {detail}");
            }
            (name, Role::Item)
        }
        Action::Tab(kind) => {
            let text = match kind {
                Kind::App => "앱",
                Kind::Folder => "폴더",
                Kind::Site => "사이트",
            };
            let text = format!("{text} {}개", count(*kind));
            chosen(text, app.panel.tab == *kind)
        }
        Action::FormKind(kind) => {
            let text = match kind {
                Kind::App => "앱",
                Kind::Folder => "폴더",
                Kind::Site => "사이트",
            };
            chosen(text.into(), draft.is_some_and(|x| x.kind == *kind))
        }
        Action::OpenWith(value) => {
            let text = match value {
                OpenWith::Explorer => "파일 탐색기로 열기",
                OpenWith::VsCode => "VS Code로 열기",
                OpenWith::Terminal => "터미널로 열기",
                OpenWith::Repos => "저장소 표로 열기",
            };
            chosen(text.into(), draft.is_some_and(|x| x.open_with == *value))
        }
        Action::Browser(value) => {
            let text = match value {
                Browser::Default => "기본 브라우저로 열기",
                Browser::Chrome => "Chrome으로 열기",
                Browser::Edge => "Edge로 열기",
            };
            chosen(text.into(), draft.is_some_and(|x| x.browser == *value))
        }
        Action::Group(name) => {
            let on = draft.is_some_and(|x| x.group.trim() == name);
            chosen(format!("{name} 그룹"), on)
        }
        Action::Source(index) => {
            let page = &app.panel.import;
            // 목록이 그사이 바뀌었을 수 있다.
            let Some(source) = page.sources.get(*index) else {
                return button("");
            };
            let text = format!("{}, {}", source.browser, source.profile);
            chosen(text, page.source == *index)
        }
        Action::Pick(index) => {
            let page = &app.panel.import;
            let Some(folder) = page.folders().get(*index) else {
                return button("");
            };
            let text = format!("{}, 사이트 {}개", folder.name, folder.sites.len());
            (text, Role::Check(page.is_picked(*index)))
        }
        Action::Capture(slot) => {
            let (title, text) = match slot {
                Slot::Panel => ("창 열기 단축키", settings.panel_hotkey.as_deref()),
                Slot::Menu => ("트레이 메뉴 열기 단축키", settings.menu_hotkey.as_deref()),
                Slot::Item => ("단축키", draft.map(|x| &*x.hotkey)),
            };
            let text = text.filter(|text| !text.is_empty()).unwrap_or("없음");
            let note = if app.shared.capturing == Some(*slot) {
                ", 키를 누르세요"
            } else if app.shared.blocked.contains(text) {
                ", 다른 프로그램이 쓰고 있음"
            } else {
                ""
            };
            (format!("{title}, {text}{note}"), Role::Button)
        }
        Action::Format(zip) => {
            let text = if *zip {
                "ZIP 파일"
            } else {
                "실행하면 풀리는 exe"
            };
            chosen(text.into(), backup.zip == *zip)
        }
        Action::ToggleVscode => ("VS Code 설정과 확장".into(), Role::Check(backup.vscode)),
        Action::ToggleSsh => (
            "SSH 개인 키, 넣으면 남에게 주면 안 됩니다".into(),
            Role::Check(backup.ssh),
        ),
        Action::ToggleAutoRun => (
            "이 프로그램을 켤 때 함께 실행".into(),
            Role::Check(draft.is_some_and(|x| x.run_on_startup)),
        ),
        Action::ToggleHidden => (
            "트레이 메뉴에서 숨기기".into(),
            Role::Check(draft.is_some_and(|x| x.hide_from_tray)),
        ),
        Action::ToggleLogin => (
            "Windows에 로그인할 때 켜기".into(),
            Role::Check(app.panel.settings.login == Registered::Yes),
        ),
        Action::ToggleShowPanel => (
            "켤 때 창 열기".into(),
            Role::Check(settings.show_panel_on_startup),
        ),
        Action::ToggleDaily => (
            "하루에 한 번 새 버전 확인하기".into(),
            Role::Check(settings.update_check == UpdateCheck::Daily),
        ),
        Action::ToggleUpdateOnStartup => (
            "켤 때 모두 업데이트하기".into(),
            Role::Check(settings.update_on_startup),
        ),
        Action::ToggleAutoUpdate => (
            "새 버전이 나오면 묻지 않고 설치".into(),
            Role::Check(draft.is_some_and(|x| x.auto_update)),
        ),
        Action::PickUpdate(id) => {
            let page = &app.panel.updates;
            let on = page.is_picked(&app.shared.state, id);
            (page.describe(id), Role::Check(on))
        }
        Action::CloseAndUpdate(id) => {
            let text = app.panel.updates.describe(id);
            (format!("닫고 업데이트, {text}"), Role::Button)
        }
        Action::OpenPage(id) => {
            let text = app.panel.updates.describe(id);
            (format!("공식 페이지 열기, {text}"), Role::Button)
        }
        Action::Repo(index) => (app.panel.repos.describe(*index), Role::Item),
        Action::OpenRepo(_, way) => button(match way {
            OpenWith::VsCode => "VS Code로 열기",
            OpenWith::Terminal => "터미널로 열기",
            _ => "탐색기로 열기",
        }),
        Action::ShowUpdates => button("업데이트"),
        Action::CheckUpdates => button("새 버전 다시 확인"),
        Action::StartUpdate => {
            let count = app.panel.updates.picked(&app.shared.state).len();
            (format!("{count}개 업데이트"), Role::Button)
        }
        Action::StopUpdate => button("업데이트 중지"),
        Action::ShowRepos(_) => button("저장소 표 보기"),
        Action::Fetch => button("원격 확인"),
        Action::Sync => button("모두 동기화"),
        Action::SyncRepo(_, Mode::Sync) => button("동기화"),
        Action::SyncRepo(_, Mode::Pull) => button("받기만"),
        Action::StopSync => button("동기화 중지"),
        Action::OpenRepoPage(_) => button("웹 페이지 열기"),
        Action::Answer(true) => button(app.ask.ask.as_ref().map_or("", |ask| ask.yes)),
        Action::Answer(false) => button("거부"),
        Action::DismissAsk => button("거부하고 닫기"),
        Action::Remember => {
            let ask = app.ask.ask.as_ref();
            let (text, on) = ask.and_then(|x| x.remember.clone()).unwrap_or_default();
            (text, Role::Check(on))
        }
        Action::ShowAi => button("AI 제어"),
        Action::ToggleAi => ("AI 제어 켜기".into(), Role::Check(settings.ai.enabled)),
        Action::Permit(task, permit) => {
            let text = match permit {
                Permit::Allow => "허용",
                Permit::Ask => "묻기",
                Permit::Deny => "거부",
            };
            let on = task.permit(&settings.ai) == *permit;
            chosen(format!("{} {text}", task.title()), on)
        }
        Action::ConnectAi(client) => {
            let elsewhere = (*client, State::Elsewhere);
            let links = app.panel.ai.links.as_deref().unwrap_or_default();
            let text = if links.contains(&elsewhere) {
                "등록 바꾸기, 다른 폴더의 앱이 등록되어 있습니다"
            } else {
                "등록"
            };
            (format!("{} {text}", client.title()), Role::Button)
        }
        Action::DisconnectAi(client) => (format!("{}에서 해제", client.title()), Role::Button),
        Action::CopyAiConfig => button("그 밖의 AI 프로그램, 설정 복사"),
        Action::ShowAiLog => button("AI 요청 기록 보기"),
        Action::ClearAiLog => button("기록 지우기"),
        Action::ShowHelp => button("도움말"),
        Action::ShowFeedback => button("불편한 점 보내기"),
        Action::SendFeedback(again) => button(if *again { "다시 보내기" } else { "전송" }),
        Action::StopFeedback | Action::KeepFeedback => button("취소"),
        Action::ClearFeedback => button("등록됐으니 글 지우기"),
        Action::CopyCode => {
            let code = app.panel.feedback.code().map_or("", |code| &code.user_code);
            (format!("코드 {code} 복사"), Role::Button)
        }
        Action::OpenGithub(url) => {
            let page = &app.panel.feedback;
            let link = page.link.as_ref().filter(|link| link.url == *url);
            button(match link {
                Some(link) => &link.text,
                None if page.code().is_some() => "브라우저 다시 열기",
                None => "이슈 목록 보기",
            })
        }
        Action::SignOut => button("로그아웃"),
        Action::Add(kind) => button(match kind {
            Kind::App => "앱 추가",
            Kind::Folder => "폴더 추가",
            Kind::Site => "사이트 추가",
        }),
        Action::Submenu(kind) => button(match kind {
            Some(Kind::Folder) => "폴더 목록",
            Some(_) => "사이트 목록",
            None => "뒤로",
        }),
        Action::Shift(_, delta) => button(if *delta < 0 {
            "위로 옮기기"
        } else {
            "아래로 옮기기"
        }),
        Action::Save => button(if draft.is_some_and(|x| x.id.is_some()) {
            "저장"
        } else {
            "추가"
        }),
        Action::PickAll => button(if app.panel.import.all() {
            "모두 풀기"
        } else {
            "모두 고르기"
        }),
        Action::RunAsAdmin(_) => button("관리자 권한으로 실행"),
        Action::OpenLocation(_) => button("파일 위치 열기"),
        Action::CopyTarget(_) => button("경로나 주소 복사"),
        Action::ShowPanel => button("창 열기"),
        Action::Minimize => button("최소화"),
        Action::Close => button("닫기"),
        Action::Quit => button("종료"),
        Action::ShowBackup => button("폴더 백업"),
        Action::Back => button("뒤로"),
        Action::PickOutput => button("저장할 곳 바꾸기"),
        Action::StartBackup => button("백업 시작"),
        Action::StopBackup => button("백업 중지"),
        Action::RevealBackup => button("백업 폴더 열기"),
        Action::Edit(_) => button("편집"),
        Action::Delete(_) => button("삭제"),
        Action::Pin(_) => button("자주 쓰는 앱에 등록"),
        Action::Unpin(_) => button("자주 쓰는 앱에서 빼기"),
        Action::ToggleLine(_) => button("아래 구분선 넣기나 빼기"),
        Action::Field(_) => button(""),
        Action::Browse => button("찾아보기"),
        Action::ShowImport | Action::Import => button("가져오기"),
        Action::ShowSettings => button("설정"),
        Action::OpenData => button("데이터 폴더 열기"),
    }
}

// Agile을 끄면 다른 프로그램의 요청이 화면 스레드로 넘어와서 처리된다.
// 그래도 Send와 Sync를 요구하므로 창은 정수로 담는다.

/// 창 하나.
#[implement(
    Agile = false,
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IRawElementProviderFragmentRoot
)]
struct Root {
    window: isize,
}

/// 창 안의 누를 수 있는 자리 하나.
#[implement(
    Agile = false,
    IRawElementProviderSimple,
    IRawElementProviderFragment,
    IInvokeProvider,
    IToggleProvider
)]
struct Node {
    window: isize,
    action: Action,
}

const OPTIONS: ProviderOptions =
    ProviderOptions(ProviderOptions_ServerSideProvider.0 | ProviderOptions_UseComThreading.0);

impl Root {
    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    fn child(&self, action: Option<&Action>) -> Result<IRawElementProviderFragment> {
        match action {
            Some(action) => Ok(Node {
                window: self.window,
                action: action.clone(),
            }
            .into()),
            None => none(),
        }
    }
}

impl IRawElementProviderSimple_Impl for Root_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }

    fn GetPatternProvider(&self, _: UIA_PATTERN_ID) -> Result<IUnknown> {
        none()
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        if property != UIA_NamePropertyId {
            return Ok(VARIANT::default());
        }
        let name = with(|app| {
            if self.hwnd() == app.menu.ui.hwnd {
                "Hossam App Manager 메뉴".to_string()
            } else if self.hwnd() == app.ask.ui.hwnd {
                let ask = app.ask.ask.as_ref();
                let text = ask.map(|ask| format!("AI 요청, {}, {}", ask.title, ask.note));
                text.unwrap_or_default()
            } else if app.panel.page == Page::Main {
                app.panel.title().into()
            } else {
                format!("Hossam App Manager, {}", app.panel.title())
            }
        });
        Ok(VARIANT::from(&*name.unwrap_or_default()))
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        // SAFETY: 이 스레드의 창이다.
        unsafe { UiaHostProviderFromHwnd(self.hwnd()) }
    }
}

impl IRawElementProviderFragment_Impl for Root_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        let children = children(self.hwnd());
        match direction {
            NavigateDirection_FirstChild => self.child(children.first()),
            NavigateDirection_LastChild => self.child(children.last()),
            _ => none(),
        }
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // 창의 번호는 Windows가 붙인다.
        Ok(std::ptr::null_mut())
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        // 창의 자리도 Windows가 안다.
        Ok(UiaRect::default())
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            window: self.window,
        }
        .into())
    }
}

impl IRawElementProviderFragmentRoot_Impl for Root_Impl {
    fn ElementProviderFromPoint(&self, x: f64, y: f64) -> Result<IRawElementProviderFragment> {
        let mut at = POINT {
            x: x as i32,
            y: y as i32,
        };
        // SAFETY: 이 스레드의 창이다.
        let _ = unsafe { ScreenToClient(self.hwnd(), &mut at) };
        let factor = scale(self.hwnd());
        let action = with(|app| {
            let ui = app.surface(self.hwnd());
            ui.at(at.x as f32 / factor, at.y as f32 / factor).cloned()
        });
        self.child(action.flatten().as_ref())
    }

    fn GetFocus(&self) -> Result<IRawElementProviderFragment> {
        let focus = with(|app| app.surface(self.hwnd()).focus.clone()).flatten();
        let focus = focus.filter(|action| !matches!(action, Action::Field(_)));
        self.child(focus.as_ref())
    }
}

impl Node {
    fn hwnd(&self) -> HWND {
        HWND(self.window as *mut _)
    }

    fn role(&self) -> Role {
        with(|app| describe(app, &self.action).1).unwrap_or(Role::Button)
    }

    fn provider(&self, action: Option<&Action>) -> Result<IRawElementProviderFragment> {
        Root {
            window: self.window,
        }
        .child(action)
    }

    /// 화면을 바꾸거나 알림 창을 띄울 수 있어 부른 쪽을 기다리게 하지 않고 나중에 처리한다.
    fn press(&self) {
        with(|app| app.notifier.send(Event::Press(self.action.clone())));
    }
}

impl IRawElementProviderSimple_Impl for Node_Impl {
    fn ProviderOptions(&self) -> Result<ProviderOptions> {
        Ok(OPTIONS)
    }

    fn GetPatternProvider(&self, pattern: UIA_PATTERN_ID) -> Result<IUnknown> {
        match (self.role(), pattern) {
            (Role::Check(_), UIA_TogglePatternId) => self.to_interface::<IToggleProvider>().cast(),
            (Role::Button | Role::Item, UIA_InvokePatternId) => {
                self.to_interface::<IInvokeProvider>().cast()
            }
            _ => none(),
        }
    }

    fn GetPropertyValue(&self, property: UIA_PROPERTY_ID) -> Result<VARIANT> {
        let found = with(|app| {
            let focused = app.surface(self.hwnd()).focus.as_ref() == Some(&self.action);
            let (name, role) = describe(app, &self.action);
            (name, role, focused)
        });
        let Some((name, role, focused)) = found else {
            return Ok(VARIANT::default());
        };
        Ok(match property {
            UIA_NamePropertyId => VARIANT::from(&*name),
            UIA_ControlTypePropertyId => VARIANT::from(
                match role {
                    Role::Button => UIA_ButtonControlTypeId,
                    Role::Item => UIA_ListItemControlTypeId,
                    Role::Check(_) => UIA_CheckBoxControlTypeId,
                }
                .0,
            ),
            UIA_IsControlElementPropertyId
            | UIA_IsContentElementPropertyId
            | UIA_IsKeyboardFocusablePropertyId => VARIANT::from(true),
            UIA_HasKeyboardFocusPropertyId => VARIANT::from(focused),
            _ => VARIANT::default(),
        })
    }

    fn HostRawElementProvider(&self) -> Result<IRawElementProviderSimple> {
        none()
    }
}

impl IRawElementProviderFragment_Impl for Node_Impl {
    fn Navigate(&self, direction: NavigateDirection) -> Result<IRawElementProviderFragment> {
        if direction == NavigateDirection_Parent {
            return Ok(Root {
                window: self.window,
            }
            .into());
        }
        let children = children(self.hwnd());
        let index = children.iter().position(|action| *action == self.action);
        let other = match direction {
            NavigateDirection_NextSibling => index.map(|index| index + 1),
            NavigateDirection_PreviousSibling => index.and_then(|index| index.checked_sub(1)),
            _ => None,
        };
        self.provider(other.and_then(|index| children.get(index)))
    }

    fn GetRuntimeId(&self) -> Result<*mut SAFEARRAY> {
        // 다시 그려도 같은 자리는 같은 번호가 나와야 한다.
        let mut hasher = DefaultHasher::new();
        format!("{:?}", self.action).hash(&mut hasher);
        let id = [UiaAppendRuntimeId as i32, hasher.finish() as i32];
        // SAFETY: 배열의 크기만큼만 넣고, 받은 쪽이 배열을 지운다.
        unsafe {
            let array = SafeArrayCreateVector(VT_I4, 0, id.len() as u32);
            for (index, value) in id.iter().enumerate() {
                SafeArrayPutElement(array, &(index as i32), (&raw const *value).cast())?;
            }
            Ok(array)
        }
    }

    fn BoundingRectangle(&self) -> Result<UiaRect> {
        let area = with(|app| {
            let ui = app.surface(self.hwnd());
            let hit = ui.hits.iter().find(|hit| hit.action == self.action);
            hit.map(|hit| hit.area)
        });
        let Some(area) = area.flatten() else {
            return Ok(UiaRect::default());
        };
        let factor = scale(self.hwnd());
        let (left, top) = ((area.left * factor) as i32, (area.top * factor) as i32);
        let at = to_screen(self.hwnd(), left, top);
        Ok(UiaRect {
            left: at.x.into(),
            top: at.y.into(),
            width: ((area.right - area.left) * factor).into(),
            height: ((area.bottom - area.top) * factor).into(),
        })
    }

    fn GetEmbeddedFragmentRoots(&self) -> Result<*mut SAFEARRAY> {
        Ok(std::ptr::null_mut())
    }

    fn SetFocus(&self) -> Result<()> {
        with(|app| app.surface(self.hwnd()).focus = Some(self.action.clone()));
        redraw(self.hwnd());
        Ok(())
    }

    fn FragmentRoot(&self) -> Result<IRawElementProviderFragmentRoot> {
        Ok(Root {
            window: self.window,
        }
        .into())
    }
}

impl IInvokeProvider_Impl for Node_Impl {
    fn Invoke(&self) -> Result<()> {
        self.press();
        Ok(())
    }
}

impl IToggleProvider_Impl for Node_Impl {
    fn Toggle(&self) -> Result<()> {
        self.press();
        Ok(())
    }

    fn ToggleState(&self) -> Result<ToggleState> {
        Ok(match self.role() {
            Role::Check(true) => ToggleState_On,
            _ => ToggleState_Off,
        })
    }
}
