//! Windows에 로그인할 때 자동으로 켜기. 현재 사용자의 레지스트리에만 등록한다.

use std::path::Path;

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::ERROR_FILE_NOT_FOUND,
        System::Registry::{
            HKEY_CURRENT_USER, REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegGetValueW,
            RegSetKeyValueW,
        },
    },
    core::{HSTRING, PCWSTR, w},
};

const KEY: PCWSTR = w!(r"Software\Microsoft\Windows\CurrentVersion\Run");
const NAME: PCWSTR = w!("HossamAppManager");

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Registered {
    No,
    Yes,
    /// 다른 폴더에 있는 이 프로그램이 등록되어 있다.
    Elsewhere,
}

fn command(exe: &Path) -> String {
    format!("\"{}\" --tray", exe.display())
}

pub fn registered(exe: &Path) -> Registered {
    let mut text = [0u16; 1024];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: 버퍼의 크기를 바이트로 넘긴다.
    let result = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            KEY,
            NAME,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    if result == ERROR_FILE_NOT_FOUND {
        return Registered::No;
    }
    let length = text.iter().position(|unit| *unit == 0).unwrap_or(0);
    let now = String::from_utf16_lossy(&text[..length]);
    if now.to_lowercase() == command(exe).to_lowercase() {
        Registered::Yes
    } else {
        Registered::Elsewhere
    }
}

pub fn set(exe: &Path, on: bool) -> Result<()> {
    let text = HSTRING::from(command(exe));
    // SAFETY: HSTRING의 글은 항상 0으로 끝난다. 크기에는 그 0까지 넣는다.
    let result = unsafe {
        if on {
            RegSetKeyValueW(
                HKEY_CURRENT_USER,
                KEY,
                NAME,
                REG_SZ.0,
                Some(text.as_ptr().cast()),
                ((text.len() + 1) * size_of::<u16>()) as u32,
            )
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, KEY, NAME)
        }
    };
    if !on && result == ERROR_FILE_NOT_FOUND {
        return Ok(());
    }
    result
        .ok()
        .context("Windows 시작 프로그램 설정을 바꾸지 못했습니다")
}
