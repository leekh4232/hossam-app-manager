#![windows_subsystem = "windows"]
// exe 이름을 HossamAppManager로 쓰기 위한 예외
#![allow(non_snake_case)]

use windows::{
    Win32::{
        Foundation::{HWND, LPARAM, LRESULT, WPARAM},
        Graphics::Gdi::{COLOR_WINDOW, HBRUSH},
        System::LibraryLoader::GetModuleHandleW,
        UI::WindowsAndMessaging::{
            CW_USEDEFAULT, CreateWindowExW, DefWindowProcW, DispatchMessageW, GetMessageW,
            IDC_ARROW, LoadCursorW, MSG, PostQuitMessage, RegisterClassW, TranslateMessage,
            WINDOW_EX_STYLE, WM_DESTROY, WNDCLASSW, WS_OVERLAPPEDWINDOW, WS_VISIBLE,
        },
    },
    core::{Error, Result, w},
};

fn main() -> Result<()> {
    let class_name = w!("HossamAppManager.Panel");

    // SAFETY: 넘기는 문자열과 구조체는 모두 호출이 끝날 때까지 살아 있고,
    // 창과 메시지 루프를 같은 스레드에서 쓴다.
    unsafe {
        let instance = GetModuleHandleW(None)?;
        let class = WNDCLASSW {
            lpfnWndProc: Some(window_proc),
            hInstance: instance.into(),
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
