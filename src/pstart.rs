//! 기존 `PStart.xml` 가져오기. 원본은 읽기만 한다.

use std::{collections::HashSet, fs, path::Path};

use anyhow::{Context, Result};
use roxmltree::{Document, Node};

use crate::{
    model::{App, AppState, Config, Folder, Group, Item, State, unique_id},
    paths,
};

pub struct Imported {
    pub config: Config,
    pub state: State,
    /// 옮기지 못했거나 확인이 필요한 내용.
    pub warnings: Vec<String>,
}

/// `base`는 PStart.exe가 있는 폴더다. PStart의 상대 경로가 모두 이 폴더 기준이다.
pub fn import(xml_path: &Path, base: &Path) -> Result<Imported> {
    let text = fs::read_to_string(xml_path)
        .with_context(|| format!("{}을(를) 읽지 못했습니다", xml_path.display()))?;
    parse(&text, base).with_context(|| format!("{}을(를) 해석하지 못했습니다", xml_path.display()))
}

fn parse(text: &str, base: &Path) -> Result<Imported> {
    let document = Document::parse(text.trim_start_matches('\u{feff}'))?;
    let mut importer = Importer {
        base,
        used: HashSet::new(),
        state: State::default(),
        folders: Vec::new(),
        warnings: Vec::new(),
    };
    let files = child(document.root_element(), "files").context("<files>가 없습니다")?;
    let items = importer.items(files);
    let has_notes = child(document.root_element(), "notes")
        .is_some_and(|notes| notes.children().any(|node| node.is_element()));
    if has_notes {
        importer
            .warnings
            .push("메모는 지원하지 않아 옮기지 않았습니다.".into());
    }
    Ok(Imported {
        config: Config {
            items,
            folders: importer.folders,
            ..Config::default()
        },
        state: importer.state,
        warnings: importer.warnings,
    })
}

struct Importer<'a> {
    base: &'a Path,
    used: HashSet<String>,
    state: State,
    folders: Vec<Folder>,
    warnings: Vec<String>,
}

impl Importer<'_> {
    fn items(&mut self, parent: Node) -> Vec<Item> {
        let mut items = Vec::new();
        for node in parent.children().filter(Node::is_element) {
            match node.tag_name().name() {
                "file" => {
                    let app = self.app(node);
                    if self.is_folder(&app) {
                        self.folder(app);
                    } else {
                        items.push(Item::App(app));
                    }
                }
                "separator" => items.push(Item::Separator),
                // 그룹이 든 실제 파일을 보지 못했다. 항목이 바로 들어 있거나
                // <files>로 한 번 더 감싼 두 경우를 모두 받는다.
                "group" => items.push(Item::Group(Group {
                    name: node.attribute("name").unwrap_or("그룹").to_string(),
                    items: self.items(child(node, "files").unwrap_or(node)),
                })),
                // 그룹 자신의 속성. 새 앱에는 해당하는 설정이 없다.
                "icon" | "autoexpand" | "hidefromtray" => {}
                other => self
                    .warnings
                    .push(format!("알 수 없는 항목 <{other}>을(를) 건너뛰었습니다.")),
            }
        }
        items
    }

    fn app(&mut self, node: Node) -> App {
        let path = value(node, "path").unwrap_or_default();
        let name = match node.attribute("name") {
            Some(name) if !name.trim().is_empty() => name.to_string(),
            _ => path.clone(),
        };
        let mut app = App {
            id: unique_id(&name, &mut self.used),
            path: self.path(&path),
            name,
            ..App::default()
        };
        if !paths::resolve(self.base, &app.path).exists() {
            self.warn(&app.name, &format!("대상이 없습니다: {path}"));
        }

        let mut state = AppState::default();
        for field in node.children().filter(Node::is_element) {
            let text = field.text().unwrap_or_default().trim().to_string();
            match field.tag_name().name() {
                "path" => {}
                "parameters" => app.args = self.placeholders(&text),
                "directory" if !text.is_empty() => app.work_dir = self.path(&text),
                "directory" => {}
                "description" => app.description = text,
                "website" => app.website = text,
                "hidefromtray" => app.hide_from_tray = text.eq_ignore_ascii_case("true"),
                "autorun" => {
                    app.run_on_startup = matches!(text.as_str(), "onstartup" | "onstartupandexit");
                    if matches!(text.as_str(), "onexit" | "onstartupandexit") {
                        self.warn(&app.name, "종료할 때 자동 실행은 지원하지 않습니다.");
                    }
                }
                "runcount" => state.run_count = text.parse().unwrap_or_default(),
                "rundate" => {
                    state.last_run = local_time(&text);
                    if state.last_run.is_none() {
                        self.warn(
                            &app.name,
                            &format!("마지막 실행 시각을 읽지 못했습니다: {text}"),
                        );
                    }
                }
                other => self.warn(&app.name, &format!("<{other}> 설정은 옮기지 않았습니다.")),
            }
        }
        if state != AppState::default() {
            self.state.apps.insert(app.id.clone(), state);
        }
        app
    }

    /// PStart는 폴더도 파일처럼 등록한다. 없는 대상은 확장자로 짐작한다.
    fn is_folder(&self, app: &App) -> bool {
        let target = paths::resolve(self.base, &app.path);
        target.is_dir() || !target.exists() && target.extension().is_none()
    }

    fn folder(&mut self, app: App) {
        if app.run_on_startup {
            self.warn(&app.name, "폴더의 자동 실행은 지원하지 않습니다.");
        }
        self.folders.push(Folder {
            id: app.id,
            name: app.name,
            path: app.path,
            group: String::new(),
        });
    }

    fn path(&self, original: &str) -> String {
        let text = self.placeholders(original);
        // 환경 변수가 든 경로는 풀지 않고 그대로 둔다. 풀면 다른 PC에서 깨진다.
        if text.contains('%') {
            return text;
        }
        paths::to_stored(self.base, &self.base.join(text))
    }

    /// PStart만의 변수를 Windows 환경 변수로 바꾼다.
    fn placeholders(&self, text: &str) -> String {
        let drive = self
            .base
            .components()
            .next()
            .map(|part| part.as_os_str().to_string_lossy().into_owned());
        let text = replace_ignore_case(text, "%pdrive%", &drive.unwrap_or_default());
        let text = replace_ignore_case(&text, "%windows%", "%WINDIR%");
        replace_ignore_case(&text, "%system%", r"%WINDIR%\System32")
    }

    fn warn(&mut self, name: &str, message: &str) {
        self.warnings.push(format!("{name}: {message}"));
    }
}

