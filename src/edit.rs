//! 항목 추가, 편집, 삭제, 순서 바꾸기. 저장은 부르는 쪽에서 한다.

use std::{collections::HashSet, path::Path};

use anyhow::{Result, bail};

use crate::{
    catalog::{self, Kind},
    hotkey::{self, Command, Hotkey},
    launch,
    model::{self, App, Browser, Config, Folder, Group, Item, OpenWith, Site, unique_id},
    paths, update,
};

/// 편집 화면의 내용. `id`가 없으면 새 항목이다.
#[derive(Debug, Clone, PartialEq)]
pub struct Draft {
    pub kind: Kind,
    pub id: Option<String>,
    /// 파일, 폴더, 주소.
    pub target: String,
    pub name: String,
    pub args: String,
    pub work_dir: String,
    pub group: String,
    pub hotkey: String,
    pub run_on_startup: bool,
    pub hide_from_tray: bool,
    pub open_with: OpenWith,
    pub browser: Browser,
    /// 업데이트 출처를 나타내는 글. 비어 있으면 자동으로 찾는다.
    pub source: String,
    pub auto_update: bool,
}

impl Draft {
    /// 화면을 연 뒤에 바꾼 칸만 `now`의 값으로 바꾼다. 대상과 종류는 그대로 둔다.
    pub fn keep_edits(&mut self, opened: &Self, now: &Self) {
        let texts = [
            (&mut self.name, &opened.name, &now.name),
            (&mut self.args, &opened.args, &now.args),
            (&mut self.group, &opened.group, &now.group),
            (&mut self.hotkey, &opened.hotkey, &now.hotkey),
            (&mut self.source, &opened.source, &now.source),
        ];
        for (place, _, now) in texts.into_iter().filter(|(_, old, now)| old != now) {
            place.clone_from(now);
        }
        self.run_on_startup |= now.run_on_startup;
        self.hide_from_tray |= now.hide_from_tray;
        self.auto_update |= now.auto_update;
        if now.open_with != opened.open_with {
            self.open_with = now.open_with;
        }
        self.browser = now.browser;
    }

    pub fn new(kind: Kind, target: String) -> Self {
        Self {
            kind,
            id: None,
            target,
            name: String::new(),
            args: String::new(),
            work_dir: String::new(),
            group: String::new(),
            hotkey: String::new(),
            run_on_startup: false,
            hide_from_tray: false,
            open_with: OpenWith::default(),
            browser: Browser::default(),
            source: String::new(),
            auto_update: false,
        }
    }

    pub fn load(config: &Config, id: &str) -> Option<Self> {
        let entry = catalog::entries(config).into_iter().find(|x| x.id == id)?;
        let mut draft = Self {
            id: Some(entry.id),
            name: entry.name,
            group: entry.group,
            ..Self::new(entry.kind, entry.target)
        };
        match entry.kind {
            Kind::App => {
                let app = find_app(config, id)?;
                draft.args = app.args.clone();
                draft.work_dir = app.work_dir.clone();
                draft.hotkey = app.hotkey.clone();
                draft.run_on_startup = app.run_on_startup;
                draft.hide_from_tray = app.hide_from_tray;
                draft.source = update::to_text(app.update.as_deref());
                draft.auto_update = app.auto_update;
            }
            Kind::Folder => {
                let folder = config.folders.iter().find(|x| x.id == id)?;
                draft.hotkey = folder.hotkey.clone();
                draft.open_with = folder.open_with;
            }
            Kind::Site => {
                let site = config.sites.iter().find(|x| x.id == id)?;
                draft.hotkey = site.hotkey.clone();
                draft.browser = site.browser;
            }
        }
        Some(draft)
    }

