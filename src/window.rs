//! 주 창. 지금은 빈 창이다.

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW,
            IDC_ARROW, LoadCursorW, LoadIconW, MSG, PostQuitMessage, RegisterClassW,
            TranslateMessage, WINDOW_EX_STYLE, WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW,
            WS_VISIBLE,
        },
    },
    core::{Error, PCWSTR, Result, w},
};

/// build.rs가 exe에 넣은 아이콘의 번호. Windows는 작은 번호를 이름 대신 받는다.
const ICON_ID: PCWSTR = PCWSTR(std::ptr::without_provenance(1));

/// 창을 열고 닫힐 때까지 기다린다.
pub fn run() -> Result<()> {
    let class_name = w!("HossamAppManager.Panel");

    // SAFETY: 넘기는 문자열과 구조체는 모두 호출이 끝날 때까지 살아 있고,
    // 창과 메시지 루프를 같은 스레드에서 쓴다.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
            hIcon: LoadIconW(Some(instance.into()), ICON_ID)?,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hbrBackground: HBRUSH((COLOR_WINDOW.0 + 1) as usize as *mut _),
            lpszClassName: class_name,
            ..Default::default()
        };
        if RegisterClassW(&class) == 0 {
            return Err(Error::from_thread());
        }

        CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            class_name,
            w!("Hossam App Manager"),
            WS_OVERLAPPEDWINDOW | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            420,
            640,
            None,
            None,
            Some(instance.into()),
            None,
        )?;

        let mut message = MSG::default();
        loop {
            // GetMessageW는 종료면 0, 오류면 -1을 돌려준다. as_bool()로는 오류를 구분할 수 없다.
            match GetMessageW(&mut message, None, 0, 0).0 {
                0 => return Ok(()),
                -1 => return Err(Error::from_thread()),
                _ => {
                    let _ = TranslateMessage(&message);
                    DispatchMessageW(&message);
                }
            }
        }
    }
}

extern "system" fn window_proc(
    window: HWND,
    message: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    // SAFETY: Windows가 넘긴 인자를 그대로 전달한다.
    unsafe {
        match message {
            WM_DESTROY => {
                PostQuitMessage(0);
                LRESULT(0)
            }
            _ => DefWindowProcW(window, message, wparam, lparam),
        }
    }
}
