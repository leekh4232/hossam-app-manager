//! 항목을 끌어 순서를 바꾸거나 "자주 쓰는 앱"에 넣는 동안의 화면.

use hossam_app_manager::catalog::{self, Entry, Kind};

use super::{COLUMNS, Page, Panel, Row, RowKind, TILE};
use crate::ui::{
    app::{Action, Shared},
    canvas::{contains, rect},
};

/// 목록의 위아래 끝에서 이만큼 안에 있으면 저절로 스크롤한다.
const EDGE: f32 = 28.0;

pub struct Drag {
    entry: Entry,
    /// "자주 쓰는 앱"에서 끌기 시작했다.
    tile: bool,
    x: f32,
    y: f32,
    spot: Option<Spot>,
}

/// 지금 놓으면 들어갈 자리.
#[derive(Clone, PartialEq)]
pub enum Spot {
    /// 목록에서 이 항목의 앞이나 뒤.
    Row { id: String, after: bool },
    /// "자주 쓰는 앱"에서 이 앱의 앞. 없으면 등록한 앱의 맨 뒤.
    Tile {
        index: usize,
        before: Option<String>,
    },
}

impl Panel {
    pub fn dragging(&self) -> bool {
        self.drag.is_some()
    }

    /// 끌 수 있는 항목이면 `true`. 검색 결과에는 순서가 없어 끌지 않는다.
    pub fn start_drag(&mut self, shared: &Shared, action: Action) -> bool {
        let Action::Open { id, tile } = &action else {
            return false;
        };
        if self.page != Page::Main || !self.idle() {
            return false;
        }
        let Some(entry) = shared.list.iter().find(|entry| entry.id == *id) else {
            return false;
        };
        self.drag = Some(Drag {
            entry: entry.clone(),
            tile: *tile,
            x: 0.0,
            y: 0.0,
            spot: None,
        });
        // 끄는 동안 원래 자리를 표시해 둔다.
        self.ui.hover = Some(action);
        true
    }

    /// 놓을 수 있는 자리면 `true`.
    pub fn drag_to(&mut self, shared: &Shared, x: f32, y: f32) -> bool {
        let Some(mut drag) = self.drag.take() else {
            return false;
        };
        (drag.x, drag.y) = (x, y);
        drag.spot = self.spot(shared, &drag);
        let found = drag.spot.is_some();
        self.drag = Some(drag);
        found
    }

    /// 목록의 끝에 머물러 있으면 스크롤한다. 움직였으면 `true`.
    pub fn drag_scroll(&mut self, shared: &Shared) -> bool {
        let Some(drag) = self.drag.as_ref().filter(|drag| !drag.tile) else {
            return false;
        };
        let (x, y, list) = (drag.x, drag.y, self.scroll.area);
        let step = if !contains(&list, x, y) {
            return false;
        } else if y < list.top + EDGE {
            -8.0
        } else if y > list.bottom - EDGE {
            8.0
        } else {
            return false;
        };
        let before = self.scroll.offset;
        self.scroll.set(before + step);
        self.drag_to(shared, x, y);
        self.scroll.offset != before
    }

    /// 끌기를 끝내고 끌던 항목과 놓은 자리를 돌려준다.
    pub fn end_drag(&mut self) -> Option<(String, Option<Spot>)> {
        let drag = self.drag.take()?;
        self.ui.hover = None;
        Some((drag.entry.id, drag.spot))
    }

    fn spot(&self, shared: &Shared, drag: &Drag) -> Option<Spot> {
        let (x, y) = (drag.x, drag.y);
        if drag.entry.kind == Kind::App && contains(&self.tiles, x, y) {
            return self.tile_spot(shared, drag);
        }
        let list = self.scroll.area;
        if drag.tile || !contains(&list, x, y) {
            return None;
        }
        // 제목이나 구분선 위에서는 가까운 쪽 항목의 옆자리가 된다.
        let y = y - list.top + self.scroll.offset;
        let middle = |row: &Row| row.y + row.height / 2.0;
        let (middle, id) = self
            .rows
            .iter()
            .filter_map(|row| match &row.kind {
                RowKind::Entry(entry) => Some((middle(row), &entry.id)),
                _ => None,
            })
            .min_by(|a, b| (a.0 - y).abs().total_cmp(&(b.0 - y).abs()))?;
        (*id != drag.entry.id).then(|| Spot::Row {
            id: id.clone(),
            after: y > middle,
        })
    }

    fn tile_spot(&self, shared: &Shared, drag: &Drag) -> Option<Spot> {
        let shown = catalog::frequent(&shared.list, &shared.config.frequent, &shared.state);
        let pinned = &shared.config.frequent.pinned;
        let count = shown.iter().filter(|x| pinned.contains(&x.id)).count();
        let column = ((drag.x - 10.0) / self.tile_pitch()).round().max(0.0) as usize;
        let line = ((drag.y - self.tiles.top - 40.0) / TILE).max(0.0) as usize;
        // 저절로 나온 앱은 자리가 정해져 있지 않으니 등록한 앱 사이에만 넣는다.
        let index = (line * COLUMNS + column.min(COLUMNS)).min(count);
        let now = shown[..count].iter().position(|x| x.id == drag.entry.id);
        if now.is_some_and(|now| index == now || index == now + 1) {
            return None;
        }
        let before = shown[..count].get(index).map(|entry| entry.id.clone());
        Some(Spot::Tile { index, before })
    }

    /// "자주 쓰는 앱"에서 옆 칸까지의 거리.
    pub(super) fn tile_pitch(&self) -> f32 {
        let (width, _) = self.ui.canvas.size();
        (width - 36.0) / COLUMNS as f32 + 4.0
    }

    pub(super) fn draw_drag(&mut self, shared: &Shared, width: f32) {
        let Some(drag) = self.drag.take() else {
            return;
        };
        let accent = self.ui.theme.accent;
        match &drag.spot {
            Some(Spot::Row { id, after }) => {
                let row = self
                    .rows
                    .iter()
                    .find(|row| matches!(&row.kind, RowKind::Entry(entry) if entry.id == *id));
                if let Some(row) = row {
                    let list = self.scroll.area;
                    let end = if *after { row.height } else { 0.0 };
                    let y = list.top + row.y + end - self.scroll.offset;
                    let y = y.max(list.top + 1.0).min(list.bottom - 2.0);
                    let line = rect(12.0, y - 1.0, width - 24.0, 2.0);
                    self.ui.canvas.fill(line, 1.0, accent);
                }
            }
            Some(Spot::Tile { index, .. }) => {
                // 줄이 꽉 찼으면 아직 없는 다음 줄 대신 그 줄의 끝에 표시한다.
                let top = self.tiles.top + 40.0;
                let lines = ((self.tiles.bottom - top) / TILE).round() as usize;
                let (mut line, mut column) = (index / COLUMNS, index % COLUMNS);
                if line >= lines {
                    (line, column) = (lines.saturating_sub(1), COLUMNS);
                }
                let x = 8.0 + self.tile_pitch() * column as f32;
                let y = top + TILE * line as f32 + 8.0;
                let mark = rect(x - 1.0, y, 2.0, TILE - 20.0);
                self.ui.canvas.fill(mark, 1.0, accent);
            }
            None => {}
        }
        self.ui
            .entry_icon(shared, &drag.entry, drag.x + 10.0, drag.y + 6.0, 24.0);
        self.drag = Some(drag);
    }
}
