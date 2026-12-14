//! 업데이트 화면과 저장소 표의 동작.

use std::path::{Path, PathBuf};

use hossam_app_manager::{
    catalog::Kind,
    edit, git, install, launch,
    model::{self, OpenWith, UpdateCheck},
    paths, selfupdate,
    sync::{self, Mode},
    update::{self, Checked},
};
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, IsWindowVisible, KillTimer, PostQuitMessage, SetTimer,
};

use super::{
    super::{
        panel::Page,
        repos_page::Load,
        updates_page::{self, Note, Outcome},
    },
    Action, App, Next, access, balloon, handles, manage, report, save_window, show_panel,
    sync_edits, with,
};
use crate::dialog;

const TIMER: usize = 1;
/// 켜자마자 인터넷에 접속하지 않는다. 로그인할 때 켜졌으면 아직 연결되지 않았을 수 있다.
const FIRST: u32 = 30_000;
const EVERY: u32 = 60 * 60 * 1000;
/// 매일 같은 시각에 켜는 PC에서 하루씩 밀리지 않게 24시간보다 조금 짧게 둔다.
const DAY: u64 = 20 * 60 * 60;

pub fn start_timer() {
    set_timer(FIRST);
}

fn set_timer(wait: u32) {
    if let Some((panel, ..)) = handles() {
        // SAFETY: 이 스레드의 창이다.
        unsafe { SetTimer(Some(panel), TIMER, wait, None) };
    }
}

/// 켤 때 업데이트하기로 했거나 마지막 확인에서 하루가 지났으면 새 버전을 찾는다.
pub fn tick() {
    if let Some((panel, ..)) = handles() {
        // SAFETY: 이 스레드의 창이다.
        let _ = unsafe { KillTimer(Some(panel), TIMER) };
    }
    set_timer(EVERY);
    with(|app| {
        let due = app.shared.state.checked.is_none_or(|time| {
            let now = updates_page::now();
            // PC의 시계를 되돌려 놓았으면 기록이 미래일 수 있다.
            time > now || now - time > DAY
        });
        let daily = app.shared.config.settings.update_check == UpdateCheck::Daily;
        if app.update_all || due && daily {
            app.check(true);
        }
    });
}

impl App {
    pub fn check(&mut self, quiet: bool) {
        let notifier = self.notifier.clone();
        self.panel.updates.check(&self.shared, quiet, notifier);
    }

    pub fn install(&mut self, ids: &[String], close: bool) {
        let notifier = self.notifier.clone();
        let page = &mut self.panel.updates;
        page.install(&self.shared, ids, close, notifier);
    }
}

pub fn show() {
    with(|app| {
        app.panel.open(Page::Updates);
        app.panel.updates.refresh(&app.shared);
        // 이번에 켠 뒤로 확인한 적이 없으면 바로 확인한다.
        if app.panel.updates.checks.is_empty() {
            app.check(false);
        }
    });
    sync_edits();
}

pub fn check() {
    with(|app| app.check(false));
}

/// 백업이 읽는 파일을 바꾸지 않는다.
fn backing_up() -> bool {
    let running = with(|app| app.panel.backup.running()) == Some(true);
    if running {
        dialog::info(false, "백업이 끝난 뒤에 업데이트해 주세요.");
    }
    running
}

pub fn start() {
    if backing_up() {
        return;
    }
    with(|app| {
        let ids = app.panel.updates.picked(&app.shared.state);
        app.install(&ids, false);
    });
}

fn name(id: &str) -> Option<String> {
    with(|app| {
        let entry = app.shared.list.iter().find(|entry| entry.id == id)?;
        Some(entry.name.clone())
    })
    .flatten()
}

pub fn close_and_update(id: &str) {
    if backing_up() {
        return;
    }
    let Some(name) = name(id) else { return };
    if dialog::confirm(&format!(
        "{name}을(를) 닫고 업데이트할까요?\n\n저장하지 않은 내용이 있으면 그 앱이 묻습니다. \
         닫히지 않으면 업데이트하지 않습니다."
    )) {
        with(|app| app.install(&[id.into()], true));
    }
}

pub fn revert(id: &str) {
    if backing_up() {
        return;
    }
    let Some(name) = name(id) else { return };
    if dialog::confirm(&format!(
        "{name}을(를) 업데이트하기 전의 버전으로 되돌릴까요?"
    )) {
        with(|app| {
            let notifier = app.notifier.clone();
            app.panel.updates.revert(&app.shared, id, notifier);
        });
    }
}

