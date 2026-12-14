//! 끌어다 놓은 파일로 새 항목 만들기. 바로 가기(.lnk, .url)는 가리키는 대상으로 바꾼다.

use std::{
    fs,
    path::{Path, PathBuf},
};

use windows::{
    Win32::{
        System::Com::{CLSCTX_INPROC_SERVER, CoCreateInstance, IPersistFile, STGM_READ},
        UI::Shell::{IShellLinkW, ShellLink},
    },
    core::{HSTRING, Interface, Result},
};

use crate::{catalog::Kind, edit::Draft, launch, paths};

/// COM을 켠 스레드에서 부른다.
pub fn draft(base: &Path, path: &Path) -> Draft {
    let extension = path.extension().unwrap_or_default().to_ascii_lowercase();
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    if extension == "url"
        && let Some(url) = internet_shortcut(path)
    {
        let mut draft = Draft::new(Kind::Site, url);
        draft.name = stem.into();
        return draft;
    }
    let mut draft = Draft::new(Kind::App, String::new());
    let mut target = path.to_path_buf();
    // 스토어 앱처럼 파일을 가리키지 않는 바로 가기는 그대로 쓴다.
    if extension == "lnk"
        && let Ok((file, args, dir)) = shell_link(path)
        && file.exists()
    {
        if !dir.is_empty() && Some(Path::new(&dir)) != file.parent() {
            draft.work_dir = dir;
        }
        target = file;
        draft.args = args;
        draft.name = stem.trim_end_matches(" - 바로 가기").into();
    }
    if target.is_dir() {
        draft.kind = Kind::Folder;
    }
    draft.target = paths::to_stored(base, &target);
    draft
}

fn internet_shortcut(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let text = String::from_utf8_lossy(&bytes);
    let url = text.lines().find_map(|line| line.strip_prefix("URL="))?;
    launch::web_address(url).ok()
}

/// 대상, 인자, 작업 폴더.
fn shell_link(path: &Path) -> Result<(PathBuf, String, String)> {
    let text = |buffer: &[u16]| {
        let length = buffer.iter().position(|unit| *unit == 0).unwrap_or(0);
        String::from_utf16_lossy(&buffer[..length])
    };
    // SAFETY: 버퍼는 호출이 끝날 때까지 살아 있다.
    unsafe {
        let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
        let file: IPersistFile = link.cast()?;
        file.Load(&HSTRING::from(path), STGM_READ)?;
        let mut buffer = [0u16; 2048];
        link.GetPath(&mut buffer, std::ptr::null_mut(), 0)?;
        let target = PathBuf::from(text(&buffer));
        buffer[0] = 0;
        link.GetArguments(&mut buffer)?;
        let args = text(&buffer);
        buffer[0] = 0;
        link.GetWorkingDirectory(&mut buffer)?;
        Ok((target, args, text(&buffer)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 파일과_폴더와_인터넷_바로_가기를_구분한다() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path();
        fs::write(base.join("a.exe"), "").unwrap();
        fs::create_dir(base.join("자료")).unwrap();
        fs::write(
            base.join("소개.url"),
            "[InternetShortcut]\r\nURL=https://ham.hossam.kr/\r\n",
        )
        .unwrap();
        fs::write(base.join("위험.url"), "URL=file:///C:/a.exe\r\n").unwrap();

        let read = |name: &str| {
            let draft = draft(base, &base.join(name));
            (draft.kind, draft.target, draft.name)
        };
        assert_eq!(read("a.exe"), (Kind::App, "a.exe".into(), "".into()));
        assert_eq!(read("자료"), (Kind::Folder, "자료".into(), "".into()));
        let site = (Kind::Site, "https://ham.hossam.kr/".into(), "소개".into());
        assert_eq!(read("소개.url"), site);
        assert_eq!(read("위험.url").0, Kind::App);
    }
}
