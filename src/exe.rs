//! exe의 버전과 서명, 실행 중인 프로그램.

use std::{
    ffi::{OsStr, c_void},
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use windows::{
    Win32::{
        Foundation::{CloseHandle, HWND, INVALID_HANDLE_VALUE, LPARAM, WPARAM},
        Security::{
            Cryptography::{CERT_NAME_ATTR_TYPE, CertGetNameStringW, szOID_ORGANIZATION_NAME},
            WinTrust::*,
        },
        Storage::FileSystem::{GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW},
        System::{
            ProcessStatus::K32EnumProcesses,
            Threading::{
                OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
                QueryFullProcessImageNameW,
            },
        },
        UI::WindowsAndMessaging::{
            EnumWindows, GW_OWNER, GWL_EXSTYLE, GetWindow, GetWindowLongPtrW,
            GetWindowThreadProcessId, HWND_NOTOPMOST, HWND_TOPMOST, IsIconic, IsWindowVisible,
            PostMessageW, SW_RESTORE, SWP_ASYNCWINDOWPOS, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
            SetForegroundWindow, SetWindowPos, ShowWindowAsync, WM_CLOSE, WS_EX_TOOLWINDOW,
            WS_EX_TOPMOST,
        },
    },
    core::{BOOL, HSTRING, PCWSTR, PWSTR, w},
};

/// 속성 창에 나오는 파일 버전. 적혀 있지 않으면 `None`.
pub fn version(path: &Path) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: 포인터는 data 안을 가리키고 data는 함수가 끝날 때까지 살아 있다.
    unsafe {
        let size = GetFileVersionInfoSizeW(&path, None);
        if size == 0 {
            return None;
        }
        let mut data = vec![0u8; size as usize];
        GetFileVersionInfoW(&path, None, size, data.as_mut_ptr().cast()).ok()?;
        let query = |name: PCWSTR| {
            let (mut place, mut length) = (std::ptr::null_mut::<c_void>(), 0);
            let found = VerQueryValueW(data.as_ptr().cast(), name, &mut place, &mut length);
            (found.as_bool() && !place.is_null() && length > 0).then_some((place, length))
        };
        // 글은 언어별로 들어 있다. 첫 번째 언어의 것을 읽는다.
        let (place, _) = query(w!(r"\VarFileInfo\Translation"))?;
        let [language, page] = *place.cast::<[u16; 2]>();
        let name = format!(r"\StringFileInfo\{language:04x}{page:04x}\FileVersion");
        let name = HSTRING::from(name);
        let (place, length) = query(PCWSTR(name.as_ptr()))?;
        let text = std::slice::from_raw_parts(place.cast::<u16>(), length as usize);
        let text = String::from_utf16_lossy(text);
        let text = text.trim_matches(['\0', ' ']);
        numbers(text).iter().any(|x| *x > 0).then(|| text.into())
    }
}

/// `v26.12r6496`을 `[26, 12, 6496]`으로 바꾼다. 끝의 0은 뺀다.
fn numbers(text: &str) -> Vec<u64> {
    let mut list: Vec<u64> = text
        .split(|ch: char| !ch.is_ascii_digit())
        .filter_map(|part| part.parse().ok())
        .collect();
    while list.last() == Some(&0) {
        list.pop();
    }
    list
}

/// `new`가 `old`보다 새 버전인가.
pub fn newer(new: &str, old: &str) -> bool {
    numbers(new) > numbers(old)
}

/// 서명이 올바르고 서명한 곳이 Microsoft인가.
pub fn signed_by_microsoft(path: &Path) -> bool {
    publisher(path).as_deref() == Some("Microsoft Corporation")
}

/// 서명이 올바르면 서명한 곳의 이름.
pub fn publisher(path: &Path) -> Option<String> {
    let path = HSTRING::from(path);
    let mut file = WINTRUST_FILE_INFO {
        cbStruct: size_of::<WINTRUST_FILE_INFO>() as u32,
        pcwszFilePath: PCWSTR(path.as_ptr()),
        ..Default::default()
    };
    let mut data = WINTRUST_DATA {
        cbStruct: size_of::<WINTRUST_DATA>() as u32,
        dwUIChoice: WTD_UI_NONE,
        fdwRevocationChecks: WTD_REVOKE_NONE,
        dwUnionChoice: WTD_CHOICE_FILE,
        dwStateAction: WTD_STATEACTION_VERIFY,
        ..Default::default()
    };
    data.Anonymous.pFile = &mut file;
    let mut action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
    let window = HWND(INVALID_HANDLE_VALUE.0);
    // SAFETY: 구조체는 두 번째 호출까지 살아 있고, 검증 상태는 두 번째 호출이 돌려준다.
    unsafe {
        let valid = WinVerifyTrust(window, &mut action, (&raw mut data).cast()) == 0;
        let signer = valid.then(|| signer(&data)).flatten();
        data.dwStateAction = WTD_STATEACTION_CLOSE;
        WinVerifyTrust(window, &mut action, (&raw mut data).cast());
        signer.filter(|name| !name.is_empty())
    }
}

