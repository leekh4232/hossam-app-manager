//! 창과 트레이 아이콘을 만들고 Windows 메시지를 나눠 준다.
//!
//! 화면 상태는 모두 `APP` 하나에 있다. Windows 함수 가운데에는 끝나기 전에 같은 스레드로
//! 메시지를 다시 보내는 것이 많다(창 숨기기, 알림 창 등). 그래서 `with`로 상태를 빌린 동안에는
//! 그런 함수를 부르지 않고, 빌림이 끝난 뒤 `perform`에서 부른다.

mod access;
mod ai;
mod drag;
mod feedback;
mod manage;
mod updates;

use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::{Path, PathBuf},
    rc::Rc,
    sync::mpsc::{Receiver, Sender, channel},
    time::{Duration, Instant},
};

use anyhow::{Context, Result};
use hossam_app_manager::{
    ai::Task,
    backup::Report,
    catalog::{self, Entry, Kind},
    connect::{Client, State as Link},
    edit::Draft,
    exe,
    feedback::TITLE_MAX,
    hotkey::Command,
    launch,
    model::{Browser, Config, OpenWith, Permit, State},
    paths, selfupdate,
    store::Store,
    sync::Mode,
    update::Checked,
};
use windows::{
    Win32::{
        Foundation::{
            COLORREF, CloseHandle, ERROR_ALREADY_EXISTS, GetLastError, HANDLE, HINSTANCE, HWND,
            LPARAM, LRESULT, POINT, RECT, WPARAM,
        },
        Graphics::{
            Dwm::{
                DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
                DwmSetWindowAttribute,
            },
            Gdi::{
                ClientToScreen, CreateFontW, CreateSolidBrush, DEFAULT_CHARSET, DeleteObject,
                FW_NORMAL, GetDC, GetMonitorInfoW, HBRUSH, HDC, HFONT, InvalidateRect,
                MONITOR_DEFAULTTONEAREST, MONITOR_DEFAULTTONULL, MONITORINFO, MonitorFromPoint,
                MonitorFromRect, ReleaseDC, ScreenToClient, SelectObject, SetBkColor, SetBkMode,
                SetTextColor, TRANSPARENT, TextOutW, ValidateRect,
            },
        },
        System::{
            Com::{COINIT_APARTMENTTHREADED, CoInitializeEx},
            DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData},
            LibraryLoader::GetModuleHandleW,
            Memory::{GMEM_MOVEABLE, GlobalAlloc, GlobalLock, GlobalUnlock},
            Ole::CF_UNICODETEXT,
            Threading::CreateMutexW,
        },
        UI::{
            Controls::{EM_SETLIMITTEXT, SetWindowTheme, WM_MOUSELEAVE},
            HiDpi::{AdjustWindowRectExForDpi, GetDpiForSystem, GetSystemMetricsForDpi},
            Input::KeyboardAndMouse::{
                GetKeyState, ReleaseCapture, SetCapture, SetFocus, TME_LEAVE, TRACKMOUSEEVENT,
                TrackMouseEvent, VIRTUAL_KEY, VK_APPS, VK_DELETE, VK_DOWN, VK_ESCAPE, VK_F2,
                VK_LEFT, VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
            },
            Shell::{
                DefSubclassProc, DragAcceptFiles, HDROP, NIF_ICON, NIF_INFO, NIF_MESSAGE,
                NIF_SHOWTIP, NIF_TIP, NIIF_INFO, NIIF_WARNING, NIM_ADD, NIM_DELETE, NIM_MODIFY,
                NIM_SETVERSION, NIN_BALLOONUSERCLICK, NIN_SELECT, NOTIFY_ICON_MESSAGE,
                NOTIFYICON_VERSION_4, NOTIFYICONDATAW, SetWindowSubclass, Shell_NotifyIconW,
            },
            WindowsAndMessaging::*,
        },
    },
    core::{PCWSTR, w},
};

use super::{
    ask_window::AskWindow,
    backup_page::BackupPage,
    canvas::{Gfx, scale},
    feedback_page,
    icons::{self, Pixels},
    menu::{Content, Menu},
    panel::{Page, Panel, TITLE_BUTTONS, TITLE_HEIGHT},
    repos_page::{Load, News},
    settings_page::SettingsPage,
    surface::Surface,
    theme::Theme,
    updates_page::{Outcome, UpdatesPage},
};
use crate::dialog;

/// build.rs가 exe에 넣은 아이콘의 번호. Windows는 작은 번호를 이름 대신 받는다.
const ICON_ID: PCWSTR = PCWSTR(std::ptr::without_provenance(1));
/// 이 프로그램 자신의 아이콘을 담는 이름. 항목의 id에는 '*'가 들어갈 수 없다.
pub const EXE_ICON: &str = selfupdate::ID;

const PANEL_CLASS: PCWSTR = w!("HossamAppManager.Panel");
const MENU_CLASS: PCWSTR = w!("HossamAppManager.Menu");
const ASK_CLASS: PCWSTR = w!("HossamAppManager.Ask");
const PANEL_STYLE: WINDOW_STYLE = WINDOW_STYLE(
    WS_POPUP.0
        | WS_CAPTION.0
        | WS_THICKFRAME.0
        | WS_SYSMENU.0
        | WS_MINIMIZEBOX.0
        | WS_CLIPCHILDREN.0,
);
const PANEL_SIZE: (f32, f32) = (420.0, 700.0);
const PANEL_MIN: (f32, f32) = (380.0, 592.0);
/// 검색 칸 하나, 편집 화면의 칸 다섯 개, 「불편한 점 보내기」의 칸 두 개.
const EDITS: usize = 8;

/// 키보드로 트레이 아이콘을 골랐을 때의 알림(shellapi.h).
const NIN_KEYSELECT: u32 = NIN_SELECT | 1;
/// 왼쪽 단추를 누르고 있다(winuser.h).
const MK_LBUTTON: usize = 1;

/// 도움말로 여는 사용법 페이지.
const HELP_PAGE: &str = "https://hossam.kr/apps/hossam-app-manager/manual.html";

/// 1번은 업데이트 확인, 2번은 끌기가 쓴다.
const RETRY_TRAY: usize = 3;
const REBIND: usize = 4;

/// 다른 스레드가 보낸 `Event`가 있다.
const WM_WAKE: u32 = WM_APP + 1;
const WM_TRAY: u32 = WM_APP + 2;
/// 두 번째로 실행된 프로그램이 보낸다. 주 창을 연다.
const WM_SHOW: u32 = WM_APP + 3;

#[derive(Debug, Clone, PartialEq)]
pub enum Action {
    /// `tile`은 같은 앱이 "자주 쓰는 앱"에도 있을 때 둘을 구분한다.
    Open {
        id: String,
        tile: bool,
    },
    RunAsAdmin(String),
    OpenLocation(String),
    CopyTarget(String),
    Tab(Kind),
    Submenu(Option<Kind>),
    ShowPanel,
    Minimize,
    Close,
    Quit,
    ShowBackup,
    Back,
    PickOutput,
    Format(bool),
    ToggleVscode,
    ToggleSsh,
    StartBackup,
    StopBackup,
    RevealBackup,
    Add(Kind),
    Edit(String),
    Delete(String),
    Shift(String, isize),
    ToggleLine(String),
    /// "자주 쓰는 앱"에 등록하거나 뺀다.
    Pin(String),
    Unpin(String),
    FormKind(Kind),
    /// 이 번호의 입력 칸.
    Field(usize),
    Browse,
    Group(String),
    OpenWith(OpenWith),
    Browser(Browser),
    ToggleAutoRun,
    ToggleHidden,
    Capture(Slot),
    Save,
    ShowImport,
    Source(usize),
    Pick(usize),
    PickAll,
    Import,
    ShowSettings,
    ToggleLogin,
    ToggleShowPanel,
    OpenData,
    ToggleDaily,
    ToggleUpdateOnStartup,
    ToggleAutoUpdate,
    ShowUpdates,
    CheckUpdates,
    PickUpdate(String),
    StartUpdate,
    StopUpdate,
    CloseAndUpdate(String),
    /// 앱의 공식 페이지.
    OpenPage(String),
    ShowRepos(String),
    Fetch,
    /// 저장소 표의 줄.
    Repo(usize),
    /// 표에 있는 저장소를 모두 동기화한다.
    Sync,
    /// 그사이 표가 바뀌어도 다른 저장소를 고치지 않게 위치로 가리킨다.
    SyncRepo(PathBuf, Mode),
    StopSync,
    OpenRepo(usize, OpenWith),
    OpenRepoPage(usize),
    /// AI의 요청을 허용하거나 거부한다.
    Answer(bool),
    /// 창을 닫아 거부한다.
    DismissAsk,
    /// 이 AI 프로그램을 끌 때까지 묻지 않는다.
    Remember,
    ShowAi,
    ToggleAi,
    Permit(Task, Permit),
    ConnectAi(Client),
    DisconnectAi(Client),
    CopyAiConfig,
    ShowAiLog,
    ClearAiLog,
    /// 사용법 페이지를 브라우저로 연다.
    ShowHelp,
    ShowFeedback,
    /// `true`면 이미 등록됐을 수 있는 글도 다시 보낸다.
    SendFeedback(bool),
    StopFeedback,
    /// 앞서 보낸 글이 등록됐으니 지운다.
    ClearFeedback,
    /// 다시 보낼지 묻는 것을 그만둔다.
    KeepFeedback,
    CopyCode,
    /// GitHub의 페이지.
    OpenGithub(String),
    SignOut,
}

/// 단축키를 정할 수 있는 자리.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Slot {
    Panel,
    Menu,
    /// 편집 중인 항목.
    Item,
}