fn child<'a, 'input>(parent: Node<'a, 'input>, name: &str) -> Option<Node<'a, 'input>> {
    parent.children().find(|node| node.has_tag_name(name))
}

fn value(parent: Node, name: &str) -> Option<String> {
    Some(child(parent, name)?.text()?.trim().to_string())
}

/// 찾는 말은 ASCII여야 한다. 그래야 소문자로 바꿔도 글자 위치가 그대로다.
fn replace_ignore_case(text: &str, from: &str, to: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(at) = rest.to_ascii_lowercase().find(from) {
        out.push_str(&rest[..at]);
        out.push_str(to);
        rest = &rest[at + from.len()..];
    }
    out + rest
}

/// `2026/12/11 11:01:17`을 `2026-12-11T11:01:17`로 바꾼다.
fn local_time(text: &str) -> Option<String> {
    let shape_ok = text.len() == 19
        && text.bytes().enumerate().all(|(index, byte)| match index {
            4 | 7 => byte == b'/',
            10 => byte == b' ',
            13 | 16 => byte == b':',
            _ => byte.is_ascii_digit(),
        });
    shape_ok.then(|| text.replace('/', "-").replace(' ', "T"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::apps;

    fn run(files: &str) -> Imported {
        parse(
            &format!("<start><files>{files}</files></start>"),
            Path::new(r"C:\없는 폴더\Apps"),
        )
        .unwrap()
    }

    #[test]
    fn 항목과_기록을_순서대로_옮긴다() {
        let result = run(r#"
            <file name="업데이터"><path>Up\up.exe</path><autorun>onstartup</autorun>
              <runcount>18</runcount><rundate>2026/12/11 11:01:17</rundate></file>
            <separator></separator>
            <file name="Apps"><path>..\Apps</path></file>"#);
        let [Item::App(first), Item::Separator] = &result.config.items[..] else {
            panic!("순서가 다름: {:?}", result.config.items);
        };
        assert_eq!(
            (first.path.as_str(), first.run_on_startup),
            (r"Up\up.exe", true)
        );
        let [second] = &result.config.folders[..] else {
            panic!("폴더가 다름: {:?}", result.config.folders);
        };
        assert_eq!((second.name.as_str(), second.path.as_str()), ("Apps", "."));
        let state = &result.state.apps[&first.id];
        assert_eq!(state.run_count, 18);
        assert_eq!(state.last_run.as_deref(), Some("2026-12-11T11:01:17"));
        assert!(!result.state.apps.contains_key(&second.id));
    }

    #[test]
    fn 변수를_바꾸고_못_옮긴_설정은_알린다() {
        let result = run(r#"
            <file name="메모장"><path>%Windows%\notepad.exe</path><parameters>%pdrive%\a.txt</parameters>
              <hotkeycode>3</hotkeycode></file>
            <file name="사라진 앱"><path>gone.exe</path><autorun>onexit</autorun></file>"#);
        let list = apps(&result.config.items);
        assert_eq!(list[0].path, r"%WINDIR%\notepad.exe");
        assert_eq!(list[0].args, r"C:\a.txt");
        assert!(!list[1].run_on_startup);
        let text = result.warnings.join("\n");
        assert!(text.contains("메모장: <hotkeycode>"), "{text}");
        assert!(!text.contains("메모장: 대상이 없습니다"), "{text}");
        assert!(
            text.contains("사라진 앱: 대상이 없습니다: gone.exe"),
            "{text}"
        );
        assert!(text.contains("사라진 앱: 종료할 때"), "{text}");
    }

    #[test]
    fn 그룹_안의_항목도_옮긴다() {
        let result = run(r#"<group name="도구"><file name="A"><path>a.exe</path></file></group>"#);
        let Item::Group(group) = &result.config.items[0] else {
            panic!()
        };
        assert_eq!((group.name.as_str(), group.items.len()), ("도구", 1));
    }
}