    /// 확인한 내용을 목록에 넣고 id를 돌려준다. 잘못된 내용이면 목록을 바꾸지 않는다.
    pub fn apply(&self, base: &Path, config: &mut Config) -> Result<String> {
        let before = self.id.as_deref().and_then(|id| Self::load(config, id));
        if self.id.is_some() && before.is_none() {
            bail!("편집하던 항목이 목록에 없습니다.");
        }
        let target = self.check_target(base, config, before.as_ref())?;
        let name = match self.name.trim() {
            "" => default_name(self.kind, base, &target),
            name => name.into(),
        };
        let hotkey = self.check_hotkey(config)?;
        let group = self.group.trim().to_string();
        let moved = before.is_none_or(|before| before.group != group);
        let id = match &self.id {
            Some(id) => id.clone(),
            None => unique_id(&name, &mut used_ids(config)),
        };

        match self.kind {
            Kind::App => {
                // 이 화면에 없는 정보(설명 등)는 그대로 둔다.
                let old = find_app(config, &id).cloned().unwrap_or_default();
                let source = update::from_text(&self.source, old.update.as_deref())?;
                let app = App {
                    id: id.clone(),
                    name,
                    path: target,
                    args: self.args.trim().into(),
                    work_dir: self.work_dir.trim().into(),
                    hotkey,
                    run_on_startup: self.run_on_startup,
                    hide_from_tray: self.hide_from_tray,
                    update: source.map(Box::new),
                    auto_update: self.auto_update,
                    ..old
                };
                if !moved && let Some((list, index)) = parent(&mut config.items, &id) {
                    list[index] = Item::App(app);
                } else {
                    remove_app(config, &id);
                    add_app(config, &group, app);
                }
            }
            Kind::Folder => {
                let new = Folder {
                    id: id.clone(),
                    name,
                    path: target,
                    group,
                    hotkey,
                    open_with: self.open_with,
                };
                put(&mut config.folders, new, moved, |x| (&x.id, &x.group));
            }
            Kind::Site => {
                let new = Site {
                    id: id.clone(),
                    name,
                    url: target,
                    group,
                    hotkey,
                    browser: self.browser,
                };
                put(&mut config.sites, new, moved, |x| (&x.id, &x.group));
            }
        }
        Ok(id)
    }

    /// 저장할 형태의 대상을 돌려준다.
    fn check_target(&self, base: &Path, config: &Config, before: Option<&Self>) -> Result<String> {
        let text = self.target.trim().trim_matches('"').trim();
        if text.is_empty() {
            bail!(match self.kind {
                Kind::App => "실행할 파일을 고르세요.",
                Kind::Folder => "폴더를 고르세요.",
                Kind::Site => "주소를 입력하세요.",
            });
        }
        if self.kind == Kind::Site {
            // 앞의 https://를 빼고 적어도 받는다.
            let url = if text.contains("://") {
                launch::web_address(text)?
            } else {
                launch::web_address(&format!("https://{text}"))?
            };
            let same = config.sites.iter().find(|site| {
                same_url(&site.url) == same_url(&url) && Some(&site.id) != self.id.as_ref()
            });
            if let Some(site) = same {
                bail!("이미 등록한 주소입니다: {}", site.name);
            }
            return Ok(url);
        }
        // 직접 적은 변수는 사용자의 뜻이니 그대로 둔다.
        let stored = if paths::has_variable(base, text) {
            text.to_string()
        } else {
            paths::to_stored(base, &paths::resolve(base, text))
        };
        // 이름만 고칠 때는 지금 없는 대상(뺀 USB 등)이라도 막지 않는다.
        if before.is_some_and(|before| before.target == text) {
            return Ok(text.into());
        }
        let path = paths::resolve(base, &stored);
        match (self.kind, path.is_dir()) {
            _ if !path.exists() => bail!("대상이 없습니다. 위치를 확인하세요."),
            (Kind::App, true) => bail!("폴더입니다. 폴더 즐겨찾기로 추가하세요."),
            (Kind::Folder, false) => bail!("폴더가 아닙니다. 앱으로 추가하세요."),
            _ => Ok(stored),
        }
    }

