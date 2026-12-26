//! 목록과 설정을 바꾸는 동작, 단축키, 자동 실행.

use std::{
    collections::HashMap,
    path::{Path, PathBuf},
    thread,
};

use anyhow::{Context, Result};
use hossam_app_manager::{
    autostart::{self, Registered},
    catalog::{self, Entry, Kind},
    edit::{self, Draft},
    git,
    hotkey::{self, Command, Hotkey},
    launch,
    model::{self, Config, OpenWith},
    paths, shortcut,
};
use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, POINT, WPARAM},
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::{
            Controls::EM_SETSEL,
            Input::KeyboardAndMouse::{
                GetAsyncKeyState, GetKeyState, HOT_KEY_MODIFIERS, MOD_NOREPEAT, RegisterHotKey,
                SetFocus, UnregisterHotKey, VIRTUAL_KEY, VK_BACK, VK_CONTROL, VK_DELETE, VK_ESCAPE,
                VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_LWIN, VK_MENU, VK_RCONTROL, VK_RMENU,
                VK_RSHIFT, VK_RWIN, VK_SHIFT, VK_TAB,
            },
            Shell::{DragFinish, DragQueryFileW, HDROP},
            WindowsAndMessaging::{
                GetCursorPos, GetForegroundWindow, SendMessageW, SetForegroundWindow,
                SetWindowTextW,
            },
        },
    },
    core::HSTRING,
};

use super::{
    super::{
        feedback_page::BODY,
        form_page::{FormPage, NAME, TARGET},
        import_page::ImportPage,
        menu::Content,
        panel::Page,
    },
    Action, App, Event, Slot, access, balloon, focus_target, handles, hide_panel, open, redraw,
    report, show_menu, show_panel, sync_edits, updates, with,
};
use crate::dialog;

/// 목록이나 설정을 바꾸고 저장한다. 저장하지 못하면 화면의 내용도 바꾸지 않는다.
pub fn change<T>(f: impl FnOnce(&Path, &mut Config) -> Result<T>) -> Result<T> {
    let result = with(|app| {
        // apps.json을 손으로 고쳤을 수 있다. 다시 읽어서 그 내용을 덮어쓰지 않는다.
        let mut config = app.store.load_config()?.unwrap_or_default();
        let result = f(app.store.base(), &mut config)?;
        app.store.save_config(&config)?;
        app.set_config(config);
        Ok(result)
    });
    let result = result.context("화면을 준비하는 중입니다")?;
    bind_hotkeys();
    result
}

impl App {
    fn set_config(&mut self, config: Config) {
        let list = catalog::entries(&config);
        let old: HashMap<&str, &str> = self
            .shared
            .list
            .iter()
            .map(|entry| (&*entry.id, &*entry.target))
            .collect();
        let changed: Vec<Entry> = list
            .iter()
            .filter(|entry| old.get(&*entry.id) != Some(&&*entry.target))
            .cloned()
            .collect();
        for entry in &changed {
            self.shared.icons.remove(&entry.id);
            self.shared.missing.remove(&entry.id);
        }
        if !changed.is_empty() {
            // 그림판이 옛 아이콘을 id로 기억하고 있다.
            self.panel.ui.canvas.release();
            self.menu.ui.canvas.release();
            self.ask.ui.canvas.release();
            self.load_icons(&changed, Vec::new());
        }
        // 파일이나 출처를 바꾼 앱에 전에 찾은 버전을 설치하지 않는다.
        let source = |app: &model::App| (app.path.clone(), app.update.clone());
        let before: HashMap<String, _> = model::apps(&self.shared.config.items)
            .into_iter()
            .map(|app| (app.id.clone(), source(app)))
            .collect();
        for app in model::apps(&config.items) {
            if before.get(&app.id).is_some_and(|old| *old != source(app)) {
                self.shared.state.found.remove(&app.id);
                self.panel.updates.checks.remove(&app.id);
            }
        }
        self.shared.list = list;
        self.shared.config = config;
        self.panel.updates.refresh(&self.shared);
    }

