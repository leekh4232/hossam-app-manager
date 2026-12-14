//! `Win+Alt+P` 같은 단축키 글과 Windows가 쓰는 값 사이의 변환, 그리고 겹침 검사.

use std::fmt;

use crate::{
    catalog,
    model::{self, Config},
};

// RegisterHotKey의 값과 같다(winuser.h).
pub const ALT: u32 = 1;
pub const CTRL: u32 = 2;
pub const SHIFT: u32 = 4;
pub const WIN: u32 = 8;

/// 적는 순서대로다.
const MODIFIERS: [(u32, &str); 4] = [(WIN, "Win"), (CTRL, "Ctrl"), (ALT, "Alt"), (SHIFT, "Shift")];

/// 글자, 숫자, F 키가 아닌 키의 가상 키 번호.
const NAMED: [(u32, &str); 10] = [
    (0x20, "Space"),
    (0x21, "PageUp"),
    (0x22, "PageDown"),
    (0x23, "End"),
    (0x24, "Home"),
    (0x25, "Left"),
    (0x26, "Up"),
    (0x27, "Right"),
    (0x28, "Down"),
    (0x2d, "Insert"),
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Hotkey {
    pub modifiers: u32,
    /// 가상 키 번호.
    pub key: u32,
}

impl Hotkey {
    /// 쓸 수 없는 조합이면 `None`. Shift만으로는 일반 입력과 구분할 수 없다.
    pub fn new(modifiers: u32, key: u32) -> Option<Self> {
        let hotkey = Self { modifiers, key };
        (modifiers & (WIN | CTRL | ALT) != 0 && hotkey.key_name().is_some()).then_some(hotkey)
    }

    pub fn parse(text: &str) -> Option<Self> {
        let (mut modifiers, mut key) = (0, None);
        for part in text.split('+').map(str::trim) {
            if let Some((value, _)) = MODIFIERS
                .iter()
                .find(|(_, name)| name.eq_ignore_ascii_case(part))
            {
                modifiers |= value;
            } else if key.is_none() {
                key = Some(parse_key(part)?);
            } else {
                return None;
            }
        }
        Self::new(modifiers, key?)
    }

    fn key_name(&self) -> Option<String> {
        match self.key {
            0x30..=0x39 | 0x41..=0x5a => Some((self.key as u8 as char).into()),
            0x70..=0x87 => Some(format!("F{}", self.key - 0x6f)),
            key => NAMED
                .iter()
                .find(|(value, _)| *value == key)
                .map(|(_, name)| (*name).into()),
        }
    }
}

fn parse_key(text: &str) -> Option<u32> {
    if let [ch] = text.as_bytes()
        && ch.is_ascii_alphanumeric()
    {
        return Some(ch.to_ascii_uppercase().into());
    }
    if let Some(number) = text.strip_prefix(['F', 'f'])
        && let Ok(number @ 1..=24) = number.parse::<u32>()
    {
        return Some(0x6f + number);
    }
    NAMED
        .iter()
        .find(|(_, name)| name.eq_ignore_ascii_case(text))
        .map(|(value, _)| *value)
}

impl fmt::Display for Hotkey {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for (value, name) in MODIFIERS {
            if self.modifiers & value != 0 {
                write!(f, "{name}+")?;
            }
        }
        f.write_str(&self.key_name().unwrap_or_default())
    }
}

/// 단축키로 하는 일.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    Panel,
    Menu,
    /// 이 id의 항목을 연다.
    Open(String),
}

/// 정해 둔 단축키를 모두 돌려준다.
pub fn bindings(config: &Config) -> Vec<(Command, &str)> {
    let mut all = Vec::new();
    if let Some(text) = &config.settings.panel_hotkey {
        all.push((Command::Panel, &**text));
    }
    if let Some(text) = &config.settings.menu_hotkey {
        all.push((Command::Menu, &**text));
    }
    let apps = model::apps(&config.items)
        .into_iter()
        .map(|x| (&x.id, &x.hotkey));
    let folders = config.folders.iter().map(|x| (&x.id, &x.hotkey));
    let sites = config.sites.iter().map(|x| (&x.id, &x.hotkey));
    for (id, text) in apps.chain(folders).chain(sites) {
        if !text.is_empty() {
            all.push((Command::Open(id.clone()), text));
        }
    }
    all
}

/// `except`가 아닌 곳에서 같은 단축키를 쓰면 그 이름을 돌려준다.
pub fn owner(config: &Config, hotkey: Hotkey, except: Option<&Command>) -> Option<String> {
    let (command, _) = bindings(config)
        .into_iter()
        .find(|(command, text)| Some(command) != except && Hotkey::parse(text) == Some(hotkey))?;
    Some(match command {
        Command::Panel => "창 열기".into(),
        Command::Menu => "메뉴 열기".into(),
        Command::Open(id) => catalog::entries(config)
            .into_iter()
            .find(|entry| entry.id == id)
            .map_or(id, |entry| entry.name),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 글과_값이_서로_맞는다() {
        for text in ["Win+Alt+P", "Ctrl+Shift+F12", "Alt+PageUp", "Ctrl+1"] {
            assert_eq!(Hotkey::parse(text).unwrap().to_string(), text);
        }
        assert_eq!(
            Hotkey::parse("alt + win + p").unwrap().to_string(),
            "Win+Alt+P"
        );
        for bad in [
            "", "P", "Shift+P", "Win+Alt", "Win+P+Q", "Alt+F25", "Alt+가",
        ] {
            assert_eq!(Hotkey::parse(bad), None, "{bad}");
        }
    }

    #[test]
    fn 겹치는_단축키를_찾는다() {
        let config: Config = serde_json::from_str(
            r#"{"version":1,"items":[{"type":"app","id":"z","name":"ZoomIt","path":"z","hotkey":"Ctrl+Alt+Z"}]}"#,
        )
        .unwrap();
        let key = Hotkey::parse("Alt+Ctrl+Z").unwrap();
        assert_eq!(owner(&config, key, None).as_deref(), Some("ZoomIt"));
        assert_eq!(owner(&config, key, Some(&Command::Open("z".into()))), None);
        let key = Hotkey::parse("Win+Alt+P").unwrap();
        assert_eq!(owner(&config, key, None).as_deref(), Some("창 열기"));
    }
}