pub enum Event {
    Icon {
        id: String,
        missing: bool,
        pixels: Option<Pixels>,
    },
    FolderSize(u64),
    BackupProgress(u64, u64, String),
    BackupDone(Result<Report, String>),
    /// 함께 실행한 앱의 id와 성공 여부.
    AutoRun(Vec<(String, bool)>),
    Checked(String, Result<Checked, String>),
    CheckDone,
    /// 앱의 id와 받은 크기, 전체 크기.
    Installing(String, u64, u64),
    Installed(String, Outcome),
    /// 다시 시작해서 바꿀 이 프로그램의 새 버전.
    InstallDone(Option<String>),
    Repos(usize, News),
    /// 저장소를 다 읽었으니 동기화할지 묻는다.
    AskSync(usize),
    SyncDone,
    /// AI의 요청이 왔다.
    Ask(Box<ai::Arrival>),
    /// AI가 답을 기다리지 않고 끊었다.
    AskGone(u64),
    AiDone(Box<ai::Job>, ai::Done),
    AiLinks(Vec<(Client, Link)>),
    /// 등록(`true`)이나 해제를 마쳤다.
    AiConnected(Client, bool, Result<()>),
    Feedback(feedback::News),
    /// 화면 읽기 프로그램에서 누른 동작.
    Press(Action),
}

/// 다른 스레드에서 화면 스레드로 소식을 보낸다.
#[derive(Clone)]
pub struct Notifier {
    sender: Sender<Event>,
    window: isize,
}

impl Notifier {
    pub fn send(&self, event: Event) {
        if self.sender.send(event).is_ok() {
            // SAFETY: 창이 이미 없어졌으면 오류만 돌려준다.
            let _ = unsafe {
                PostMessageW(
                    Some(HWND(self.window as *mut _)),
                    WM_WAKE,
                    WPARAM(0),
                    LPARAM(0),
                )
            };
        }
    }
}

/// 화면들이 함께 보는 자료.
pub struct Shared {
    pub config: Config,
    pub list: Vec<Entry>,
    pub state: State,
    pub icons: HashMap<String, Pixels>,
    pub missing: HashSet<String>,
    /// 다른 프로그램이 써서 등록하지 못한 단축키.
    pub blocked: HashSet<String>,
    /// 이 자리의 단축키로 쓸 키를 기다린다.
    pub capturing: Option<Slot>,
}

struct App {
    store: Store,
    shared: Shared,
    panel: Panel,
    menu: Menu,
    ask: AskWindow,
    ai: ai::Ai,
    edits: [HWND; EDITS],
    edit_font: HFONT,
    edit_brush: HBRUSH,
    notifier: Notifier,
    events: Receiver<Event>,
    icon: HICON,
    /// 등록한 단축키가 할 일.
    hotkeys: Vec<Command>,
    /// 마지막 트레이 알림을 누르면 할 일.
    clicked: Option<Action>,
    /// 고른 항목을 연달아 다시 눌렀다. 단추를 놓을 때 연다.
    twice: bool,
    /// 왼쪽 단추로 누르고 있는 항목과 누른 자리. 여기서 멀어지면 끌기가 된다.
    pressed: Option<(Action, POINT)>,
    /// 켤 때 하기로 한 업데이트가 남아 있다.
    update_all: bool,
    /// 이 프로그램의 새 버전을 묻지 않고 받는 중이다.
    update_self: bool,
    /// 화면을 닫은 뒤에 바꿀 이 프로그램의 새 버전.
    next: Option<Next>,
}

/// 이 프로그램을 바꿀 새 버전.
pub struct Next {
    pub version: String,
    /// 바꾼 뒤에 창을 연다.
    pub show: bool,
}

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
}

/// 화면 상태를 빌린다. 이미 빌린 동안 다시 불리면 `None`.
fn with<T>(f: impl FnOnce(&mut App) -> T) -> Option<T> {
    APP.with(|app| app.try_borrow_mut().ok()?.as_mut().map(f))
}

/// 프로그램이 한 번만 실행되게 한다. 살아 있는 동안 자리를 차지한다.
pub struct SingleInstance(HANDLE);

impl SingleInstance {
    /// 이미 실행 중이면 `None`을 돌려준다. `show`면 그쪽 창을 연다.
    pub fn claim(show: bool) -> Result<Option<Self>> {
        // SAFETY: 이름은 정적 문자열이고, 핸들은 Drop에서 닫는다.
        unsafe {
            let mutex = CreateMutexW(None, false, w!(r"Local\HossamAppManager"))?;
            let only = Self(mutex);
            if GetLastError() != ERROR_ALREADY_EXISTS {
                return Ok(Some(only));
            }
            if show && let Ok(window) = FindWindowW(PANEL_CLASS, None) {
                let _ = AllowSetForegroundWindow(ASFW_ANY);
                let _ = PostMessageW(Some(window), WM_SHOW, WPARAM(0), LPARAM(0));
            }
            Ok(None)
        }
    }
}

impl Drop for SingleInstance {
    fn drop(&mut self) {
        // SAFETY: claim()에서 받은 핸들이다.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Start {
    Normal,
    /// 창을 열지 않고 트레이에서 시작한다.
    Tray,
    /// 자체 업데이트로 막 바뀌었다. 창이 열려 있었으면 다시 연다.
    Updated {
        show: bool,
    },
}

/// 종료할 때까지 돌아오지 않는다. `auto_run`이면 함께 실행하기로 한 앱도 켠다.
/// 이 프로그램을 바꿀 새 버전을 받아 두고 끝났으면 그 버전을 돌려준다.
pub fn run(store: Store, exe: PathBuf, start: Start, auto_run: bool) -> Result<Option<Next>> {
    let config = store.load_config()?.unwrap_or_default();
    let (mut state, reset) = store.load_state()?;
    // 자체 업데이트를 마쳤으면 찾아 둔 새 버전이 지금 이 버전이다.
    let own = state.found.get(selfupdate::ID);
    if own.is_some_and(|release| !exe::newer(&release.version, env!("CARGO_PKG_VERSION"))) {
        state.found.remove(selfupdate::ID);
    }
    let show = match start {
        Start::Normal => config.settings.show_panel_on_startup,
        Start::Tray => false,
        Start::Updated { show } => show,
    };

    let updated = matches!(start, Start::Updated { .. });

    // SAFETY: 이 스레드에서만 창을 만들고 메시지를 처리한다. 넘기는 값은 호출이 끝날 때까지 살아 있다.
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance: HINSTANCE = GetModuleHandleW(None)?.into();
        register(instance)?;
        let panel = CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PANEL_CLASS,
            w!("Hossam App Manager"),
            PANEL_STYLE,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        let menu = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_TOPMOST,
            MENU_CLASS,
            w!("Hossam App Manager 메뉴"),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        // 포커스를 빼앗지 않고 뜨므로 작업 표시줄과 Alt+Tab으로 찾아갈 수 있게 한다.
        let ask = CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_APPWINDOW,
            ASK_CLASS,
            w!("AI 요청"),
            WS_POPUP | WS_SYSMENU,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(instance),
            None,
        )?;
        let mut edits = [HWND::default(); EDITS];
        for (index, edit) in edits.iter_mut().enumerate() {
            let style = if index == feedback_page::BODY {
                WS_VSCROLL | WINDOW_STYLE((ES_MULTILINE | ES_AUTOVSCROLL | ES_WANTRETURN) as u32)
            } else {
                WINDOW_STYLE(ES_AUTOHSCROLL as u32)
            };
            *edit = CreateWindowExW(
                WINDOW_EX_STYLE::default(),
                w!("EDIT"),
                None,
                WS_CHILD | style,
                0,
                0,
                0,
                0,
                Some(panel),
                None,
                Some(instance),
                None,
            )?;
            let _ = SetWindowSubclass(*edit, Some(edit_proc), index, 0);
        }
        let limit = Some(WPARAM(TITLE_MAX));
        SendMessageW(edits[feedback_page::TITLE], EM_SETLIMITTEXT, limit, None);
        DragAcceptFiles(panel, true);
        let corner = DWMWCP_ROUND;
        // Windows 10에는 없는 설정이라 실패해도 된다.
        for window in [menu, ask] {
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                (&raw const corner).cast(),
                size_of_val(&corner) as u32,
            );
        }

        let side = GetSystemMetricsForDpi(SM_CXSMICON, GetDpiForSystem());
        let icon = LoadImageW(
            Some(instance),
            ICON_ID,
            IMAGE_ICON,
            side,
            side,
            LR_DEFAULTCOLOR,
        )?;
        let (sender, events) = channel();
        let notifier = Notifier {
            sender,
            window: panel.0 as isize,
        };
        let gfx = Gfx::new()?;
        let theme = Theme::system();
        // 자체 업데이트로 다시 켜졌으면 다른 앱은 방금 업데이트했다.
        let update_all = config.settings.update_on_startup && !updated;
        let backup = BackupPage::new(store.base(), &exe);
        let updates = UpdatesPage::new(store.base());
        let app = App {
            shared: Shared {
                list: catalog::entries(&config),
                config,
                state,
                icons: HashMap::new(),
                missing: HashSet::new(),
                blocked: HashSet::new(),
                capturing: None,
            },
            panel: Panel::new(
                Rc::clone(&gfx),
                panel,
                theme,
                backup,
                SettingsPage::new(exe.clone()),
                updates,
            ),
            menu: Menu::new(Rc::clone(&gfx), menu, theme),
            ask: AskWindow::new(gfx, ask, theme),
            ai: ai::Ai::default(),
            store,
            edits,
            edit_font: HFONT::default(),
            edit_brush: HBRUSH::default(),
            notifier,
            events,
            icon: HICON(icon.0),
            hotkeys: Vec::new(),
            clicked: None,
            twice: false,
            pressed: None,
            update_self: false,
            update_all,
            next: None,
        };
        app.load_icons(&app.shared.list, vec![(EXE_ICON.into(), exe)]);
        APP.with(|slot| *slot.borrow_mut() = Some(app));

        dialog::set_owner(Some(panel));
        apply_theme();
        place_panel(panel);
        update_edit_font();
        sync_edits();
        access::name_edits();
        add_tray_icon();
        manage::bind_hotkeys();
        if updated {
            // 이전 버전이 끝날 때까지 단축키를 쥐고 있을 수 있다.
            SetTimer(Some(panel), REBIND, 3_000, None);
        } else {
            manage::report_blocked();
        }
        if show {
            show_panel();
        }
        if auto_run {
            manage::auto_run();
        }
        updates::start_timer();
        ai::start_server();
        if updated {
            selfupdate::ready();
            let title = concat!("버전 ", env!("CARGO_PKG_VERSION"), "로 바꿨습니다");
            let text = "문제가 있으면 소개 페이지에서 이전 버전을 받을 수 있습니다.";
            balloon(true, title, text, Action::ShowPanel);
        }
        if let Some(text) = reset {
            dialog::warning(false, &text);
        }
        let result = message_loop(panel, menu, &edits);
        tray(NIM_DELETE, |_| {});
        dialog::set_owner(None);
        let app = APP.with(|slot| slot.borrow_mut().take());
        // 이 프로그램을 바꾸는 동안 멈춘 창이 남거나 단축키를 쥐고 있지 않게 한다.
        for window in [ask, menu, panel] {
            let _ = DestroyWindow(window);
        }
        result.map(|()| {
            app.and_then(|mut app| {
                app.panel.feedback.stop(&app.store);
                app.next
            })
        })
    }
}

