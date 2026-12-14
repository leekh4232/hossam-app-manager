//! 시안에서 정한 색. Windows의 밝은 모드와 어두운 모드를 따른다.

use windows::{
    Win32::System::Registry::{HKEY_CURRENT_USER, RRF_RT_REG_DWORD, RegGetValueW},
    core::w,
};

use super::canvas::{Color, rgb};

#[derive(Clone, Copy)]
pub struct Theme {
    pub dark: bool,
    pub bg: Color,
    pub card: Color,
    pub line: Color,
    pub ink: Color,
    pub sub: Color,
    pub hover: Color,
    pub accent: Color,
    /// 강조색 위에 쓰는 글자색.
    pub on_accent: Color,
    pub warn: Color,
    pub good: Color,
}

impl Theme {
    pub fn system() -> Self {
        let mut light = 1u32;
        let mut size = size_of::<u32>() as u32;
        // SAFETY: 출력 변수는 DWORD 크기다. 값이 없으면 그대로 1(밝은 모드)이 남는다.
        let _ = unsafe {
            RegGetValueW(
                HKEY_CURRENT_USER,
                w!(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
                w!("AppsUseLightTheme"),
                RRF_RT_REG_DWORD,
                None,
                Some((&raw mut light).cast()),
                Some(&mut size),
            )
        };
        if light == 0 {
            Self::dark()
        } else {
            Self::light()
        }
    }

    fn light() -> Self {
        Self {
            dark: false,
            bg: rgb(0xf3f3f3),
            card: rgb(0xffffff),
            line: rgb(0xe2e2e2),
            ink: rgb(0x1a1a1a),
            sub: rgb(0x5c5c5c),
            hover: rgb(0xe8e8e8),
            accent: rgb(0x005fb8),
            on_accent: rgb(0xffffff),
            warn: rgb(0x8a5000),
            good: rgb(0x0f6b0f),
        }
    }

    fn dark() -> Self {
        Self {
            dark: true,
            bg: rgb(0x202020),
            card: rgb(0x2d2d2d),
            line: rgb(0x3d3d3d),
            ink: rgb(0xffffff),
            sub: rgb(0xbdbdbd),
            hover: rgb(0x383838),
            accent: rgb(0x60cdff),
            on_accent: rgb(0x00243a),
            warn: rgb(0xfcd34d),
            good: rgb(0x6ccb5f),
        }
    }
}

/// 사이트 글자 타일의 바탕색. 같은 주소는 항상 같은 색이 나온다.
pub fn tile(text: &str) -> Color {
    const COLORS: [u32; 7] = [
        0x0b7d74, 0x2f5fd0, 0x333a42, 0x5a3fc0, 0x9a3d1d, 0x2b628f, 0xb3140f,
    ];
    let hash = text.bytes().fold(7usize, |hash, byte| {
        hash.wrapping_mul(31).wrapping_add(byte as usize)
    });
    rgb(COLORS[hash % COLORS.len()])
}

pub fn tile_ink() -> Color {
    rgb(0xffffff)
}
