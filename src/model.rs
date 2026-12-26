//! `apps.json`과 `state.json`의 형식.

use std::collections::{BTreeMap, HashSet};

use serde::{Deserialize, Serialize};

/// 저장 형식의 버전. 옛 파일을 읽을 수 없게 바뀔 때만 올린다.
pub const FORMAT_VERSION: u32 = 1;

// 손으로 고치다 낸 오타를 조용히 버리면 다음 저장 때 그 값이 사라진다.
// 그래서 모르는 이름은 무시하지 않고 오류로 알린다(deny_unknown_fields).

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Config {
    pub version: u32,
    #[serde(default)]
    pub settings: Settings,
    #[serde(default)]
    pub items: Vec<Item>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<Folder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sites: Vec<Site>,
    #[serde(default, skip_serializing_if = "Frequent::is_empty")]
    pub frequent: Frequent,
}

/// "자주 쓰는 앱"에서 사용자가 정한 것. 남는 자리는 많이 실행한 앱으로 채운다.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Frequent {
    /// 등록한 앱의 id. 화면에 나오는 순서다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub pinned: Vec<String>,
    /// 뺀 앱의 id. 많이 실행해도 나오지 않는다.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub hidden: Vec<String>,
}

impl Frequent {
    fn is_empty(&self) -> bool {
        self.pinned.is_empty() && self.hidden.is_empty()
    }
}

impl Default for Config {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            settings: Settings::default(),
            items: Vec::new(),
            folders: Vec::new(),
            sites: Vec::new(),
            frequent: Frequent::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Settings {
    pub show_panel_on_startup: bool,
    pub panel_hotkey: Option<String>,
    pub menu_hotkey: Option<String>,
    pub update_check: UpdateCheck,
    /// 켤 때 새 버전을 찾아 등록된 앱을 모두 업데이트한다.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub update_on_startup: bool,
    pub ai: Ai,
}

/// AI 프로그램이 MCP로 할 수 있는 일.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct Ai {
    pub enabled: bool,
    pub list: Permit,
    pub open: Permit,
    pub close: Permit,
    pub update: Permit,
    /// 새 프로그램을 실행하는 길이 되므로 `Allow`로 적혀 있어도 묻는다.
    pub edit: Permit,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permit {
    Allow,
    Ask,
    Deny,
}

impl Default for Ai {
    fn default() -> Self {
        Self {
            enabled: false,
            list: Permit::Allow,
            open: Permit::Allow,
            close: Permit::Ask,
            update: Permit::Ask,
            edit: Permit::Ask,
        }
    }
}

/// 새 버전을 언제 확인하는가.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpdateCheck {
    #[default]
    Daily,
    Manual,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            show_panel_on_startup: true,
            panel_hotkey: Some("Win+Alt+P".into()),
            // Win+Alt+M은 Windows 게임 바가 마이크를 켜고 끌 때 쓴다.
            menu_hotkey: Some("Win+Alt+O".into()),
            update_check: UpdateCheck::default(),
            update_on_startup: false,
            ai: Ai::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum Item {
    App(App),
    Group(Group),
    Separator,
}

/// 실행할 프로그램이나 문서.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct App {
    /// `state.json`과 MCP가 앱을 가리키는 이름. 만든 뒤에는 바꾸지 않는다.
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub args: String,
    /// 비어 있으면 대상 파일이 있는 폴더에서 실행한다.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub work_dir: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub website: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub run_on_startup: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub hide_from_tray: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hotkey: String,
    /// 비어 있으면 파일 이름으로 알려진 출처를 찾는다.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub update: Option<Box<Update>>,
    /// 새 버전이 나오면 묻지 않고 설치한다.
    #[serde(default, skip_serializing_if = "is_false")]
    pub auto_update: bool,
}

/// 새 버전을 받을 곳.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Update {
    pub source: Source,
    /// GitHub의 `소유자/저장소`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub repo: String,
    /// 받을 파일의 이름. `*`를 쓸 수 있고, 비어 있으면 이 PC에 맞는 파일을 찾는다.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub asset: String,
    /// 등록한 exe와 업데이트할 파일이 다를 때, 같은 폴더에 있는 그 파일의 이름.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub file: String,
    /// 덮어쓰지 않을 파일이나 폴더. `*`를 쓸 수 있다.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keep: Vec<String>,
    /// exe에 버전이 없는 앱이 `version: 1.2.3`을 적어 두는 파일.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version_file: String,
    /// 따로 켜져 있는, 같은 폴더의 프로그램. 이것이 켜져 있어도 업데이트하지 않는다.
    #[serde(skip)]
    pub helpers: Vec<String>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Source {
    #[default]
    Github,
    VsCode,
    Sysinternals,
    /// 확인하지 않는다.
    None,
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Group {
    pub name: String,
    #[serde(default)]
    pub items: Vec<Item>,
}

/// 즐겨찾는 폴더. id는 앱, 사이트와도 겹치지 않는다.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Folder {
    pub id: String,
    pub name: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hotkey: String,
    #[serde(default, skip_serializing_if = "OpenWith::is_default")]
    pub open_with: OpenWith,
}