    fn check_hotkey(&self, config: &Config) -> Result<String> {
        if self.hotkey.is_empty() {
            return Ok(String::new());
        }
        let Some(hotkey) = Hotkey::parse(&self.hotkey) else {
            bail!("쓸 수 없는 단축키입니다: {}", self.hotkey);
        };
        let own = self.id.clone().map(Command::Open);
        if let Some(name) = hotkey::owner(config, hotkey, own.as_ref()) {
            bail!("이미 쓰는 단축키입니다: {name}");
        }
        Ok(hotkey.to_string())
    }
}

fn find_app<'a>(config: &'a Config, id: &str) -> Option<&'a App> {
    model::apps(&config.items).into_iter().find(|x| x.id == id)
}

fn used_ids(config: &Config) -> HashSet<String> {
    let entries = catalog::entries(config);
    entries.into_iter().map(|entry| entry.id).collect()
}

fn default_name(kind: Kind, base: &Path, target: &str) -> String {
    if kind == Kind::Site {
        return host(target);
    }
    let path = paths::resolve(base, target);
    let name = match kind {
        Kind::App => path.file_stem(),
        _ => path.file_name(),
    };
    // 드라이브 자체(D:\)에는 이름이 없다.
    name.map_or_else(
        || path.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |x| x.1);
    let host = rest.split(['/', '?', '#']).next().unwrap_or(rest);
    host.strip_prefix("www.").unwrap_or(host).into()
}

/// 같은 주소인지 비교할 때 쓰는 형태. 끝의 `/`만 다르면 같은 주소로 본다.
pub fn same_url(url: &str) -> &str {
    url.trim().trim_end_matches('/')
}

/// 브라우저에서 가져온 (그룹, 이름, 주소)를 넣고 넣은 개수를 돌려준다. 이미 있는 주소는 건너뛴다.
pub fn import_sites<'a>(
    config: &mut Config,
    found: impl IntoIterator<Item = (&'a str, &'a str, &'a str)>,
) -> usize {
    let mut urls: HashSet<String> = config
        .sites
        .iter()
        .map(|site| same_url(&site.url).into())
        .collect();
    let mut used = used_ids(config);
    let mut count = 0;
    for (group, name, url) in found {
        let Ok(url) = launch::web_address(url) else {
            continue;
        };
        if !urls.insert(same_url(&url).into()) {
            continue;
        }
        let name = match name.trim() {
            "" => host(&url),
            name => name.into(),
        };
        let site = Site {
            id: unique_id(&name, &mut used),
            name,
            url,
            group: group.trim().into(),
            ..Site::default()
        };
        put(&mut config.sites, site, true, |x| (&x.id, &x.group));
        count += 1;
    }
    count
}

pub fn remove(config: &mut Config, id: &str) {
    remove_app(config, id);
    config.folders.retain(|x| x.id != id);
    config.sites.retain(|x| x.id != id);
    config.frequent.pinned.retain(|x| x != id);
    config.frequent.hidden.retain(|x| x != id);
}

/// "자주 쓰는 앱"에 등록한다. 이미 있으면 자리만 옮긴다. `before`가 없으면 맨 뒤에 넣는다.
pub fn pin(config: &mut Config, id: &str, before: Option<&str>) -> Result<()> {
    const MAX: usize = 10;
    let apps = model::apps(&config.items);
    let pinned = &mut config.frequent.pinned;
    pinned.retain(|x| x != id && apps.iter().any(|app| app.id == *x));
    if pinned.len() >= MAX {
        bail!(
            "자주 쓰는 앱은 {MAX}개까지 등록할 수 있습니다.\n\n\
             등록한 앱을 하나 뺀 뒤에 다시 해 보세요."
        );
    }
    let place = pinned.iter().position(|x| Some(&**x) == before);
    pinned.insert(place.unwrap_or(pinned.len()), id.into());
    config.frequent.hidden.retain(|x| x != id);
    Ok(())
}

