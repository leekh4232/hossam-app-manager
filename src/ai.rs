//! AI가 보내는 요청의 형식과 검사, 요청 기록. 요청은 믿을 수 없는 입력으로 다룬다.

use std::{
    fs,
    path::{Component, Path, PathBuf, Prefix},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize, de::DeserializeOwned};
use serde_json::{Value, json};

use crate::{
    catalog::Kind,
    edit::Draft,
    install::retry,
    model::{Ai, Config, Permit},
    paths,
    store::Store,
};

/// 중계 프로세스가 상주 중인 앱에 보내는 한 줄.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Call {
    /// AI 프로그램이 스스로 밝힌 이름.
    pub client: String,
    /// AI 프로그램을 켤 때마다 달라지는 값.
    pub session: String,
    pub tool: String,
    #[serde(default)]
    pub arguments: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Reply {
    pub ok: bool,
    pub text: String,
}

impl Reply {
    pub fn good(text: impl Into<String>) -> Self {
        Self {
            ok: true,
            text: text.into(),
        }
    }

    pub fn bad(text: impl Into<String>) -> Self {
        Self {
            ok: false,
            text: text.into(),
        }
    }
}

/// 허용, 묻기, 거부를 따로 정하는 단위.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Task {
    List,
    Open,
    Close,
    Update,
    Edit,
}

impl Task {
    pub const ALL: [Self; 5] = [
        Self::List,
        Self::Open,
        Self::Close,
        Self::Update,
        Self::Edit,
    ];

