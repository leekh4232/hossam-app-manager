//! 「불편한 점 보내기」: GitHub에 로그인해 이 앱의 저장소에 이슈를 등록한다.
//!
//! 모든 Hossam 앱이 같은 규격을 따른다(hossam-repo-sync의 docs/feedback-spec.md).
//! 토큰과 device_code는 오류 문구에도 넣지 않는다. 보이는 글은 여기서 만든 것과 GitHub의 message뿐이다.

use std::{
    fmt,
    sync::{Condvar, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

use anyhow::Result as AnyResult;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::{
    credential::Vault,
    net::{self, Lost, Reply},
    store::Store,
    update::SELF_REPO,
};

/// 모든 Hossam 앱이 함께 쓰는 GitHub App의 값. 공개해도 된다.
const CLIENT_ID: &str = "Iv23li9tblDqvQfLGF2q";
const DEVICE_PATH: &str = "/login/device/code";
const TOKEN_PATH: &str = "/login/oauth/access_token";
const DEVICE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";
const SITE: &str = "https://github.com/";
/// 앱에 준 허용을 거두는 페이지.
pub const REVOKE_PAGE: &str = "https://github.com/settings/apps/authorizations";
pub const TITLE_MAX: usize = 256;
/// 만료되기 이만큼(초) 전부터 갱신한다.
const REFRESH_EARLY: u64 = 300;

pub fn issues_page() -> String {
    format!("{SITE}{SELF_REPO}/issues")
}

/// 쓰던 글. 앱을 껐다 켜도 이어 쓴다.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Draft {
    pub title: String,
    pub body: String,
    /// 보냈지만 등록됐는지 모른다.
    pub uncertain: bool,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.title.trim().is_empty() && self.body.trim().is_empty()
    }
}

#[derive(Debug, PartialEq)]
pub struct Issue {
    pub number: u64,
    pub url: String,
}

/// 사용자가 브라우저에 입력할 코드. device_code는 화면으로 넘기지 않는다.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceCode {
    pub user_code: String,
    pub url: String,
}

/// 보내는 동안 화면에 알리는 일.
#[derive(Debug, PartialEq)]
pub enum Step {
    Login(DeviceCode),
    Posting,
}

#[derive(Debug, PartialEq)]
pub enum Failure {
    Cancelled,
    /// 로그인 서버에 닿지 못했거나 서버가 잠시 답하지 못한다.
    Unreachable(String),
    /// 토큰이 더는 통하지 않는다.
    Unauthorized,
    /// 그 밖에 등록되지 않은 것이 확실한 실패.
    Refused(String),
    /// 보냈지만 등록됐는지 모른다. 자동으로 다시 보내면 안 된다.
    Unknown,
}

impl fmt::Display for Failure {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        f.write_str(match self {
            Self::Cancelled => "취소했습니다.",
            Self::Unreachable(text) | Self::Refused(text) => text,
            Self::Unauthorized => "GitHub가 로그인을 받지 않았습니다. 로그아웃한 뒤 다시 보내세요.",
            Self::Unknown => "GitHub의 응답을 받지 못해 등록됐는지 알 수 없습니다.",
        })
    }
}

type Result<T> = std::result::Result<T, Failure>;

/// GitHub와 주고받는 곳. 시험할 때는 정해 둔 답을 돌려주고 기다리지 않는다.
pub trait Server: Sync {
    fn post(&self, url: &str, headers: &str, body: &[u8]) -> std::result::Result<Reply, Lost>;

    fn wait(&self, job: &Job, seconds: u64) -> Result<()> {
        job.wait(Duration::from_secs(seconds))
    }
}

pub struct Github;

impl Server for Github {
    fn post(&self, url: &str, headers: &str, body: &[u8]) -> std::result::Result<Reply, Lost> {
        net::post(url, headers, body)
    }
}

// ── 보내기 한 번 ───────────────────────────────────────

#[derive(Default, PartialEq)]
enum Phase {
    /// 아직 취소할 수 있다.
    #[default]
    Preparing,
    Cancelled,
    /// 등록 요청을 보내기 시작했다. 취소할 수 없다.
    Posting,
}