    /// 업데이트한 exe의 새 아이콘을 읽는다.
    pub fn reload_icon(&mut self, id: &str) {
        self.shared.icons.remove(id);
        self.panel.ui.canvas.release();
        self.menu.ui.canvas.release();
        self.ask.ui.canvas.release();
        let entry = self.shared.list.iter().find(|entry| entry.id == id);
        let entry: Vec<Entry> = entry.cloned().into_iter().collect();
        self.load_icons(&entry, Vec::new());
    }
}

// ── 추가와 편집 ────────────────────────────────────────

/// 편집 화면에 저장하지 않은 내용이 있다.
pub fn editing() -> bool {
    with(|app| {
        let form = app.panel.form.as_ref();
        app.panel.page == Page::Form && form.is_some_and(FormPage::dirty)
    }) == Some(true)
}

/// 다른 화면으로 넘어가도 되면 `true`. 저장하지 않은 내용이 있으면 먼저 묻는다.
pub fn leave_form() -> bool {
    if !editing() {
        return true;
    }
    show_panel();
    if !dialog::confirm("편집하던 내용을 저장하지 않았습니다.\n\n버리고 넘어갈까요?")
    {
        return false;
    }
    // 이어지는 동작이 다시 묻지 않게 한다.
    with(|app| {
        if let Some(form) = &mut app.panel.form {
            form.opened = form.draft.clone();
        }
    });
    true
}

pub fn show_form(draft: Draft, error: &str) {
    let texts = [
        draft.target.clone(),
        draft.name.clone(),
        draft.args.clone(),
        draft.group.clone(),
        draft.source.clone(),
    ];
    let Some(edits) = with(|app| {
        app.panel.form = Some(FormPage::new(draft, error, &app.shared.list));
        app.panel.open(Page::Form);
        app.edits
    }) else {
        return;
    };
    for (edit, text) in edits[1..].iter().zip(texts) {
        // SAFETY: 이 스레드의 창이다.
        let _ = unsafe { SetWindowTextW(*edit, &HSTRING::from(text)) };
    }
    sync_edits();
    access::name_edits();
    access::announce(error);
    focus_field(TARGET);
}

pub fn edit(id: &str, error: &str) {
    if !leave_form() {
        return;
    }
    if let Some(draft) = with(|app| Draft::load(&app.shared.config, id)).flatten() {
        show_panel();
        show_form(draft, error);
    }
}

/// 입력 칸에 커서를 놓고 내용을 모두 고른다. 여러 줄 칸은 실수로 덮어쓰지 않게 고르지 않는다.
pub fn focus_field(index: usize) {
    let Some(edit) = with(|app| app.edits[index]) else {
        return;
    };
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        let _ = SetFocus(Some(edit));
        let start = if index == BODY { usize::MAX } else { 0 };
        SendMessageW(edit, EM_SETSEL, Some(WPARAM(start)), Some(LPARAM(-1)));
    }
}

/// 편집 중인 내용을 고친다.
pub fn draft(f: impl FnOnce(&mut Draft)) {
    with(|app| {
        if let Some(form) = &mut app.panel.form {
            f(&mut form.draft);
            form.error.clear();
        }
    });
}

pub fn set_field(index: usize, text: &str) {
    if let Some(edit) = with(|app| app.edits[index]) {
        // SAFETY: 이 스레드의 창이다. 바뀐 내용은 EN_CHANGE로 돌아온다.
        let _ = unsafe { SetWindowTextW(edit, &HSTRING::from(text)) };
    }
}

/// 저장소를 모아 둔 폴더를 새로 추가하면 저장소 표로 여는 것을 먼저 골라 둔다.
fn suggest_table(draft: &mut Draft, path: &Path) {
    if draft.id.is_none() && draft.kind == Kind::Folder && git::has_repos(path) {
        draft.open_with = OpenWith::Repos;
    }
}

