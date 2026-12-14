//! 목록의 항목을 마우스로 끈다. 화면은 `panel/drag.rs`가 그린다.

use hossam_app_manager::edit;
use windows::Win32::{
    Foundation::{HWND, POINT},
    UI::{
        Input::KeyboardAndMouse::{ReleaseCapture, SetCapture},
        WindowsAndMessaging::{
            GetSystemMetrics, IDC_ARROW, IDC_NO, KillTimer, LoadCursorW, SM_CXDRAG, SetCursor,
            SetTimer,
        },
    },
};

use super::{super::panel::drag::Spot, Action, access, manage, redraw, report, scale, with};

/// 목록의 끝에 머물러 있는 동안 스크롤하는 타이머. 1번은 업데이트 확인이 쓴다.
pub const TIMER: usize = 2;
const EVERY: u32 = 30;

/// 단추를 눌렀다. 아직 누르기인지 끌기인지 모른다.
pub fn pressed(action: Option<Action>, at: POINT) {
    let action = action.filter(|action| matches!(action, Action::Open { .. }));
    with(|app| app.pressed = action.map(|action| (action, at)));
}

pub fn active() -> bool {
    with(|app| app.panel.dragging()) == Some(true)
}

/// 끄는 중이면 `true`. `held`는 왼쪽 단추를 누르고 있는지다.
pub fn moved(window: HWND, at: POINT, held: bool) -> bool {
    if !active() {
        // SAFETY: 조회만 한다.
        let slack = unsafe { GetSystemMetrics(SM_CXDRAG) }.max(4);
        let started = with(|app| {
            if !held {
                app.pressed = None;
            }
            let (_, from) = app.pressed.as_ref()?;
            if (at.x - from.x).abs().max((at.y - from.y).abs()) <= slack {
                return None;
            }
            let (action, _) = app.pressed.take()?;
            app.panel.start_drag(&app.shared, action).then_some(())
        });
        if started.flatten().is_none() {
            return false;
        }
        // SAFETY: 이 스레드의 창이다.
        unsafe {
            SetCapture(window);
            SetTimer(Some(window), TIMER, EVERY, None);
        }
    }
    let factor = scale(window);
    let (x, y) = (at.x as f32 / factor, at.y as f32 / factor);
    let fits = with(|app| app.panel.drag_to(&app.shared, x, y)) == Some(true);
    // SAFETY: Windows에 들어 있는 커서다.
    unsafe {
        let cursor = LoadCursorW(None, if fits { IDC_ARROW } else { IDC_NO });
        SetCursor(cursor.ok());
    }
    redraw(window);
    true
}

pub fn tick(window: HWND) {
    if with(|app| app.panel.drag_scroll(&app.shared)) == Some(true) {
        redraw(window);
    }
}

/// 끌기를 끝낸다. 끄는 중이었으면 항목과 놓은 자리를 돌려준다.
fn end(window: HWND) -> Option<(String, Option<Spot>)> {
    let ended = with(|app| {
        app.pressed = None;
        app.panel.end_drag()
    });
    let ended = ended.flatten()?;
    // SAFETY: 이 스레드의 창이다.
    unsafe {
        let _ = KillTimer(Some(window), TIMER);
        let _ = ReleaseCapture();
        SetCursor(LoadCursorW(None, IDC_ARROW).ok());
    }
    redraw(window);
    Some(ended)
}

pub fn cancel(window: HWND) {
    end(window);
}

/// 끌던 항목을 놓는다. 끄는 중이 아니었으면 `false`.
pub fn dropped(window: HWND) -> bool {
    let Some((id, spot)) = end(window) else {
        return false;
    };
    with(|app| app.twice = false);
    match spot {
        Some(Spot::Row { id: target, after }) => {
            let moved = report(manage::change(|_, config| {
                Ok(edit::move_to(config, &id, &target, after))
            }));
            if moved == Some(true) {
                manage::reveal(&id);
                access::announce("옮겼습니다");
            }
        }
        Some(Spot::Tile { before, .. }) => manage::pin(&id, before.as_deref()),
        None => {}
    }
    redraw(window);
    true
}