/// 보내기 한 번의 취소와 전송. 둘이 겹쳐도 하나만 일어나게 잠금 하나로 판단한다.
#[derive(Default)]
pub struct Job {
    phase: Mutex<Phase>,
    changed: Condvar,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, Phase> {
        self.phase.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// 취소했으면 `true`. 이미 보내기 시작했으면 `false`.
    pub fn cancel(&self) -> bool {
        let mut phase = self.lock();
        if *phase == Phase::Posting {
            return false;
        }
        *phase = Phase::Cancelled;
        self.changed.notify_all();
        true
    }

    pub fn posting(&self) -> bool {
        *self.lock() == Phase::Posting
    }

    /// 취소하지 않았으면 잠금을 돌려준다. 쥐고 있는 동안에는 취소가 끼어들지 못한다.
    fn check(&self) -> Result<MutexGuard<'_, Phase>> {
        let phase = self.lock();
        if *phase == Phase::Cancelled {
            return Err(Failure::Cancelled);
        }
        Ok(phase)
    }

    fn wait(&self, time: Duration) -> Result<()> {
        let phase = self.lock();
        let _ = self
            .changed
            .wait_timeout_while(phase, time, |phase| *phase != Phase::Cancelled);
        self.check().map(drop)
    }
}

// ── 로그인 ─────────────────────────────────────────────

// 기록에 새어 나가지 않게 Debug를 만들지 않는다.
#[derive(Serialize, Deserialize)]
struct Tokens {
    access: String,
    /// 만료 시각(1970년부터의 초). 0이면 만료되지 않는다.
    access_until: u64,
    refresh: String,
    refresh_until: u64,
}

fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.unwrap_or_default().as_secs()
}

fn alive(until: u64, early: u64) -> bool {
    until == 0 || now() + early < until
}