    pub fn title(self) -> &'static str {
        match self {
            Self::List => "목록 보기",
            Self::Open => "열기",
            Self::Close => "닫기",
            Self::Update => "업데이트",
            Self::Edit => "항목 변경",
        }
    }

    pub fn detail(self) -> &'static str {
        match self {
            Self::List => "앱, 버전, 실행 중인지",
            Self::Open => "등록된 앱, 폴더, 사이트",
            Self::Close => "창에 닫으라고 알림",
            Self::Update => "새 버전 설치",
            Self::Edit => "추가, 편집, 삭제",
        }
    }

    pub fn permit(self, ai: &Ai) -> Permit {
        match self {
            Self::List => ai.list,
            Self::Open => ai.open,
            Self::Close => ai.close,
            Self::Update => ai.update,
            Self::Edit if ai.edit == Permit::Allow => Permit::Ask,
            Self::Edit => ai.edit,
        }
    }

    pub fn set(self, ai: &mut Ai, permit: Permit) {
        match self {
            Self::List => ai.list = permit,
            Self::Open => ai.open = permit,
            Self::Close => ai.close = permit,
            Self::Update => ai.update = permit,
            Self::Edit => ai.edit = permit,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub enum Request {
    List(Filter),
    Open(String),
    Focus(String),
    Close(String),
    Check,
    /// 비어 있으면 새 버전이 있는 모든 앱.
    Update(Vec<String>),
    Add(Fields),
    Edit(String, Fields),
    Remove(String),
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Filter {
    pub query: String,
    pub kind: Option<ItemKind>,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ItemKind {
    App,
    Folder,
    Site,
}

impl From<ItemKind> for Kind {
    fn from(kind: ItemKind) -> Self {
        match kind {
            ItemKind::App => Self::App,
            ItemKind::Folder => Self::Folder,
            ItemKind::Site => Self::Site,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Id {
    id: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Nothing {}

#[derive(Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
struct Ids {
    ids: Vec<String>,
}

/// 추가하거나 바꿀 내용. 적지 않은 것은 그대로 둔다.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Fields {
    /// 편집할 때만 쓴다.
    id: String,
    /// 추가할 때만 쓴다.
    kind: Option<ItemKind>,
    target: Option<String>,
    name: Option<String>,
    args: Option<String>,
    group: Option<String>,
    hotkey: Option<String>,
}

impl Request {
    pub fn parse(tool: &str, arguments: &Value) -> Result<Self> {
        Ok(match tool {
            "list_items" => Self::List(read(arguments)?),
            "open_item" => Self::Open(read::<Id>(arguments)?.id),
            "focus_app" => Self::Focus(read::<Id>(arguments)?.id),
            "close_app" => Self::Close(read::<Id>(arguments)?.id),
            "check_updates" => {
                read::<Nothing>(arguments)?;
                Self::Check
            }
            "update_apps" => Self::Update(read::<Ids>(arguments)?.ids),
            "add_item" => {
                let fields: Fields = read(arguments)?;
                if !fields.id.is_empty() {
                    bail!("id는 앱이 정합니다. id를 빼고 다시 요청하세요.");
                }
                if fields.target.is_none() {
                    bail!("target이 필요합니다.");
                }
                fields.check()?;
                Self::Add(fields)
            }
            "edit_item" => {
                let fields: Fields = read(arguments)?;
                if fields.id.is_empty() {
                    bail!("id가 필요합니다.");
                }
                if fields.kind.is_some() {
                    bail!("종류는 바꿀 수 없습니다.");
                }
                fields.check()?;
                Self::Edit(fields.id.clone(), fields)
            }
            "remove_item" => Self::Remove(read::<Id>(arguments)?.id),
            other => bail!("없는 도구입니다: {other}"),
        })
    }

    /// 등록하거나 바꾸려는 파일. 네트워크 경로와 없는 파일은 뺀다.
    pub fn file(&self, base: &Path) -> Option<PathBuf> {
        let (Self::Add(fields) | Self::Edit(_, fields)) = self else {
            return None;
        };
        let target = fields.target.as_ref()?.trim().trim_matches('"');
        let path = paths::resolve(base, target);
        (local(&path).is_ok() && path.is_file()).then_some(path)
    }

    pub fn task(&self) -> Task {
        match self {
            Self::List(_) | Self::Check => Task::List,
            Self::Open(_) | Self::Focus(_) => Task::Open,
            Self::Close(_) => Task::Close,
            Self::Update(_) => Task::Update,
            Self::Add(_) | Self::Edit(..) | Self::Remove(_) => Task::Edit,
        }
    }
}

fn read<T: DeserializeOwned>(arguments: &Value) -> Result<T> {
    let value = match arguments {
        Value::Null => json!({}),
        value => value.clone(),
    };
    serde_json::from_value(value)
        .map_err(|error| anyhow::anyhow!("도구에 넘긴 값이 올바르지 않습니다: {error}"))
}

/// 승인 창에 실제와 다르게 보일 수 있는 글자.
fn hidden(ch: char) -> bool {
    ch.is_control()
        || matches!(ch,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180e}' | '\u{2800}' | '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff9}'..='\u{fffc}' | '\u{1d173}'..='\u{1d17a}' | '\u{e0000}'..='\u{e0fff}')
}

/// 빈칸처럼 보이는 글자가 다섯 개 넘게 이어지는가.
fn long_blank(text: &str) -> bool {
    text.split(|ch: char| !ch.is_whitespace())
        .any(|blank| blank.chars().count() >= 5)
}

impl Fields {
    fn check(&self) -> Result<()> {
        for (name, text, limit) in [
            ("target", &self.target, 260),
            ("name", &self.name, 60),
            ("args", &self.args, 300),
            ("group", &self.group, 60),
            ("hotkey", &self.hotkey, 40),
        ] {
            let Some(text) = text else { continue };
            if text.chars().count() > limit {
                bail!("{name}은(는) {limit}자까지 쓸 수 있습니다.");
            }
            if text.contains(hidden) {
                bail!("{name}에 보이지 않는 글자가 있습니다.");
            }
            // 긴 빈칸은 뒤의 내용을 승인 창에서 놓치게 한다.
            if long_blank(text) {
                bail!("{name}에 빈칸이 너무 길게 이어집니다.");
            }
        }
        Ok(())
    }

    /// 편집 화면과 같은 내용으로 바꾼다. 확인과 저장은 `Draft::apply`가 한다.
    pub fn draft(&self, base: &Path, config: &Config) -> Result<Draft> {
        let mut draft = if self.id.is_empty() {
            let kind = self.kind.unwrap_or(ItemKind::App).into();
            Draft::new(kind, String::new())
        } else {
            Draft::load(config, &self.id).context("등록되지 않은 항목입니다.")?
        };
        if draft.kind != Kind::App && self.args.is_some() {
            bail!("args는 앱에만 쓸 수 있습니다.");
        }
        if let Some(target) = &self.target {
            if draft.kind != Kind::Site {
                local(&paths::resolve(base, target.trim().trim_matches('"')))?;
            }
            draft.target = target.clone();
        }
        for (place, text) in [
            (&mut draft.name, &self.name),
            (&mut draft.args, &self.args),
            (&mut draft.group, &self.group),
            (&mut draft.hotkey, &self.hotkey),
        ] {
            if let Some(text) = text {
                *place = text.trim().into();
            }
        }
        Ok(draft)
    }
}

/// 네트워크 경로는 있는지 확인하기만 해도 그 컴퓨터로 로그인 정보가 나간다. 승인받기 전에 막는다.
fn local(path: &Path) -> Result<()> {
    match path.components().next() {
        Some(Component::Prefix(prefix)) if matches!(prefix.kind(), Prefix::Disk(_)) => Ok(()),
        _ => bail!("이 PC의 드라이브에 있는 경로만 등록할 수 있습니다."),
    }
}

/// 알려진 AI 프로그램은 익숙한 이름으로 바꾼다. 나머지는 안전한 글자만 남긴다.
pub fn client_name(name: &str) -> String {
    let known = match name {
        "claude-code" => "Claude Code",
        "claude-ai" | "claude-desktop" => "Claude 데스크톱",
        "codex" | "codex-mcp-client" => "Codex",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    let clean: String = name.chars().filter(|ch| !hidden(*ch)).take(40).collect();
    match clean.trim() {
        "" => "이름을 밝히지 않은 AI".into(),
        clean => clean.into(),
    }
}

/// AI에게 보여 주는 도구 목록.
pub fn tools() -> Value {
    let text = |description: &str| json!({"type": "string", "description": description});
    let object = |properties: Value, required: &[&str]| {
        json!({
            "type": "object",
            "properties": properties,
            "required": required,
            "additionalProperties": false,
        })
    };
    let id = || object(json!({"id": text("list_items가 알려 준 id")}), &["id"]);
    let fields = |first: (&str, Value), required: &[&str]| {
        let mut properties = json!({
            "target": text("앱은 exe나 문서의 경로, 폴더는 폴더 경로, 사이트는 http(s) 주소. 앱 폴더 안이면 상대 경로도 된다"),
            "name": text("목록에 보일 이름. 60자까지"),
            "args": text("실행 인자. 앱에만 쓴다"),
            "group": text("묶을 그룹의 이름. 빈 글이면 그룹에 넣지 않는다"),
            "hotkey": text("단축키. 예: Ctrl+Alt+S. 빈 글이면 없앤다"),
        });
        properties[first.0] = first.1;
        object(properties, required)
    };
    let kind = json!({"type": "string", "enum": ["app", "folder", "site"]});
    // 이름, 제목, 설명, 입력, (읽기만 함, 되돌리기 어려움, 여러 번 해도 같음, 인터넷 사용)
    let list = [
        (
            "list_items",
            "목록 보기",
            "등록된 앱, 폴더, 사이트를 찾는다. id, 이름, 경로, 버전, 실행 중인지, 찾아 둔 새 버전을 알려 준다. 다른 도구를 쓰기 전에 여기서 id를 확인한다.",
            object(
                json!({"query": text("이름의 일부나 초성. 비우면 모두"), "kind": kind}),
                &[],
            ),
            [true, false, true, false],
        ),
        (
            "open_item",
            "열기",
            "등록된 앱을 실행하거나 폴더, 사이트를 연다. 등록되지 않은 것은 열 수 없고, 실행 인자를 바꿀 수 없다.",
            id(),
            [false, false, false, true],
        ),
        (
            "focus_app",
            "창 앞으로 가져오기",
            "이미 켜져 있는 앱의 창을 맨 위로 올린다.",
            id(),
            [false, false, true, false],
        ),
        (
            "close_app",
            "닫기",
            "앱의 창에 닫으라고 알리고 끝날 때까지 기다린다. 강제로 끝내지 않는다. 저장하지 않은 내용이 있으면 그 앱이 사용자에게 묻는다.",
            id(),
            [false, true, true, false],
        ),
        (
            "check_updates",
            "새 버전 확인",
            "등록된 모든 앱의 새 버전을 인터넷에서 찾는다. 설치하지 않는다.",
            object(json!({}), &[]),
            [true, false, true, true],
        ),
        (
            "update_apps",
            "업데이트",
            "찾아 둔 새 버전을 설치한다. 먼저 check_updates로 찾아야 한다. 켜져 있는 앱은 건너뛴다.",
            object(
                json!({"ids": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "업데이트할 앱의 id. 비우면 새 버전이 있는 앱 모두",
                }}),
                &[],
            ),
            [false, true, true, true],
        ),
        (
            "add_item",
            "새 항목 등록",
            "앱, 폴더, 사이트를 목록에 등록한다. 항상 사용자에게 묻는다.",
            fields(("kind", kind.clone()), &["kind", "target"]),
            [false, false, false, false],
        ),
        (
            "edit_item",
            "항목 편집",
            "등록된 항목의 내용을 바꾼다. 적은 값만 바뀐다. 항상 사용자에게 묻는다.",
            fields(("id", text("list_items가 알려 준 id")), &["id"]),
            [false, true, true, false],
        ),
        (
            "remove_item",
            "항목 삭제",
            "목록에서 뺀다. 실제 파일은 지우지 않는다. 항상 사용자에게 묻는다.",
            id(),
            [false, true, true, false],
        ),
    ];
    let list = list.map(|(name, title, description, input, hints)| {
        json!({
            "name": name,
            "title": title,
            "description": description,
            "inputSchema": input,
            "annotations": {
                "readOnlyHint": hints[0],
                "destructiveHint": hints[1],
                "idempotentHint": hints[2],
                "openWorldHint": hints[3],
            },
        })
    });
    Value::Array(list.into())
}

// ── 기록 ───────────────────────────────────────────────

const LOG: &str = "mcp.log";
pub const LOG_LIMIT: usize = 1000;

/// 기록에 남길 요청의 끝.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Grade {
    /// 설정에서 허용해 묻지 않았다.
    Auto,
    Allowed,
    Denied,
    /// 하려고 했지만 하지 못했다.
    Failed,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Record {
    /// 현지 시각, `2026-12-11T11:01:17` 형식.
    pub time: String,
    pub client: String,
    pub what: String,
    pub result: String,
    pub grade: Grade,
}

/// 오래된 것부터 돌려준다. 읽을 수 없는 줄은 건너뛴다.
pub fn load_log(store: &Store) -> Vec<Record> {
    let text = fs::read_to_string(store.data_dir().join(LOG)).unwrap_or_default();
    let lines = text.lines();
    lines.filter_map(|x| serde_json::from_str(x).ok()).collect()
}

/// 한 줄을 더하고 오래된 것을 버린다.
pub fn add_log(store: &Store, record: Record) -> Result<Vec<Record>> {
    let mut list = load_log(store);
    list.push(record);
    list.drain(..list.len().saturating_sub(LOG_LIMIT));
    let mut text = String::new();
    for record in &list {
        text += &serde_json::to_string(record)?;
        text.push('\n');
    }
    let dir = store.data_dir();
    let save = || {
        fs::create_dir_all(&dir)?;
        let temp = dir.join(format!("{LOG}.tmp"));
        fs::write(&temp, text)?;
        retry(|| fs::rename(&temp, dir.join(LOG)))
    };
    save().context("AI 요청을 기록하지 못했습니다")?;
    Ok(list)
}

pub fn clear_log(store: &Store) -> Result<()> {
    match fs::remove_file(store.data_dir().join(LOG)) {
        Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
            Err(error).context("기록을 지우지 못했습니다")
        }
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(tool: &str, arguments: Value) -> Result<Request> {
        Request::parse(tool, &arguments)
    }

    #[test]
    fn 도구_목록과_요청이_맞는다() {
        for tool in tools().as_array().unwrap() {
            let name = tool["name"].as_str().unwrap();
            let error = parse(name, json!({"없는 값": 1})).unwrap_err().to_string();
            assert!(!error.contains("없는 도구"), "{name}: {error}");
        }
        assert_eq!(parse("list_items", Value::Null).unwrap().task(), Task::List);
        assert!(parse("run_command", json!({})).is_err());
        assert!(parse("open_item", json!({"id": "a", "args": "--x"})).is_err());
        assert!(parse("open_item", json!({})).is_err());
    }

    #[test]
    fn 승인_창을_속이는_글을_막는다() {
        let add = |key: &str, text: String| {
            let mut value = json!({"kind": "app", "target": "a.exe"});
            value[key] = text.into();
            parse("add_item", value)
        };
        assert!(add("name", "내 앱 👨‍💻".replace('\u{200d}', "")).is_ok());
        assert!(add("args", "--out \"D:\\사진\"".into()).is_ok());
        for bad in [
            "a\nb",
            "a\u{202e}exe.txt",
            "a\u{200b}",
            "a\0",
            "a      b",
            "a\u{2800}",
            "a\u{1160}",
            "a\u{3000}\u{2003} \u{a0}\u{3000}b",
        ] {
            assert!(add("name", bad.into()).is_err(), "{bad:?}");
            assert!(add("args", bad.into()).is_err(), "{bad:?}");
        }
        assert!(add("args", "가".repeat(301)).is_err());
    }

    #[test]
    fn 네트워크_경로는_확인하지_않고_막는다() {
        let base = Path::new(r"C:\Apps");
        let draft = |target: &str| {
            let value = json!({"kind": "app", "target": target});
            match parse("add_item", value).unwrap() {
                Request::Add(fields) => fields.draft(base, &Config::default()),
                _ => unreachable!(),
            }
        };
        for bad in [
            r"\\evil\share\a.exe",
            "//evil/share/a.exe",
            r"\\?\UNC\evil\share\a.exe",
            r"\\.\pipe\x",
            "\"\\\\evil\\share\\a.exe\"",
        ] {
            assert!(draft(bad).is_err(), "{bad}");
        }
        assert!(draft(r"도구\a.exe").is_ok());
        assert!(draft(r"D:\a.exe").is_ok());
    }

    #[test]
    fn 항목_변경은_허용으로_적어도_묻는다() {
        let ai = Ai {
            edit: Permit::Allow,
            ..Ai::default()
        };
        assert_eq!(Task::Edit.permit(&ai), Permit::Ask);
        assert!(!Ai::default().enabled);
    }

    #[test]
    fn 기록은_천_개까지_남긴다() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        let record = |index: usize| Record {
            time: "2026-12-14T14:30:00".into(),
            client: "Claude Code".into(),
            what: format!("{index}번"),
            result: "허용함".into(),
            grade: Grade::Allowed,
        };
        fs::create_dir_all(store.data_dir()).unwrap();
        let mut text = String::from("깨진 줄\n");
        for index in 0..LOG_LIMIT {
            text += &(serde_json::to_string(&record(index)).unwrap() + "\n");
        }
        fs::write(store.data_dir().join(LOG), text).unwrap();
        let list = add_log(&store, record(LOG_LIMIT)).unwrap();
        assert_eq!((list.len(), &*list[0].what), (LOG_LIMIT, "1번"));
        assert_eq!(load_log(&store), list);
        clear_log(&store).unwrap();
        clear_log(&store).unwrap();
        assert!(load_log(&store).is_empty());
    }

    #[test]
    fn 이름을_읽기_쉽게_바꾼다() {
        assert_eq!(client_name("claude-code"), "Claude Code");
        assert_eq!(client_name("내\u{202e} AI\n"), "내 AI");
        assert_eq!(client_name("\u{200b}"), "이름을 밝히지 않은 AI");
    }
}