/// "자주 쓰는 앱"에서 뺀다. 많이 실행해도 다시 나오지 않는다.
pub fn unpin(config: &mut Config, id: &str) {
    config.frequent.pinned.retain(|x| x != id);
    if !config.frequent.hidden.iter().any(|x| x == id) {
        config.frequent.hidden.push(id.into());
    }
}

/// `target`의 바로 앞이나 뒤로 옮긴다. 다른 그룹에 놓으면 그 그룹에 들어간다.
pub fn move_to(config: &mut Config, id: &str, target: &str, after: bool) -> bool {
    if id == target {
        return false;
    }
    if parent(&mut config.items, target).is_some() {
        let Some((list, index)) = parent(&mut config.items, id) else {
            return false;
        };
        let app = list.remove(index);
        if let Some((list, index)) = parent(&mut config.items, target) {
            list.insert(index + usize::from(after), app);
        }
        prune(&mut config.items);
        return true;
    }
    move_in(&mut config.folders, id, target, after, |x| {
        (&x.id, &mut x.group)
    }) || move_in(&mut config.sites, id, target, after, |x| {
        (&x.id, &mut x.group)
    })
}

/// 위(-1)나 아래(1)로 한 칸 옮긴다. 앱은 구분선이나 그룹과도 자리를 바꾼다.
pub fn shift(config: &mut Config, id: &str, delta: isize) -> bool {
    if let Some((list, index)) = parent(&mut config.items, id) {
        let other = index.checked_add_signed(delta);
        let other = other.filter(|other| *other < list.len());
        if let Some(other) = other {
            list.swap(index, other);
        }
        return other.is_some();
    }
    shift_in(&mut config.folders, id, delta, |x| (&x.id, &x.group))
        || shift_in(&mut config.sites, id, delta, |x| (&x.id, &x.group))
}

/// 앱 아래의 구분선을 넣거나 뺀다.
pub fn toggle_line(config: &mut Config, id: &str) {
    if let Some((list, index)) = parent(&mut config.items, id) {
        if matches!(list.get(index + 1), Some(Item::Separator)) {
            list.remove(index + 1);
        } else {
            list.insert(index + 1, Item::Separator);
        }
    }
}

/// 앱이 든 목록과 그 안의 자리.
fn parent<'a>(items: &'a mut Vec<Item>, id: &str) -> Option<(&'a mut Vec<Item>, usize)> {
    let is_it = |item: &Item| matches!(item, Item::App(app) if app.id == id);
    if let Some(index) = items.iter().position(is_it) {
        return Some((items, index));
    }
    items.iter_mut().find_map(|item| match item {
        Item::Group(group) => parent(&mut group.items, id),
        _ => None,
    })
}

fn remove_app(config: &mut Config, id: &str) {
    if let Some((list, index)) = parent(&mut config.items, id) {
        list.remove(index);
        prune(&mut config.items);
    }
}

/// 업데이트로 파일 이름이 바뀐 앱의 경로를 고친다.
pub fn set_path(config: &mut Config, id: &str, path: String) {
    if let Some((list, index)) = parent(&mut config.items, id)
        && let Item::App(app) = &mut list[index]
    {
        app.path = path;
    }
}

/// 비어서 화면에 나오지 않는 그룹을 지운다.
fn prune(items: &mut Vec<Item>) {
    for item in items.iter_mut() {
        if let Item::Group(group) = item {
            prune(&mut group.items);
        }
    }
    items.retain(|item| !matches!(item, Item::Group(group) if group.items.is_empty()));
}

fn add_app(config: &mut Config, group: &str, app: App) {
    fn search<'a>(items: &'a mut [Item], name: &str) -> Option<&'a mut Group> {
        items.iter_mut().find_map(|item| match item {
            Item::Group(group) => {
                if group.name == name {
                    Some(group)
                } else {
                    search(&mut group.items, name)
                }
            }
            _ => None,
        })
    }
    let app = Item::App(app);
    if group.is_empty() {
        config.items.push(app);
    } else if let Some(found) = search(&mut config.items, group) {
        found.items.push(app);
    } else {
        config.items.push(Item::Group(Group {
            name: group.into(),
            items: vec![app],
        }));
    }
}

