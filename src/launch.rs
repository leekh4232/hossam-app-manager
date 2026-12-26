//! 등록된 항목 실행. 등록되지 않은 경로는 이 모듈로 실행할 수 없다.

use std::path::{Path, PathBuf};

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
    core::{HSTRING, PCWSTR, w},
};

use crate::{
    model::{self, Browser, Config, OpenWith},
    paths,
};

/// `id`가 가리키는 앱, 폴더, 사이트를 연다. 사용자가 관리자 권한 창에서 취소하면 `false`.
/// `admin`은 앱에만 적용한다.
pub fn open(base: &Path, config: &Config, id: &str, admin: bool) -> Result<bool> {
    if let Some(app) = model::apps(&config.items).into_iter().find(|x| x.id == id) {
        let target = paths::resolve(base, &app.path);
        check_exists(&target)?;
        let dir = match &*app.work_dir {
            "" if target.is_dir() => target.clone(),
            "" => target.parent().unwrap_or(base).to_path_buf(),
            dir => paths::resolve(base, dir.trim().trim_matches('"')),
        };
        let file = if target.is_dir() {
            folder(&target)
        } else {
            target.to_string_lossy().into_owned()
        };
        return execute_as(admin, &file, &paths::expand_env(&app.args), &dir);
    }
    if let Some(folder) = config.folders.iter().find(|x| x.id == id) {
        let target = paths::resolve(base, &folder.path);
        check_exists(&target)?;
        if !target.is_dir() {
            bail!("폴더가 아닙니다.\n{}", target.display());
        }
        return open_dir(base, config, &target, folder.open_with);
    }
    if let Some(site) = config.sites.iter().find(|x| x.id == id) {
        let url = web_address(&site.url)?;
        return match site.browser {
            Browser::Default => execute(&url, "", base),
            Browser::Chrome => execute("chrome.exe", &format!("\"{url}\""), base),
            Browser::Edge => execute("msedge.exe", &format!("\"{url}\""), base),
        };
    }
    bail!("등록되지 않은 항목입니다: {id}")
}

/// 등록된 폴더나 그 안의 저장소를 연다.
pub fn open_dir(base: &Path, config: &Config, target: &Path, with: OpenWith) -> Result<bool> {
    match with {
        // 저장소 표는 화면이 맡는다. 화면이 없으면 폴더를 연다.
        OpenWith::Explorer | OpenWith::Repos => execute(&folder(target), "", target),
        OpenWith::VsCode => {
            let code = find_vscode(base, config).context("VS Code를 찾지 못했습니다.")?;
            execute(&code.to_string_lossy(), &quote(target), target)
        }
        // 경로를 인자로 넘기면 ';'이 든 이름에서 잘못 나뉜다. 작업 폴더로 넘긴다.
        OpenWith::Terminal => execute("wt.exe", "-d .", target)
            .or_else(|_| execute("powershell.exe", "-NoExit", target)),
    }
}

/// 웹 페이지를 기본 브라우저로 연다.
pub fn open_page(url: &str) -> Result<bool> {
    execute(&web_address(url)?, "", Path::new("."))
}

/// 항목이 든 폴더를 탐색기로 연다.
pub fn open_folder(path: &Path) -> Result<bool> {
    check_exists(path)?;
    execute(&folder(path), "", path)
}

/// 끝에 `\`를 붙인 폴더의 경로. 없으면 Windows가 `git` 폴더 대신 옆의 `git.cmd`를 실행한다.
fn folder(path: &Path) -> String {
    let text = path.to_string_lossy();
    format!(r"{}\", text.trim_end_matches('\\'))
}

/// 사이트 자리에 프로그램 경로나 `file:`, `javascript:` 주소를 넣어 실행하지 못하게 막는다.
/// 브라우저에 인자로 넘길 때 다른 옵션이 끼어들지 못하게 따옴표와 빈칸도 바꾼다.
pub fn web_address(url: &str) -> Result<String> {
    let url = url.trim();
    let scheme = url.split_once("://").map(|x| x.0.to_ascii_lowercase());
    match scheme.as_deref() {
        Some("http" | "https") if !url.contains(char::is_control) => {
            Ok(url.replace('"', "%22").replace(char::is_whitespace, "%20"))
        }
        _ => bail!("http나 https로 시작하는 주소만 열 수 있습니다.\n{url}"),
    }
}

fn check_exists(path: &Path) -> Result<()> {
    if !path.exists() {
        bail!("대상이 없습니다.\n{}", path.display());
    }
    Ok(())
}

/// 끝의 `\`가 닫는 따옴표를 글자로 바꾸지 않게 한 번 더 적는다(`D:\`).
fn quote(path: &Path) -> String {
    let text = path.display().to_string();
    let end = if text.ends_with('\\') { "\\" } else { "" };
    format!("\"{text}{end}\"")
}

/// 등록된 앱, 이 폴더의 휴대용 설치, PC에 설치된 순서로 찾는다.
fn find_vscode(base: &Path, config: &Config) -> Option<PathBuf> {
    let registered = model::apps(&config.items)
        .into_iter()
        .map(|app| paths::resolve(base, &app.path))
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.eq_ignore_ascii_case("Code.exe"))
        });
    let known = [
        r"VSCode\Code.exe",
        r"%LOCALAPPDATA%\Programs\Microsoft VS Code\Code.exe",
        r"%ProgramFiles%\Microsoft VS Code\Code.exe",
    ];
    registered
        .chain(known.map(|path| paths::resolve(base, path)))
        .find(|path| path.is_file())
}

fn execute(file: &str, args: &str, dir: &Path) -> Result<bool> {
    execute_as(false, file, args, dir)
}

fn execute_as(admin: bool, file: &str, args: &str, dir: &Path) -> Result<bool> {
    let (file, args, dir) = (HSTRING::from(file), HSTRING::from(args), HSTRING::from(dir));
    let mut info = SHELLEXECUTEINFOW {
        cbSize: size_of::<SHELLEXECUTEINFOW>() as u32,
        // 오류는 이 앱이 한 번만 알린다. NOASYNC가 없으면 호출한 스레드가 곧 끝날 때 실행이 취소된다.
        fMask: SEE_MASK_FLAG_NO_UI | SEE_MASK_NOASYNC,
        lpVerb: if admin { w!("runas") } else { PCWSTR::null() },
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
        assert!(web_address(" https://hossam.kr ").is_ok());
        assert!(web_address("HTTP://localhost:8080").is_ok());
        for bad in [
            r"C:\Windows\System32\cmd.exe",
            "file:///C:/a.exe",
            "javascript:alert(1)",
            "ms-settings://x",
            "hossam.kr",
        ] {
            assert!(web_address(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn 인자에_다른_옵션이_끼어들지_못한다() {
        let url = web_address(r#"https://a.com/" --load-extension=C:\x"#).unwrap();
        assert_eq!(url, r"https://a.com/%22%20--load-extension=C:\x");
        assert!(web_address("https://a.com/\0x").is_err());
        assert_eq!(quote(Path::new(r"D:\")), r#""D:\\""#);
        assert_eq!(folder(Path::new(r"D:\")), r"D:\");
        assert_eq!(folder(Path::new(r"D:\git")), r"D:\git\");
        assert_eq!(quote(Path::new(r"D:\내 자료")), r#""D:\내 자료""#);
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
            assert!(open(dir.path(), &config, id, false).is_err(), "{id}");
        }
    }
}
