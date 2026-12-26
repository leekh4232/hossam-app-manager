//! 주 창의 「불편한 점 보내기」 화면.

use std::sync::Arc;

use hossam_app_manager::{
    credential::CredentialManager,
    feedback::{Account, DeviceCode, Draft, Failure, Issue, Job, Login, Step, issues_page},
    store::Store,
};
use windows::{
    Win32::System::Registry::{HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RegGetValueW},
    core::{PCWSTR, w},
};

use super::{
    app::Action,
    canvas::{Align, Font, Rect, rect},
    form_page::caption,
    surface::Surface,
    widgets,
};

// 입력 칸의 번호. 앞의 번호는 검색 칸과 편집 화면이 쓴다.
pub const TITLE: usize = 6;
pub const BODY: usize = 7;

const NOTICE: &str = "이 앱의 GitHub 저장소에 공개 이슈로 등록됩니다. 제목과 내용, 보낸 GitHub 계정은 \
                      누구나 볼 수 있으니 비밀번호나 개인 정보는 적지 마세요.";
pub const SIGN_IN: &str = "GitHub 로그인이 필요합니다. 브라우저에서 열린 페이지에 이 코드를 입력하고 \
                           허용하면 이어서 보냅니다.";
const MAYBE: &str = "이미 등록됐을 수 있습니다. 다시 보내면 같은 이슈가 두 개 생길 수 있으니 먼저 \
                     이슈 목록을 확인하세요.";
/// 창이 낮아도 내용 칸은 이보다 작아지지 않는다.
const BODY_MIN: f32 = 48.0;

enum Stage {
    Checking,
    Login(DeviceCode),
    Posting,
}

struct Work {
    job: Arc<Job>,
    stage: Stage,
}

pub struct Link {
    pub text: String,
    pub url: String,
}

pub struct FeedbackPage {
    pub draft: Draft,
    /// 함께 보내는 정보. 화면에 보이는 그대로 보낸다.
    pub about: String,
    pub account: Arc<Account>,
    /// 앞서 보낸 글이 등록됐는지 모를 때, 그래도 보낼지 묻는 중이다.
    pub asking: bool,
    pub status: String,
    pub link: Option<Link>,
    /// 확인하기 전이면 `None`.
    pub login: Option<Login>,
    work: Option<Work>,
    /// 몇 번째 보내기인지. 취소한 뒤에 늦게 온 소식을 가린다.
    pub round: usize,
    loaded: bool,
}

struct Layout {
    notice: Rect,
    title: Rect,
    body: Rect,
    about: Rect,
    card: Rect,
    status: Rect,
    link: Rect,
    account: Rect,
}

impl FeedbackPage {
    pub fn new() -> Self {
        let version = env!("CARGO_PKG_VERSION");
        Self {
            draft: Draft::default(),
            about: format!("Hossam App Manager {version} · {}", windows_version()),
            account: Arc::new(Account::new(CredentialManager)),
            asking: false,
            status: String::new(),
            link: None,
            login: None,
            work: None,
            round: 0,
            loaded: false,
        }
    }

    /// 처음 열 때 쓰던 글을 불러온다. 불러왔으면 `true`.
    pub fn open(&mut self, store: &Store) -> bool {
        if self.loaded {
            return false;
        }
        self.loaded = true;
        self.draft = store.load_feedback();
        if self.draft.uncertain {
            self.doubt("지난번에 보낸 글의 결과를 받지 못했습니다.");
        }
        true
    }

    /// 입력 칸의 내용이 바뀌었다.
    pub fn set_field(&mut self, index: usize, text: String) {
        match index {
            TITLE => self.draft.title = text,
            // Windows 입력 칸의 줄바꿈은 두 글자다.
            BODY => self.draft.body = text.replace("\r\n", "\n"),
            _ => {}
        }
    }

    pub fn busy(&self) -> bool {
        self.work.is_some()
    }

    pub fn posting(&self) -> bool {
        self.work.as_ref().is_some_and(|work| work.job.posting())
    }

    pub fn code(&self) -> Option<&DeviceCode> {
        match &self.work.as_ref()?.stage {
            Stage::Login(code) => Some(code),
            _ => None,
        }
    }

    pub fn say(&mut self, text: &str) {
        self.status = text.into();
        self.link = None;
    }

    fn doubt(&mut self, text: &str) {
        self.status = format!("{text} {MAYBE}");
        self.link = Some(Link {
            text: "이슈 목록 보기".into(),
            url: issues_page(),
        });
    }

    pub fn start(&mut self, store: &Store) -> Arc<Job> {
        store.save_feedback(&self.draft);
        let job = Arc::new(Job::default());
        self.work = Some(Work {
            job: Arc::clone(&job),
            stage: Stage::Checking,
        });
        self.round += 1;
        self.asking = false;
        self.say("GitHub 로그인을 확인하는 중…");
        job
    }

