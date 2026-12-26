//! Windows 기본 알림 창과 진행 창.

use std::{
    io::Write,
    path::{Path, PathBuf},
    sync::atomic::{AtomicBool, AtomicIsize, Ordering},
};

use windows::{
    Win32::{
        Foundation::HWND,
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree,
        },
        UI::{
            Shell::{
                CLSID_ProgressDialog, Common::COMDLG_FILTERSPEC, FOS_FORCEFILESYSTEM,
                FOS_PICKFOLDERS, FileOpenDialog, FileSaveDialog, IFileOpenDialog, IFileSaveDialog,
                IProgressDialog, IShellItem, PROGDLG_AUTOTIME, PROGDLG_NOMINIMIZE,
                SHCreateItemFromParsingName, SIGDN_FILESYSPATH,
            },
            WindowsAndMessaging::{
                IDYES, IsIconic, IsWindowVisible, MB_ICONERROR, MB_ICONINFORMATION,
                MB_ICONQUESTION, MB_ICONWARNING, MB_OK, MB_SETFOREGROUND, MB_YESNO,
                MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
            },
        },
    },
    core::{HSTRING, w},
};

use hossam_app_manager::backup;

const TITLE: &str = "Hossam App Manager";

/// 주 창. 알림 창이 떠 있는 동안 누르지 못하게 한다. 없으면 0.
static OWNER: AtomicIsize = AtomicIsize::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);

pub fn set_owner(window: Option<HWND>) {
    OWNER.store(window.map_or(0, |x| x.0 as isize), Ordering::Relaxed);
}

/// 알림 창이나 파일을 고르는 창이 떠 있다.
pub fn is_open() -> bool {
    OPEN.load(Ordering::Relaxed)
}

/// 살아 있는 동안 창이 떠 있다고 표시한다. 안에서 또 띄우면 바깥 것이 닫힐 때 푼다.
struct Opened(bool);

impl Opened {
    fn new() -> Self {
        Self(OPEN.swap(true, Ordering::Relaxed))
    }
}

impl Drop for Opened {
    fn drop(&mut self) {
        OPEN.store(self.0, Ordering::Relaxed);
    }
}

fn show(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let _opened = Opened::new();
    let owner = HWND(OWNER.load(Ordering::Relaxed) as *mut _);
    // SAFETY: 두 문자열 모두 창이 닫힐 때까지 살아 있다.
    unsafe {
        // 숨기거나 최소화한 창에 붙이면 알림 창도 보이지 않는다.
        let seen = IsWindowVisible(owner).as_bool() && !IsIconic(owner).as_bool();
        MessageBoxW(
            seen.then_some(owner),
            &HSTRING::from(text),
            &HSTRING::from(TITLE),
            style | MB_SETFOREGROUND,
        )
    }
}

pub fn confirm(text: &str) -> bool {
    show(text, MB_YESNO | MB_ICONQUESTION) == IDYES
}

/// `quiet`이면 창 대신 표준 출력에 쓴다. 출력할 곳이 없으면 무시한다.
pub fn info(quiet: bool, text: &str) {
    if quiet {
        let _ = writeln!(std::io::stdout(), "{text}");
    } else {
        show(text, MB_OK | MB_ICONINFORMATION);
    }
}

pub fn warning(quiet: bool, text: &str) {
    if quiet {
        let _ = writeln!(std::io::stdout(), "{text}");
    } else {
        show(text, MB_OK | MB_ICONWARNING);
    }
}

pub fn error(quiet: bool, text: &str) {
    if quiet {
        let _ = writeln!(std::io::stderr(), "{text}");
    } else {
        show(text, MB_OK | MB_ICONERROR);
    }
}