pub fn browse(panel: HWND) {
    let now = with(|app| {
        let draft = &app.panel.form.as_ref()?.draft;
        let base = app.store.base();
        let start = paths::resolve(base, draft.target.trim());
        let start = if draft.target.trim().is_empty() {
            base.to_path_buf()
        } else {
            start.parent().unwrap_or(base).to_path_buf()
        };
        Some((draft.kind == Kind::Folder, start, base.to_path_buf()))
    });
    if let Some((folder, start, base)) = now.flatten()
        && let Some(path) = dialog::pick(panel, folder, &start)
    {
        set_field(TARGET, &paths::to_stored(&base, &path));
        draft(|draft| suggest_table(draft, &path));
        focus_field(NAME);
    }
}

pub fn save() {
    let Some(draft) = with(|app| app.panel.form.as_ref().map(|form| form.draft.clone())).flatten()
    else {
        return;
    };
    match change(|base, config| draft.apply(base, config)) {
        Ok(id) => {
            set_field(0, "");
            let blocked = with(|app| {
                app.panel.reveal(draft.kind, id);
                let hotkey = Hotkey::parse(&draft.hotkey).map(|x| x.to_string());
                hotkey.filter(|text| app.shared.blocked.contains(text))
            });
            sync_edits();
            if let Some(text) = blocked.flatten() {
                dialog::warning(
                    false,
                    &format!(
                        "저장했습니다.\n\n{text}은(는) 다른 프로그램이 쓰고 있어 지금은 동작하지 않습니다."
                    ),
                );
            }
        }
        Err(error) => {
            // 아래쪽 줄에 들어가게 첫 줄만 보여 준다.
            let text = error.to_string();
            let text = text.lines().next().unwrap_or_default();
            with(|app| {
                if let Some(form) = &mut app.panel.form {
                    form.error = text.into();
                }
            });
            access::announce(text);
        }
    }
}

pub fn delete(id: &str) {
    let name = with(|app| {
        let entry = app.shared.list.iter().find(|entry| entry.id == id)?;
        Some(entry.name.clone())
    });
    let Some(name) = name.flatten() else {
        return;
    };
    if !dialog::confirm(&format!(
        "목록에서 지울까요?\n\n{name}\n\n실제 파일이나 폴더는 지우지 않습니다."
    )) {
        return;
    }
    let done = report(change(|_, config| {
        edit::remove(config, id);
        Ok(())
    }));
    if done.is_some() {
        with(|app| app.panel.ui.focus = None);
        report(forget(id));
    }
}

/// 나중에 같은 이름으로 추가한 항목이 옛 기록을 이어받지 않게 한다.
pub fn forget(id: &str) -> Result<()> {
    updates::forget(id);
    let saved = with(|app| {
        app.shared.state.apps.remove(id);
        app.store.save_state(&app.shared.state)
    });
    saved.unwrap_or(Ok(()))
}

pub fn shift(id: &str, delta: isize) {
    let moved = report(change(|_, config| {
        edit::shift(config, id, delta);
        Ok(())
    }));
    if moved.is_some() {
        reveal(id);
    }
}

pub fn toggle_line(id: &str) {
    report(change(|_, config| {
        edit::toggle_line(config, id);
        Ok(())
    }));
}

pub fn pin(id: &str, before: Option<&str>) {
    let done = report(change(|_, config| edit::pin(config, id, before)));
    if done.is_some() {
        access::announce("자주 쓰는 앱에 등록했습니다");
    }
}

pub fn unpin(id: &str) {
    let done = report(change(|_, config| {
        edit::unpin(config, id);
        Ok(())
    }));
    if done.is_some() {
        access::announce("자주 쓰는 앱에서 뺐습니다");
    }
}

pub fn reveal(id: &str) {
    with(|app| {
        // 검색 결과에서는 순서가 그대로라 고른 줄만 남긴다.
        let kind = app.shared.list.iter().find(|x| x.id == id).map(|x| x.kind);
        if let Some(kind) = kind {
            app.panel.reveal(kind, id.into());
        }
    });
}