/// # Safety
/// 검증에 성공하고 아직 닫지 않은 `data`를 넘긴다.
unsafe fn signer(data: &WINTRUST_DATA) -> Option<String> {
    // SAFETY: 받은 포인터는 data를 닫을 때까지 살아 있다.
    unsafe {
        let provider = WTHelperProvDataFromStateData(data.hWVTStateData);
        if provider.is_null() {
            return None;
        }
        let signer = WTHelperGetProvSignerFromChain(provider, 0, false, 0);
        if signer.is_null() {
            return None;
        }
        let cert = WTHelperGetProvCertFromChain(signer, 0);
        if cert.is_null() {
            return None;
        }
        let mut text = [0u16; 128];
        let length = CertGetNameStringW(
            (*cert).pCert,
            CERT_NAME_ATTR_TYPE,
            0,
            Some(szOID_ORGANIZATION_NAME.0.cast()),
            Some(&mut text),
        );
        Some(String::from_utf16_lossy(
            &text[..(length as usize).saturating_sub(1)],
        ))
    }
}

/// 실행 중인 프로그램의 번호와 exe. 권한이 없어 읽지 못하는 것은 뺀다.
pub fn running() -> Vec<(u32, PathBuf)> {
    let mut ids = vec![0u32; 1024];
    let mut used = 0;
    loop {
        let size = size_of_val(&*ids) as u32;
        // SAFETY: 버퍼의 크기를 함께 넘긴다.
        if !unsafe { K32EnumProcesses(ids.as_mut_ptr(), size, &mut used) }.as_bool() {
            return Vec::new();
        }
        if used < size {
            break;
        }
        ids.resize(ids.len() * 2, 0);
    }
    ids.truncate(used as usize / size_of::<u32>());
    ids.into_iter()
        .filter_map(|id| Some((id, image(id)?)))
        .collect()
}

/// 이 번호의 프로그램이 실행한 exe.
pub fn image(id: u32) -> Option<PathBuf> {
    let mut buffer = vec![0u16; 1024];
    let mut length = buffer.len() as u32;
    // SAFETY: 버퍼의 크기를 함께 넘기고 핸들은 바로 닫는다.
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, id).ok()?;
        let text = PWSTR(buffer.as_mut_ptr());
        let read = QueryFullProcessImageNameW(process, PROCESS_NAME_WIN32, text, &mut length);
        let _ = CloseHandle(process);
        read.ok()?;
    }
    Some(String::from_utf16_lossy(&buffer[..length as usize]).into())
}

/// 같은 파일이나 폴더인가. `subst` 드라이브나 연결 폴더로 다르게 적힌 경로도 알아본다.
pub fn same_path(a: &Path, b: &Path) -> bool {
    let flat = |path: &OsStr| path.to_string_lossy().to_lowercase();
    if flat(a.as_os_str()) == flat(b.as_os_str()) {
        return true;
    }
    // 실행 중인 모든 프로그램과 비교하므로, 이름이 같을 때만 디스크를 읽는다.
    if a.file_name().map(flat) != b.file_name().map(flat) {
        return false;
    }
    let real = |path: &Path| fs::canonicalize(path).ok();
    real(a).is_some_and(|a| real(b) == Some(a))
}

