//! 등록된 항목 실행. 등록되지 않은 경로는 이 모듈로 실행할 수 없다.

use std::path::Path;

use anyhow::{Context, Result, bail};
use windows::{
    Win32::{
        Foundation::ERROR_CANCELLED,
        System::SystemInformation::GetLocalTime,
        UI::{
            Shell::{SEE_MASK_FLAG_NO_UI, SEE_MASK_NOASYNC, SHELLEXECUTEINFOW, ShellExecuteExW},
            WindowsAndMessaging::SW_SHOWNORMAL,
        },
    },
    core::{HSTRING, PCWSTR},
};

use crate::{
    model::{self, Config},
    paths,
};

/// `id`가 가리키는 앱, 폴더, 사이트를 연다. 사용자가 관리자 권한 창에서 취소하면 `false`.
pub fn open(base: &Path, config: &Config, id: &str) -> Result<bool> {
    if let Some(app) = model::apps(&config.items).into_iter().find(|x| x.id == id) {
        let target = paths::resolve(base, &app.path);
        check_exists(&target)?;
        let dir = match &*app.work_dir {
            "" if target.is_dir() => target.clone(),
            "" => target.parent().unwrap_or(base).to_path_buf(),
            dir => paths::resolve(base, dir),
        };
        return execute(
            &target.to_string_lossy(),
            &paths::expand_env(&app.args),
            &dir,
        );
    }
    if let Some(folder) = config.folders.iter().find(|x| x.id == id) {
        let target = paths::resolve(base, &folder.path);
        check_exists(&target)?;
        if !target.is_dir() {
            bail!("폴더가 아닙니다.\n{}", target.display());
        }
        return execute(&target.to_string_lossy(), "", &target);
    }
    if let Some(site) = config.sites.iter().find(|x| x.id == id) {
        return execute(web_address(&site.url)?, "", base);
    }
    bail!("등록되지 않은 항목입니다: {id}")
}

/// 항목이 든 폴더를 탐색기로 연다.
pub fn open_folder(path: &Path) -> Result<bool> {
    check_exists(path)?;
    execute(&path.to_string_lossy(), "", path)
}

/// 사이트 자리에 프로그램 경로나 `file:`, `javascript:` 주소를 넣어 실행하지 못하게 막는다.
fn web_address(url: &str) -> Result<&str> {
    let url = url.trim();
    let scheme = url.split_once("://").map(|x| x.0.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("http" | "https") => Ok(url),
        _ => bail!("http나 https로 시작하는 주소만 열 수 있습니다.\n{url}"),
    }
}

fn check_exists(path: &Path) -> Result<()> {
    if !path.exists() {
        bail!("대상이 없습니다.\n{}", path.display());
    }
    Ok(())
}

fn execute(file: &str, args: &str, dir: &Path) -> Result<bool> {
    let (file, args, dir) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // 오류는 이 앱이 한 번만 알린다. NOASYNC가 없으면 호출한 스레드가 곧 끝날 때 실행이 취소된다.
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpFile: PCWSTR(file.as_ptr()),
        lpParameters: PCWSTR(args.as_ptr()),
        lpDirectory: PCWSTR(dir.as_ptr()),
        nShow: SW_SHOWNORMAL.0,
        ..Default::default()
    };
    // SAFETY: 구조체가 가리키는 문자열은 호출이 끝날 때까지 살아 있다.
    match unsafe { ShellExecuteExW(&mut info) } {
        Ok(()) => Ok(true),
        Err(error) if error.code() == ERROR_CANCELLED.to_hresult() => Ok(false),
        Err(error) => {
            Err(error).with_context(|| format!("실행하지 못했습니다.\n{}", file.to_string_lossy()))
        }
    }
}

/// 현지 시각을 `state.json`의 형식으로 돌려준다.
pub fn now() -> String {
    // SAFETY: 인자가 없는 조회 함수다.
    let t = unsafe { GetLocalTime() };
    format!(
        "{:04}-{:02}-{:02}T{:02}:{:02}:{:02}",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 웹_주소만_연다() {
        assert!(web_address(" https://ham.hossam.kr ").is_ok());
        assert!(web_address("HTTP://localhost:8080").is_ok());
        for bad in [
            r"C:\Windows\System32\cmd.exe",
            "file:///C:/a.exe",
            "javascript:alert(1)",
            "ms-settings://x",
            "ham.hossam.kr",
        ] {
            assert!(web_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn 등록되지_않았거나_없는_대상은_실행하지_않는다() {
        let dir = tempfile::tempdir().unwrap();
        let config: Config = serde_json::from_str(
            r#"{"version":1,"items":[{"type":"app","id":"a","name":"A","path":"gone.exe"}],
               "sites":[{"id":"s","name":"S","url":"calc.exe"}]}"#,
        )
        .unwrap();
        for id in ["a", "s", "gone.exe"] {
            assert!(open(dir.path(), &config, id).is_err(), "{id}");
        }
    }
}