/// 주 창에 끌어다 놓은 파일들.
pub fn dropped(drop: HDROP) {
    let mut paths = Vec::new();
    // SAFETY: WM_DROPFILES로 받은 핸들이고 여기서 한 번만 돌려준다.
    unsafe {
        for index in 0..DragQueryFileW(drop, u32::MAX, None) {
            let mut text = vec![0; DragQueryFileW(drop, index, None) as usize + 1];
            let length = DragQueryFileW(drop, index, Some(&mut text)) as usize;
            paths.push(PathBuf::from(String::from_utf16_lossy(&text[..length])));
        }
        DragFinish(drop);
    }
    let Some((panel, base)) = with(|app| (app.panel.ui.hwnd, app.store.base().to_path_buf()))
        .filter(|_| !paths.is_empty())
    else {
        return;
    };
    // SAFETY: 이 스레드의 창이다.
    let _ = unsafe { SetForegroundWindow(panel) };
    let mut drafts: Vec<Draft> = paths
        .iter()
        .map(|path| {
            let mut draft = shortcut::draft(&base, path);
            let target = paths::resolve(&base, &draft.target);
            suggest_table(&mut draft, &target);
            draft
        })
        .collect();
    if drafts.len() == 1 {
        let dropped = drafts.remove(0);
        // 새 항목을 쓰던 중이면 쓴 내용은 두고 대상만 바꾼다.
        let written = with(|app| {
            let form = app.panel.form.as_ref()?;
            let new = app.panel.page == Page::Form && form.draft.id.is_none() && form.dirty();
            new.then(|| (form.opened.clone(), form.draft.clone()))
        });
        let mut draft = dropped.clone();
        if let Some((opened, now)) = written.flatten() {
            draft.keep_edits(&opened, &now);
        } else if !leave_form() {
            return;
        }
        show_form(draft, "");
        with(|app| {
            if let Some(form) = &mut app.panel.form {
                form.opened = dropped;
            }
        });
        focus_field(NAME);
        return;
    }
    if !leave_form() {
        return;
    }
    // 여러 개면 화면을 거치지 않고 한꺼번에 넣는다.
    let mut failed = Vec::new();
    let added = report(change(|base, config| {
        let mut last = None;
        for (draft, path) in drafts.iter().zip(&paths) {
            match draft.apply(base, config) {
                Ok(id) => last = Some((draft.kind, id)),
                Err(error) => failed.push(format!("{}: {error}", path.display())),
            }
        }
        Ok(last)
    }));
    if let Some((kind, id)) = added.flatten() {
        set_field(0, "");
        with(|app| app.panel.reveal(kind, id));
        sync_edits();
    }
    redraw(panel);
    if !failed.is_empty() {
        dialog::warning(
            false,
            &format!(
                "추가하지 못한 항목이 있습니다.\n\n{}",
                crate::commands::list(&failed)
            ),
        );
    }
}

// ── 브라우저 즐겨찾기 ──────────────────────────────────

pub fn show_import() {
    with(|app| {
        app.panel.import = ImportPage::open();
        app.panel.open(Page::Import);
    });
    sync_edits();
}

pub fn import() {
    let found = with(|app| {
        let sites = app.panel.import.sites();
        let own = |(a, b, c): &(&str, &str, &str)| (a.to_string(), b.to_string(), c.to_string());
        sites.iter().map(own).collect::<Vec<_>>()
    });
    let Some(found) = found.filter(|found| !found.is_empty()) else {
        return;
    };
    let added = report(change(|_, config| {
        let found = found.iter().map(|(a, b, c)| (&**a, &**b, &**c));
        Ok(edit::import_sites(config, found))
    }));
    if added.is_some() {
        with(|app| {
            app.panel.open(Page::Main);
            app.panel.set_tab(Kind::Site);
        });
        sync_edits();
    }
}

// ── 설정 ───────────────────────────────────────────────

pub fn show_settings() {
    with(|app| {
        app.panel.settings.refresh();
        app.panel.open(Page::Settings);
    });
    sync_edits();
}

pub fn toggle_login() {
    let Some((exe, on)) = with(|app| {
        let page = &app.panel.settings;
        (page.exe.clone(), page.login != Registered::Yes)
    }) else {
        return;
    };
    report(autostart::set(&exe, on));
    with(|app| app.panel.settings.refresh());
}

pub fn toggle_show_panel() {
    report(change(|_, config| {
        config.settings.show_panel_on_startup ^= true;
        Ok(())
    }));
}

