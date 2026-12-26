//! 앱, 폴더, 사이트를 한 줄로 늘어놓은 목록과 검색. 패널, 트레이 메뉴, MCP가 함께 쓴다.

use crate::model::{Config, Frequent, Item, State};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    App,
    Folder,
    Site,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub kind: Kind,
    pub id: String,
    pub name: String,
    /// 앱과 폴더는 저장된 경로, 사이트는 주소.
    pub target: String,
    pub group: String,
    /// 이 항목 뒤에 구분선이 있다.
    pub line_after: bool,
    pub hide_from_tray: bool,
}

impl Entry {
    /// 이름 아래에 작게 보여 줄 글.
    pub fn detail(&self) -> String {
        match self.kind {
            Kind::App => String::new(),
            Kind::Folder if self.target == "." => "이 앱이 있는 폴더".into(),
            Kind::Folder => self.target.clone(),
            Kind::Site => {
                let text = self.target.split_once("://").map_or(&*self.target, |x| x.1);
                text.trim_end_matches('/').into()
            }
        }
    }
}

pub fn entries(config: &Config) -> Vec<Entry> {
    let mut list = Vec::new();
    add_apps(&config.items, "", &mut list);
    list.extend(config.folders.iter().map(|folder| Entry {
        kind: Kind::Folder,
        id: folder.id.clone(),
        name: folder.name.clone(),
        target: folder.path.clone(),
        group: folder.group.clone(),
        line_after: false,
        hide_from_tray: false,
    }));
    list.extend(config.sites.iter().map(|site| Entry {
        kind: Kind::Site,
        id: site.id.clone(),
        name: site.name.clone(),
        target: site.url.clone(),
        group: site.group.clone(),
        line_after: false,
        hide_from_tray: false,
    }));
    list
}

fn add_apps(items: &[Item], group: &str, list: &mut Vec<Entry>) {
    for item in items {
        match item {
            Item::App(app) => list.push(Entry {
                kind: Kind::App,
                id: app.id.clone(),
                name: app.name.clone(),
                target: app.path.clone(),
                group: group.into(),
                line_after: false,
                hide_from_tray: app.hide_from_tray,
            }),
            Item::Group(group) => add_apps(&group.items, &group.name, list),
            Item::Separator => {
                if let Some(last) = list.last_mut() {
                    last.line_after = true;
                }
            }
        }
    }
}

/// 등록한 앱을 먼저 놓고, `AUTO`개가 될 때까지 많이 실행한 앱으로 채운다.
/// 뺀 앱과 한 번도 실행하지 않은 앱은 채우지 않는다.
pub fn frequent<'a>(list: &'a [Entry], chosen: &Frequent, state: &State) -> Vec<&'a Entry> {
    const AUTO: usize = 5;
    let count = |entry: &Entry| state.apps.get(&entry.id).map_or(0, |app| app.run_count);
    let apps = || list.iter().filter(|entry| entry.kind == Kind::App);
    let mut shown: Vec<_> = chosen
        .pinned
        .iter()
        .filter_map(|id| apps().find(|entry| entry.id == *id))
        .collect();
    let mut rest: Vec<_> = apps()
        .filter(|entry| {
            count(entry) > 0
                && !chosen.pinned.contains(&entry.id)
                && !chosen.hidden.contains(&entry.id)
        })
        .collect();
    rest.sort_by_key(|entry| std::cmp::Reverse(count(entry)));
    rest.truncate(AUTO.saturating_sub(shown.len()));
    shown.extend(rest);
    shown
}

/// 검색어가 이름에 들어 있는지 본다. 초성만 입력해도 찾고, 사이트는 주소도 찾는다.
/// 검색어가 비어 있으면 아무것도 찾지 않는다.
pub fn matches(entry: &Entry, query: &str) -> bool {
    let query = flat(query);
    let found = |text: &str| {
        let text = flat(text);
        text.contains(&query) || initials(&text).contains(&query)
    };
    !query.is_empty() && (found(&entry.name) || entry.kind == Kind::Site && found(&entry.detail()))
}

fn flat(text: &str) -> String {
    compose(text)
        .chars()
        .filter(|ch| !ch.is_whitespace())
        .flat_map(char::to_lowercase)
        .collect()
}

/// 맥에서 만든 이름처럼 자모로 풀린 한글을 음절로 모으고, 입력기가 합친 겹자음을 푼다.
fn compose(text: &str) -> String {
    const PAIRS: [(char, &str); 11] = [
        ('ㄳ', "ㄱㅅ"),
        ('ㄵ', "ㄴㅈ"),
        ('ㄶ', "ㄴㅎ"),
        ('ㄺ', "ㄹㄱ"),
        ('ㄻ', "ㄹㅁ"),
        ('ㄼ', "ㄹㅂ"),
        ('ㄽ', "ㄹㅅ"),
        ('ㄾ', "ㄹㅌ"),
        ('ㄿ', "ㄹㅍ"),
        ('ㅀ', "ㄹㅎ"),
        ('ㅄ', "ㅂㅅ"),
    ];
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(ch) = chars.next() {
        if let Some((_, pair)) = PAIRS.iter().find(|pair| pair.0 == ch) {
            out.push_str(pair);
            continue;
        }
        // 초성, 중성, 종성 자모가 이어지면 한 음절이다.
        let mut after = |first: u32, last: u32| {
            let next = chars.next_if(|ch| (first..=last).contains(&(*ch as u32)));
            next.map(|ch| ch as u32 - first)
        };
        let syllable = match ch as u32 {
            lead @ 0x1100..=0x1112 => after(0x1161, 0x1175).map(|vowel| {
                let tail = after(0x11a8, 0x11c2).map_or(0, |tail| tail + 1);
                0xac00 + ((lead - 0x1100) * 21 + vowel) * 28 + tail
            }),
            _ => None,
        };
        out.push(syllable.and_then(char::from_u32).unwrap_or(ch));
    }
    out
}