/// 연결 폴더와 `subst` 드라이브를 푼 실제 경로.
pub fn real_path(path: &Path) -> Option<PathBuf> {
    let path = fs::canonicalize(path).ok()?;
    let text = path.to_string_lossy();
    Some(match text.strip_prefix(r"\\?\UNC\") {
        Some(rest) => format!(r"\\{rest}").into(),
        None => text.strip_prefix(r"\\?\").unwrap_or(&text).into(),
    })
}

/// 실행 중인 앱의 창을 맨 위로 올린다. 창이 없으면 `false`.
pub fn raise(is_it: impl Fn(&Path) -> bool) -> bool {
    let list = running().into_iter();
    let ids: Vec<u32> = list.filter(|(_, path)| is_it(path)).map(|x| x.0).collect();
    let mut found = (ids, HWND::default());
    // SAFETY: found는 EnumWindows가 끝날 때까지 살아 있고, 없어진 창이면 실패만 한다.
    unsafe {
        let _ = EnumWindows(Some(find_window), LPARAM(&raw mut found as isize));
        let window = found.1;
        if window.is_invalid() {
            return false;
        }
        if IsIconic(window).as_bool() {
            let _ = ShowWindowAsync(window, SW_RESTORE);
        }
        // Windows는 다른 프로그램이 입력 위치를 빼앗지 못하게 막는다. 그때도 창은 맨 위에 보이게 한다.
        let _ = SetForegroundWindow(window);
        let top = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOPMOST.0 != 0;
        let flags = SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_ASYNCWINDOWPOS;
        for place in [HWND_TOPMOST, HWND_NOTOPMOST] {
            if !top {
                let _ = SetWindowPos(window, Some(place), 0, 0, 0, 0, flags);
            }
        }
    }
    true
}

extern "system" fn find_window(window: HWND, found: LPARAM) -> BOOL {
    // SAFETY: raise()가 넘긴 포인터다.
    unsafe {
        let found = &mut *(found.0 as *mut (Vec<u32>, HWND));
        let mut id = 0;
        GetWindowThreadProcessId(window, Some(&mut id));
        let owned = GetWindow(window, GW_OWNER).is_ok_and(|owner| !owner.is_invalid());
        let tool = GetWindowLongPtrW(window, GWL_EXSTYLE) as u32 & WS_EX_TOOLWINDOW.0 != 0;
        if found.0.contains(&id) && IsWindowVisible(window).as_bool() && !owned && !tool {
            found.1 = window;
            return false.into();
        }
    }
    true.into()
}

/// 창에 닫으라고 알리고 모두 끝날 때까지 기다린다. 저장할 내용이 있으면 그 앱이 사용자에게 묻는다.
/// 강제로 끝내지 않으므로 시간 안에 닫히지 않거나 기다리는 동안 `stopped`가 되면 `false`.
pub fn close(busy: impl Fn(&Path) -> bool, limit: Duration, stopped: impl Fn() -> bool) -> bool {
    let find = || -> Vec<u32> {
        let list = running().into_iter();
        list.filter(|(_, path)| busy(path)).map(|x| x.0).collect()
    };
    let ids = find();
    // SAFETY: ids는 EnumWindows가 끝날 때까지 살아 있다.
    let _ = unsafe { EnumWindows(Some(ask_close), LPARAM(&raw const ids as isize)) };
    let start = Instant::now();
    while !find().is_empty() {
        if stopped() || start.elapsed() > limit {
            return false;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    true
}

extern "system" fn ask_close(window: HWND, ids: LPARAM) -> BOOL {
    // SAFETY: close()가 넘긴 포인터다.
    unsafe {
        let ids = &*(ids.0 as *const Vec<u32>);
        let mut id = 0;
        GetWindowThreadProcessId(window, Some(&mut id));
        if ids.contains(&id) && IsWindowVisible(window).as_bool() {
            let _ = PostMessageW(Some(window), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }
    true.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 버전을_숫자로_비교한다() {
        assert!(newer("v26.12r6496", "24.11.5550"));
        assert!(newer("2.0.34", "2.0.19"));
        assert!(newer("12.32", "8.01"));
        assert!(!newer("v0.2.0", "0.2.0.0"));
        assert!(!newer("1.8.6", "1.9.3"));
    }

    #[test]
    fn 연결_폴더로_적힌_경로도_같은_파일로_본다() {
        let dir = tempfile::tempdir().unwrap();
        let (real, link) = (dir.path().join("real"), dir.path().join("link"));
        fs::create_dir(&real).unwrap();
        for name in ["a.exe", "b.exe"] {
            fs::write(real.join(name), name).unwrap();
        }
        let made = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &real])
            .output();
        assert!(made.unwrap().status.success());
        assert!(same_path(&real.join("a.exe"), &link.join("A.EXE")));
        assert!(!same_path(&real.join("a.exe"), &link.join("b.exe")));
        assert!(!same_path(&real.join("none.exe"), &link.join("none.exe")));
    }

    #[test]
    fn 윈도우에_든_exe로_확인한다() {
        let windir = PathBuf::from(std::env::var("WINDIR").unwrap());
        assert!(version(&windir.join("explorer.exe")).is_some());
        assert_eq!(version(&windir.join("win.ini")), None);
        assert!(!signed_by_microsoft(&windir.join("win.ini")));
        // 시험 프로그램 자신이 실행 중이다.
        let own = std::env::current_exe().unwrap();
        assert!(running().iter().any(|(_, path)| *path == own));
        assert!(!signed_by_microsoft(&own));
    }

    #[test]
    fn 닫히기를_기다리는_동안에도_중지한다() {
        let own = std::env::current_exe().unwrap();
        let start = Instant::now();
        assert!(!close(
            |path| path == own,
            Duration::from_secs(60),
            || { start.elapsed() > Duration::from_millis(200) }
        ));
        assert!(start.elapsed() < Duration::from_secs(10));
    }
}