// ── 단축키 ─────────────────────────────────────────────

/// 설정대로 단축키를 다시 등록한다. 단축키의 번호는 `hotkeys`의 순서 + 1이다.
pub fn bind_hotkeys() {
    with(|app| {
        let panel = Some(app.panel.ui.hwnd);
        unbind(app);
        app.shared.blocked.clear();
        for (command, text) in hotkey::bindings(&app.shared.config) {
            let registered = Hotkey::parse(text).is_some_and(|key| {
                let id = app.hotkeys.len() as i32 + 1;
                let modifiers = HOT_KEY_MODIFIERS(key.modifiers) | MOD_NOREPEAT;
                // SAFETY: 이 스레드의 창이다.
                unsafe { RegisterHotKey(panel, id, modifiers, key.key) }.is_ok()
            });
            if registered {
                app.hotkeys.push(command);
            } else {
                app.shared.blocked.insert(text.into());
            }
        }
    });
}

fn unbind(app: &mut App) {
    for id in 1..=app.hotkeys.len() as i32 {
        // SAFETY: 이 스레드의 창에 등록한 번호다.
        let _ = unsafe { UnregisterHotKey(Some(app.panel.ui.hwnd), id) };
    }
    app.hotkeys.clear();
}

/// 시작할 때 등록하지 못한 단축키를 알린다.
pub fn report_blocked() {
    let blocked = with(|app| {
        let mut list: Vec<String> = app.shared.blocked.iter().cloned().collect();
        list.sort();
        list.join(", ")
    });
    if let Some(list) = blocked.filter(|list| !list.is_empty()) {
        let text = format!("다른 프로그램이 쓰고 있습니다: {list}\n설정에서 바꿀 수 있습니다.");
        let click = Action::ShowSettings;
        balloon(false, "쓸 수 없는 단축키가 있습니다", &text, click);
    }
}

pub fn hotkey_pressed(id: usize) {
    let command = with(|app| app.hotkeys.get(id.wrapping_sub(1)).cloned());
    match command.flatten() {
        Some(Command::Panel) => {
            let Some((panel, ..)) = handles() else {
                return;
            };
            // SAFETY: 조회만 한다.
            if unsafe { GetForegroundWindow() } == panel {
                hide_panel();
            } else {
                show_panel();
            }
        }
        Some(Command::Menu) => {
            let mut at = POINT::default();
            // SAFETY: 출력 변수는 호출이 끝날 때까지 살아 있다.
            let _ = unsafe { GetCursorPos(&mut at) };
            show_menu(Content::Tray, Some(at));
        }
        Some(Command::Open(id)) => open(&id, false),
        None => {}
    }
}

/// 다음에 누르는 키를 단축키로 받는다.
pub fn start_capture(slot: Slot) {
    let panel = with(|app| {
        // 지금 쓰는 단축키도 다시 누를 수 있게 잠시 풀어 둔다.
        unbind(app);
        app.shared.capturing = Some(slot);
        app.panel.ui.focus = Some(Action::Capture(slot));
        app.panel.ui.hwnd
    });
    // SAFETY: 이 스레드의 창이다.
    let _ = unsafe { SetFocus(panel) };
}

pub fn end_capture() {
    let capturing = with(|app| app.shared.capturing.take()).flatten();
    if capturing.is_some() {
        bind_hotkeys();
    }
}

