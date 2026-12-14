//! 항목의 아이콘과 대상 유무를 별도 스레드에서 알아낸다.
//! 네트워크 드라이브처럼 느린 대상이 있어도 화면이 멈추지 않는다.

use std::{path::PathBuf, thread};

use windows::{
    Win32::{
        Foundation::SIZE,
        Graphics::Gdi::{
            BI_RGB, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, DeleteObject, GetDC, GetDIBits,
            ReleaseDC,
        },
        System::Com::{COINIT_APARTMENTTHREADED, CoInitializeEx, CoUninitialize},
        UI::Shell::{IShellItemImageFactory, SHCreateItemFromParsingName, SIIGBF_ICONONLY},
    },
    core::HSTRING,
};

use super::app::{Event, Notifier};

/// 정사각형 그림. `data`는 위에서 아래로 size × size × 4바이트(BGRA, 투명도를 미리 곱함)다.
pub struct Pixels {
    pub size: u32,
    pub data: Vec<u8>,
}

pub fn load(targets: Vec<(String, PathBuf)>, size: u32, notifier: Notifier) {
    thread::spawn(move || {
        // SAFETY: 이 스레드 안에서 켜고 끈다.
        unsafe {
            let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        }
        for (id, path) in targets {
            let missing = !path.exists();
            let pixels = if missing { None } else { extract(&path, size) };
            notifier.send(Event::Icon {
                id,
                missing,
                pixels,
            });
        }
        unsafe { CoUninitialize() };
    });
}

fn extract(path: &std::path::Path, size: u32) -> Option<Pixels> {
    let side = size as i32;
    let mut data = vec![0u8; (size * size * 4) as usize];
    let mut info = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: side,
            biHeight: -side, // 음수면 위에서 아래로 채운다.
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    // SAFETY: data는 info에 적은 크기만큼 잡혀 있고, 빌린 핸들은 모두 돌려준다.
    unsafe {
        let item: IShellItemImageFactory =
            SHCreateItemFromParsingName(&HSTRING::from(path), None).ok()?;
        let bitmap = item
            .GetImage(SIZE { cx: side, cy: side }, SIIGBF_ICONONLY)
            .ok()?;
        let dc = GetDC(None);
        let lines = GetDIBits(
            dc,
            bitmap,
            0,
            size,
            Some(data.as_mut_ptr().cast()),
            &mut info,
            DIB_RGB_COLORS,
        );
        ReleaseDC(None, dc);
        let _ = DeleteObject(bitmap.into());
        (lines == side).then_some(Pixels { size, data })
    }
}
