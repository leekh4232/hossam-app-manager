//! 주 창의 브라우저 즐겨찾기 가져오기 화면.

use std::collections::HashSet;

use hossam_app_manager::{
    bookmarks::{self, Source},
    edit,
    model::Config,
};

use super::{
    app::Action,
    canvas::{Align, Font, rect},
    surface::Surface,
    widgets::{self, Scroll},
};

const ROW: f32 = 48.0;

#[derive(Default)]
pub struct ImportPage {
    pub sources: Vec<Source>,
    pub source: usize,
    picked: HashSet<usize>,
    /// 고른 주소의 개수와, 그 가운데 아직 등록하지 않은 주소의 개수.
    count: (usize, usize),
    pub scroll: Scroll,
}

impl ImportPage {
    pub fn open() -> Self {
        Self {
            sources: bookmarks::sources(),
            ..Self::default()
        }
    }

    pub fn set_source(&mut self, source: usize) {
        if source >= self.sources.len() {
            return;
        }
        self.source = source;
        self.picked.clear();
        self.count = (0, 0);
        self.scroll.offset = 0.0;
    }

    pub fn folders(&self) -> &[bookmarks::Folder] {
        self.sources
            .get(self.source)
            .map_or(&[], |source| &source.folders)
    }

    pub fn is_picked(&self, index: usize) -> bool {
        self.picked.contains(&index)
    }

    pub fn toggle(&mut self, index: usize, config: &Config) {
        if index >= self.folders().len() {
            return;
        }
        if !self.picked.remove(&index) {
            self.picked.insert(index);
        }
        self.recount(config);
    }

    pub fn all(&self) -> bool {
        self.picked.len() == self.folders().len()
    }

    pub fn toggle_all(&mut self, config: &Config) {
        self.picked = if self.all() {
            HashSet::new()
        } else {
            (0..self.folders().len()).collect()
        };
        self.recount(config);
    }

    fn recount(&mut self, config: &Config) {
        let known: HashSet<&str> = config
            .sites
            .iter()
            .map(|x| edit::same_url(&x.url))
            .collect();
        let sites = self.sites();
        let urls: HashSet<&str> = sites.iter().map(|site| edit::same_url(site.2)).collect();
        self.count = (sites.len(), urls.difference(&known).count());
    }

    /// 고른 사이트의 그룹, 이름, 주소.
    pub fn sites(&self) -> Vec<(&str, &str, &str)> {
        let mut sites = Vec::new();
        for (index, folder) in self.folders().iter().enumerate() {
            if self.picked.contains(&index) {
                let list = folder.sites.iter();
                sites.extend(list.map(|(name, url)| (&*folder.name, &**name, &**url)));
            }
        }
        sites
    }

    pub fn draw(&mut self, ui: &mut Surface, width: f32, height: f32) {
        let theme = ui.theme;
        let note = "고른 폴더를 그룹으로 만듭니다. 원본은 바꾸지 않습니다.";
        widgets::heading(ui, "브라우저 즐겨찾기 가져오기", note, width);
        if self.sources.is_empty() {
            let text = "Chrome과 Edge에서 즐겨찾기를 찾지 못했습니다.";
            let area = rect(16.0, 140.0, width - 32.0, 20.0);
            ui.canvas
                .text(text, Font::Body, area, theme.sub, Align::Left);
            let buttons = [("닫기", false, Action::Back)];
            return widgets::footer(ui, width, height, ("", theme.sub), &buttons);
        }

        let names: Vec<String> = self
            .sources
            .iter()
            .map(|source| format!("{}, {}", source.browser, source.profile))
            .collect();
        let tabs: Vec<(&str, bool, Action)> = names
            .iter()
            .enumerate()
            .map(|(index, name)| (&**name, index == self.source, Action::Source(index)))
            .collect();
        // 프로필이 많으면 이름이 보이게 여러 줄로 나눈다.
        let mut y = 114.0;
        for line in tabs.chunks(3) {
            widgets::segments(ui, rect(16.0, y, width - 32.0, 38.0), line);
            y += 42.0;
        }
        let top = y + 14.0;

        widgets::label(ui, "가져올 폴더", top, width);
        let text = if self.all() {
            "모두 풀기"
        } else {
            "모두 고르기"
        };
        let size = ui.button_width(text);
        let area = rect(width - 16.0 - size, top - 6.0, size, 30.0);
        ui.button(area, text, false, Action::PickAll);

        let count = self.folders().len();
        let top = top + 32.0;
        let area = rect(8.0, top, width - 16.0, (height - 57.0 - top).max(0.0));
        self.scroll.place(area, ROW * count as f32 + 8.0);
        ui.clip(Some(area));
        for (index, folder) in self.folders().iter().enumerate() {
            let y = area.top + ROW * index as f32 - self.scroll.offset;
            if y >= area.bottom || y + ROW <= area.top {
                continue;
            }
            ui.hot(
                rect(8.0, y, width - 16.0, ROW),
                6.0,
                Action::Pick(index),
                true,
            );
            let mark = rect(18.0, y + 15.0, 18.0, 18.0);
            widgets::check_mark(ui, mark, self.is_picked(index), false);
            let right = width - 86.0;
            let (top, size) = if folder.parent.is_empty() {
                (y, ROW)
            } else {
                (y + 6.0, 20.0)
            };
            let line = rect(50.0, top, right - 50.0, size);
            ui.canvas
                .text(&folder.name, Font::Body, line, theme.ink, Align::Left);
            let line = rect(50.0, y + 26.0, right - 50.0, 16.0);
            ui.canvas
                .text(&folder.parent, Font::Small, line, theme.sub, Align::Left);
            let text = format!("{}개", folder.sites.len());
            let line = rect(right, y, 66.0, ROW);
            ui.canvas
                .text(&text, Font::Note, line, theme.sub, Align::Right);
        }
        ui.clip(None);
        self.scroll.draw(ui, width);

        let (total, new) = self.count;
        let note = match total {
            0 => String::new(),
            _ if total == new => format!("{new}개를 가져옵니다."),
            _ => format!("{total}개 중 {new}개. 겹치는 주소는 뺍니다."),
        };
        let buttons = [
            ("가져오기", true, Action::Import),
            ("취소", false, Action::Back),
        ];
        widgets::footer(ui, width, height, (&note, theme.sub), &buttons);
    }

    /// 화살표 키로 목록을 오르내린다.
    pub fn step(&mut self, focus: &Option<Action>, delta: isize) -> Option<Action> {
        let last = self.folders().len().checked_sub(1)?;
        let next = match focus {
            Some(Action::Pick(index)) => index.saturating_add_signed(delta).min(last),
            _ => 0,
        };
        self.scroll.reveal(ROW * next as f32, ROW);
        Some(Action::Pick(next))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 없어진_줄을_눌러도_멈추지_않는다() {
        let mut page = ImportPage::default();
        page.set_source(3);
        page.toggle(5, &Config::default());
        assert!(page.source == 0 && page.sites().is_empty() && !page.is_picked(5));
    }
}