/// 단축키를 받는 중에 누른 키. 처리했으면 `true`.
pub fn capture(key: VIRTUAL_KEY) -> bool {
    let Some(slot) = with(|app| app.shared.capturing).flatten() else {
        return false;
    };
    if matches!(
        key,
        VK_SHIFT
            | VK_LSHIFT
            | VK_RSHIFT
            | VK_CONTROL
            | VK_LCONTROL
            | VK_RCONTROL
            | VK_MENU
            | VK_LMENU
            | VK_RMENU
            | VK_LWIN
            | VK_RWIN
    ) {
        return true;
    }
    // SAFETY: 조회만 한다.
    let down = |key: VIRTUAL_KEY| unsafe { GetKeyState(key.0.into()) } < 0;
    let mut modifiers = 0;
    for (on, value) in [
        (down(VK_LWIN) || down(VK_RWIN), hotkey::WIN),
        (down(VK_CONTROL), hotkey::CTRL),
        (down(VK_MENU), hotkey::ALT),
        (down(VK_SHIFT), hotkey::SHIFT),
    ] {
        if on {
            modifiers |= value;
        }
    }
    let text = match key {
        VK_ESCAPE if modifiers == 0 => {
            end_capture();
            return true;
        }
        VK_TAB if modifiers & !hotkey::SHIFT == 0 => {
            end_capture();
            return false;
        }
        VK_DELETE | VK_BACK if modifiers == 0 => String::new(),
        _ => match Hotkey::new(modifiers, key.0.into()) {
            Some(hotkey) => hotkey.to_string(),
            // 아직 조합이 안 된다. 계속 기다린다.
            None => return true,
        },
    };
    if slot == Slot::Item {
        draft(|draft| draft.hotkey = text);
    } else {
        let result = change(|_, config| {
            let own = if slot == Slot::Panel {
                Command::Panel
            } else {
                Command::Menu
            };
            if let Some(hotkey) = Hotkey::parse(&text)
                && let Some(name) = hotkey::owner(config, hotkey, Some(&own))
            {
                anyhow::bail!("이미 쓰는 단축키입니다.\n\n{text}: {name}");
            }
            let place = if slot == Slot::Panel {
                &mut config.settings.panel_hotkey
            } else {
                &mut config.settings.menu_hotkey
            };
            *place = (!text.is_empty()).then_some(text);
            Ok(())
        });
        end_capture();
        report(result);
        return true;
    }
    end_capture();
    true
}

// ── 자동 실행 ──────────────────────────────────────────

/// 함께 실행하기로 한 앱을 순서대로 켠다. Shift를 누르고 있으면 건너뛴다.
pub fn auto_run() {
    // SAFETY: 조회만 한다.
    if unsafe { GetAsyncKeyState(VK_SHIFT.0.into()) } < 0 {
        return;
    }
    let Some((base, config, notifier)) = with(|app| {
        (
            app.store.base().to_path_buf(),
            app.shared.config.clone(),
            app.notifier.clone(),
        )
    }) else {
        return;
    };
    let ids: Vec<String> = model::apps(&config.items)
        .into_iter()
        .filter(|app| app.run_on_startup)
        .map(|app| app.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    // 관리자 권한 창이 떠 있는 동안에도 화면이 멈추지 않게 한다.
    thread::spawn(move || {
        // SAFETY: 이 스레드 안에서 켜고 끈다.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        let results = ids
            .into_iter()
            .map(|id| {
                let result = launch::open(&base, &config, &id, false);
                (id, result.is_ok_and(|opened| opened))
            })
            .collect();
        notifier.send(Event::AutoRun(results));
        unsafe { CoUninitialize() };
    });
}

pub fn auto_run_done(results: Vec<(String, bool)>) {
    let failed = with(|app| {
        let mut failed = Vec::new();
        for (id, opened) in results {
            if opened {
                app.shared.state.record(&id, launch::now());
            } else if let Some(entry) = app.shared.list.iter().find(|entry| entry.id == id) {
                failed.push(entry.name.clone());
            }
        }
        // 실행 횟수는 잃어도 되는 정보라 실패를 알리지 않는다.
        let _ = app.store.save_state(&app.shared.state);
        failed.join(", ")
    });
    if let Some(failed) = failed.filter(|failed| !failed.is_empty()) {
        let click = Action::ShowPanel;
        balloon(false, "함께 실행하지 못한 앱이 있습니다", &failed, click);
    }
}

/// 키보드로 고른 자리에 맞춰 Windows의 입력 위치를 옮긴다.
pub fn apply_focus() {
    let field = with(|app| match app.panel.ui.focus {
        Some(Action::Field(index)) => Some(index),
        _ => None,
    });
    match field.flatten() {
        Some(index) => focus_field(index),
        None => {
            // SAFETY: 이 스레드의 창이다.
            let _ = unsafe { SetFocus(focus_target()) };
        }
    }
}
