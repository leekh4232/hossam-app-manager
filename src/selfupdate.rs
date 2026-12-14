//! 이 프로그램의 exe를 새 버전으로 바꾼다. 새 버전이 켜지지 않으면 이전 버전으로 되돌린다.

use std::{
    fs,
    os::windows::io::AsRawHandle,
    path::{Path, PathBuf},
    process::Command,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT},
        System::Threading::{
            CreateEventW, EVENT_MODIFY_STATE, OpenEventW, SetEvent, WaitForMultipleObjects,
        },
    },
    core::{PCWSTR, w},
};

use crate::{install, model::Release, net, store::Store};

/// 이 프로그램을 가리키는 id. 다른 항목의 id에는 '*'가 들어갈 수 없다.
pub const ID: &str = "*";
/// 새 버전을 켤 때 붙이는 옵션.
pub const FLAG: &str = "--updated";

const READY: PCWSTR = w!(r"Local\HossamAppManager.Ready");
/// 새 버전이 이 시간(밀리초) 안에 켜지지 않으면 되돌린다.
const LIMIT: u32 = 20_000;
const DATA: [&str; 2] = ["apps.json", "state.json"];

fn work(store: &Store) -> PathBuf {
    store.data_dir().join("update").join("self")
}

fn new_exe(store: &Store) -> PathBuf {
    work(store).join("new.exe")
}

fn old_exe(exe: &Path) -> PathBuf {
    let mut name = exe.as_os_str().to_owned();
    name.push(".old");
    name.into()
}

/// 새 exe를 받아 확인한다. 아직 바꾸지는 않는다.
pub fn download(
    store: &Store,
    release: &Release,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<()> {
    if release.sha256.is_empty() {
        bail!("게시된 해시가 없어 안전한 파일인지 확인할 수 없습니다.");
    }
    let file = new_exe(store);
    let _ = fs::remove_dir_all(work(store));
    fs::create_dir_all(work(store))?;
    let result = (|| {
        if net::download(&release.url, &file, progress)? != release.sha256 {
            bail!("받은 파일이 게시된 해시와 다릅니다. 설치하지 않았습니다.");
        }
        if fs::read(&file)?.get(..2) != Some(b"MZ") {
            bail!("받은 파일이 exe가 아닙니다.");
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_dir_all(work(store));
    }
    result
}

/// 받아 둔 exe로 바꾸고 켠다. 화면을 닫고 실행 중 표시를 놓은 뒤에 부른다.
/// `show`가 아니면 새 버전이 창을 열지 않는다. 오류를 돌려줄 때는 이전 버전의 파일로 되돌린 뒤다.
pub fn switch(store: &Store, exe: &Path, show: bool) -> Result<()> {
    let (data, work, old) = (store.data_dir(), work(store), old_exe(exe));
    // 새 버전이 저장 형식을 바꾸면 이전 버전은 읽지 못한다.
    for name in DATA {
        if data.join(name).exists() {
            fs::copy(data.join(name), work.join(name))?;
        }
    }
    if fs::remove_file(&old).is_err() && old.exists() {
        // AI 프로그램이 켜 둔 중계 역할은 예전 exe로 돌고 있어 지울 수 없다. 이름은 바꿀 수 있다.
        let time = SystemTime::now().duration_since(UNIX_EPOCH)?.as_millis();
        fs::rename(&old, work.join(format!("old-{time}.exe")))?;
    }
    // 실행 중인 exe도 이름은 바꿀 수 있다.
    install::shift(exe, &old).context("exe의 이름을 바꾸지 못했습니다")?;
    if let Err(error) = install::shift(&new_exe(store), exe) {
        install::shift(&old, exe)?;
        return Err(error).context("새 exe를 넣지 못했습니다");
    }
    let Err(error) = start(exe, show) else {
        return Ok(());
    };
    let restore = || -> Result<()> {
        install::shift(exe, &new_exe(store))?;
        install::shift(&old, exe)?;
        for name in DATA {
            if work.join(name).exists() {
                fs::copy(work.join(name), data.join(name))?;
            }
        }
        Ok(())
    };
    restore().with_context(|| {
        format!(
            "이전 버전으로 되돌리지 못했습니다. 이 파일의 이름에서 .old를 지우면 됩니다.\n{}",
            old.display()
        )
    })?;
    Err(error.context("새 버전이 켜지지 않아 이전 버전으로 되돌렸습니다"))
}

/// 새 버전을 켜고 화면까지 준비했다고 알릴 때까지 기다린다.
fn start(exe: &Path, show: bool) -> Result<()> {
    // SAFETY: 이름은 정적 문자열이고 핸들은 이 함수가 끝날 때까지 살아 있다.
    unsafe {
        let ready = CreateEventW(None, true, false, READY)?;
        let result = (|| {
            let tray = (!show).then_some("--tray");
            let mut child = Command::new(exe).arg(FLAG).args(tray).spawn()?;
            let handles = [ready, HANDLE(child.as_raw_handle())];
            match WaitForMultipleObjects(&handles, false, LIMIT) {
                WAIT_OBJECT_0 => Ok(()),
                WAIT_TIMEOUT => {
                    let _ = child.kill();
                    child.wait()?;
                    bail!("{}초 동안 응답이 없습니다", LIMIT / 1000)
                }
                _ => bail!("종료 코드 {}", child.wait()?.code().unwrap_or(-1)),
            }
        })();
        let _ = CloseHandle(ready);
        result
    }
}

/// 새 버전이 정상으로 켜졌다고 이전 버전에 알린다.
pub fn ready() {
    // SAFETY: 기다리는 쪽이 없으면 열리지 않는다.
    unsafe {
        if let Ok(event) = OpenEventW(EVENT_MODIFY_STATE, false, READY) {
            let _ = SetEvent(event);
            let _ = CloseHandle(event);
        }
    }
}

/// 지난 업데이트가 남긴 파일을 지운다.
pub fn clean(store: &Store, exe: &Path) {
    let _ = fs::remove_file(old_exe(exe));
    let _ = fs::remove_dir_all(work(store));
}