/// 한글 음절을 초성으로 바꾼다. 다른 글자는 그대로 둔다.
fn initials(text: &str) -> String {
    const INITIALS: [char; 19] = [
        'ㄱ', 'ㄲ', 'ㄴ', 'ㄷ', 'ㄸ', 'ㄹ', 'ㅁ', 'ㅂ', 'ㅃ', 'ㅅ', 'ㅆ', 'ㅇ', 'ㅈ', 'ㅉ', 'ㅊ',
        'ㅋ', 'ㅌ', 'ㅍ', 'ㅎ',
    ];
    text.chars()
        .map(|ch| match ch {
            '가'..='힣' => INITIALS[(ch as usize - '가' as usize) / 588],
            _ => ch,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Config {
        serde_json::from_str(
            r#"{"version":1,"items":[
                {"type":"app","id":"p","name":"모두의 프린터","path":"p.exe"},
                {"type":"separator"},
                {"type":"group","name":"도구","items":[{"type":"app","id":"z","name":"ZoomIt","path":"z.exe"}]}],
              "folders":[{"id":"here","name":"내 앱","path":"."}],
              "sites":[{"id":"ham","name":"소개","url":"https://hossam.kr/","group":"내 사이트"}]}"#,
        )
        .unwrap()
    }

    #[test]
    fn 종류와_그룹과_구분선을_펼친다() {
        let list = entries(&config());
        let names: Vec<_> = list.iter().map(|e| (e.kind, &*e.id, &*e.group)).collect();
        assert_eq!(
            names,
            [
                (Kind::App, "p", ""),
                (Kind::App, "z", "도구"),
                (Kind::Folder, "here", ""),
                (Kind::Site, "ham", "내 사이트")
            ]
        );
        assert!(list[0].line_after && !list[1].line_after);
        assert_eq!(list[2].detail(), "이 앱이 있는 폴더");
        assert_eq!(list[3].detail(), "hossam.kr");
    }

    #[test]
    fn 초성과_주소로_찾는다() {
        let list = entries(&config());
        let find = |query: &str| -> Vec<&str> {
            list.iter()
                .filter(|entry| matches(entry, query))
                .map(|entry| &*entry.id)
                .collect()
        };
        assert_eq!(find("ㅍㄹ"), ["p"]);
        assert_eq!(find("모두의프"), ["p"]);
        assert_eq!(find("ZOOM"), ["z"]);
        assert_eq!(find("hossam"), ["ham"]);
        assert!(find("p.exe").is_empty());
        assert!(find(" ").is_empty());
    }

    #[test]
    fn 합쳐진_초성과_풀린_한글로도_찾는다() {
        let entry = |name: &str| Entry {
            name: name.into(),
            ..entries(&config())[0].clone()
        };
        // 입력기는 ㄱㅅ을 이어 치면 ㄳ으로 합친다.
        assert!(matches(&entry("강사 자료"), "ㄳ"));
        assert!(matches(&entry("한글 도구"), "ㅎㄱ"));
        let mac =
            "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af} \u{1103}\u{1169}\u{1100}\u{116e}";
        assert_eq!(compose(mac), "한글 도구");
        for query in ["한글", "ㅎㄱㄷㄱ", "도구"] {
            assert!(matches(&entry(mac), query), "{query}");
        }
        assert!(matches(&entry("한글 도구"), mac));
    }

    #[test]
    fn 많이_쓴_앱이_먼저_나온다() {
        let mut state = State::default();
        state.record("z", "2026-12-14T09:00:00".into());
        state.record("ham", "2026-12-14T09:00:00".into());
        let list = entries(&config());
        let ids = |chosen: &Frequent| -> Vec<&str> {
            let shown = frequent(&list, chosen, &state);
            shown.into_iter().map(|entry| &*entry.id).collect()
        };
        assert_eq!(ids(&Frequent::default()), ["z"]);

        // 등록한 앱은 실행한 적이 없어도 앞에 나오고, 뺀 앱은 나오지 않는다.
        let mut chosen = Frequent {
            pinned: vec!["없는 앱".into(), "p".into()],
            hidden: Vec::new(),
        };
        assert_eq!(ids(&chosen), ["p", "z"]);
        chosen.hidden.push("z".into());
        assert_eq!(ids(&chosen), ["p"]);
    }
}
