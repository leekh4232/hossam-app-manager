//! Chrome과 Edge의 즐겨찾기 읽기. 파일은 읽기만 한다.

use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::Result;
use serde_json::Value;

use crate::launch;

const BROWSERS: [(&str, &str); 2] = [
    ("Chrome", r"Google\Chrome\User Data"),
    ("Edge", r"Microsoft\Edge\User Data"),
];

/// 브라우저의 프로필 하나.
pub struct Source {
    pub browser: &'static str,
    pub profile: String,
    pub folders: Vec<Folder>,
}

pub struct Folder {
    pub name: String,
    /// 바깥 폴더의 이름. 맨 위 폴더면 비어 있다.
    pub parent: String,
    /// 이 폴더에 바로 든 사이트의 이름과 주소.
    pub sites: Vec<(String, String)>,
}

/// 즐겨찾기가 하나라도 있는 프로필을 모두 찾는다.
pub fn sources() -> Vec<Source> {
    std::env::var_os("LOCALAPPDATA").map_or_else(Vec::new, |dir| sources_in(Path::new(&dir)))
}

fn sources_in(local: &Path) -> Vec<Source> {
    let mut found = Vec::new();
    for (browser, dir) in BROWSERS {
        let dir = local.join(dir);
        let names = read_json(&dir.join("Local State")).unwrap_or_default();
        let mut profiles: Vec<PathBuf> = fs::read_dir(&dir)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .collect();
        profiles.sort();
        for path in profiles {
            let mut folders = Vec::new();
            // Chrome은 계정에 저장한 즐겨찾기를 다른 파일에 둔다.
            for (file, place) in [("Bookmarks", ""), ("AccountBookmarks", "계정")] {
                // 즐겨찾기가 없는 폴더다. 파일 하나가 깨졌어도 나머지는 보여 준다.
                let Ok(json) = read_json(&path.join(file)) else {
                    continue;
                };
                for root in ["bookmark_bar", "other", "synced"] {
                    walk(&json["roots"][root], place, &mut folders);
                }
            }
            if folders.is_empty() {
                continue;
            }
            let id = path.file_name().unwrap_or_default().to_string_lossy();
            let name = &names["profile"]["info_cache"][&*id]["name"];
            found.push(Source {
                browser,
                profile: name.as_str().unwrap_or(&id).to_string(),
                folders,
            });
        }
    }
    found
}

fn read_json(path: &Path) -> Result<Value> {
    Ok(serde_json::from_str(&fs::read_to_string(path)?)?)
}

/// 사이트가 바로 든 폴더만 담는다.
fn walk(node: &Value, parent: &str, folders: &mut Vec<Folder>) {
    let children = node["children"].as_array().map_or(&[][..], Vec::as_slice);
    let name = node["name"].as_str().unwrap_or("즐겨찾기");
    let sites: Vec<_> = children
        .iter()
        .filter_map(|child| {
            let url = child["url"].as_str()?;
            launch::web_address(url).ok()?;
            Some((child["name"].as_str().unwrap_or("").into(), url.into()))
        })
        .collect();
    if !sites.is_empty() {
        folders.push(Folder {
            name: name.into(),
            parent: parent.into(),
            sites,
        });
    }
    for child in children.iter().filter(|child| child["type"] == "folder") {
        walk(child, name, folders);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 프로필과_폴더를_찾는다() {
        let dir = tempfile::tempdir().unwrap();
        let data = dir.path().join(BROWSERS[1].1);
        for (profile, text) in [
            (
                "Default",
                r#"{"roots":{"bookmark_bar":{"name":"즐겨찾기 모음","type":"folder","children":[
                    {"type":"url","name":"A","url":"https://a.com"},
                    {"type":"url","name":"B","url":"javascript:void(0)"},
                    {"type":"folder","name":"빈 폴더","children":[
                        {"type":"folder","name":"강의","children":[{"type":"url","name":"C","url":"http://c.com"}]}]}]},
                  "other":{"name":"기타","type":"folder","children":[]}}}"#,
            ),
            ("Profile 1", "{깨진 파일"),
            ("Profile 2", r#"{"roots":{}}"#),
        ] {
            fs::create_dir_all(data.join(profile)).unwrap();
            fs::write(data.join(profile).join("Bookmarks"), text).unwrap();
        }
        let account = r#"{"roots":{"bookmark_bar":{"name":"즐겨찾기 모음","type":"folder","children":[
            {"type":"url","name":"D","url":"https://d.com"}]}}}"#;
        fs::write(data.join("Default").join("AccountBookmarks"), account).unwrap();
        let state = r#"{"profile":{"info_cache":{"Default":{"name":"개인"}}}}"#;
        fs::write(data.join("Local State"), state).unwrap();

        let found = sources_in(dir.path());
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].browser, &*found[0].profile), ("Edge", "개인"));
        let folders: Vec<_> = found[0]
            .folders
            .iter()
            .map(|x| (&*x.parent, &*x.name, x.sites.len()))
            .collect();
        assert_eq!(
            folders,
            [
                ("", "즐겨찾기 모음", 1),
                ("빈 폴더", "강의", 1),
                ("계정", "즐겨찾기 모음", 1)
            ]
        );
    }
}