unsafe fn register(instance: HINSTANCE) -> Result<()> {
    for class_name in [PANEL_CLASS, MENU_CLASS, ASK_CLASS] {
        // SAFETY: 이름은 정적 문자열이다.
        unsafe {
            let class = WNDCLASSW {
                style: CS_DBLCLKS
                    | if class_name == PANEL_CLASS {
                        WNDCLASS_STYLES(0)
                    } else {
                        CS_DROPSHADOW
                    },
                lpfnWndProc: Some(if class_name == ASK_CLASS {
                    ai::ask_proc
                } else {
                    window_proc
                }),
                hInstance: instance,
                hIcon: LoadIconW(Some(instance), ICON_ID)?,
                hCursor: LoadCursorW(None, IDC_ARROW)?,
                lpszClassName: class_name,
                ..Default::default()
            };
            if RegisterClassW(&class) == 0 {
                return Err(windows::core::Error::from_thread())
                    .context("창을 준비하지 못했습니다");
            }
        }
    }
    Ok(())
}

unsafe fn message_loop(panel: HWND, menu: HWND, edits: &[HWND]) -> Result<()> {
    let mut message = MSG::default();
    loop {
        // SAFETY: 메시지 구조체는 이 함수가 갖고 있다.
        unsafe {
            // GetMessageW는 종료면 0, 오류면 -1을 돌려준다. as_bool()로는 오류를 구분할 수 없다.
            match GetMessageW(&mut message, None, 0, 0).0 {
                0 => return Ok(()),
                -1 => return Err(windows::core::Error::from_thread().into()),
                _ => {}
            }
            let on_panel = message.hwnd == panel || edits.contains(&message.hwnd);
            // Alt와 함께 누른 키는 WM_SYSKEYDOWN으로 온다.
            let alt = message.message == WM_SYSKEYDOWN;
            if (alt || message.message == WM_KEYDOWN) && (on_panel || message.hwnd == menu) {
                let key = VIRTUAL_KEY(message.wParam.0 as u16);
                // 끄는 동안에는 Esc로 그만두기만 한다.
                if on_panel && drag::active() {
                    if key == VK_ESCAPE {
                        drag::cancel(panel);
                    }
                    continue;
                }
                if on_panel && manage::capture(key) {
                    redraw(panel);
                    continue;
                }
                let done = if alt {
                    on_panel && press_alt(key)
                } else {
                    press(on_panel, key)
                };
                if done {
                    continue;
                }
            }
            let _ = TranslateMessage(&message);
            DispatchMessageW(&message);
        }
    }
}

impl App {
    /// `more`는 목록에 없는 그림의 이름과 파일.
    fn load_icons(&self, list: &[Entry], more: Vec<(String, PathBuf)>) {
        let base = self.store.base();
        let mut targets = more;
        targets.extend(
            list.iter()
                .filter(|entry| entry.kind != Kind::Site)
                .map(|entry| (entry.id.clone(), paths::resolve(base, &entry.target))),
        );
        // 가장 크게 쓰는 곳이 36이라 48이면 줄여 그려도 또렷하다.
        let size = (48.0 * self.panel.ui.canvas.scale()) as u32;
        icons::load(targets, size, self.notifier.clone());
    }

    fn surface(&mut self, hwnd: HWND) -> &mut Surface {
        if hwnd == self.menu.ui.hwnd {
            &mut self.menu.ui
        } else if hwnd == self.ask.ui.hwnd {
            &mut self.ask.ui
        } else {
            &mut self.panel.ui
        }
    }

    fn receive(&mut self) -> Vec<Event> {
        let mut rest = Vec::new();
        for event in self.events.try_iter() {
            match event {
                Event::Icon {
                    id,
                    missing,
                    pixels,
                } => {
                    if missing {
                        self.shared.missing.insert(id);
                    } else if let Some(pixels) = pixels {
                        self.shared.icons.insert(id, pixels);
                    }
                }
                Event::FolderSize(size) => self.panel.backup.set_size(size),
                Event::BackupProgress(done, total, name) => {
                    self.panel.backup.set_progress((done, total, name));
                }
                Event::Installing(id, done, total) => {
                    self.panel.updates.set_progress(id, done, total);
                }
                Event::Repos(round, news) => {
                    self.panel.repos.receive(round, news);
                }
                other => rest.push(other),
            }
        }
        rest
    }
}

/// 같은 스레드의 창을 다시 그리게 한다.
fn redraw(hwnd: HWND) {
    // SAFETY: 잘못된 창이면 실패만 한다.
    let _ = unsafe { InvalidateRect(Some(hwnd), None, false) };
}

fn handles() -> Option<(HWND, HWND, HWND)> {
    with(|app| (app.panel.ui.hwnd, app.menu.ui.hwnd, app.edits[0]))
}