pub fn open_page(id: &str) {
    let url = with(|app| {
        let apps = model::apps(&app.shared.config.items);
        let app = apps.into_iter().find(|app| app.id == id)?;
        Some(app.website.clone())
    });
    if let Some(url) = url.flatten() {
        report(launch::open_page(&url));
    }
}

pub fn toggle_daily() {
    report(manage::change(|_, config| {
        let daily = &mut config.settings.update_check;
        *daily = match daily {
            UpdateCheck::Daily => UpdateCheck::Manual,
            UpdateCheck::Manual => UpdateCheck::Daily,
        };
        Ok(())
    }));
}

/// 다음에 켤 때부터 적용한다. 끄면 아직 시작하지 않은 업데이트도 하지 않는다.
pub fn toggle_on_startup() {
    report(manage::change(|_, config| {
        config.settings.update_on_startup ^= true;
        Ok(())
    }));
    with(|app| app.update_all &= app.shared.config.settings.update_on_startup);
}

// ── 작업 결과 ──────────────────────────────────────────

pub fn checked(id: String, result: Result<Checked, String>) {
    with(|app| {
        // 확인하지 못했으면 전에 찾은 것을 그대로 둔다.
        if let Ok(checked) = &result {
            match &checked.found {
                Some(release) => {
                    let found = &mut app.shared.state.found;
                    found.insert(id.clone(), release.clone());
                }
                None => {
                    app.shared.state.found.remove(&id);
                }
            }
        }
        app.panel.updates.checked(id, result);
    });
}

pub fn check_done() {
    let result = with(|app| {
        let quiet = app.panel.updates.check_done();
        // 하나도 확인하지 못했으면(인터넷 끊김 등) 다음 시간에 다시 해 본다.
        let checks = &app.panel.updates.checks;
        let reached = checks.values().any(Result::is_ok);
        if reached {
            app.shared.state.checked = Some(updates_page::now());
        }
        let all = app.update_all && quiet;
        if all && reached {
            app.update_all = false;
        }
        app.forget_gone();
        let saved = app.store.save_state(&app.shared.state);
        let fresh = updates_page::fresh(&app.shared.state);
        let apps = model::apps(&app.shared.config.items);
        let mut auto: Vec<String> = apps
            .into_iter()
            .filter(|app| (all || app.auto_update) && fresh.contains(&app.id))
            .map(|app| app.id.clone())
            .collect();
        app.update_self = all && fresh.iter().any(|id| id == selfupdate::ID);
        if app.update_self {
            auto.push(selfupdate::ID.into());
        }
        let text = app.panel.updates.title(&app.shared.state);
        let auto = if app.panel.backup.running() {
            Vec::new()
        } else {
            auto
        };
        (quiet, saved, auto, fresh.len(), text)
    });
    let Some((quiet, saved, auto, count, text)) = result else {
        return;
    };
    if !quiet {
        report(saved);
        access::announce(&text);
        return;
    }
    if !auto.is_empty() {
        with(|app| app.install(&auto, false));
    } else if count > 0 && !watching() {
        let title = format!("새 버전이 {count}개 있습니다");
        let text = "누르면 업데이트 화면을 엽니다.";
        balloon(true, &title, text, Action::ShowUpdates);
    }
}

impl App {
    /// 목록에서 사라졌거나 출처를 없앤 앱의 기록을 지운다.
    pub fn forget_gone(&mut self) {
        let targets = update::targets(self.store.base(), &self.shared.config);
        let ids: Vec<String> = targets.into_iter().map(|target| target.id).collect();
        let live = |id: &String| id == selfupdate::ID || ids.contains(id);
        self.shared.state.found.retain(|id, _| live(id));
        self.panel.updates.checks.retain(|id, _| live(id));
    }
}

fn watching() -> bool {
    // SAFETY: 조회만 한다.
    handles().is_some_and(|(panel, ..)| unsafe { GetForegroundWindow() } == panel)
}