    /// 진행 중인 보내기를 취소하고 쓰던 글을 남긴다.
    /// 이미 보내기 시작했으면 아무것도 바꾸지 않고 `false`를 돌려준다.
    pub fn stop(&mut self, store: &Store) -> bool {
        if self.work.as_ref().is_some_and(|work| !work.job.cancel()) {
            return false;
        }
        self.work = None;
        self.asking = false;
        if self.loaded {
            store.save_feedback(&self.draft);
        }
        true
    }

    pub fn step(&mut self, step: Step) {
        let Some(work) = &mut self.work else { return };
        let text = match step {
            Step::Login(code) => {
                work.stage = Stage::Login(code);
                "브라우저에서 로그인을 마치기를 기다리는 중…"
            }
            Step::Posting => {
                work.stage = Stage::Posting;
                "GitHub에 보내는 중…"
            }
        };
        self.say(text);
    }

    /// 보내기를 마쳤다. 등록했으면 `true`이고, 입력 칸도 비워야 한다.
    pub fn done(&mut self, result: Result<Issue, Failure>) -> bool {
        self.work = None;
        match result {
            Ok(issue) => {
                self.draft = Draft::default();
                self.status = "보냈습니다.".into();
                self.link = Some(Link {
                    text: format!("이슈 #{} 보기", issue.number),
                    url: issue.url,
                });
                return true;
            }
            Err(Failure::Unknown) => {
                self.draft.uncertain = true;
                self.doubt(&Failure::Unknown.to_string());
            }
            Err(failure) => self.say(&format!("{failure}\n쓴 글은 그대로 있습니다.")),
        }
        false
    }

    /// 비어 있는 입력 칸의 안내 글.
    pub fn cue(&self, index: usize) -> &'static str {
        if index == TITLE {
            "한 줄로 줄인 제목"
        } else {
            "무엇을 하다가 어떤 점이 불편했는지 적어 주세요."
        }
    }

    /// 아래쪽부터 자리를 잡고 남는 높이를 내용 칸에 준다.
    fn layout(&self, ui: &Surface, width: f32, height: f32) -> Layout {
        let full = width - 32.0;
        let tall = |text: &str, width: f32| ui.canvas.height(text, Font::Note, width);
        // 제목 줄에 화면 이름이 있어 큰 제목은 넣지 않는다.
        let notice = rect(16.0, 48.0, full, tall(NOTICE, full) + 2.0);
        let title = rect(16.0, notice.bottom + 30.0, full, 34.0);
        let top = title.bottom + 30.0;

        // 쓰지 않는 자리는 높이가 0이다.
        let mut bottom = height - 57.0;
        let mut take = |size: f32, gap: f32| {
            if size > 0.0 {
                bottom -= size + gap;
            }
            rect(16.0, bottom, full, size)
        };
        let account = take(32.0, 6.0);
        let link = take(if self.link.is_some() { 32.0 } else { 0.0 }, 6.0);
        let card = match (self.code(), self.asking) {
            (Some(_), _) => tall(SIGN_IN, full - 24.0) + 110.0,
            (None, true) => tall(MAYBE, full - 24.0) + 108.0,
            _ => 0.0,
        };
        let about = tall(&self.about_line(), full) + 2.0;
        let status = if self.status.is_empty() {
            0.0
        } else {
            // 긴 오류 글이 입력 칸을 덮지 않게 한다.
            let used = card + about + BODY_MIN + 30.0;
            let left = (link.top - top - used).max(20.0);
            (tall(&self.status, full) + 2.0).min(left)
        };
        let status = take(status, 6.0);
        let card = take(card, 8.0);
        let about = take(about, 8.0);
        let body = rect(16.0, top, full, (about.top - 8.0 - top).max(BODY_MIN));
        Layout {
            notice,
            title,
            body,
            about,
            card,
            status,
            link,
            account,
        }
    }

    fn about_line(&self) -> String {
        format!("함께 보내는 정보(이것뿐입니다): {}", self.about)
    }

    /// 입력 컨트롤을 놓을 자리.
    pub fn edits(&self, ui: &Surface, width: f32, height: f32) -> Vec<(usize, Rect)> {
        let layout = self.layout(ui, width, height);
        vec![(TITLE, layout.title), (BODY, layout.body)]
    }

    pub fn draw(&self, ui: &mut Surface, width: f32, height: f32) {
        let theme = ui.theme;
        let layout = self.layout(ui, width, height);
        let note = |ui: &Surface, text: &str, area: Rect, color| {
            ui.canvas.paragraph(text, Font::Note, area, color);
        };
        note(ui, NOTICE, layout.notice, theme.warn);
        caption(ui, layout.title, "제목");
        widgets::field(ui, layout.title, TITLE);
        caption(ui, layout.body, "내용");
        widgets::field(ui, layout.body, BODY);
        note(ui, &self.about_line(), layout.about, theme.sub);
        if let Some(code) = self.code() {
            self.draw_code(ui, layout.card, code);
        } else if self.asking {
            self.draw_question(ui, layout.card);
        }
        note(ui, &self.status, layout.status, theme.ink);
        if let Some(link) = &self.link {
            let action = Action::OpenGithub(link.url.clone());
            buttons(ui, layout.link, &[(&link.text, false, action)]);
        }
        self.draw_account(ui, layout.account);

        let buttons = match &self.work {
            None if self.asking => vec![("닫기", false, Action::Back)],
            None => vec![
                ("전송", true, Action::SendFeedback(false)),
                ("닫기", false, Action::Back),
            ],
            // 보내기 시작한 뒤에는 취소할 수 없다.
            Some(work) if matches!(work.stage, Stage::Posting) => Vec::new(),
            Some(_) => {
                return widgets::stop_footer(ui, width, height, "", "취소", Action::StopFeedback);
            }
        };
        widgets::footer(ui, width, height, ("", theme.sub), &buttons);
    }

    fn draw_code(&self, ui: &mut Surface, card: Rect, code: &DeviceCode) {
        let inner = draw_card(ui, card, SIGN_IN);
        let line = rect(
            inner.left,
            inner.bottom - 76.0,
            inner.right - inner.left,
            36.0,
        );
        ui.canvas.text(
            &code.user_code,
            Font::Title,
            line,
            ui.theme.ink,
            Align::Left,
        );
        let items = [
            ("코드 복사", false, Action::CopyCode),
            (
                "브라우저 다시 열기",
                false,
                Action::OpenGithub(code.url.clone()),
            ),
        ];
        buttons(ui, inner, &items);
    }

    fn draw_question(&self, ui: &mut Surface, card: Rect) {
        let inner = draw_card(ui, card, MAYBE);
        let above = Rect {
            bottom: inner.bottom - 40.0,
            ..inner
        };
        let list = Action::OpenGithub(issues_page());
        buttons(
            ui,
            above,
            &[
                ("이슈 목록 보기", true, list),
                ("다시 보내기", false, Action::SendFeedback(true)),
            ],
        );
        buttons(
            ui,
            inner,
            &[
                ("등록됐으니 글 지우기", false, Action::ClearFeedback),
                ("취소", false, Action::KeepFeedback),
            ],
        );
    }

    fn draw_account(&self, ui: &mut Surface, mut area: Rect) {
        let text = match self.login {
            None => "",
            Some(Login::Out) => "GitHub 로그인 안 됨 (전송할 때 로그인)",
            Some(Login::In) => "GitHub 로그인됨",
            Some(Login::Temporary) => "GitHub 로그인됨 (앱을 끄면 로그아웃)",
        };
        if matches!(self.login, Some(Login::In | Login::Temporary)) && !self.busy() {
            let size = ui.button_width("로그아웃");
            let button = rect(area.right - size, area.top, size, 32.0);
            ui.button(button, "로그아웃", false, Action::SignOut);
            area.right -= size + 8.0;
        }
        ui.canvas
            .text(text, Font::Note, area, ui.theme.sub, Align::Left);
    }
}