/// 고른 동작을 실행한다. 상태를 빌리지 않은 곳에서만 부른다.
fn perform(action: Action) {
    let Some((panel, menu, edit)) = handles() else {
        return;
    };
    // 알림 창에 답하기 전에는 다른 일을 하지 않는다. AI의 요청은 따로 뜬 창이라 답할 수 있다.
    let asked = matches!(
        action,
        Action::Answer(_) | Action::DismissAsk | Action::Remember
    );
    if dialog::is_open() && !asked {
        return;
    }
    if !matches!(action, Action::Submenu(_)) {
        hide_menu();
    }
    manage::end_capture();
    let page = with(|app| app.panel.page).unwrap_or(Page::Main);
    let leaves = matches!(
        action,
        Action::ShowBackup
            | Action::Back
            | Action::Add(_)
            | Action::ShowImport
            | Action::ShowSettings
            | Action::ShowUpdates
            | Action::ShowAi
            | Action::ShowAiLog
            | Action::ShowFeedback
            | Action::Quit
    );
    if leaves && !manage::leave_form() {
        return;
    }
    match action {
        Action::Open { id, .. } => open(&id, false),
        Action::RunAsAdmin(id) => open(&id, true),
        Action::OpenLocation(id) => {
            let target = with(|app| {
                let entry = app.shared.list.iter().find(|entry| entry.id == id)?;
                let target = paths::resolve(app.store.base(), &entry.target);
                match entry.kind {
                    Kind::Folder => Some(target),
                    _ => target.parent().map(Path::to_path_buf),
                }
            });
            if let Some(dir) = target.flatten() {
                report(launch::open_folder(&dir));
            }
        }
        Action::CopyTarget(id) => {
            let text = with(|app| {
                let entry = app.shared.list.iter().find(|entry| entry.id == id)?;
                Some(match entry.kind {
                    Kind::Site => entry.target.clone(),
                    _ => paths::resolve(app.store.base(), &entry.target)
                        .display()
                        .to_string(),
                })
            });
            if let Some(text) = text.flatten() {
                report(copy(panel, &text));
            }
        }
        Action::Tab(kind) => {
            with(|app| app.panel.set_tab(kind));
        }
        Action::Submenu(kind) => {
            let content = kind.map_or(Content::Tray, Content::List);
            let position = with(|app| app.menu.content.clone());
            show_menu(content, None);
            // 하위 목록에서 돌아오면 들어갔던 줄을 다시 고른다.
            if let (None, Some(Content::List(from))) = (kind, position) {
                with(|app| app.menu.ui.focus = Some(Action::Submenu(Some(from))));
            }
            redraw(menu);
        }
        Action::ShowPanel => show_panel(),
        Action::Minimize => {
            let _ = unsafe { ShowWindow(panel, SW_MINIMIZE) };
        }
        Action::Close => hide_panel(),
        Action::Quit => quit(),
        Action::ShowBackup => {
            with(|app| {
                app.panel.open(Page::Backup);
                app.panel.backup.open(app.notifier.clone());
            });
            sync_edits();
        }
        Action::Back => match page {
            Page::Ai => manage::show_settings(),
            Page::AiLog => ai::show(),
            Page::Feedback => {
                if feedback::leave() {
                    manage::show_settings();
                }
            }
            _ => {
                with(|app| app.panel.open(Page::Main));
                sync_edits();
            }
        },
        Action::PickOutput => {
            let now = with(|app| {
                let page = &app.panel.backup;
                (page.output.clone(), page.zip)
            });
            if let Some((output, zip)) = now
                && let Some(chosen) = dialog::save_file(panel, &output, zip)
            {
                with(|app| {
                    app.panel.backup.output = chosen;
                    let zip = app.panel.backup.zip;
                    app.panel.backup.set_zip(zip);
                });
            }
        }
        Action::Format(zip) => {
            with(|app| app.panel.backup.set_zip(zip));
        }
        Action::ToggleVscode => {
            with(|app| app.panel.backup.vscode ^= true);
        }
        Action::ToggleSsh => {
            with(|app| app.panel.backup.ssh ^= true);
        }
        Action::StartBackup => {
            if with(|app| app.panel.updates.installing()) == Some(true) {
                dialog::info(false, "업데이트가 끝난 뒤에 백업해 주세요.");
            } else {
                with(|app| app.panel.backup.start(app.notifier.clone()));
            }
        }
        Action::StopBackup => {
            with(|app| app.panel.backup.stop());
        }
        Action::RevealBackup => {
            let dir = with(|app| app.panel.backup.output.parent().map(Path::to_path_buf));
            if let Some(dir) = dir.flatten() {
                report(launch::open_folder(&dir));
            }
        }
        Action::Add(kind) => manage::show_form(Draft::new(kind, String::new()), ""),
        Action::Edit(id) => manage::edit(&id, ""),
        Action::Delete(id) => manage::delete(&id),
        Action::Shift(id, delta) => manage::shift(&id, delta),
        Action::ToggleLine(id) => manage::toggle_line(&id),
        Action::Pin(id) => manage::pin(&id, None),
        Action::Unpin(id) => manage::unpin(&id),
        Action::FormKind(kind) => {
            manage::draft(|draft| draft.kind = kind);
            sync_edits();
            access::name_edits();
        }
        Action::Field(index) => manage::focus_field(index),
        Action::Browse => manage::browse(panel),
        Action::Group(name) => manage::set_field(super::form_page::GROUP, &name),
        Action::OpenWith(value) => manage::draft(|draft| draft.open_with = value),
        Action::Browser(value) => manage::draft(|draft| draft.browser = value),
        Action::ToggleAutoRun => manage::draft(|draft| draft.run_on_startup ^= true),
        Action::ToggleHidden => manage::draft(|draft| draft.hide_from_tray ^= true),
        Action::Capture(slot) => manage::start_capture(slot),
        Action::Save => manage::save(),
        Action::ShowImport => manage::show_import(),
        Action::Source(index) => {
            with(|app| app.panel.import.set_source(index));
        }
        Action::Pick(index) => {
            with(|app| app.panel.import.toggle(index, &app.shared.config));
        }
        Action::PickAll => {
            with(|app| app.panel.import.toggle_all(&app.shared.config));
        }
        Action::Import => manage::import(),
        Action::ShowSettings => manage::show_settings(),
        Action::ToggleLogin => manage::toggle_login(),
        Action::ToggleShowPanel => manage::toggle_show_panel(),
        Action::OpenData => {
            if let Some(dir) = with(|app| app.store.data_dir()) {
                report(launch::open_folder(&dir));
            }
        }
        Action::ToggleDaily => updates::toggle_daily(),
        Action::ToggleUpdateOnStartup => updates::toggle_on_startup(),
        Action::ToggleAutoUpdate => manage::draft(|draft| draft.auto_update ^= true),
        Action::ShowUpdates => updates::show(),
        Action::CheckUpdates => updates::check(),
        Action::PickUpdate(id) => {
            with(|app| app.panel.updates.toggle(&id));
        }
        Action::StartUpdate => updates::start(),
        Action::StopUpdate => {
            with(|app| app.panel.updates.stop());
        }
        Action::CloseAndUpdate(id) => updates::close_and_update(&id),
        Action::OpenPage(id) => updates::open_page(&id),
        Action::ShowRepos(id) => updates::show_repos(&id),
        Action::Fetch => updates::load(Load::Fetch),
        Action::Sync => updates::load(Load::Sync),
        Action::SyncRepo(path, mode) => updates::start_sync(&[path], mode),
        Action::StopSync => {
            with(|app| app.panel.repos.stop());
        }
        Action::Repo(index) => updates::open_repo(index, OpenWith::VsCode),
        Action::OpenRepo(index, way) => updates::open_repo(index, way),
        Action::OpenRepoPage(index) => updates::open_repo_page(index),
        Action::Answer(yes) => ai::answer(yes),
        Action::DismissAsk => ai::answer(false),
        Action::Remember => ai::toggle_remember(),
        Action::ShowAi => ai::show(),
        Action::ToggleAi => ai::toggle(),
        Action::Permit(task, permit) => ai::set_permit(task, permit),
        Action::ConnectAi(client) => ai::connect(client, true),
        Action::DisconnectAi(client) => ai::connect(client, false),
        Action::CopyAiConfig => ai::copy_config(panel),
        Action::ShowAiLog => ai::show_log(),
        Action::ClearAiLog => ai::clear_log(),
        Action::ShowHelp => {
            report(launch::open_page(HELP_PAGE));
        }
        Action::ShowFeedback => feedback::show(),
        Action::SendFeedback(again) => feedback::send(again),
        Action::StopFeedback => {
            feedback::stop();
        }
        Action::ClearFeedback => feedback::clear(),
        Action::KeepFeedback => feedback::dismiss(),
        Action::CopyCode => feedback::copy_code(panel),
        Action::OpenGithub(url) => feedback::open(&url),
        Action::SignOut => feedback::sign_out(),
    }
    redraw(panel);
    redraw(edit);
    if let Some(title) = with(|app| (app.panel.page != page).then(|| app.panel.title())).flatten() {
        access::announce(title);
    }
}

fn report<T>(result: Result<T>) -> Option<T> {
    result
        .map_err(|error| dialog::error(false, &format!("{error:#}")))
        .ok()
}

fn open(id: &str, admin: bool) {
    let Some((base, config, target)) = with(|app| {
        let missing = app.shared.missing.contains(id);
        let entry = app.shared.list.iter().find(|x| missing && x.id == id);
        let base = app.store.base();
        let target = entry.map(|entry| paths::resolve(base, &entry.target));
        (base.to_path_buf(), app.shared.config.clone(), target)
    }) else {
        return;
    };
    // USB를 다시 꽂았을 수 있어 한 번 더 확인한다.
    if target.is_some_and(|target| !target.exists()) {
        return manage::edit(id, "대상이 없습니다. 위치를 다시 고르세요.");
    }
    if !updates::open_repos(id) && report(launch::open(&base, &config, id, admin)) != Some(true) {
        return;
    }
    // 실행 횟수는 잃어도 되는 정보라 실패를 알리지 않는다.
    record_open(id);
}

/// 실행 횟수를 늘린다.
fn record_open(id: &str) -> Option<Result<()>> {
    with(|app| {
        app.shared.state.record(id, launch::now());
        // 방금 실행했으니 대상은 있다.
        app.shared.missing.remove(id);
        app.store.save_state(&app.shared.state)
    })
}

fn copy(owner: HWND, text: &str) -> Result<()> {
    let text: Vec<u16> = text.encode_utf16().chain([0]).collect();
    // SAFETY: 잡은 메모리 크기만큼만 쓴다. SetClipboardData가 성공하면 메모리는 Windows 것이 된다.
    unsafe {
        OpenClipboard(Some(owner)).context("클립보드를 열지 못했습니다")?;
        let result = (|| -> windows::core::Result<()> {
            EmptyClipboard()?;
            let memory = GlobalAlloc(GMEM_MOVEABLE, size_of_val(&*text))?;
            let place = GlobalLock(memory).cast::<u16>();
            if place.is_null() {
                return Err(windows::core::Error::from_thread());
            }
            place.copy_from_nonoverlapping(text.as_ptr(), text.len());
            let _ = GlobalUnlock(memory);
            SetClipboardData(CF_UNICODETEXT.0.into(), Some(HANDLE(memory.0)))?;
            Ok(())
        })();
        let _ = CloseClipboard();
        result.context("클립보드에 복사하지 못했습니다")
    }
}

fn quit() {
    let running = with(|app| app.panel.backup.running()).unwrap_or(false);
    if running && !dialog::confirm("백업하는 중입니다.\n\n백업을 중지하고 종료할까요?")
    {
        return;
    }
    let installing = with(|app| app.panel.updates.installing()).unwrap_or(false);
    if installing && !dialog::confirm("업데이트하는 중입니다.\n\n업데이트를 중지하고 종료할까요?")
    {
        return;
    }
    let syncing = with(|app| app.panel.repos.syncing()).unwrap_or(false);
    if syncing && !dialog::confirm("저장소를 동기화하는 중입니다.\n\n중지하고 종료할까요?")
    {
        return;
    }
    if with(|app| app.panel.feedback.posting()) == Some(true) {
        let text = "GitHub에 보내는 중입니다.\n\n결과를 받은 뒤에 종료할 수 있습니다.";
        dialog::info(false, text);
        return;
    }
    save_window();
    stop_work();
    // SAFETY: 메시지 루프를 끝낸다.
    unsafe { PostQuitMessage(0) };
}

/// 파일을 바꾸던 일을 멈추고, 도중에 끊기지 않게 마칠 때까지 기다린다.
fn stop_work() {
    with(|app| {
        app.panel.repos.stop_and_wait();
        app.panel.backup.stop_and_wait();
        app.panel.updates.stop_and_wait();
    });
}

// ── 주 창 ──────────────────────────────────────────────