impl Tokens {
    /// 토큰이 없는 답(오류)이면 `None`.
    fn parse(data: &Value) -> Option<Self> {
        let until = |key: &str| {
            data[key]
                .as_u64()
                .map_or(0, |left| now().saturating_add(left))
        };
        Some(Self {
            access: data["access_token"].as_str()?.into(),
            access_until: until("expires_in"),
            refresh: data["refresh_token"].as_str().unwrap_or_default().into(),
            refresh_until: until("refresh_token_expires_in"),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Login {
    Out,
    In,
    /// 보관하지 못해 앱을 끄면 로그아웃된다.
    Temporary,
}

#[derive(Default)]
struct Kept {
    tokens: Option<Tokens>,
    /// 메모리에만 있다.
    temporary: bool,
}

/// 이 앱의 GitHub 로그인. 보관할 곳을 쓸 수 없으면 앱이 켜져 있는 동안만 기억한다.
pub struct Account {
    vault: Box<dyn Vault>,
    /// 갱신을 동시에 두 번 하면 한쪽의 새 토큰이 무효가 된다. 통신하는 동안에도 쥐고 있는다.
    kept: Mutex<Kept>,
}

impl Account {
    pub fn new(vault: impl Vault + 'static) -> Self {
        Self {
            vault: Box::new(vault),
            kept: Mutex::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Kept> {
        let mut kept = self.kept.lock().unwrap_or_else(|error| error.into_inner());
        if kept.tokens.is_none() {
            // 읽을 수 없으면 다시 로그인한다.
            let text = self.vault.load().ok().flatten();
            kept.tokens = text.and_then(|text| serde_json::from_str(&text).ok());
        }
        kept
    }

    pub fn status(&self) -> Login {
        let kept = self.lock();
        match kept.tokens {
            None => Login::Out,
            Some(_) if kept.temporary => Login::Temporary,
            Some(_) => Login::In,
        }
    }

    /// 이 PC에 보관한 로그인 정보를 지운다.
    pub fn sign_out(&self) -> AnyResult<()> {
        *self.lock() = Kept::default();
        self.vault.delete()
    }

    /// 새 토큰으로 바로 바꿔 둔다. `None`이면 버린다.
    fn keep(&self, kept: &mut Kept, tokens: Option<Tokens>) {
        let saved = tokens.as_ref().is_some_and(|tokens| {
            let text = serde_json::to_string(tokens);
            text.is_ok_and(|text| self.vault.save(&text).is_ok())
        });
        if !saved {
            // 무효가 된 옛 토큰을 남기지 않는다.
            let _ = self.vault.delete();
        }
        kept.temporary = !saved;
        kept.tokens = tokens;
    }

    /// 쓸 수 있는 토큰. 곧 만료되면 갱신한다. 로그인해야 하면 `None`.
    fn token(&self, server: &dyn Server) -> Result<Option<String>> {
        let mut kept = self.lock();
        let Some(tokens) = &kept.tokens else {
            return Ok(None);
        };
        if alive(tokens.access_until, REFRESH_EARLY) {
            return Ok(Some(tokens.access.clone()));
        }
        let mut fresh = None;
        if !tokens.refresh.is_empty() && alive(tokens.refresh_until, 0) {
            let fields = [
                ("grant_type", "refresh_token"),
                ("refresh_token", &*tokens.refresh),
            ];
            fresh = Tokens::parse(&ask(server, TOKEN_PATH, &fields)?);
        }
        let access = fresh.as_ref().map(|tokens| tokens.access.clone());
        self.keep(&mut kept, fresh);
        Ok(access)
    }

    /// 기기 로그인. 사용자가 브라우저에서 마칠 때까지 기다려 토큰을 돌려준다.
    fn sign_in(&self, server: &dyn Server, job: &Job, progress: &dyn Fn(Step)) -> Result<String> {
        drop(job.check()?);
        let data = ask(server, DEVICE_PATH, &[])?;
        drop(job.check()?);
        let text = |key: &str| data[key].as_str().unwrap_or_default();
        let (device_code, user_code) = (text("device_code"), text("user_code"));
        let url = text("verification_uri");
        if device_code.is_empty() || user_code.is_empty() || !url.starts_with(SITE) {
            return Err(login_error(&data));
        }
        // 코드의 수명은 15분이다. 터무니없는 값이 와도 끝없이 기다리지 않는다.
        let life = data["expires_in"].as_u64().unwrap_or(900).min(3600);
        let deadline = Instant::now() + Duration::from_secs(life);
        let mut interval = data["interval"].as_u64().unwrap_or(5).max(1);
        progress(Step::Login(DeviceCode {
            user_code: user_code.into(),
            url: url.into(),
        }));
        loop {
            server.wait(job, interval)?;
            if Instant::now() >= deadline {
                return Err(login_error(&json!({ "error": "expired_token" })));
            }
            let fields = [("device_code", device_code), ("grant_type", DEVICE_GRANT)];
            let answer = match ask(server, TOKEN_PATH, &fields) {
                // 잠깐 끊긴 것일 수 있어 코드가 만료될 때까지 천천히 다시 묻는다.
                Err(Failure::Unreachable(_)) => {
                    interval += 5;
                    continue;
                }
                answer => answer?,
            };
            if let Some(tokens) = Tokens::parse(&answer) {
                let mut kept = self.lock();
                // 취소한 뒤에 도착한 토큰은 보관하지 않는다.
                let _running = job.check()?;
                let access = tokens.access.clone();
                self.keep(&mut kept, Some(tokens));
                return Ok(access);
            }
            match answer["error"].as_str() {
                Some("authorization_pending") => {}
                Some("slow_down") => {
                    let asked = answer["interval"].as_u64().unwrap_or(0);
                    interval = (interval + 5).max(asked);
                }
                _ => return Err(login_error(&answer)),
            }
        }
    }
}

/// 로그인 서버에 묻는다. GitHub는 실패도 `{"error": …}`로 답하므로 그대로 돌려준다.
fn ask(server: &dyn Server, path: &str, fields: &[(&str, &str)]) -> Result<Value> {
    let site = net::TEST_SERVER.unwrap_or("https://github.com");
    let headers = "Accept: application/json\r\nContent-Type: application/x-www-form-urlencoded";
    let mut body = format!("client_id={CLIENT_ID}");
    for (name, value) in fields {
        body += &format!("&{name}={}", encode(value));
    }
    let reply = server
        .post(&format!("{site}{path}"), headers, body.as_bytes())
        .map_err(|_| {
            let text = "GitHub에 연결하지 못했습니다. 인터넷 연결을 확인한 뒤 다시 보내세요.";
            Failure::Unreachable(text.into())
        })?;
    let status = reply.status;
    if status == 429 || status >= 500 {
        return Err(Failure::Unreachable(format!(
            "GitHub 로그인이 잠시 되지 않습니다 (HTTP {status}). 조금 뒤에 다시 보내세요."
        )));
    }
    let data: Value = serde_json::from_str(&reply.text).unwrap_or_default();
    if status != 200 && data["error"].is_null() {
        return Err(Failure::Refused(format!(
            "GitHub 로그인을 시작하지 못했습니다 (HTTP {status})."
        )));
    }
    Ok(data)
}

/// 주소 형식의 본문에 넣을 값.
fn encode(text: &str) -> String {
    let mut out = String::new();
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~".contains(&byte) {
            out.push(byte.into());
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}

fn login_error(data: &Value) -> Failure {
    let text = match data["error"].as_str() {
        Some("expired_token") => {
            "로그인 코드의 시간이 지났습니다. 다시 보내면 새 코드를 받습니다.".into()
        }
        Some("access_denied") => {
            "GitHub에서 로그인을 취소했습니다. 다시 보내면 새 코드를 받습니다.".into()
        }
        Some("device_flow_disabled") => {
            "이 앱의 GitHub 로그인이 꺼져 있습니다. 앱을 만든 사람이 설정을 고쳐야 합니다.".into()
        }
        Some("incorrect_client_credentials") => {
            "이 앱의 GitHub 로그인 설정이 맞지 않습니다. 앱을 만든 사람이 고쳐야 합니다.".into()
        }
        Some(error) => format!("GitHub 로그인에 실패했습니다 ({error})."),
        None => "GitHub 로그인에 실패했습니다.".into(),
    };
    Failure::Refused(text)
}

// ── 이슈 등록 ──────────────────────────────────────────

/// 이슈의 본문. `about`(앱 버전과 운영체제) 말고는 아무것도 붙이지 않는다.
fn issue_body(body: &str, about: &str) -> String {
    let text = format!("{}\n\n---\n\n{about}", body.trim());
    text.trim_start().into()
}

fn create_issue(server: &dyn Server, token: &str, draft: &Draft, about: &str) -> Result<Issue> {
    let site = net::TEST_SERVER.unwrap_or("https://api.github.com");
    let headers = format!(
        "Accept: application/vnd.github+json\r\nContent-Type: application/json\r\n\
         X-GitHub-Api-Version: 2026-03-10\r\nAuthorization: Bearer {token}"
    );
    let body = json!({ "title": draft.title.trim(), "body": issue_body(&draft.body, about) });
    let reply = server
        .post(
            &format!("{site}/repos/{SELF_REPO}/issues"),
            &headers,
            body.to_string().as_bytes(),
        )
        .map_err(|lost| match lost {
            Lost::NotSent => Failure::Refused(
                "GitHub에 연결하지 못해 보내지 못했습니다. 인터넷 연결을 확인한 뒤 다시 보내세요."
                    .into(),
            ),
            Lost::NoReply => Failure::Unknown,
        })?;
    let data: Value = serde_json::from_str(&reply.text).unwrap_or_default();
    let reason = match reply.status {
        200..=299 => {
            let url = data["html_url"]
                .as_str()
                .filter(|url| url.starts_with(SITE));
            return match (data["number"].as_u64(), url) {
                (Some(number), Some(url)) => Ok(Issue {
                    number,
                    url: url.into(),
                }),
                _ => Err(Failure::Unknown),
            };
        }
        // 등록한 뒤에 응답만 실패했을 수 있다.
        500.. => return Err(Failure::Unknown),
        401 => return Err(Failure::Unauthorized),
        429 => LIMITED,
        403 if reply.limited => LIMITED,
        403 => {
            "이 계정으로는 이슈를 등록할 수 없다고 GitHub가 답했습니다. \
             앱의 권한이나 저장소·계정의 제한 때문일 수 있습니다"
        }
        404 => "저장소를 찾지 못했거나, 이 로그인으로는 그 저장소에 이슈를 등록할 수 없습니다",
        410 => "이 저장소는 지금 이슈를 받지 않습니다",
        422 => "GitHub가 제목이나 내용을 받지 않았습니다",
        _ => "GitHub가 요청을 받지 않았습니다",
    };
    let mut text = format!("{reason} (HTTP {}).", reply.status);
    if let Some(message) = data["message"].as_str().filter(|text| !text.is_empty()) {
        let message: String = message.chars().take(300).collect();
        text += &format!("\nGitHub의 답: {message}");
    }
    Err(Failure::Refused(text))
}

const LIMITED: &str = "짧은 시간에 요청이 많아 GitHub가 잠시 막았습니다. 조금 뒤에 다시 보내세요";

/// 로그인이 필요하면 이어서 하고 이슈를 등록한다.
pub fn send(
    server: &dyn Server,
    account: &Account,
    job: &Job,
    store: &Store,
    draft: &Draft,
    about: &str,
    progress: &dyn Fn(Step),
) -> Result<Issue> {
    let mut token = account.token(server)?;
    let mut just_signed_in = token.is_none();
    loop {
        let access = match token.take() {
            Some(access) => access,
            None => account.sign_in(server, job, progress)?,
        };
        *job.check()? = Phase::Posting;
        progress(Step::Posting);
        // 응답을 받기 전에 앱이 꺼져도 다음에 켤 때 알 수 있게 먼저 적어 둔다.
        store.save_feedback(&Draft {
            uncertain: true,
            ..draft.clone()
        });
        let result = create_issue(server, &access, draft, about);
        match result {
            Ok(_) => store.save_feedback(&Draft::default()),
            Err(Failure::Unknown) => {}
            // 등록되지 않은 것이 확실하므로 보내기 전 상태로 되돌린다.
            Err(_) => store.save_feedback(draft),
        }
        if result != Err(Failure::Unauthorized) || just_signed_in {
            return result;
        }
        account.keep(&mut account.lock(), None);
        just_signed_in = true;
        *job.lock() = Phase::Preparing;
    }
}

#[cfg(test)]
mod tests {
    //! 실제 GitHub과 자격 증명 저장소에는 닿지 않는다.

    use std::{
        collections::VecDeque,
        sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        },
        thread,
    };

    use anyhow::ensure;
    use tempfile::TempDir;

    use super::*;

    const ABOUT: &str = "앱 1.0 · OS 1";

    /// 정해 둔 차례대로 답하는 서버.
    #[derive(Default)]
    struct Fake {
        answers: Mutex<VecDeque<std::result::Result<Reply, Lost>>>,
        /// 받은 주소, 머리말, 본문.
        calls: Mutex<Vec<(String, String, String)>>,
        waits: Mutex<Vec<u64>>,
    }

    impl Fake {
        fn new(answers: Vec<std::result::Result<Reply, Lost>>) -> Self {
            Self {
                answers: Mutex::new(answers.into()),
                ..Self::default()
            }
        }

        fn count(&self) -> usize {
            self.calls.lock().unwrap().len()
        }
    }

    impl Server for Fake {
        fn post(&self, url: &str, headers: &str, body: &[u8]) -> std::result::Result<Reply, Lost> {
            let body = String::from_utf8(body.to_vec()).unwrap();
            let call = (url.into(), headers.into(), body);
            self.calls.lock().unwrap().push(call);
            let answer = self.answers.lock().unwrap().pop_front();
            answer.expect("정하지 않은 요청이 왔다")
        }

        fn wait(&self, job: &Job, seconds: u64) -> Result<()> {
            self.waits.lock().unwrap().push(seconds);
            job.check().map(drop)
        }
    }

    /// 메모리에만 두는 저장소. `broken`이면 쓸 수 없다.
    #[derive(Clone, Default)]
    struct Memory {
        value: Arc<Mutex<Option<String>>>,
        broken: Arc<AtomicBool>,
    }

    impl Memory {
        fn with(access_left: u64) -> Self {
            let tokens = Tokens {
                access: "ghu_old".into(),
                access_until: now() + access_left,
                refresh: "ghr_old".into(),
                refresh_until: now() + 86_400,
            };
            let memory = Self::default();
            *memory.value.lock().unwrap() = Some(serde_json::to_string(&tokens).unwrap());
            memory
        }

        fn text(&self) -> Option<String> {
            self.value.lock().unwrap().clone()
        }

        fn check(&self) -> AnyResult<()> {
            ensure!(!self.broken.load(Ordering::Relaxed), "잠김");
            Ok(())
        }
    }

    impl Vault for Memory {
        fn load(&self) -> AnyResult<Option<String>> {
            self.check().map(|()| self.text())
        }

        fn save(&self, value: &str) -> AnyResult<()> {
            self.check()?;
            *self.value.lock().unwrap() = Some(value.into());
            Ok(())
        }

        fn delete(&self) -> AnyResult<()> {
            self.check()?;
            *self.value.lock().unwrap() = None;
            Ok(())
        }
    }

    fn reply(status: u32, body: Value) -> std::result::Result<Reply, Lost> {
        Ok(Reply {
            status,
            text: body.to_string(),
            limited: false,
        })
    }

    fn code() -> std::result::Result<Reply, Lost> {
        reply(
            200,
            json!({ "device_code": "DEV-SECRET", "user_code": "ABCD-1234",
                    "verification_uri": "https://github.com/login/device",
                    "expires_in": 900, "interval": 5 }),
        )
    }

    fn token() -> std::result::Result<Reply, Lost> {
        reply(
            200,
            json!({ "access_token": "ghu_new", "expires_in": 28800,
                    "refresh_token": "ghr_new", "refresh_token_expires_in": 15897600 }),
        )
    }

    fn error(name: &str) -> std::result::Result<Reply, Lost> {
        reply(200, json!({ "error": name }))
    }

    fn page(number: u64) -> String {
        format!("{}/{number}", issues_page())
    }

    fn created() -> std::result::Result<Reply, Lost> {
        reply(201, json!({ "number": 12, "html_url": page(12) }))
    }

    fn draft(uncertain: bool) -> Draft {
        Draft {
            title: "제목".into(),
            body: "내용".into(),
            uncertain,
        }
    }

    fn store() -> (TempDir, Store) {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        (dir, store)
    }

    fn try_send(server: &Fake, vault: &Memory, store: &Store, draft: &Draft) -> Result<Issue> {
        let account = Account::new(vault.clone());
        send(
            server,
            &account,
            &Job::default(),
            store,
            draft,
            ABOUT,
            &|_| {},
        )
    }

    /// 화면에 보일 글에 비밀값이 없는지도 함께 본다.
    fn refused(result: Result<Issue>) -> String {
        let failure = result.unwrap_err();
        assert_ne!(failure, Failure::Unknown);
        let text = failure.to_string();
        for secret in ["DEV-SECRET", "ghu_", "ghr_"] {
            assert!(!text.contains(secret), "{text}");
        }
        text
    }

    #[test]
    fn 처음_보내면_로그인한_뒤_이어서_등록한다() {
        let slow = reply(200, json!({ "error": "slow_down", "interval": 30 }));
        let answers = vec![
            code(),
            error("authorization_pending"),
            error("slow_down"),
            slow,
            token(),
            created(),
        ];
        let (server, vault, (_dir, store)) = (Fake::new(answers), Memory::default(), store());
        let steps = Mutex::new(Vec::new());
        let account = Account::new(vault.clone());
        let progress = |step| steps.lock().unwrap().push(step);
        let job = Job::default();
        let result = send(
            &server,
            &account,
            &job,
            &store,
            &draft(false),
            ABOUT,
            &progress,
        );
        assert_eq!(
            result,
            Ok(Issue {
                number: 12,
                url: page(12)
            })
        );
        let shown = Step::Login(DeviceCode {
            user_code: "ABCD-1234".into(),
            url: "https://github.com/login/device".into(),
        });
        assert_eq!(steps.into_inner().unwrap(), [shown, Step::Posting]);
        // slow_down은 5초를 더하고, 답에 든 간격이 더 길면 그 값을 쓴다.
        assert_eq!(*server.waits.lock().unwrap(), [5, 5, 10, 30]);
        assert!(vault.text().unwrap().contains("ghr_new"));
        assert_eq!(account.status(), Login::In);

        let calls = server.calls.lock().unwrap();
        assert!(calls[1].2.contains("device_code=DEV-SECRET"));
        assert!(
            calls[1]
                .2
                .contains("grant_type=urn%3Aietf%3Aparams%3Aoauth%3Agrant-type%3Adevice_code")
        );
        let (url, headers, body) = calls.last().unwrap();
        assert!(url.ends_with("/repos/leekh4232/hossam-app-manager/issues"));
        assert!(headers.contains("Authorization: Bearer ghu_new"));
        let sent: Value = serde_json::from_str(body).unwrap();
        let wanted = json!({ "title": "제목", "body": format!("내용\n\n---\n\n{ABOUT}") });
        assert_eq!(sent, wanted);
        assert_eq!(store.load_feedback(), Draft::default());
    }

    #[test]
    fn 로그인에_실패하면_까닭을_알리고_글을_남긴다() {
        for (name, text) in [
            ("expired_token", "시간이 지났습니다"),
            ("access_denied", "취소했습니다"),
            ("incorrect_device_code", "(incorrect_device_code)"),
        ] {
            let (server, (_dir, store)) = (Fake::new(vec![code(), error(name)]), store());
            store.save_feedback(&draft(false));
            let shown = refused(try_send(&server, &Memory::default(), &store, &draft(false)));
            assert!(shown.contains(text), "{shown}");
            assert_eq!(store.load_feedback(), draft(false));
        }
        for (answer, text) in [
            (
                reply(400, json!({ "error": "device_flow_disabled" })),
                "로그인이 꺼져 있습니다",
            ),
            (
                error("incorrect_client_credentials"),
                "설정이 맞지 않습니다",
            ),
            (reply(503, json!({})), "조금 뒤에"),
            (reply(429, json!({})), "조금 뒤에"),
            (Err(Lost::NotSent), "연결하지 못했습니다"),
        ] {
            let (server, (_dir, store)) = (Fake::new(vec![answer]), store());
            let shown = refused(try_send(&server, &Memory::default(), &store, &draft(false)));
            assert!(shown.contains(text), "{shown}");
        }
    }

    #[test]
    fn 다른_사이트의_로그인_주소는_열지_않는다() {
        let answer = json!({ "device_code": "DEV-SECRET", "user_code": "ABCD-1234",
                             "verification_uri": "https://github.com.example.com/login" });
        let (server, (_dir, store)) = (Fake::new(vec![reply(200, answer)]), store());
        refused(try_send(&server, &Memory::default(), &store, &draft(false)));
        assert_eq!(server.count(), 1);
    }

    #[test]
    fn 로그인을_기다리다_끊기면_코드가_만료될_때까지_다시_묻는다() {
        let answers = vec![
            code(),
            Err(Lost::NoReply),
            reply(502, json!({})),
            token(),
            created(),
        ];
        let (server, (_dir, store)) = (Fake::new(answers), store());
        assert!(try_send(&server, &Memory::default(), &store, &draft(false)).is_ok());
        assert_eq!(*server.waits.lock().unwrap(), [5, 10, 15]);

        let expired = json!({ "device_code": "DEV-SECRET", "user_code": "ABCD-1234",
                              "verification_uri": "https://github.com/login/device",
                              "expires_in": 0 });
        let server = Fake::new(vec![reply(200, expired)]);
        let shown = refused(try_send(&server, &Memory::default(), &store, &draft(false)));
        assert!(shown.contains("시간이 지났습니다"), "{shown}");
        assert_eq!(server.count(), 1);
    }

    #[test]
    fn 취소하면_아무것도_남기지_않고_보내기_시작하면_취소하지_못한다() {
        let (server, vault, (_dir, store)) = (Fake::new(vec![code()]), Memory::default(), store());
        let (account, job) = (Account::new(vault.clone()), Job::default());
        let result = send(
            &server,
            &account,
            &job,
            &store,
            &draft(false),
            ABOUT,
            &|_| assert!(job.cancel()),
        );
        assert_eq!(result, Err(Failure::Cancelled));
        assert_eq!((vault.text(), server.count()), (None, 1));

        let (server, job) = (Fake::new(vec![created()]), Job::default());
        let account = Account::new(Memory::with(3600));
        let result = send(
            &server,
            &account,
            &job,
            &store,
            &draft(false),
            ABOUT,
            &|_| assert!(!job.cancel()),
        );
        assert!(result.is_ok());
    }

    #[test]
    fn 기다리는_중에_취소하면_바로_멈춘다() {
        let job = Job::default();
        let start = Instant::now();
        thread::scope(|scope| {
            let waiting = scope.spawn(|| job.wait(Duration::from_secs(30)));
            assert!(job.cancel());
            assert_eq!(waiting.join().unwrap(), Err(Failure::Cancelled));
        });
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn 갱신은_한_번만_하고_두_토큰을_모두_바꾼다() {
        // 만료 5분 전부터 갱신한다.
        let vault = Memory::with(REFRESH_EARLY - 10);
        let server = Fake::new(vec![token()]);
        let account = Account::new(vault.clone());
        thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    let access = account.token(&server).unwrap();
                    assert_eq!(access.as_deref(), Some("ghu_new"));
                });
            }
        });
        let calls = server.calls.lock().unwrap();
        assert_eq!(calls.len(), 1);
        assert!(
            calls[0]
                .2
                .ends_with("&grant_type=refresh_token&refresh_token=ghr_old")
        );
        let kept = vault.text().unwrap();
        assert!(kept.contains("ghu_new") && kept.contains("ghr_new"));
    }

    #[test]
    fn 갱신을_거절당하면_토큰을_버리고_연결_실패면_남긴다() {
        let vault = Memory::with(10);
        let server = Fake::new(vec![Err(Lost::NoReply), error("bad_refresh_token")]);
        let account = Account::new(vault.clone());
        assert!(matches!(
            account.token(&server),
            Err(Failure::Unreachable(_))
        ));
        assert!(vault.text().is_some());
        assert_eq!(account.token(&server), Ok(None));
        assert_eq!(vault.text(), None);
    }

    #[test]
    fn 저장소를_쓸_수_없으면_켜_둔_동안만_기억한다() {
        let vault = Memory::default();
        vault.broken.store(true, Ordering::Relaxed);
        let server = Fake::new(vec![code(), token(), created(), created()]);
        let (_dir, store) = store();
        let account = Account::new(vault.clone());
        for _ in 0..2 {
            let job = Job::default();
            let result = send(
                &server,
                &account,
                &job,
                &store,
                &draft(false),
                ABOUT,
                &|_| {},
            );
            assert!(result.is_ok());
        }
        assert_eq!(account.status(), Login::Temporary);
        assert_eq!(vault.text(), None);
    }

    #[test]
    fn 로그아웃하면_보관한_값을_지운다() {
        let vault = Memory::with(3600);
        let account = Account::new(vault.clone());
        assert_eq!(account.status(), Login::In);
        account.sign_out().unwrap();
        assert_eq!(account.status(), Login::Out);
        assert_eq!(vault.text(), None);
    }

    #[test]
    fn 토큰을_거부당하면_한_번만_다시_로그인한다() {
        let bad = || reply(401, json!({ "message": "Bad credentials" }));
        let (server, (_dir, store)) = (Fake::new(vec![bad(), code(), token(), bad()]), store());
        let result = try_send(&server, &Memory::with(3600), &store, &draft(false));
        assert_eq!(result, Err(Failure::Unauthorized));
        assert_eq!(server.count(), 4);
        assert_eq!(store.load_feedback(), draft(false));
    }

    #[test]
    fn 등록되지_않은_것이_확실하면_글을_남기고_까닭을_알린다() {
        let limited = |status| {
            Ok(Reply {
                status,
                text: String::new(),
                limited: true,
            })
        };
        for (answer, text) in [
            (
                reply(403, json!({ "message": "Resource not accessible" })),
                "GitHub의 답: Resource not accessible",
            ),
            (limited(403), "조금 뒤에"),
            (limited(429), "조금 뒤에"),
            (reply(404, json!({ "message": "Not Found" })), "HTTP 404"),
            (reply(410, json!({})), "이슈를 받지 않습니다"),
            (reply(422, json!({})), "제목이나 내용"),
            (reply(307, json!({})), "HTTP 307"),
            (Err(Lost::NotSent), "연결하지 못해"),
        ] {
            let (server, (_dir, store)) = (Fake::new(vec![answer]), store());
            let vault = Memory::with(3600);
            let shown = refused(try_send(&server, &vault, &store, &draft(false)));
            assert!(shown.contains(text), "{shown}");
            assert_eq!(server.count(), 1);
            assert_eq!(store.load_feedback(), draft(false));
        }
    }

    #[test]
    fn 결과를_모르면_표시해_두고_다시_보내지_않는다() {
        let elsewhere = json!({ "number": 1, "html_url": "https://example.com/1" });
        for answer in [
            Err(Lost::NoReply),
            reply(502, json!({})),
            reply(201, json!({})),
            reply(201, elsewhere),
        ] {
            let (server, (_dir, store)) = (Fake::new(vec![answer]), store());
            let result = try_send(&server, &Memory::with(3600), &store, &draft(false));
            assert_eq!(result, Err(Failure::Unknown));
            assert_eq!(server.count(), 1);
            assert_eq!(store.load_feedback(), draft(true));
        }
    }

    #[test]
    fn 뒤의_실패가_앞선_결과를_모름을_지우지_않는다() {
        let (server, (_dir, store)) = (Fake::new(vec![reply(403, json!({}))]), store());
        refused(try_send(&server, &Memory::with(3600), &store, &draft(true)));
        assert_eq!(store.load_feedback(), draft(true));
    }

    #[test]
    fn 등록하면_쓰던_글을_백업까지_남기지_않는다() {
        let (dir, store) = store();
        store.save_feedback(&draft(false));
        store.save_feedback(&draft(true));
        store.save_feedback(&Draft::default());
        assert_eq!(store.load_feedback(), Draft::default());
        let data = dir.path().join(crate::store::DATA_DIR);
        for name in ["feedback-draft.json", "backup/feedback-draft.json"] {
            assert!(!data.join(name).exists(), "{name}");
        }
    }
}