/// 저장할 파일을 고른다. 취소하면 `None`.
pub fn save_file(owner: HWND, current: &Path, zip: bool) -> Option<PathBuf> {
    let (name, pattern, extension) = if zip {
        (w!("ZIP 파일"), w!("*.zip"), w!("zip"))
    } else {
        (w!("실행하면 풀리는 exe"), w!("*.exe"), w!("exe"))
    };
    // SAFETY: COM을 켠 화면 스레드에서만 부른다. 문자열은 호출이 끝날 때까지 살아 있다.
    unsafe {
        let dialog: IFileSaveDialog =
            CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        let filter = COMDLG_FILTERSPEC {
            pszName: name,
            pszSpec: pattern,
        };
        dialog.SetFileTypes(&[filter]).ok()?;
        dialog.SetDefaultExtension(extension).ok()?;
        if let Some(name) = current.file_name() {
            dialog.SetFileName(&HSTRING::from(name)).ok()?;
        }
        if let Some(dir) = current.parent()
            && let Ok(dir) = SHCreateItemFromParsingName(&HSTRING::from(dir), None)
        {
            let dir: IShellItem = dir;
            dialog.SetFolder(&dir).ok()?;
        }
        let _opened = Opened::new();
        // 취소도 오류로 돌아온다.
        dialog.Show(Some(owner)).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}

/// 있는 파일이나 폴더를 고른다. 취소하면 `None`.
pub fn pick(owner: HWND, folder: bool, start: &Path) -> Option<PathBuf> {
    // SAFETY: COM을 켠 화면 스레드에서만 부른다. 문자열은 호출이 끝날 때까지 살아 있다.
    unsafe {
        let dialog: IFileOpenDialog =
            CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
        if folder {
            let options = dialog.GetOptions().ok()?;
            dialog
                .SetOptions(options | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM)
                .ok()?;
        }
        if let Ok(start) = SHCreateItemFromParsingName(&HSTRING::from(start), None) {
            let start: IShellItem = start;
            dialog.SetFolder(&start).ok()?;
        }
        let _opened = Opened::new();
        dialog.Show(Some(owner)).ok()?;
        path_of(&dialog.GetResult().ok()?)
    }
}

/// # Safety
/// COM을 켠 스레드에서만 부른다.
unsafe fn path_of(item: &IShellItem) -> Option<PathBuf> {
    // SAFETY: 받은 문자열은 다 쓴 뒤에 돌려준다.
    unsafe {
        let path = item.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
        let text = path.to_string().ok();
        CoTaskMemFree(Some(path.as_ptr().cast()));
        text.map(PathBuf::from)
    }
}

/// Windows 기본 진행 창. 만들지 못해도 작업은 계속할 수 있게 조용히 넘어간다.
pub struct ProgressWindow(Option<IProgressDialog>);

impl ProgressWindow {
    pub fn open(quiet: bool, title: &str) -> Self {
        if quiet {
            return Self(None);
        }
        // SAFETY: 만든 스레드에서만 쓰고, 문자열은 호출이 끝날 때까지 살아 있다.
        let dialog = unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
            CoCreateInstance::<_, IProgressDialog>(
                &CLSID_ProgressDialog,
                None,
                CLSCTX_INPROC_SERVER,
            )
            .and_then(|dialog| {
                dialog.SetTitle(&HSTRING::from(title))?;
                dialog.StartProgressDialog(
                    None,
                    None,
                    PROGDLG_AUTOTIME | PROGDLG_NOMINIMIZE,
                    None,
                )?;
                Ok(dialog)
            })
        };
        Self(dialog.ok())
    }

    /// 사용자가 취소를 눌렀으면 `false`.
    pub fn update(&self, progress: &backup::Progress) -> bool {
        let Some(dialog) = &self.0 else {
            return true;
        };
        // SAFETY: open()과 같은 스레드에서 부른다.
        unsafe {
            let _ = dialog.SetProgress64(progress.done, progress.total);
            let _ = dialog.SetLine(2, &HSTRING::from(progress.name), true, None);
            !dialog.HasUserCancelled().as_bool()
        }
    }
}

impl Drop for ProgressWindow {
    fn drop(&mut self) {
        if let Some(dialog) = &self.0 {
            // SAFETY: open()에서 성공한 창만 여기까지 온다.
            unsafe {
                let _ = dialog.StopProgressDialog();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 겹쳐_뜬_창이_모두_닫혀야_풀린다() {
        let first = Opened::new();
        drop(Opened::new());
        assert!(is_open());
        drop(first);
        assert!(!is_open());
    }
}