/// 안내 글이 든 카드. 안쪽 자리를 돌려준다.
fn draw_card(ui: &Surface, card: Rect, text: &str) -> Rect {
    let theme = ui.theme;
    ui.canvas.fill(card, 8.0, theme.card);
    ui.canvas.border(card, 8.0, 1.0, theme.line);
    let inner = Rect {
        left: card.left + 12.0,
        top: card.top + 12.0,
        right: card.right - 12.0,
        bottom: card.bottom - 12.0,
    };
    ui.canvas.paragraph(text, Font::Note, inner, theme.ink);
    inner
}

/// 자리의 아래쪽에 왼쪽부터 놓는 단추들.
fn buttons(ui: &mut Surface, area: Rect, items: &[(&str, bool, Action)]) {
    let mut left = area.left;
    for (text, primary, action) in items {
        let size = ui.button_width(text);
        let place = rect(left, area.bottom - 32.0, size, 32.0);
        ui.button(place, text, *primary, action.clone());
        left += size + 8.0;
    }
}

/// `Windows 11 24H2 (26100)`처럼 적는다.
fn windows_version() -> String {
    let build = registry(w!("CurrentBuildNumber")).unwrap_or_default();
    // Windows 11도 레지스트리에는 이름이 Windows 10으로 적혀 있다.
    let name = if build.parse().is_ok_and(|build: u32| build >= 22000) {
        "Windows 11"
    } else {
        "Windows 10"
    };
    match registry(w!("DisplayVersion")) {
        Some(release) => format!("{name} {release} ({build})"),
        None => format!("{name} ({build})"),
    }
}

fn registry(name: PCWSTR) -> Option<String> {
    let mut text = [0u16; 64];
    let mut size = size_of_val(&text) as u32;
    // SAFETY: 버퍼의 크기를 바이트로 넘긴다.
    let result = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            w!(r"SOFTWARE\Microsoft\Windows NT\CurrentVersion"),
            name,
            RRF_RT_REG_SZ,
            None,
            Some(text.as_mut_ptr().cast()),
            Some(&mut size),
        )
    };
    let length = text.iter().position(|unit| *unit == 0)?;
    (result.is_ok() && length > 0).then(|| String::from_utf16_lossy(&text[..length]))
}