fn show_panel() {
    let Some((panel, ..)) = handles() else {
        return;
    };
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        let minimized = IsIconic(panel).as_bool();
        // 숨어 있는 동안 모니터가 바뀌었을 수 있다.
        if !minimized && !IsWindowVisible(panel).as_bool() {
            place_panel(panel);
        }
        let _ = ShowWindow(panel, if minimized { SW_RESTORE } else { SW_SHOW });
        let _ = SetForegroundWindow(panel);
        let _ = SetFocus(focus_target());
    }
}

fn hide_panel() {
    let Some((panel, ..)) = handles() else {
        return;
    };
    if !feedback::leave() {
        redraw(panel);
        return;
    }
    save_window();
    // SAFETY: 이 스레드의 창이다.
    let _ = unsafe { ShowWindow(panel, SW_HIDE) };
    with(|app| {
        if let Ok(gfx) = Gfx::new() {
            app.panel.ui.canvas.replace_gfx(Rc::clone(&gfx));
            app.menu.ui.canvas.replace_gfx(Rc::clone(&gfx));
            app.ask.ui.canvas.replace_gfx(gfx);
        }
    });
}

fn save_window() {
    let Some((panel, ..)) = handles() else {
        return;
    };
    let mut area = RECT::default();
    // SAFETY: 출력 변수는 호출이 끝날 때까지 살아 있다.
    unsafe {
        if IsIconic(panel).as_bool() || GetWindowRect(panel, &mut area).is_err() {
            return;
        }
    }
    let now = [
        area.left,
        area.top,
        area.right - area.left,
        area.bottom - area.top,
    ];
    with(|app| {
        if app.shared.state.window != Some(now) {
            app.shared.state.window = Some(now);
            // 위치는 잃어도 되는 정보라 실패를 알리지 않는다.
            let _ = app.store.save_state(&app.shared.state);
        }
    });
}

/// 저장된 자리에 놓는다. 모니터가 바뀌어 보이지 않을 자리면 작업 표시줄 근처에 놓는다.
fn place_panel(panel: HWND) {
    let saved = with(|app| app.shared.state.window).flatten();
    // SAFETY: 이 스레드의 창이고 출력 변수는 호출이 끝날 때까지 살아 있다.
    unsafe {
        // 배율이 다른 모니터로 옮기면 Windows가 크기를 바꾼다. 먼저 옮긴 뒤에 크기를 정한다.
        let [x, y, ..] = saved.unwrap_or_default();
        let flags = SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE;
        let _ = SetWindowPos(panel, None, x, y, 0, 0, flags);
        let factor = scale(panel);
        let saved = saved
            .map(|[x, y, width, height]| RECT {
                left: x,
                top: y,
                right: x.saturating_add(width),
                bottom: y.saturating_add(height),
            })
            .filter(|area| !MonitorFromRect(area, MONITOR_DEFAULTTONULL).is_invalid())
            .map(|area| {
                // 제목 줄이 있는 모니터를 본다. 나머지는 다른 모니터에 걸쳐 있어도 된다.
                let work = work_area(POINT {
                    x: (area.left + area.right) / 2,
                    y: area.top,
                });
                fit(area, work, factor)
            });
        let area = saved.unwrap_or_else(|| {
            let work = work_area(POINT { x: 0, y: 0 });
            let mut frame = RECT {
                right: (PANEL_SIZE.0 * factor) as i32,
                bottom: (PANEL_SIZE.1 * factor) as i32,
                ..Default::default()
            };
            let dpi = (factor * 96.0) as u32;
            let _ = AdjustWindowRectExForDpi(
                &mut frame,
                PANEL_STYLE,
                false,
                WINDOW_EX_STYLE::default(),
                dpi,
            );
            let gap = (12.0 * factor) as i32;
            let width = frame.right - frame.left;
            // 제목 줄까지 직접 그리므로 위쪽 테두리는 더하지 않는다.
            let height = frame.bottom.min(work.bottom - work.top - gap * 2);
            let height = height.max(min_height(work, factor));
            let top = (work.bottom - gap - height).max(work.top);
            RECT {
                left: work.right - gap - width,
                top,
                right: work.right - gap,
                bottom: top + height,
            }
        });
        let _ = SetWindowPos(
            panel,
            None,
            area.left,
            area.top,
            area.right - area.left,
            area.bottom - area.top,
            SWP_NOZORDER | SWP_NOACTIVATE | SWP_FRAMECHANGED,
        );
    }
}

/// 배율이 크면 모니터가 `PANEL_MIN`보다 낮을 수 있다. 그래도 아래쪽 단추까지 보여야 한다.
fn min_height(work: RECT, factor: f32) -> i32 {
    ((PANEL_MIN.1 * factor) as i32).min(work.bottom - work.top)
}

/// 제목 줄을 잡을 수 없거나 모니터보다 큰 자리를 고친다. `work`는 모니터에서 쓸 수 있는 자리다.
fn fit(area: RECT, work: RECT, factor: f32) -> RECT {
    let px = |value: f32| (value * factor) as i32;
    // 보이지 않는 테두리만큼은 밖으로 나가도 된다.
    let edge = px(8.0);
    let width = (area.right - area.left).min(work.right - work.left + edge * 2);
    let height = (area.bottom - area.top).min(work.bottom - work.top + edge);
    let (mut left, mut top) = (area.left, area.top);
    let grip = px(120.0);
    let seen = (left + width).min(work.right) - left.max(work.left);
    if seen < grip.min(width) {
        left = left.min(work.right + edge - width).max(work.left - edge);
    }
    let shrunk = height < area.bottom - area.top;
    if shrunk || top < work.top || top + px(TITLE_HEIGHT) > work.bottom {
        top = top.min(work.bottom + edge - height).max(work.top);
    }
    RECT {
        left,
        top,
        right: left + width,
        bottom: top + height,
    }
}

fn work_area(point: POINT) -> RECT {
    let mut info = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    // SAFETY: 가장 가까운 모니터는 항상 있다.
    unsafe {
        let monitor = MonitorFromPoint(point, MONITOR_DEFAULTTONEAREST);
        let _ = GetMonitorInfoW(monitor, &mut info);
    }
    info.rcWork
}

/// 입력 칸을 그림에 맞춰 옮기고, 지금 화면에 없는 칸은 숨긴다.
fn sync_edits() {
    let Some((panel, areas, edits, factor)) = with(|app| {
        let ui = &app.panel.ui;
        (ui.hwnd, app.panel.edits(), app.edits, ui.canvas.scale())
    }) else {
        return;
    };
    let px = |value: f32| (value * factor).round() as i32;
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        for (index, area) in &areas {
            let _ = SetWindowPos(
                edits[*index],
                None,
                px(area.left),
                px(area.top),
                px(area.right - area.left),
                px(area.bottom - area.top),
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW,
            );
            // 화면에 따라 안내 글이 달라진다.
            let _ = InvalidateRect(Some(edits[*index]), None, true);
        }
        // 숨길 칸에 입력 위치가 남지 않게 먼저 옮긴다.
        if GetForegroundWindow() == panel {
            let _ = SetFocus(focus_target());
        }
        for (index, edit) in edits.into_iter().enumerate() {
            if !areas.iter().any(|(shown, _)| *shown == index) {
                let _ = ShowWindow(edit, SW_HIDE);
            }
        }
    }
}

/// 지금 화면에서 글자를 받을 창.
fn focus_target() -> Option<HWND> {
    with(|app| match (app.panel.page, &app.panel.ui.focus) {
        (Page::Main, _) => app.edits[0],
        (Page::Form | Page::Feedback, Some(Action::Field(index))) => app.edits[*index],
        _ => app.panel.ui.hwnd,
    })
}

/// 비어 있는 입력 칸에 안내 글을 그린다. Windows의 기본 안내 글은 어두운 모드에서 거의 보이지 않는다.
extern "system" fn edit_proc(
    edit: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
    index: usize,
    _: usize,
) -> LRESULT {
    // SAFETY: 받은 인자를 그대로 넘기고, 빌린 화면 핸들은 바로 돌려준다.
    unsafe {
        let result = DefSubclassProc(edit, message, wparam, lparam);
        if message == WM_PAINT
            && GetWindowTextLengthW(edit) == 0
            && let Some((color, font, cue)) =
                with(|app| (app.panel.ui.theme.sub, app.edit_font, app.panel.cue(index)))
        {
            let dc = GetDC(Some(edit));
            let old = SelectObject(dc, font.into());
            SetBkMode(dc, TRANSPARENT);
            SetTextColor(dc, gdi_color(color));
            let cue: Vec<u16> = cue.encode_utf16().collect();
            let _ = TextOutW(dc, 1, 0, &cue);
            SelectObject(dc, old);
            ReleaseDC(Some(edit), dc);
        }
        // 마우스로 편집 화면의 칸을 눌렀을 때도 테두리로 표시한다.
        if message == WM_SETFOCUS && index > 0 {
            manage::end_capture();
            if let Some(panel) = with(|app| {
                app.panel.ui.focus = Some(Action::Field(index));
                app.panel.ui.hwnd
            }) {
                redraw(panel);
            }
        }
        result
    }
}

fn update_edit_font() {
    let Some((edits, name, factor)) = with(|app| {
        let canvas = &app.panel.ui.canvas;
        (app.edits, canvas.text_font(), canvas.scale())
    }) else {
        return;
    };
    // SAFETY: 새 글꼴을 컨트롤에 넘긴 뒤에 옛 글꼴을 지운다.
    unsafe {
        let font = CreateFontW(
            -(14.0 * factor).round() as i32,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            Default::default(),
            Default::default(),
            Default::default(),
            0,
            &name,
        );
        for edit in edits {
            SendMessageW(
                edit,
                WM_SETFONT,
                Some(WPARAM(font.0 as usize)),
                Some(LPARAM(1)),
            );
        }
        if let Some(old) = with(|app| std::mem::replace(&mut app.edit_font, font)) {
            let _ = DeleteObject(old.into());
        }
    }
}