pub fn installed(id: String, outcome: Outcome) {
    let renamed = with(|app| {
        let mut renamed = None;
        let note = match outcome {
            Outcome::Done(done) => {
                let state = &mut app.shared.state;
                state.found.remove(&id);
                let record = state.apps.entry(id.clone()).or_default();
                record.skipped.clear();
                let version = done.installed.version.clone();
                record.installed = Some(done.installed);
                renamed = done.renamed;
                let old = app.panel.updates.checks.insert(
                    id.clone(),
                    Ok(Checked {
                        current: version.clone(),
                        found: None,
                    }),
                );
                let old = old.and_then(Result::ok).map(|old| old.current);
                let text = match old.filter(|old| !old.is_empty()) {
                    Some(old) => format!("업데이트했습니다. {old} → {version}"),
                    None => format!("업데이트했습니다. {version}"),
                };
                (text, false, false)
            }
            Outcome::Busy => ("켜져 있어 건너뛰었습니다".into(), true, true),
            Outcome::Failed(text) => (text.lines().next().unwrap_or_default().into(), true, false),
        };
        let (text, warn, busy) = note;
        let note = Note { text, warn, busy };
        app.panel.updates.notes.insert(id.clone(), note);
        app.reload_icon(&id);
        (renamed, app.store.save_state(&app.shared.state))
    });
    if let Some((renamed, saved)) = renamed {
        report(saved);
        if let Some(exe) = renamed {
            moved(&id, &exe);
        }
    }
}

/// 새 버전에서 파일 이름이 바뀌었으면 목록의 경로도 바꾼다.
fn moved(id: &str, exe: &Path) {
    report(manage::change(|base, config| {
        edit::set_path(config, id, paths::to_stored(base, exe));
        Ok(())
    }));
}

pub fn reverted(id: String, result: Result<(PathBuf, Option<model::Installed>), String>) {
    let text = match result {
        Err(text) => (text, true),
        Ok((exe, before)) => {
            let saved = with(|app| {
                let target = app
                    .shared
                    .list
                    .iter()
                    .find(|entry| entry.id == id)
                    .map(|entry| paths::resolve(app.store.base(), &entry.target));
                let record = app.shared.state.apps.entry(id.clone()).or_default();
                let now = std::mem::replace(&mut record.installed, before);
                record.skipped = now.map(|now| now.version).unwrap_or_default();
                // 바꾸기 전의 버전은 다시 확인할 때 알 수 있다.
                app.panel.updates.checks.remove(&id);
                app.reload_icon(&id);
                let saved = app.store.save_state(&app.shared.state);
                // 등록한 파일과 업데이트한 파일이 다른 앱(HFS)은 경로를 바꾸지 않는다.
                let renamed = target.is_some_and(|target| target != exe && !target.exists());
                (saved, renamed)
            });
            if let Some((saved, renamed)) = saved {
                report(saved);
                if renamed {
                    moved(&id, &exe);
                }
            }
            ("이전 버전으로 되돌렸습니다".into(), false)
        }
    };
    let note = Note {
        text: text.0,
        warn: text.1,
        busy: false,
    };
    with(|app| app.panel.updates.notes.insert(id, note));
}

/// 다시 시작하면 잃거나 끊기는 일을 하고 있다.
fn busy(app: &App) -> bool {
    app.panel.page == Page::Form
        || app.panel.backup.running()
        || app.panel.repos.syncing()
        || app.ai.busy()
}

/// `ready`는 받아 둔 이 프로그램의 새 버전이다.
pub fn install_done(ready: Option<String>) {
    // 묻지 않고 받은 버전은 방해되지 않을 때만 바꾼다. 아니면 다음에 켤 때 다시 한다.
    let later = with(|app| std::mem::take(&mut app.update_self) && busy(app)) == Some(true);
    if let Some(version) = ready.filter(|_| !later) {
        // SAFETY: 조회만 한다.
        let show = handles().is_some_and(|(panel, ..)| unsafe { IsWindowVisible(panel) }.as_bool());
        save_window();
        with(|app| {
            app.panel.updates.install_done();
            app.panel.repos.stop_and_wait();
            app.next = Some(Next { version, show });
        });
        // SAFETY: 메시지 루프를 끝낸다. 남은 일은 commands가 한다.
        unsafe { PostQuitMessage(0) };
        return;
    }
    let (good, bad) = with(|app| {
        let page = &mut app.panel.updates;
        page.refresh(&app.shared);
        page.install_done()
    })
    .unwrap_or_default();
    let text = match (good, bad) {
        (0, 0) => return,
        (good, 0) => format!("{good}개를 마쳤습니다"),
        (0, bad) => format!("{bad}개를 하지 못했습니다"),
        (good, bad) => format!("{good}개를 마치고 {bad}개는 하지 못했습니다"),
    };
    access::announce(&text);
    if !watching() {
        let title = format!("업데이트: {text}");
        let text = "누르면 자세한 내용을 봅니다.";
        balloon(bad == 0, &title, text, Action::ShowUpdates);
    }
}

