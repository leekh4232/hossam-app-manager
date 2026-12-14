//! Windows 기본 알림 창과 진행 창.

use std::io::Write;

use windows::{
    Win32::{
        System::Com::{
            CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
        },
        UI::{
            Shell::{CLSID_ProgressDialog, IProgressDialog, PROGDLG_AUTOTIME, PROGDLG_NOMINIMIZE},
            WindowsAndMessaging::{
                IDYES, MB_ICONERROR, MB_ICONINFORMATION, MB_ICONQUESTION, MB_ICONWARNING, MB_OK,
                MB_SETFOREGROUND, MB_YESNO, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE, MessageBoxW,
            },
        },
    },
    core::HSTRING,
};

use hossam_app_manager::backup;

const TITLE: &str = "Hossam App Manager";

fn show(text: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    // SAFETY: 두 문자열 모두 창이 닫힐 때까지 살아 있다.
    unsafe {
        MessageBoxW(
            None,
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