fn apply_theme() {
    let theme = Theme::system();
    let Some((panel, menu, _)) = handles() else {
        return;
    };
    let (edits, ask) = with(|app| (app.edits, app.ask.ui.hwnd)).unwrap_or_default();
    // SAFETY: 이 스레드의 창이다. 어두운 모드 표시는 Windows 10 일부에서 실패해도 된다.
    unsafe {
        let brush = CreateSolidBrush(gdi_color(theme.card));
        let old = with(|app| {
            app.panel.ui.theme = theme;
            app.menu.ui.theme = theme;
            app.ask.ui.theme = theme;
            std::mem::replace(&mut app.edit_brush, brush)
        });
        if let Some(old) = old {
            let _ = DeleteObject(old.into());
        }
        let dark = windows::core::BOOL::from(theme.dark);
        for window in [panel, menu, ask] {
            let _ = DwmSetWindowAttribute(
                window,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                (&raw const dark).cast(),
                size_of_val(&dark) as u32,
            );
            redraw(window);
        }
        // 여러 줄 입력 칸의 스크롤 막대.
        let name = if theme.dark {
            w!("DarkMode_Explorer")
        } else {
            w!("Explorer")
        };
        let _ = SetWindowTheme(edits[feedback_page::BODY], name, None);
        for edit in edits {
            let _ = InvalidateRect(Some(edit), None, true);
        }
    }
}

fn gdi_color(color: super::canvas::Color) -> COLORREF {
    let part = |value: f32, shift: u32| ((value * 255.0).round() as u32) << shift;
    COLORREF(part(color.r, 0) | part(color.g, 8) | part(color.b, 16))
}

// ── 메뉴 ───────────────────────────────────────────────

/// `at`이 없으면 열려 있는 메뉴의 내용만 바꾸고 아래쪽 자리를 지킨다.
fn show_menu(content: Content, at: Option<POINT>) {
    let Some((menu, (width, height))) = with(|app| {
        let size = app.menu.set(content, &app.shared);
        (app.menu.ui.hwnd, size)
    }) else {
        return;
    };
    // SAFETY: 이 스레드의 창이고 출력 변수는 호출이 끝날 때까지 살아 있다.
    unsafe {
        let mut now = RECT::default();
        let _ = GetWindowRect(menu, &mut now);
        let anchor = at.unwrap_or(POINT {
            x: now.left,
            y: now.bottom,
        });
        if at.is_some() {
            // 모니터마다 배율이 다를 수 있어 먼저 옮긴 뒤에 크기를 잰다.
            let _ = SetWindowPos(
                menu,
                None,
                anchor.x,
                anchor.y,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE,
            );
        }
        let factor = scale(menu);
        let work = work_area(anchor);
        let width = (width * factor).round() as i32;
        let height = ((height * factor).round() as i32).min(work.bottom - work.top);
        let x = anchor.x.min(work.right - width).max(work.left);
        // 아래에 자리가 없으면 위로 편다.
        let y = if at.is_some() && anchor.y + height <= work.bottom {
            anchor.y
        } else {
            anchor.y.min(work.bottom) - height
        };
        let _ = SetWindowPos(
            menu,
            Some(HWND_TOPMOST),
            x,
            y.max(work.top),
            width,
            height,
            SWP_SHOWWINDOW,
        );
        // 다른 곳을 누르면 닫히려면 활성 창이어야 한다.
        let _ = SetForegroundWindow(menu);
        let _ = SetFocus(Some(menu));
    }
    redraw(menu);
}

fn hide_menu() {
    let Some((_, menu, _)) = handles() else {
        return;
    };
    // SAFETY: 이 스레드의 창이다.
    if unsafe { IsWindowVisible(menu) }.as_bool() {
        let _ = unsafe { ShowWindow(menu, SW_HIDE) };
        with(|app| {
            app.menu.closed = Some(Instant::now());
            app.menu.ui.canvas.release();
        });
    }
}

// ── 트레이 ─────────────────────────────────────────────

fn tray(message: NOTIFY_ICON_MESSAGE, fill: impl FnOnce(&mut NOTIFYICONDATAW)) -> bool {
    let Some((panel, icon)) = with(|app| (app.panel.ui.hwnd, app.icon)) else {
        return false;
    };
    let mut data = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: panel,
        uID: 1,
        hIcon: icon,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    data.Anonymous.uVersion = NOTIFYICON_VERSION_4;
    fill(&mut data);
    // SAFETY: 구조체는 호출이 끝날 때까지 살아 있다.
    unsafe { Shell_NotifyIconW(message, &data) }.as_bool()
}

/// 로그인한 직후처럼 탐색기가 바쁘면 실패한다. 넣을 때까지 다시 해 본다.
fn add_tray_icon() {
    let fill = |data: &mut NOTIFYICONDATAW| {
        data.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP | NIF_SHOWTIP;
        fill_text(&mut data.szTip, "Hossam App Manager");
    };
    // 늦게 처리되어 이미 들어가 있으면 더하기는 실패하고 바꾸기는 된다.
    if tray(NIM_ADD, fill) || tray(NIM_MODIFY, fill) {
        tray(NIM_SETVERSION, |_| {});
    } else if let Some((panel, ..)) = handles() {
        // SAFETY: 이 스레드의 창이다.
        unsafe { SetTimer(Some(panel), RETRY_TRAY, 3_000, None) };
    }
}

fn fill_text(target: &mut [u16], text: &str) {
    // 마지막 칸은 끝을 알리는 0으로 남긴다.
    let last = target.len() - 1;
    for (place, unit) in target[..last].iter_mut().zip(text.encode_utf16()) {
        *place = unit;
    }
}

fn tray_event(event: u32, at: POINT) {
    if dialog::is_open() {
        return;
    }
    match event {
        WM_LBUTTONDBLCLK => {
            hide_menu();
            show_panel();
        }
        // 왼쪽 클릭(NIN_SELECT)은 메뉴를 열지 않는다. 메뉴는 오른쪽 클릭과 키보드로만 연다.
        NIN_KEYSELECT | WM_CONTEXTMENU => {
            let just_closed = with(|app| {
                let closed = app.menu.closed.take();
                closed.is_some_and(|time| time.elapsed() < Duration::from_millis(400))
            });
            if just_closed == Some(false) {
                show_menu(Content::Tray, Some(at));
            }
        }
        NIN_BALLOONUSERCLICK => {
            show_panel();
            if let Some(action) = with(|app| app.clicked.take()).flatten() {
                perform(action);
            }
        }
        _ => {}
    }
}

fn backup_done(result: Result<Report, String>) {
    let Some((panel, ..)) = handles() else {
        return;
    };
    // SAFETY: 조회만 한다.
    let watching = unsafe { GetForegroundWindow() } == panel;
    let state = with(|app| {
        let tell = app.panel.backup.finish(result);
        (tell && !watching, app.panel.backup.succeeded())
    });
    if let Some((_, good)) = state {
        access::announce(if good {
            "백업했습니다"
        } else {
            "백업하지 못했거나 멈췄습니다"
        });
    }
    if let Some((true, good)) = state {
        let (title, text) = if good {
            (
                "백업했습니다",
                "결과 파일은 폴더 백업 화면에서 열 수 있습니다.",
            )
        } else {
            (
                "백업을 확인해 주세요",
                "폴더 백업 화면에서 자세한 내용을 볼 수 있습니다.",
            )
        };
        balloon(good, title, text, Action::ShowPanel);
    }
}

/// 트레이 아이콘에서 띄우는 알림. 누르면 창을 열고 `click`을 한다.
fn balloon(good: bool, title: &str, text: &str, click: Action) {
    with(|app| app.clicked = Some(click));
    tray(NIM_MODIFY, |data| {
        data.uFlags = NIF_INFO;
        data.dwInfoFlags = if good { NIIF_INFO } else { NIIF_WARNING };
        fill_text(&mut data.szInfoTitle, title);
        fill_text(&mut data.szInfo, text);
    });
}

// ── 입력 ───────────────────────────────────────────────

/// Alt와 함께 누른 화살표는 고른 항목을 옮긴다. 처리했으면 `true`.
fn press_alt(key: VIRTUAL_KEY) -> bool {
    let delta = match key {
        VK_UP => -1,
        VK_DOWN => 1,
        _ => return false,
    };
    let focus = with(|app| app.panel.ui.focus.clone()).flatten();
    if let Some(Action::Open { id, tile: false }) = focus {
        perform(Action::Shift(id, delta));
    }
    true
}