/// 같은 id를 바꾼다. 없거나 그룹이 바뀌었으면 같은 그룹의 맨 뒤에 넣는다.
fn put<T>(list: &mut Vec<T>, new: T, moved: bool, key: impl Fn(&T) -> (&String, &String)) {
    if let Some(index) = list.iter().position(|x| key(x).0 == key(&new).0) {
        if !moved {
            list[index] = new;
            return;
        }
        list.remove(index);
    }
    let place = list
        .iter()
        .rposition(|x| key(x).1 == key(&new).1)
        .map_or(list.len(), |index| index + 1);
    list.insert(place, new);
}

fn move_in<T>(
    list: &mut Vec<T>,
    id: &str,
    target: &str,
    after: bool,
    key: impl Fn(&mut T) -> (&String, &mut String),
) -> bool {
    let mut find = |id: &str| list.iter_mut().position(|x| key(x).0 == id);
    let (Some(from), Some(to)) = (find(id), find(target)) else {
        return false;
    };
    let group = key(&mut list[to]).1.clone();
    let mut item = list.remove(from);
    *key(&mut item).1 = group;
    let to = if from < to { to - 1 } else { to };
    list.insert(to + usize::from(after), item);
    true
}

/// 같은 그룹 안에서만 옮긴다.
fn shift_in<T>(
    list: &mut [T],
    id: &str,
    delta: isize,
    key: impl Fn(&T) -> (&String, &String),
) -> bool {
    let Some(index) = list.iter().position(|x| key(x).0 == id) else {
        return false;
    };
    let same = |other: &usize| key(&list[*other]).1 == key(&list[index]).1;
    let other = if delta < 0 {
        (0..index).rev().find(same)
    } else {
        (index + 1..list.len()).find(same)
    };
    if let Some(other) = other {
        list.swap(index, other);
    }
    other.is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn config() -> Config {
        serde_json::from_str(
            r#"{"version":1,"items":[
                {"type":"app","id":"a","name":"A","path":"a.exe","description":"설명","runOnStartup":true},
                {"type":"separator"},
                {"type":"group","name":"도구","items":[{"type":"app","id":"b","name":"B","path":"b.exe"}]},
                {"type":"app","id":"c","name":"C","path":"c.exe"}],
              "sites":[
                {"id":"s1","name":"S1","url":"https://a.com","group":"개발"},
                {"id":"s2","name":"S2","url":"https://b.com"},
                {"id":"s3","name":"S3","url":"https://c.com","group":"개발"}]}"#,
        )
        .unwrap()
    }

    fn ids(config: &Config) -> Vec<String> {
        let list = catalog::entries(config);
        list.into_iter()
            .map(|x| if x.line_after { x.id + "|" } else { x.id })
            .collect()
    }

    #[test]
    fn 새_항목을_확인하고_넣는다() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("새 앱.exe"), "").unwrap();
        fs::create_dir(dir.path().join("자료")).unwrap();
        let mut config = config();

        let file = dir.path().join("새 앱.exe").display().to_string();
        let mut draft = Draft::new(Kind::App, format!("\"{file}\""));
        draft.group = " 도구 ".into();
        draft.hotkey = "ctrl+alt+n".into();
        assert_eq!(draft.apply(dir.path(), &mut config).unwrap(), "새-앱");
        assert_eq!(ids(&config)[..4], ["a|", "b", "새-앱", "c"]);
        let saved = Draft::load(&config, "새-앱").unwrap();
        assert_eq!(
            (&*saved.target, &*saved.name, &*saved.hotkey),
            ("새 앱.exe", "새 앱", "Ctrl+Alt+N")
        );

        let before = config.clone();
        let fails = |draft: Draft| {
            let mut config = before.clone();
            let error = draft.apply(dir.path(), &mut config).unwrap_err();
            assert_eq!(config, before);
            error.to_string()
        };
        assert!(fails(Draft::new(Kind::App, "자료".into())).contains("폴더입니다"));
        assert!(fails(Draft::new(Kind::Folder, "새 앱.exe".into())).contains("폴더가 아닙니다"));
        assert!(fails(Draft::new(Kind::App, "없음.exe".into())).contains("대상이 없습니다"));
        assert!(fails(Draft::new(Kind::Site, "https://a.com/".into())).contains("S1"));
        assert!(fails(Draft::new(Kind::Site, "file:///c:/a.exe".into())).contains("http"));
        let mut same = Draft::new(Kind::Folder, "자료".into());
        same.hotkey = "Ctrl+Alt+N".into();
        assert!(fails(same).contains("새 앱"));

        let site = Draft::new(Kind::Site, "www.rust-lang.org/learn".into());
        let id = site.apply(dir.path(), &mut config).unwrap();
        let saved = Draft::load(&config, &id).unwrap();
        assert_eq!(
            (&*saved.target, &*saved.name),
            ("https://www.rust-lang.org/learn", "rust-lang.org")
        );
    }

    #[test]
    fn 파일을_다시_끌어다_놓아도_쓰던_내용이_남는다() {
        let opened = Draft {
            name: "처음".into(),
            args: "--a".into(),
            ..Draft::new(Kind::App, "a.exe".into())
        };
        let mut now = opened.clone();
        now.group = "도구".into();
        now.run_on_startup = true;
        let dropped = Draft {
            name: "다음".into(),
            ..Draft::new(Kind::App, "b.exe".into())
        };
        let mut merged = dropped.clone();
        merged.keep_edits(&opened, &now);
        // 손대지 않은 이름과 인자는 새로 놓은 파일의 것이다.
        assert_eq!(
            merged,
            Draft {
                group: "도구".into(),
                run_on_startup: true,
                ..dropped
            }
        );
    }

    #[test]
    fn 이름에_퍼센트가_들어도_상대_경로로_저장한다() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("100% 앱.exe");
        fs::write(&file, "").unwrap();
        let draft = Draft::new(Kind::App, file.display().to_string());
        let mut config = Config::default();
        let id = draft.apply(dir.path(), &mut config).unwrap();
        assert_eq!(find_app(&config, &id).unwrap().path, "100% 앱.exe");
        let draft = Draft::new(Kind::App, r"%windir%\notepad.exe".into());
        let id = draft.apply(dir.path(), &mut config).unwrap();
        assert_eq!(
            find_app(&config, &id).unwrap().path,
            r"%windir%\notepad.exe"
        );
    }

    #[test]
    fn 편집하면_자리와_다른_정보가_남는다() {
        let dir = tempfile::tempdir().unwrap();
        let mut config = config();
        let mut draft = Draft::load(&config, "b").unwrap();
        draft.name = "새 이름".into();
        // 대상 파일이 없어도 이름은 바꿀 수 있다.
        draft.apply(dir.path(), &mut config).unwrap();
        assert_eq!(ids(&config)[..3], ["a|", "b", "c"]);
        assert_eq!(Draft::load(&config, "b").unwrap().name, "새 이름");

        // 마지막 앱이 나간 그룹은 사라진다.
        draft.group.clear();
        draft.apply(dir.path(), &mut config).unwrap();
        assert_eq!(ids(&config)[..3], ["a|", "c", "b"]);
        assert!(!config.items.iter().any(|x| matches!(x, Item::Group(_))));

        let draft = Draft::load(&config, "a").unwrap();
        draft.apply(dir.path(), &mut config).unwrap();
        let app = find_app(&config, "a").unwrap();
        assert!(app.description == "설명" && app.run_on_startup);
    }

    #[test]
    fn 순서를_바꾸고_구분선을_넣고_지운다() {
        let mut config = config();
        assert!(!shift(&mut config, "a", -1));
        assert!(shift(&mut config, "c", -1));
        assert_eq!(ids(&config)[..3], ["a|", "c", "b"]);
        assert!(shift(&mut config, "s3", -1));
        assert_eq!(ids(&config)[3..], ["s3", "s2", "s1"]);
        assert!(!shift(&mut config, "s2", 1));

        toggle_line(&mut config, "c");
        toggle_line(&mut config, "a");
        assert_eq!(ids(&config)[..3], ["a", "c|", "b"]);
        remove(&mut config, "b");
        remove(&mut config, "s2");
        assert_eq!(ids(&config), ["a", "c|", "s3", "s1"]);
    }

    #[test]
    fn 끌어다_놓은_자리로_옮긴다() {
        let mut config = config();
        // 구분선 위의 항목 뒤에 놓으면 구분선 위에 남는다.
        assert!(move_to(&mut config, "c", "a", true));
        assert_eq!(ids(&config)[..3], ["a", "c|", "b"]);
        // 다른 그룹에 놓으면 그 그룹에 들어가고, 빈 그룹은 사라진다.
        assert!(move_to(&mut config, "a", "b", false));
        assert_eq!(ids(&config)[..3], ["c|", "a", "b"]);
        assert_eq!(catalog::entries(&config)[1].group, "도구");
        assert!(move_to(&mut config, "a", "c", false) && move_to(&mut config, "b", "c", true));
        assert_eq!(ids(&config)[..3], ["a", "c", "b|"]);
        assert!(!config.items.iter().any(|x| matches!(x, Item::Group(_))));

        assert!(move_to(&mut config, "s2", "s3", false));
        assert_eq!(ids(&config)[3..], ["s1", "s2", "s3"]);
        assert_eq!(config.sites[1].group, "개발");
        assert!(move_to(&mut config, "s1", "s3", true));
        assert_eq!(ids(&config)[3..], ["s2", "s3", "s1"]);

        let before = config.clone();
        assert!(!move_to(&mut config, "a", "a", true));
        assert!(!move_to(&mut config, "a", "s1", true));
        assert!(!move_to(&mut config, "s1", "a", true));
        assert!(!move_to(&mut config, "없음", "a", true));
        assert_eq!(config, before);
    }

    #[test]
    fn 자주_쓰는_앱에_등록하고_뺀다() {
        let mut config = config();
        for id in ["a", "b"] {
            pin(&mut config, id, None).unwrap();
        }
        pin(&mut config, "c", Some("b")).unwrap();
        assert_eq!(config.frequent.pinned, ["a", "c", "b"]);
        pin(&mut config, "b", Some("a")).unwrap();
        assert_eq!(config.frequent.pinned, ["b", "a", "c"]);

        unpin(&mut config, "a");
        unpin(&mut config, "a");
        assert_eq!(config.frequent.pinned, ["b", "c"]);
        assert_eq!(config.frequent.hidden, ["a"]);
        pin(&mut config, "a", None).unwrap();
        assert!(config.frequent.hidden.is_empty());
        remove(&mut config, "b");
        assert_eq!(config.frequent.pinned, ["c", "a"]);

        for index in 0..9 {
            config.items.push(Item::App(App {
                id: index.to_string(),
                ..App::default()
            }));
        }
        for index in 0..8 {
            pin(&mut config, &index.to_string(), None).unwrap();
        }
        assert!(pin(&mut config, "8", None).is_err());
        assert!(pin(&mut config, "a", Some("c")).is_ok());
    }

    #[test]
    fn 가져올_때_같은_주소는_건너뛴다() {
        let mut config = config();
        let found = [
            ("개발", "A", "https://a.com/"),
            ("개발", "", "https://d.com/x"),
            ("개발", "D", "https://d.com/x"),
            ("개발", "스크립트", "javascript:alert(1)"),
            ("새 그룹", "E", "https://e.com"),
        ];
        assert_eq!(import_sites(&mut config, found), 2);
        let names: Vec<_> = config.sites.iter().map(|x| &*x.name).collect();
        assert_eq!(names, ["S1", "S2", "S3", "d.com", "E"]);
    }
}