// ── 저장소 표 ──────────────────────────────────────────

/// 폴더를 저장소 표로 열기로 했으면 열고 `true`를 돌려준다.
pub fn open_repos(id: &str) -> bool {
    let chosen = with(|app| {
        let mut folders = app.shared.config.folders.iter();
        folders.any(|folder| folder.id == id && folder.open_with == OpenWith::Repos)
    });
    if chosen == Some(true) {
        show_repos(id);
    }
    chosen == Some(true)
}

pub fn show_repos(id: &str) {
    let found = with(|app| {
        let mut list = app.shared.list.iter();
        let entry = list.find(|entry| entry.id == id && entry.kind == Kind::Folder)?;
        let home = paths::resolve(app.store.base(), &entry.target);
        let notifier = app.notifier.clone();
        app.panel.repos.open(id, &entry.name, home, notifier);
        app.panel.open(Page::Repos);
        Some(())
    });
    if found.flatten().is_some() {
        show_panel();
        sync_edits();
    }
}

pub fn load(load: Load) {
    with(|app| app.panel.repos.load(load, app.notifier.clone()));
}

/// 저장소를 모두 동기화한다. 새로 커밋할 것이 있으면 먼저 묻는다.
pub fn ask_sync(round: usize) {
    const SHOWN: usize = 10;
    let plan = with(|app| {
        let page = &app.panel.repos;
        page.is_round(round).then(|| page.plan())
    });
    let Some((paths, dirty)) = plan.flatten() else {
        return;
    };
    if !dirty.is_empty() {
        let mut list: Vec<String> = dirty
            .iter()
            .take(SHOWN)
            .map(|(name, count)| format!("- {name}: 파일 {count}개"))
            .collect();
        if dirty.len() > SHOWN {
            list.push(format!("- 그 밖의 저장소 {}개", dirty.len() - SHOWN));
        }
        let text = format!(
            "저장소 {}개의 바뀐 파일을 모두 커밋해 원격에 올릴까요?\n\n{}\n\n커밋 메시지: {}\n\n\
             메시지를 직접 쓰려면 먼저 커밋한 뒤에 동기화하세요.",
            dirty.len(),
            list.join("\n"),
            sync::message(),
        );
        if !dialog::confirm(&text) {
            return;
        }
    }
    start_sync(&paths, Mode::Sync);
}

pub fn start_sync(paths: &[PathBuf], mode: Mode) {
    with(|app| {
        let notifier = app.notifier.clone();
        let page = &mut app.panel.repos;
        page.sync(paths, mode, sync::message(), notifier);
    });
}

pub fn sync_done() {
    let seen = watching();
    let Some((text, bad, id)) = with(|app| {
        let seen = seen && app.panel.page == Page::Repos;
        let (text, bad) = app.panel.repos.synced(seen);
        (text, bad, app.panel.repos.id.clone())
    }) else {
        return;
    };
    access::announce(&text);
    if !seen {
        let note = "누르면 저장소 표를 봅니다.";
        balloon(!bad, &text, note, Action::ShowRepos(id));
    }
}

/// 저장소 하나를 연다.
pub fn open_repo(index: usize, way: OpenWith) {
    let found = with(|app| {
        let repo = app.panel.repos.repos.get(index)?;
        let base = app.store.base().to_path_buf();
        Some((base, app.shared.config.clone(), repo.path.clone()))
    });
    if let Some((base, config, path)) = found.flatten() {
        report(launch::open_dir(&base, &config, &path, way));
    }
}

pub fn open_repo_page(index: usize) {
    let path = with(|app| Some(app.panel.repos.repos.get(index)?.path.clone()));
    if let Some(path) = path.flatten() {
        report(git::web_page(&path).and_then(|url| launch::open_page(&url)));
    }
}

/// 목록에서 지운 앱의 업데이트 기록을 버린다.
pub fn forget(id: &str) {
    with(|app| {
        app.forget_gone();
        app.panel.updates.notes.remove(id);
        install::forget(&app.store, id);
    });
}