/// 키보드 입력. 처리했으면 `true`.
fn press(on_panel: bool, key: VIRTUAL_KEY) -> bool {
    let Some((panel, menu, edit)) = handles() else {
        return false;
    };
    // SAFETY: 조회만 한다.
    let back = unsafe { GetKeyState(VK_SHIFT.0.into()) } < 0;
    let window = if on_panel { panel } else { menu };
    let (page, focus) = with(|app| {
        let page = on_panel.then_some(app.panel.page);
        (page, app.surface(window).focus.clone())
    })
    .unwrap_or((None, None));
    let typing = matches!(focus, Some(Action::Field(_)));
    let action = match key {
        // 입력 칸에서는 커서를 움직이고 글자를 지우고 빈칸을 넣는다.
        VK_UP | VK_DOWN | VK_SPACE | VK_APPS if typing => return false,
        // 여러 줄 입력 칸에서는 줄을 바꾼다.
        VK_RETURN if focus == Some(Action::Field(feedback_page::BODY)) => return false,
        VK_DELETE | VK_F2 => match focus {
            Some(Action::Open { id, .. }) if on_panel => Some(if key == VK_F2 {
                Action::Edit(id)
            } else {
                Action::Delete(id)
            }),
            _ => return false,
        },
        VK_UP | VK_DOWN => {
            let delta = if key == VK_UP { -1 } else { 1 };
            with(|app| {
                if on_panel {
                    app.panel.step(delta);
                } else {
                    app.menu.step(delta);
                }
            });
            None
        }
        VK_TAB if on_panel => {
            with(|app| {
                app.panel.ui.tab(back);
                // 검색 칸이 없는 화면에서는 끝에서 바로 처음으로 돌아간다.
                if app.panel.ui.focus.is_none() && page != Some(Page::Main) {
                    app.panel.ui.tab(back);
                }
                app.panel.reveal_focus();
            });
            manage::apply_focus();
            None
        }
        VK_TAB => {
            with(|app| app.menu.step(if back { -1 } else { 1 }));
            None
        }
        VK_RETURN => with(|app| {
            if on_panel {
                app.panel.enter()
            } else {
                app.menu.ui.focus.clone()
            }
        })
        .flatten(),
        VK_SPACE => match focus {
            Some(action) => Some(action),
            // 검색어를 쓰는 중이면 빈칸을 입력한다.
            None => return false,
        },
        VK_APPS if on_panel => {
            let place = with(|app| {
                let ui = &app.panel.ui;
                let content = context(ui.focus.as_ref()?)?;
                let hit = ui
                    .hits
                    .iter()
                    .find(|x| Some(&x.action) == ui.focus.as_ref())?;
                let factor = ui.canvas.scale();
                let x = (hit.area.left + 44.0) * factor;
                Some((content, x as i32, (hit.area.bottom * factor) as i32))
            });
            if let Some((content, x, y)) = place.flatten() {
                show_menu(content, Some(to_screen(panel, x, y)));
            }
            None
        }
        VK_ESCAPE if on_panel => {
            // SAFETY: 이 스레드의 창이다.
            if page != Some(Page::Main) {
                Some(Action::Back)
            } else if unsafe { GetWindowTextLengthW(edit) } > 0 {
                let _ = unsafe { SetWindowTextW(edit, w!("")) };
                None
            } else {
                Some(Action::Close)
            }
        }
        VK_RIGHT if !on_panel => with(|app| app.menu.ui.focus.clone())
            .flatten()
            .filter(|action| matches!(action, Action::Submenu(Some(_)))),
        VK_LEFT | VK_ESCAPE if !on_panel => {
            let inside = with(|app| matches!(app.menu.content, Content::List(_)));
            if inside == Some(true) {
                Some(Action::Submenu(None))
            } else {
                if key == VK_ESCAPE {
                    hide_menu();
                }
                None
            }
        }
        _ => return false,
    };
    match action {
        Some(action) => perform(action),
        None => {
            redraw(window);
            access::focus_changed(window);
        }
    }
    true
}

/// 이 자리에서 여는 오른쪽 메뉴.
fn context(action: &Action) -> Option<Content> {
    match action {
        Action::Open { id, .. } => Some(Content::Context(id.clone())),
        Action::Repo(index) => {
            let path = with(|app| app.panel.repos.target(*index).map(Path::to_path_buf));
            Some(Content::Repo(*index, path.flatten()))
        }
        _ => None,
    }
}

fn to_screen(window: HWND, x: i32, y: i32) -> POINT {
    let mut point = POINT { x, y };
    // SAFETY: 이 스레드의 창이다.
    let _ = unsafe { ClientToScreen(window, &mut point) };
    point
}

/// 메시지에 든 좌표. 왼쪽 모니터에서는 음수가 될 수 있다.
fn point(lparam: LPARAM) -> POINT {
    POINT {
        x: i32::from(lparam.0 as u16 as i16),
        y: i32::from((lparam.0 >> 16) as u16 as i16),
    }
}

fn high_word(wparam: WPARAM) -> u16 {
    (wparam.0 >> 16) as u16
}

fn mouse_moved(window: HWND, at: POINT) {
    let changed = with(|app| {
        let factor = app.surface(window).canvas.scale();
        let (x, y) = (at.x as f32 / factor, at.y as f32 / factor);
        if window == app.panel.ui.hwnd && app.panel.scroll().is_some_and(|scroll| scroll.drag(y)) {
            return true;
        }
        let ui = app.surface(window);
        let action = ui.at(x, y).cloned();
        ui.set_hover(action)
    });
    if changed == Some(true) {
        redraw(window);
    }
    let mut track = TRACKMOUSEEVENT {
        cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
        dwFlags: TME_LEAVE,
        hwndTrack: window,
        dwHoverTime: 0,
    };
    // SAFETY: 구조체는 호출이 끝날 때까지 살아 있다.
    let _ = unsafe { TrackMouseEvent(&mut track) };
}

fn action_at(window: HWND, at: POINT) -> Option<Action> {
    with(|app| {
        let ui = app.surface(window);
        let factor = ui.canvas.scale();
        ui.at(at.x as f32 / factor, at.y as f32 / factor).cloned()
    })
    .flatten()
}

extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let default = || unsafe { DefWindowProcW(window, message, wparam, lparam) };
    // 창을 만드는 동안에는 상태가 아직 없다.
    let Some(is_panel) = with(|app| app.panel.ui.hwnd == window) else {
        return match message {
            WM_ERASEBKGND => LRESULT(1),
            WM_NCCALCSIZE => frame(window, message, wparam, lparam),
            _ => default(),
        };
    };
    // SAFETY: Windows가 넘긴 인자는 이 함수가 끝날 때까지 유효하다.
    unsafe {
        match message {
            WM_PAINT => {
                let again = with(|app| {
                    if is_panel {
                        app.panel.draw(&app.shared)
                    } else {
                        app.menu.draw(&app.shared)
                    }
                });
                let _ = ValidateRect(Some(window), None);
                if again == Some(true) {
                    redraw(window);
                }
                LRESULT(0)
            }
            WM_ERASEBKGND => LRESULT(1),
            WM_NCCALCSIZE if is_panel => frame(window, message, wparam, lparam),
            WM_NCHITTEST if is_panel => {
                let hit = default();
                if hit.0 == HTCLIENT as isize {
                    title_hit(window, point(lparam))
                } else {
                    hit
                }
            }
            WM_GETMINMAXINFO if is_panel => {
                let factor = scale(window);
                let mut area = RECT::default();
                let _ = GetWindowRect(window, &mut area);
                let work = work_area(POINT {
                    x: (area.left + area.right) / 2,
                    y: area.top,
                });
                let info = &mut *(lparam.0 as *mut MINMAXINFO);
                info.ptMinTrackSize = POINT {
                    x: (PANEL_MIN.0 * factor) as i32,
                    y: min_height(work, factor),
                };
                LRESULT(0)
            }
            WM_SIZE if is_panel => {
                sync_edits();
                redraw(window);
                LRESULT(0)
            }
            WM_DPICHANGED if is_panel => {
                let area = &*(lparam.0 as *const RECT);
                let _ = SetWindowPos(
                    window,
                    None,
                    area.left,
                    area.top,
                    area.right - area.left,
                    area.bottom - area.top,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                );
                update_edit_font();
                sync_edits();
                redraw(window);
                LRESULT(0)
            }
            WM_SETFOCUS if is_panel => {
                let target = focus_target();
                if target != Some(window) {
                    let _ = SetFocus(target);
                }
                LRESULT(0)
            }
            WM_ACTIVATE if is_panel => {
                if wparam.0 as u16 == WA_INACTIVE as u16 {
                    manage::end_capture();
                }
                default()
            }
            WM_HOTKEY if is_panel => {
                manage::hotkey_pressed(wparam.0);
                LRESULT(0)
            }
            WM_DROPFILES if is_panel => {
                manage::dropped(HDROP(wparam.0 as *mut _));
                LRESULT(0)
            }
            WM_ACTIVATE if !is_panel => {
                if wparam.0 as u16 == WA_INACTIVE as u16 {
                    hide_menu();
                }
                LRESULT(0)
            }
            WM_COMMAND if is_panel && high_word(wparam) == EN_CHANGE as u16 => {
                let edit = HWND(lparam.0 as *mut _);
                let mut text = vec![0; GetWindowTextLengthW(edit) as usize + 1];
                let length = GetWindowTextW(edit, &mut text) as usize;
                let text = String::from_utf16_lossy(&text[..length]);
                with(|app| {
                    if edit == app.edits[0] {
                        app.panel.set_query(text);
                    } else if let Some(index) = app.edits.iter().position(|x| *x == edit) {
                        if index >= feedback_page::TITLE {
                            app.panel.feedback.set_field(index, text);
                        } else if let Some(form) = &mut app.panel.form {
                            form.set_field(index, text);
                        }
                    }
                });
                redraw(window);
                LRESULT(0)
            }
            // 잠근 입력 칸은 WM_CTLCOLORSTATIC으로 묻는다.
            WM_CTLCOLOREDIT | WM_CTLCOLORSTATIC if is_panel => {
                let colors = with(|app| (app.panel.ui.theme, app.edit_brush));
                let Some((theme, brush)) = colors else {
                    return default();
                };
                let dc = HDC(wparam.0 as *mut _);
                SetTextColor(dc, gdi_color(theme.ink));
                SetBkColor(dc, gdi_color(theme.card));
                LRESULT(brush.0 as isize)
            }
            WM_MOUSEMOVE => {
                let at = point(lparam);
                let held = wparam.0 & MK_LBUTTON != 0;
                if !is_panel || !drag::moved(window, at, held) {
                    mouse_moved(window, at);
                }
                LRESULT(0)
            }
            WM_MOUSELEAVE => {
                if with(|app| app.surface(window).set_hover(None)) == Some(true) {
                    redraw(window);
                }
                LRESULT(0)
            }
            WM_LBUTTONDOWN | WM_LBUTTONDBLCLK if is_panel => {
                let at = point(lparam);
                let action = action_at(window, at);
                drag::pressed(action.clone(), at);
                with(|app| {
                    // 첫 번째 누름에 화면이 바뀌었으면 고른 항목과 다르다.
                    app.twice = message == WM_LBUTTONDBLCLK
                        && action.is_some()
                        && app.panel.ui.focus == action;
                });
                let factor = scale(window);
                let (x, y) = (at.x as f32 / factor, at.y as f32 / factor);
                let grabbed =
                    with(|app| app.panel.scroll().is_some_and(|scroll| scroll.grab(x, y)));
                if grabbed == Some(true) {
                    SetCapture(window);
                    redraw(window);
                }
                LRESULT(0)
            }
            WM_LBUTTONUP if is_panel && drag::dropped(window) => LRESULT(0),
            // 다른 창이 마우스를 가져갔다.
            WM_CAPTURECHANGED if is_panel => {
                drag::cancel(window);
                LRESULT(0)
            }
            WM_LBUTTONUP => {
                let released = is_panel
                    && with(|app| app.panel.scroll().is_some_and(|scroll| scroll.release()))
                        == Some(true);
                if released {
                    let _ = ReleaseCapture();
                    redraw(window);
                } else if let Some(action) = action_at(window, point(lparam)) {
                    let twice = with(|app| std::mem::take(&mut app.twice)) == Some(true);
                    // 목록의 항목은 한 번 누르면 고르기만 한다.
                    if is_panel && !twice && matches!(action, Action::Open { .. }) {
                        with(|app| app.panel.ui.focus = Some(action));
                        redraw(window);
                        access::focus_changed(window);
                        return LRESULT(0);
                    }
                    with(|app| {
                        // 글을 쓰는 화면에서는 글자를 넣던 칸이 그대로 남는다.
                        if !is_panel || !matches!(app.panel.page, Page::Form | Page::Feedback) {
                            app.surface(window).focus = None;
                        }
                    });
                    perform(action);
                }
                LRESULT(0)
            }
            WM_RBUTTONUP if is_panel => {
                let at = point(lparam);
                if let Some(content) = action_at(window, at).as_ref().and_then(context) {
                    show_menu(content, Some(to_screen(window, at.x, at.y)));
                }
                LRESULT(0)
            }
            WM_MOUSEWHEEL => {
                let amount = f32::from(high_word(wparam) as i16) / WHEEL_DELTA as f32 * 80.0;
                with(|app| {
                    if is_panel {
                        if let Some(scroll) = app.panel.scroll() {
                            scroll.set(scroll.offset - amount);
                        }
                    } else {
                        app.menu.wheel(amount);
                    }
                });
                // 줄이 움직였으니 마우스 아래의 줄도 다시 찾는다.
                redraw(window);
                let mut at = point(lparam);
                let _ = ScreenToClient(window, &mut at);
                let _ = PostMessageW(
                    Some(window),
                    WM_MOUSEMOVE,
                    WPARAM(0),
                    LPARAM(((at.y as u16 as isize) << 16) | at.x as u16 as isize),
                );
                LRESULT(0)
            }
            WM_SETTINGCHANGE if is_panel => {
                apply_theme();
                LRESULT(0)
            }
            WM_GETOBJECT => access::get_object(window, wparam, lparam).unwrap_or_else(default),
            WM_WAKE => {
                let rest = with(App::receive).unwrap_or_default();
                for event in rest {
                    match event {
                        Event::BackupDone(result) => backup_done(result),
                        Event::AutoRun(results) => manage::auto_run_done(results),
                        Event::Checked(id, result) => updates::checked(id, result),
                        Event::CheckDone => {
                            updates::check_done();
                            ai::check_done();
                        }
                        Event::Installed(id, outcome) => updates::installed(id, outcome),
                        Event::InstallDone(ready) => {
                            updates::install_done(ready);
                            ai::install_done();
                        }
                        Event::AskSync(round) => updates::ask_sync(round),
                        Event::SyncDone => updates::sync_done(),
                        Event::Ask(arrival) => ai::arrived(*arrival),
                        Event::AskGone(ticket) => ai::gone(ticket),
                        Event::AiDone(job, done) => ai::finish(*job, done),
                        Event::AiLinks(list) => ai::links(list),
                        Event::AiConnected(client, add, result) => {
                            ai::connected(client, add, result);
                        }
                        Event::Feedback(news) => feedback::arrived(news),
                        Event::Press(action) => perform(action),
                        _ => {}
                    }
                }
                redraw(window);
                for window in with(|app| [app.menu.ui.hwnd, app.ask.ui.hwnd]).unwrap_or_default() {
                    redraw(window);
                }
                LRESULT(0)
            }
            WM_TIMER if is_panel => {
                match wparam.0 {
                    drag::TIMER => drag::tick(window),
                    id @ (RETRY_TRAY | REBIND) => {
                        let _ = KillTimer(Some(window), id);
                        if id == RETRY_TRAY {
                            add_tray_icon();
                        } else {
                            manage::bind_hotkeys();
                            manage::report_blocked();
                        }
                    }
                    _ => updates::tick(),
                }
                LRESULT(0)
            }
            WM_TRAY => {
                let at = point(LPARAM(wparam.0 as isize));
                tray_event(u32::from(lparam.0 as u16), at);
                LRESULT(0)
            }
            WM_SHOW => {
                show_panel();
                LRESULT(0)
            }
            WM_CLOSE => {
                if is_panel {
                    hide_panel();
                } else {
                    hide_menu();
                }
                LRESULT(0)
            }
            WM_ENDSESSION if is_panel && wparam.0 != 0 => {
                save_window();
                with(|app| app.panel.feedback.stop(&app.store));
                stop_work();
                LRESULT(0)
            }
            _ if is_panel && message == taskbar_created() => {
                // 탐색기가 다시 시작되면 트레이 아이콘이 사라진다.
                add_tray_icon();
                LRESULT(0)
            }
            _ => default(),
        }
    }
}

fn taskbar_created() -> u32 {
    thread_local! {
        // SAFETY: 이름은 정적 문자열이다.
        static MESSAGE: u32 = unsafe { RegisterWindowMessageW(w!("TaskbarCreated")) };
    }
    MESSAGE.with(|message| *message)
}

/// 제목 줄을 직접 그리기 위해 위쪽 테두리를 없앤다. 나머지 테두리는 크기를 바꾸는 데 쓴다.
fn frame(window: HWND, message: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    // SAFETY: 두 경우 모두 lparam은 RECT로 시작하는 구조체를 가리킨다.
    unsafe {
        let area = lparam.0 as *mut RECT;
        let top = (*area).top;
        let result = DefWindowProcW(window, message, wparam, lparam);
        let mut class = [0; 64];
        let length = GetClassNameW(window, &mut class) as usize;
        if class[..length] == *PANEL_CLASS.as_wide() {
            (*area).top = top;
        }
        result
    }
}

/// 직접 그린 제목 줄에서 창을 끌고, 위쪽 끝에서 크기를 바꿀 수 있게 한다.
fn title_hit(window: HWND, mut at: POINT) -> LRESULT {
    // SAFETY: 이 스레드의 창이다.
    let _ = unsafe { ScreenToClient(window, &mut at) };
    let factor = scale(window);
    let (x, y) = (at.x as f32 / factor, at.y as f32 / factor);
    let width = super::canvas::client(window).right as f32 / factor;
    let on_button = x >= width - TITLE_BUTTONS && y < 36.0
        || with(|app| app.panel.ui.at(x, y).is_some()) == Some(true);
    let hit = if y < 5.0 && !on_button {
        HTTOP
    } else if y < TITLE_HEIGHT && !on_button {
        HTCAPTION
    } else {
        HTCLIENT
    };
    LRESULT(hit as isize)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 창을_잡을_수_있는_자리에_놓는다() {
        let area = |left, top, right, bottom| RECT {
            left,
            top,
            right,
            bottom,
        };
        let work = area(0, 0, 1920, 1032);
        let same = |x: RECT| assert_eq!(fit(x, work, 1.0), x);
        same(area(1488, 320, 1908, 1020));
        // 테두리만 나갔거나 옆 모니터에 걸친 창은 그대로 둔다.
        same(area(-7, 0, 413, 1039));
        same(area(-250, 100, 170, 800));
        same(area(1700, 900, 2120, 1600));

        assert_eq!(
            fit(area(1900, 100, 2320, 800), work, 1.0),
            area(1508, 100, 1928, 800)
        );
        assert_eq!(
            fit(area(100, 1020, 520, 1720), work, 1.0),
            area(100, 340, 520, 1040)
        );
        assert_eq!(
            fit(area(100, -30, 520, 670), work, 1.0),
            area(100, 0, 520, 700)
        );
        // 배율 200%로 바뀌어 모니터보다 커진 창.
        let work = area(0, 0, 1920, 984);
        assert_eq!(
            fit(area(1000, 100, 1840, 1500), work, 2.0),
            area(1000, 0, 1840, 1000)
        );
    }

    #[test]
    fn 낮은_모니터에서도_창이_화면_안에_들어간다() {
        let work = |height| RECT {
            right: 1920,
            bottom: height,
            ..RECT::default()
        };
        assert_eq!(min_height(work(1032), 1.0), 592);
        assert_eq!(min_height(work(996), 1.75), 996);
        assert_eq!(min_height(work(984), 2.0), 984);
    }

    #[test]
    fn 보지_못한_백업_결과는_화면을_열어도_남는다() {
        let (sender, _events) = channel();
        let notifier = Notifier { sender, window: 0 };
        let dir = tempfile::tempdir().unwrap();
        let mut page = BackupPage::new(dir.path(), &dir.path().join("a.exe"));
        page.finish(Ok(Report::default()));
        page.open(notifier);
        assert!(page.succeeded());
    }
}