/// 폴더를 여는 프로그램.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum OpenWith {
    #[default]
    Explorer,
    VsCode,
    Terminal,
    /// 폴더 안의 git 저장소를 이 프로그램의 표로 보여 준다.
    Repos,
}

impl OpenWith {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

/// 웹 사이트 즐겨찾기.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Site {
    pub id: String,
    pub name: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub group: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub hotkey: String,
    #[serde(default, skip_serializing_if = "Browser::is_default")]
    pub browser: Browser,
}

/// 사이트를 여는 브라우저.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Browser {
    #[default]
    Default,
    Chrome,
    Edge,
}

impl Browser {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct State {
    pub version: u32,
    /// 폴더와 사이트의 기록도 id로 함께 담는다.
    #[serde(default)]
    pub apps: BTreeMap<String, AppState>,
    /// 주 창의 마지막 위치와 크기(왼쪽, 위, 너비, 높이). 화면 픽셀 단위.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub window: Option<[i32; 4]>,
    /// 마지막으로 새 버전을 확인한 시각(1970년부터의 초).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checked: Option<u64>,
    /// 찾아 둔 새 버전.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub found: BTreeMap<String, Release>,
}

/// 내려받을 수 있는 버전 하나.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Release {
    pub version: String,
    pub url: String,
    /// 받을 파일의 이름.
    pub file: String,
    pub size: u64,
    /// 게시된 해시. 없으면 받은 뒤 디지털 서명으로 확인한다.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub sha256: String,
}

impl State {
    /// 실행 기록을 하나 늘린다.
    pub fn record(&mut self, id: &str, time: String) {
        let app = self.apps.entry(id.into()).or_default();
        app.run_count += 1;
        app.last_run = Some(time);
    }
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: FORMAT_VERSION,
            apps: BTreeMap::new(),
            window: None,
            checked: None,
            found: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default, deny_unknown_fields)]
pub struct AppState {
    pub run_count: u64,
    /// 현지 시각, `2026-12-11T11:01:17` 형식.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_run: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub installed: Option<Installed>,
    /// 되돌린 버전. 다시 자동으로 설치하지 않는다.
    #[serde(skip_serializing_if = "String::is_empty")]
    pub skipped: String,
}

/// 이 프로그램이 설치한 버전. exe가 그때 그대로일 때만 믿는다.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Installed {
    pub version: String,
    pub sha256: String,
}

fn is_false(value: &bool) -> bool {
    !value
}

/// 그룹 안쪽까지 모든 앱을 화면 순서대로 돌려준다.
pub fn apps(items: &[Item]) -> Vec<&App> {
    let mut found = Vec::new();
    for item in items {
        match item {
            Item::App(app) => found.push(app),
            Item::Group(group) => found.extend(apps(&group.items)),
            Item::Separator => {}
        }
    }
    found
}

/// 이름으로 id를 만든다. 이미 쓰인 id면 뒤에 번호를 붙인다.
pub fn unique_id(name: &str, used: &mut HashSet<String>) -> String {
    let mut base = String::new();
    for ch in name.chars().flat_map(char::to_lowercase) {
        if ch.is_alphanumeric() {
            base.push(ch);
        } else if !base.is_empty() && !base.ends_with('-') {
            base.push('-');
        }
    }
    let base = match base.trim_end_matches('-') {
        "" => "app",
        trimmed => trimmed,
    };

    let mut id = base.to_string();
    let mut number = 2;
    while !used.insert(id.clone()) {
        id = format!("{base}-{number}");
        number += 1;
    }
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn id는_겹치지_않는다() {
        let mut used = HashSet::new();
        assert_eq!(
            unique_id("Visual Studio Code", &mut used),
            "visual-studio-code"
        );
        assert_eq!(
            unique_id("visual studio code!", &mut used),
            "visual-studio-code-2"
        );
        assert_eq!(unique_id("모두의 프린터", &mut used), "모두의-프린터");
        assert_eq!(unique_id("***", &mut used), "app");
    }

    #[test]
    fn 항목_종류가_json에_드러난다() {
        let json = r#"{"version":1,"items":[
            {"type":"app","id":"a","name":"A","path":"A\\a.exe"},
            {"type":"separator"},
            {"type":"group","name":"G","items":[{"type":"app","id":"b","name":"B","path":"b"}]}
        ]}"#;
        let config: Config = serde_json::from_str(json).unwrap();
        let ids: Vec<_> = apps(&config.items).iter().map(|a| a.id.as_str()).collect();
        assert_eq!(ids, ["a", "b"]);
        let again = serde_json::to_string(&config).unwrap();
        assert_eq!(serde_json::from_str::<Config>(&again).unwrap(), config);
    }

    #[test]
    fn 모르는_이름은_버리지_않고_오류로_알린다() {
        let json =
            r#"{"version":1,"items":[{"type":"app","id":"a","name":"A","path":"a","pathh":"x"}]}"#;
        assert!(serde_json::from_str::<Config>(json).is_err());
    }
}
