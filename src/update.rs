//! 앱마다 새 버전이 나오는 곳을 알아내고 확인한다. 설치는 `install`이 한다.

use std::{
    collections::{BTreeMap, HashSet},
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
    time::{SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use windows::{Win32::System::SystemInformation::GetLocalTime, core::w};

use crate::{
    exe,
    model::{self, App, Config, Installed, Release, Source, Update},
    net, paths,
};

pub const SELF_REPO: &str = "leekh4232/hossam-app-manager";
const SELF_ASSET: &str = "hossam-app-manager-windows-x64.exe";
const REPO_SYNC: &str = "leekh4232/hossam-repo-sync";

/// 확인하고 설치하는 데 필요한 앱의 정보.
#[derive(Debug, Clone)]
pub struct Target {
    pub id: String,
    pub name: String,
    /// 업데이트할 exe.
    pub exe: PathBuf,
    pub spec: Update,
    pub auto: bool,
}

pub struct Checked {
    /// 알 수 없으면 비어 있다.
    pub current: String,
    pub found: Option<Release>,
}

/// 파일 이름만으로 출처를 알 수 있는 앱.
fn known(file: &str) -> Option<Update> {
    let github = |repo: &str, asset: &str, keep: &[&str]| Update {
        repo: repo.into(),
        asset: asset.into(),
        keep: keep.iter().map(|x| x.to_string()).collect(),
        ..Update::default()
    };
    let name = file.to_lowercase();
    Some(match &*name {
        "code.exe" | "code - insiders.exe" => Update {
            source: Source::VsCode,
            ..Update::default()
        },
        // ZoomIt.exe를 켜면 PC에 맞는 exe가 대신 남는다.
        "zoomit.exe" | "zoomit64.exe" => Update {
            source: Source::Sysinternals,
            helpers: ["ZoomIt.exe", "ZoomIt64.exe", "ZoomIt64a.exe"]
                .map(String::from)
                .into(),
            ..Update::default()
        },
        "notepad4.exe" => github("zufuliu/notepad4", "Notepad4_i18n_x64_*.zip", &["*.ini"]),
        "mpc-be64.exe" => github("Aleksoid1978/MPC-BE", "MPC-BE.*.x64.7z", &["*.ini"]),
        "hfs.exe" | "hfs-tray.exe" => Update {
            file: "hfs.exe".into(),
            version_file: "config.yaml".into(),
            ..github(
                "rejetto/hfs",
                "hfs-windows-x64-*.zip",
                &["config.yaml", "*.kv", "plugins", "logs"],
            )
        },
        "hossam soriamp.exe" | "soriamp.exe" => github(
            "leekh4232/hossam-soriamp",
            "Hossam-SoriAmp-Windows-*.zip",
            &["*.ini"],
        ),
        // 아래 두 앱은 켜질 때나 스스로 업데이트할 때 받은 파일의 이름을 바꾼다.
        "hossam text2epub.exe"
        | "hossam-text2epub-windows-x64.exe"
        | "txt2epub-windows-x64.exe" => github(
            "leekh4232/hossam-text2epub",
            "Hossam-Text2Epub-windows-x64.exe",
            &[],
        ),
        "hossam repo sync.exe" | "hossam-repo-sync.exe" | "hossam-repo-sync-windows-x64.exe" => {
            github(REPO_SYNC, "", &[])
        }
        // 창을 닫아도 사이트를 띄우는 hsm.exe는 남는다.
        "hossam site manager.exe" => Update {
            helpers: vec!["hsm.exe".into()],
            ..github(
                "leekh4232/hossam-site-manager",
                "hossam-site-manager-windows-x64.zip",
                &[],
            )
        },
        "hossam-firewall-gui.exe" => github(
            "leekh4232/hossam-firewall",
            "hossam-firewall-windows-x64.zip",
            &[],
        ),
        "hossam-firewall.exe" => github(
            "leekh4232/hossam-firewall",
            "hossam-firewall-cli-windows-x64.zip",
            &[],
        ),
        _ if glob("autohotkey_*_setup.exe", &name) => github("AutoHotkey/AutoHotkey", "", &[]),
        _ => return None,
    })
}

/// 확인할 수 있는 앱이면 그 정보.
pub fn target(base: &Path, app: &App) -> Option<Target> {
    let path = paths::resolve(base, &app.path);
    let file = path.file_name()?.to_string_lossy();
    let spec = match &app.update {
        Some(update) => (**update).clone(),
        None => known(&file)?,
    };
    if spec.source == Source::None {
        return None;
    }
    Some(Target {
        id: app.id.clone(),
        name: app.name.clone(),
        exe: if spec.file.is_empty() {
            path
        } else {
            path.with_file_name(&spec.file)
        },
        spec,
        auto: app.auto_update,
    })
}

/// 확인할 수 있는 모든 앱. 여러 항목이 같은 파일을 업데이트하면 앞의 것만 맡는다.
/// 둘 다 맡기면 같은 파일을 두 번 바꾸고, 되돌릴 때 새 버전을 다시 넣게 된다.
pub fn targets(base: &Path, config: &Config) -> Vec<Target> {
    let mut seen = HashSet::new();
    model::apps(&config.items)
        .into_iter()
        .filter_map(|app| target(base, app))
        .filter(|target| seen.insert(target.exe.to_string_lossy().to_lowercase()))
        .collect()
}

/// 편집 화면의 입력 칸에 적을 글. 자동으로 연결한 출처는 `known_text`로 따로 보여 준다.
pub fn to_text(update: Option<&Update>) -> String {
    match update {
        None => String::new(),
        Some(update) => match update.source {
            Source::Github => update.repo.clone(),
            Source::VsCode => "vscode".into(),
            Source::Sysinternals => "zoomit".into(),
            Source::None => "없음".into(),
        },
    }
}

fn known_path(path: &str) -> Option<Update> {
    let file = Path::new(path.trim().trim_matches('"')).file_name()?;
    known(&file.to_string_lossy())
}

pub fn known_text(path: &str) -> Option<String> {
    known_path(path).map(|update| to_text(Some(&update)))
}

/// Hossam Repo Sync인가. 바로 가기나 스크립트로 등록한 것은 경로에 든 이름으로 알아본다.
pub fn is_repo_sync(path: &str) -> bool {
    known_path(path).is_some_and(|update| update.repo == REPO_SYNC)
        || path.to_lowercase().contains("hossam-repo-sync")
}

/// 편집 화면에 적은 글을 읽는다. 같은 곳이면 손으로 적어 둔 나머지 설정을 지킨다.
pub fn from_text(text: &str, before: Option<&Update>) -> Result<Option<Update>> {
    let text = text.trim();
    if text == to_text(before) {
        return Ok(before.cloned());
    }
    let of = |source: Source| Update {
        source,
        ..Update::default()
    };
    Ok(Some(match &*text.to_lowercase() {
        "" => return Ok(None),
        "없음" => of(Source::None),
        "vscode" => of(Source::VsCode),
        "zoomit" => of(Source::Sysinternals),
        _ => {
            let rest = text.split_once("github.com/").map_or(text, |x| x.1);
            let parts: Vec<&str> = rest.split('/').collect();
            let good = |part: &str| {
                let allowed = |ch: char| ch.is_ascii_alphanumeric() || "-_.".contains(ch);
                !part.is_empty() && part.chars().all(allowed)
            };
            let short = !text.contains("://") && parts.len() == 2;
            let long = rest.len() < text.len() && parts.len() >= 2;
            if !(short || long) || !good(parts[0]) || !good(parts[1]) {
                bail!("업데이트 출처는 GitHub의 소유자/저장소로 적으세요.");
            }
            let name = parts[1].trim_end_matches(".git");
            Update {
                repo: format!("{}/{name}", parts[0]),
                // 함께 든 설정 파일이 쓰던 설정을 덮지 않게 한다.
                keep: vec!["*.ini".into()],
                ..of(Source::Github)
            }
        }
    }))
}

/// 새 버전이 있는지 본다.
pub fn check(target: &Target, installed: Option<&Installed>, known: &Known) -> Result<Checked> {
    if !target.exe.is_file() {
        bail!("파일이 없습니다.");
    }
    match target.spec.source {
        Source::Github => check_github(target, installed, known),
        Source::VsCode => check_vscode(target),
        Source::Sysinternals => check_zoomit(target),
        Source::None => bail!("출처가 없습니다."),
    }
}

// ── GitHub ─────────────────────────────────────────────

#[derive(Deserialize)]
struct GithubRelease {
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    /// `sha256:…`. 오래된 릴리스에는 없다.
    digest: Option<String>,
}

/// 저장소마다 마지막으로 본 릴리스.
#[derive(Default, Serialize, Deserialize)]
pub struct Listings(BTreeMap<String, Listing>);

#[derive(Clone, Serialize, Deserialize)]
struct Listing {
    tag: String,
    /// 물어본 시각(1970년부터의 초).
    time: u64,
    assets: Vec<Asset>,
}

pub type Known = Mutex<Listings>;

/// 태그가 그대로여도 게시한 사람이 파일을 바꿀 수 있어 이 시간(초)이 지나면 다시 묻는다.
const FRESH: u64 = 24 * 60 * 60;

/// `Limited`의 글에 든 말. 화면은 이것을 보고 받기 페이지를 여는 단추를 보여 준다.
pub const LIMITED: &str = "GitHub 조회 횟수를 넘어";

/// 로그인 없이 API로 조회하면 같은 인터넷을 쓰는 PC를 모두 합쳐 한 시간에 60번까지만 된다.
#[derive(Debug)]
struct Limited {
    tag: String,
    /// 풀릴 때까지 남은 시간(초).
    wait: Option<u64>,
}

impl std::fmt::Display for Limited {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        let version = decode(&self.tag);
        write!(f, "최신 버전은 {version}입니다. {LIMITED} ")?;
        let Some(wait) = self.wait else {
            return f.write_str("지금은 받을 수 없습니다. 잠시 뒤에 다시 확인하세요.");
        };
        // SAFETY: 인자가 없는 조회 함수다.
        let now = unsafe { GetLocalTime() };
        let today =
            u64::from(now.wHour) * 3600 + u64::from(now.wMinute) * 60 + u64::from(now.wSecond);
        let (hour, minute) = clock(today + wait);
        write!(f, "{hour:02}:{minute:02}부터 받을 수 있습니다.")
    }
}

impl std::error::Error for Limited {}

/// 하루의 몇 초째인지를 시와 분으로 바꾼다. 막힌 시각을 알려 주지 않게 올림한다.
fn clock(seconds: u64) -> (u64, u64) {
    let minutes = seconds.div_ceil(60);
    (minutes / 60 % 24, minutes % 60)
}

/// 1970년부터의 초.
pub fn now() -> u64 {
    let time = SystemTime::now().duration_since(UNIX_EPOCH);
    time.map_or(0, |time| time.as_secs())
}

/// 받기 페이지.
pub fn page(repo: &str) -> String {
    format!("https://github.com/{repo}/releases/latest")
}

fn site() -> &'static str {
    net::TEST_SERVER.unwrap_or("https://github.com")
}

/// 최신 릴리스의 태그. 공개한 릴리스가 없으면 `None`.
/// API와 달리 횟수에 걸리지 않게 받기 페이지가 넘겨주는 주소에서 읽는다.
fn latest(repo: &str) -> Result<Option<String>> {
    let (status, landed) = net::landing(&format!("{}/{repo}/releases/latest", site()))?;
    match (tag_in(&landed), status) {
        (Some(tag), _) => Ok(Some(tag)),
        (None, 200 | 404) => Ok(None),
        (None, other) => bail!("GitHub가 응답하지 않습니다({other})"),
    }
}

/// 주소에 적힌 그대로의 태그.
fn tag_in(url: &str) -> Option<String> {
    let (_, tag) = url.split_once("/releases/tag/")?;
    (!tag.is_empty()).then(|| tag.into())
}

/// 주소에서 `%2B`처럼 바꿔 적은 글자를 되돌린다.
fn decode(text: &str) -> String {
    let mut bytes = Vec::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once('%') {
        bytes.extend(before.bytes());
        match after.get(..2).map(|x| u8::from_str_radix(x, 16)) {
            Some(Ok(byte)) => {
                bytes.push(byte);
                rest = &after[2..];
            }
            _ => {
                bytes.push(b'%');
                rest = after;
            }
        }
    }
    bytes.extend(rest.bytes());
    String::from_utf8_lossy(&bytes).into_owned()
}

/// 릴리스에서 받을 파일을 찾는다. 지난번에 본 태그면 저장해 둔 목록을 쓴다.
fn find(repo: &str, tag: &str, pattern: &str, local: &str, known: &Known) -> Result<Asset> {
    find_with(repo, tag, known, now(), list, |assets| {
        choose(assets, pattern, local)
    })
}

fn find_with(
    repo: &str,
    tag: &str,
    known: &Known,
    now: u64,
    list: impl Fn(&str, &str) -> Result<Vec<Asset>>,
    choose: impl Fn(&[Asset]) -> Result<Asset>,
) -> Result<Asset> {
    let open = || known.lock().unwrap_or_else(|error| error.into_inner());
    let saved = open().0.get(repo).filter(|saved| saved.tag == tag).cloned();
    if let Some(saved) = &saved
        && now.saturating_sub(saved.time) < FRESH
        && let Ok(asset) = choose(&saved.assets)
    {
        return Ok(asset);
    }
    match (list(repo, tag), saved) {
        (Ok(assets), _) => {
            // 파일을 올리는 중인 릴리스일 수 있어 받을 파일이 있을 때만 남긴다.
            let asset = choose(&assets)?;
            let tag = tag.into();
            let listing = Listing {
                tag,
                time: now,
                assets,
            };
            open().0.insert(repo.into(), listing);
            Ok(asset)
        }
        (Err(_), Some(saved)) => choose(&saved.assets),
        (Err(error), None) => Err(error),
    }
}

/// 릴리스의 파일 목록. API가 막혔으면 받기 페이지에서 읽는다.
fn list(repo: &str, tag: &str) -> Result<Vec<Asset>> {
    list_api(repo, tag).or_else(|error| list_page(repo, tag).map_err(|_| error))
}

fn list_api(repo: &str, tag: &str) -> Result<Vec<Asset>> {
    let server = net::TEST_SERVER.unwrap_or("https://api.github.com");
    let response = net::get(&format!("{server}/repos/{repo}/releases/tags/{tag}"))?;
    match response.status {
        200 => {
            let release: GithubRelease = serde_json::from_str(&response.text()?)
                .context("GitHub의 응답을 읽지 못했습니다")?;
            Ok(release.assets)
        }
        403 | 429 => {
            let reset = response.header(w!("X-RateLimit-Reset"));
            let reset = reset.and_then(|text| text.parse::<u64>().ok());
            Err(Limited {
                tag: tag.into(),
                wait: reset.map(|time| time.saturating_sub(now())),
            }
            .into())
        }
        other => bail!("GitHub가 응답하지 않습니다({other})"),
    }
}

fn list_page(repo: &str, tag: &str) -> Result<Vec<Asset>> {
    let response = net::get(&format!("{}/{repo}/releases/expanded_assets/{tag}", site()))?;
    let assets = read_page(&response.text()?, site());
    if response.status != 200 || assets.is_empty() {
        bail!("받기 페이지를 읽지 못했습니다({})", response.status);
    }
    Ok(assets)
}

/// 받기 페이지의 링크와, 다음 링크가 나오기 전에 적힌 해시를 읽는다. 정확한 크기는 없다.
fn read_page(html: &str, site: &str) -> Vec<Asset> {
    let read = |part: &str| {
        let (path, rest) = part.split_once('"')?;
        let (_, file) = path.split_once("/releases/download/")?;
        let hash = rest.split_once("sha256:").and_then(|x| x.1.get(..64));
        let hash = hash.filter(|hash| hash.bytes().all(|x| x.is_ascii_hexdigit()));
        Some(Asset {
            name: decode(file.rsplit('/').next()?),
            size: 0,
            browser_download_url: format!("{site}{path}"),
            digest: hash.map(|hash| format!("sha256:{hash}")),
        })
    };
    html.split("href=\"").skip(1).filter_map(read).collect()
}

fn check_github(target: &Target, installed: Option<&Installed>, known: &Known) -> Result<Checked> {
    let repo = &target.spec.repo;
    let tag = latest(repo)?.context("공개한 릴리스가 없습니다.")?;
    let version = decode(&tag);
    let hash = net::hash_file(&target.exe)?;
    let ours = installed.filter(|installed| installed.sha256 == hash);
    let current = if let Some(installed) = ours {
        installed.version.clone()
    } else if !target.spec.version_file.is_empty() {
        read_version(&target.exe.with_file_name(&target.spec.version_file)).unwrap_or_default()
    } else {
        exe::version(&target.exe).unwrap_or_default()
    };
    // 버전만으로 최신인 것을 알면 파일 목록을 묻지 않는다.
    if !current.is_empty() && !exe::newer(&version, &current) {
        return Ok(Checked {
            current,
            found: None,
        });
    }
    let local = target.exe.file_name().unwrap_or_default().to_string_lossy();
    let asset = find(repo, &tag, &target.spec.asset, &local, known)?;
    if sha256(&asset) == hash {
        return Ok(Checked {
            current: version,
            found: None,
        });
    }
    // 버전을 모르는 exe는 게시된 파일과 다르면 옛 버전으로 본다.
    Ok(Checked {
        current,
        found: Some(release(version, asset)),
    })
}

fn release(version: String, asset: Asset) -> Release {
    Release {
        version,
        sha256: sha256(&asset),
        size: match asset.size {
            0 => net::size(&asset.browser_download_url).unwrap_or(0),
            size => size,
        },
        url: asset.browser_download_url,
        file: asset.name,
    }
}

fn sha256(asset: &Asset) -> String {
    let digest = asset.digest.as_deref().unwrap_or_default();
    digest
        .strip_prefix("sha256:")
        .unwrap_or_default()
        .to_lowercase()
}

/// 릴리스에서 이 PC에 맞는 파일을 고른다.
fn choose(assets: &[Asset], pattern: &str, local: &str) -> Result<Asset> {
    if !pattern.is_empty() {
        let found = assets.iter().find(|asset| glob(pattern, &asset.name));
        return found
            .cloned()
            .with_context(|| format!("릴리스에 {pattern} 파일이 없습니다"));
    }
    let like = without_version(local);
    if let Some(asset) = assets.iter().find(|asset| glob(&like, &asset.name)) {
        return Ok(asset.clone());
    }
    let mut fit: Vec<&Asset> = assets.iter().filter(|x| for_this_pc(&x.name)).collect();
    if fit.len() > 1 {
        // 이름에 Windows라고 적은 파일이 있으면 그것만 남긴다.
        let named = |x: &&Asset| x.name.to_lowercase().contains("win");
        if fit.iter().any(named) {
            fit.retain(named);
        }
    }
    match fit[..] {
        [asset] => Ok(asset.clone()),
        [] => bail!("릴리스에 Windows용 exe, zip, 7z 파일이 없습니다."),
        _ => bail!("받을 파일을 정하지 못했습니다. apps.json의 update에 asset을 적으세요."),
    }
}

/// 이름에 든 버전을 `*`로 바꾼다. `App_2.0.19_setup.exe`는 `App_*_setup.exe`가 된다.
pub fn without_version(name: &str) -> String {
    let mut text = String::new();
    let mut rest = name;
    while let Some(start) = rest.find(|ch: char| ch.is_ascii_digit()) {
        let (before, after) = rest.split_at(start);
        let end = after.find(|ch: char| !ch.is_ascii_digit() && ch != '.');
        let number = after[..end.unwrap_or(after.len())].trim_end_matches('.');
        text.push_str(before);
        // x64의 64처럼 점이 없는 숫자는 버전이 아니다.
        text.push_str(if number.contains('.') { "*" } else { number });
        rest = &after[number.len()..];
    }
    text + rest
}

fn for_this_pc(name: &str) -> bool {
    const OTHERS: [&str; 18] = [
        "arm", "aarch", "linux", "mac", "darwin", "osx", "android", "x86", "win32", "i386", "i686",
        "32bit", "32-bit", "setup", "install", "source", "symbols", "pdb",
    ];
    let name = name.to_lowercase().replace("x86_64", "x64");
    [".exe", ".zip", ".7z"].iter().any(|x| name.ends_with(x))
        && !OTHERS.iter().any(|other| name.contains(other))
}

fn read_version(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix("version:"))?;
    Some(line.trim().trim_matches(['"', '\'']).into())
}

/// 이 프로그램의 새 버전.
pub fn check_self(known: &Known) -> Result<Option<Release>> {
    let Some(tag) = latest(SELF_REPO)? else {
        return Ok(None);
    };
    let version = decode(&tag);
    if !exe::newer(&version, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let asset = find(SELF_REPO, &tag, SELF_ASSET, "", known)?;
    Ok(Some(release(version, asset)))
}

// ── Microsoft ──────────────────────────────────────────

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct VsCodeRelease {
    url: String,
    /// 빌드한 커밋.
    version: String,
    product_version: String,
    sha256hash: String,
}

/// VS Code 폴더마다 든 `product.json`.
#[derive(Deserialize)]
struct Product {
    commit: String,
    #[serde(default)]
    quality: String,
    #[serde(default)]
    version: String,
}

const PRODUCT: &str = r"resources\app\product.json";

/// `dir` 바로 아래의 `name`이 VS Code의 `resources`나 버전 폴더인가.
/// 버전 폴더의 이름은 커밋의 앞부분이다. 사용자가 둔 다른 VS Code는 이름이 달라 남는다.
pub fn is_vscode_part(dir: &Path, name: &Path) -> bool {
    let read = |path: PathBuf| -> Option<Product> {
        serde_json::from_str(&fs::read_to_string(path).ok()?).ok()
    };
    if name.as_os_str().eq_ignore_ascii_case("resources") {
        return read(dir.join(PRODUCT)).is_some();
    }
    let name = name.to_string_lossy();
    name.len() >= 7
        && read(dir.join(&*name).join(PRODUCT)).is_some_and(|x| x.commit.starts_with(&*name))
}

/// 설치된 커밋, 채널(stable, insider), 버전.
fn vscode_build(dir: &Path) -> Result<(String, String, String)> {
    // 버전마다 이름이 다른 폴더에 들어 있다. 옛 폴더가 남아 있으면 가장 새것을 쓴다.
    let mut places = vec![dir.to_path_buf()];
    let names = fs::read_dir(dir)?.flatten().map(|entry| entry.file_name());
    let versions = names.filter(|name| is_vscode_part(dir, Path::new(name)));
    places.extend(versions.map(|name| dir.join(name)));
    let newest = places
        .into_iter()
        .map(|place| place.join(PRODUCT))
        .filter_map(|path| Some((fs::metadata(&path).ok()?.modified().ok()?, path)))
        .max();
    let (_, path) = newest.context("VS Code 폴더가 아닙니다.")?;
    let product: Product = serde_json::from_str(&fs::read_to_string(&path)?)?;
    let quality = match &*product.quality {
        "" => "stable".into(),
        quality => quality.into(),
    };
    Ok((product.commit, quality, product.version))
}

fn check_vscode(target: &Target) -> Result<Checked> {
    let dir = target.exe.parent().context("폴더가 없습니다")?;
    if !dir.join("data").is_dir() {
        bail!("휴대용 VS Code가 아닙니다. data 폴더가 없습니다.");
    }
    let (commit, quality, version) = vscode_build(dir)?;
    let current = match version.is_empty() {
        true => exe::version(&target.exe).unwrap_or_default(),
        false => version,
    };
    let url = format!(
        "https://update.code.visualstudio.com/api/update/win32-x64-archive/{quality}/{commit}"
    );
    let response = net::get(&url)?;
    let found = match response.status {
        204 => None,
        200 => {
            let release: VsCodeRelease = serde_json::from_str(&response.text()?)
                .context("Microsoft의 응답을 읽지 못했습니다")?;
            (release.version != commit).then(|| Release {
                size: net::size(&release.url).unwrap_or(0),
                version: release.product_version,
                url: release.url,
                file: "vscode.zip".into(),
                sha256: release.sha256hash.to_lowercase(),
            })
        }
        other => bail!("Microsoft 서버가 응답하지 않습니다({other})"),
    };
    Ok(Checked { current, found })
}

fn check_zoomit(target: &Target) -> Result<Checked> {
    let page = net::get("https://learn.microsoft.com/en-us/sysinternals/downloads/zoomit")?;
    let text = page.text()?;
    // 제목이 "ZoomIt v12.32"다.
    let version: String = text
        .split("ZoomIt v")
        .skip(1)
        .map(|rest| {
            let end = rest.find(|ch: char| !ch.is_ascii_digit() && ch != '.');
            rest[..end.unwrap_or(rest.len())].trim_end_matches('.')
        })
        .find(|version| !version.is_empty())
        .context("ZoomIt의 버전을 찾지 못했습니다")?
        .into();
    let current = exe::version(&target.exe).unwrap_or_default();
    let url = "https://download.sysinternals.com/files/ZoomIt.zip";
    let found = if exe::newer(&version, &current) {
        Some(Release {
            version,
            url: url.into(),
            file: "ZoomIt.zip".into(),
            size: net::size(url)?,
            sha256: String::new(),
        })
    } else {
        None
    };
    Ok(Checked { current, found })
}

/// `*`가 든 이름과 비교한다. 대소문자를 구분하지 않는다.
pub fn glob(pattern: &str, name: &str) -> bool {
    fn same(pattern: &[char], name: &[char]) -> bool {
        match pattern.split_first() {
            None => name.is_empty(),
            Some(('*', rest)) => (0..=name.len()).any(|skip| same(rest, &name[skip..])),
            Some((ch, rest)) => name.first() == Some(ch) && same(rest, &name[1..]),
        }
    }
    let flat = |text: &str| -> Vec<char> { text.to_lowercase().chars().collect() };
    same(&flat(pattern), &flat(name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 같은_파일은_한_항목만_맡는다() {
        let config = serde_json::from_str(
            r#"{"version":1,"items":[{"type":"app","id":"a","name":"A","path":"h\\HFS-Tray.exe"},
                {"type":"app","id":"b","name":"B","path":"h\\hfs.exe"},
                {"type":"app","id":"c","name":"C","path":"모르는 앱.exe"}]}"#,
        )
        .unwrap();
        let ids: Vec<_> = targets(Path::new(r"C:\x"), &config);
        let ids: Vec<_> = ids.iter().map(|target| &*target.id).collect();
        assert_eq!(ids, ["a"]);
    }

    fn assets(names: &[&str]) -> Vec<Asset> {
        let make = |name: &&str| Asset {
            name: name.to_string(),
            size: 1,
            browser_download_url: String::new(),
            digest: None,
        };
        names.iter().map(make).collect()
    }

    #[test]
    fn 릴리스에서_맞는_파일을_고른다() {
        let pick = |names: &[&str], pattern: &str, local: &str| {
            choose(&assets(names), pattern, local).map(|asset| asset.name)
        };
        let names = ["AutoHotkey_2.0.34.zip", "AutoHotkey_2.0.34_setup.exe"];
        assert_eq!(
            pick(&names, "", "AutoHotkey_2.0.19_setup.exe").unwrap(),
            names[1]
        );
        let names = ["a-macos-arm64.zip", "a-windows-x64.exe", "a-linux-x64.zip"];
        assert_eq!(pick(&names, "", "a-windows-x64.exe").unwrap(), names[1]);
        assert_eq!(pick(&names, "", "a.exe").unwrap(), names[1]);
        let names = [
            "MPC-BE.1.9.3.x64-installer.zip",
            "MPC-BE.1.9.3.x64.7z",
            "standalone_filters-mpc-be.1.9.3.x64.7z",
        ];
        let pattern = known("mpc-be64.exe").unwrap().asset;
        assert_eq!(pick(&names, &pattern, "mpc-be64.exe").unwrap(), names[1]);
        assert!(pick(&["a-x64.zip", "b-x64.zip"], "", "c.exe").is_err());
        assert!(pick(&["a.tar.gz", "a-arm64.zip"], "", "a.exe").is_err());
    }

    #[test]
    fn 호쌤_앱의_출처와_받을_파일을_옛_이름으로도_찾는다() {
        let firewall: &[&str] = &[
            "hossam-firewall-cli-macos-arm64.zip",
            "hossam-firewall-cli-windows-x64.zip",
            "hossam-firewall-macos-arm64.zip",
            "hossam-firewall-windows-x64.zip",
            "SHA256SUMS.txt",
        ];
        let apps: [(&str, &[&str], &[&str], &str); 6] = [
            (
                "leekh4232/hossam-soriamp",
                &["Hossam SoriAmp.exe", "SoriAmp.exe"],
                &[
                    "Hossam-SoriAmp-0.5.1.zip",
                    "Hossam-SoriAmp-Windows-0.5.1.zip",
                    "Hossam-SoriAmp-Windows-0.5.1.zip.sha256",
                ],
                "Hossam-SoriAmp-Windows-0.5.1.zip",
            ),
            (
                "leekh4232/hossam-text2epub",
                &[
                    "Hossam Text2Epub.exe",
                    "Hossam-Text2Epub-windows-x64.exe",
                    "txt2epub-windows-x64.exe",
                ],
                &[
                    "Hossam-Text2Epub-macos-arm64.zip",
                    "Hossam-Text2Epub-windows-x64.exe",
                    "txt2epub-windows-x64.exe",
                ],
                "Hossam-Text2Epub-windows-x64.exe",
            ),
            (
                "leekh4232/hossam-repo-sync",
                &[
                    "Hossam Repo Sync.exe",
                    "hossam-repo-sync.exe",
                    "hossam-repo-sync-windows-x64.exe",
                ],
                &[
                    "hossam-repo-sync-macos-arm64.zip",
                    "hossam-repo-sync-windows-x64.exe",
                ],
                "hossam-repo-sync-windows-x64.exe",
            ),
            (
                "leekh4232/hossam-site-manager",
                &["Hossam Site Manager.exe"],
                &[
                    "hossam-site-manager-macos-arm64.zip",
                    "hossam-site-manager-windows-x64.zip",
                ],
                "hossam-site-manager-windows-x64.zip",
            ),
            (
                "leekh4232/hossam-firewall",
                &["hossam-firewall-gui.exe"],
                firewall,
                "hossam-firewall-windows-x64.zip",
            ),
            (
                "leekh4232/hossam-firewall",
                &["hossam-firewall.exe"],
                firewall,
                "hossam-firewall-cli-windows-x64.zip",
            ),
        ];
        for (repo, locals, released, wanted) in apps {
            for local in locals {
                let spec = known(local).unwrap();
                assert_eq!(spec.repo, repo);
                let asset = choose(&assets(released), &spec.asset, local).unwrap();
                assert_eq!(asset.name, wanted, "{local}");
                assert_eq!(is_repo_sync(local), repo == REPO_SYNC, "{local}");
            }
        }
        assert!(is_repo_sync(r"D:\apps\Hossam Repo Sync.exe"));
        assert!(is_repo_sync(r"D:\apps\hossam-repo-sync.lnk"));
    }

    #[test]
    fn 출처를_글로_적고_읽는다() {
        let read = |text: &str| from_text(text, None);
        let repo = |text: &str| read(text).unwrap().unwrap().repo;
        assert_eq!(read(" ").unwrap(), None);
        assert_eq!(repo("rejetto/hfs"), "rejetto/hfs");
        assert_eq!(
            repo("https://github.com/rejetto/hfs/releases"),
            "rejetto/hfs"
        );
        assert_eq!(repo("github.com/rejetto/hfs.git"), "rejetto/hfs");
        assert_eq!(read("없음").unwrap().unwrap().source, Source::None);
        for bad in ["hfs", "https://example.com/a/b", "a/b?c", "a/b/c"] {
            assert!(read(bad).is_err(), "{bad}");
        }
        // 글을 바꾸지 않았으면 손으로 적은 설정이 남는다.
        let before = Update {
            asset: "x*.zip".into(),
            ..read("a/b").unwrap().unwrap()
        };
        assert_eq!(from_text("a/b", Some(&before)).unwrap(), Some(before));
        assert_eq!(known_text(r"VSCode\Code.exe").as_deref(), Some("vscode"));
    }

    #[test]
    fn 별표로_이름을_비교한다() {
        assert!(glob(
            "Notepad4_i18n_x64_*.zip",
            "notepad4_i18n_x64_v26.12r6496.zip"
        ));
        assert!(!glob(
            "Notepad4_i18n_x64_*.zip",
            "Notepad4_HD_i18n_x64_v26.zip"
        ));
        assert!(glob("*.ini", "a b.INI"));
    }

    #[test]
    fn 받기_페이지가_넘겨준_주소에서_태그를_읽는다() {
        let tag = |url: &str| tag_in(&format!("https://github.com/a/b/releases{url}"));
        assert_eq!(tag("/tag/v1.2.3").unwrap(), "v1.2.3");
        // 공개한 릴리스가 없으면 목록으로 넘어간다.
        assert_eq!(tag(""), None);
        assert_eq!(tag("/tag/"), None);
        for (text, plain) in [
            ("cli%2Fv1.2%2B3", "cli/v1.2+3"),
            ("%ED%95%9C 1%", "한 1%"),
            ("100%가", "100%가"),
        ] {
            assert_eq!(decode(text), plain);
        }
    }

    #[test]
    fn 받기_페이지에서_파일과_해시를_읽는다() {
        let (first, second) = ("a1".repeat(32), "b2".repeat(32));
        let html = format!(
            r#"<li><a href="/a/b/releases/download/v1/b-x64.exe" rel="nofollow">b-x64.exe</a>
               <span>sha256:{first}</span><clipboard-copy value="sha256:{first}"></li>
               <li><a href="/a/b/releases/download/v1/b.zip">b.zip</a><span>1.87 MB</span></li>
               <li><a href="/a/b/archive/refs/tags/v1.zip">Source code</a> sha256:{second}</li>"#
        );
        let assets = read_page(&html, "https://github.com");
        let names: Vec<&str> = assets.iter().map(|asset| &*asset.name).collect();
        assert_eq!(names, ["b-x64.exe", "b.zip"]);
        assert_eq!(sha256(&assets[0]), first);
        let url = "https://github.com/a/b/releases/download/v1/b-x64.exe";
        assert_eq!(assets[0].browser_download_url, url);
        // 다른 파일의 해시를 가져오지 않는다.
        assert_eq!(sha256(&assets[1]), "");
        assert!(read_page("<html>오류</html>", "").is_empty());
    }

    #[test]
    fn 같은_태그는_다시_묻지_않는다() {
        let known = Known::default();
        let asked = std::cell::Cell::new(0);
        let find = |tag: &str, now: u64, answer: Option<&[&str]>| {
            let list = |_: &str, _: &str| {
                asked.set(asked.get() + 1);
                answer.map(assets).context("막힘")
            };
            let pick = |assets: &[Asset]| choose(assets, "*.exe", "");
            let result = find_with("a/b", tag, &known, now, list, pick);
            (result.ok().map(|asset| asset.name), asked.replace(0))
        };
        let name = |name: &str| Some(name.to_string());
        // 파일을 아직 올리지 않은 릴리스는 기억하지 않는다.
        assert_eq!(find("v1", 0, Some(&["a.txt"])), (None, 1));
        assert_eq!(find("v1", 0, Some(&["a.exe"])), (name("a.exe"), 1));
        assert_eq!(find("v1", FRESH - 1, None), (name("a.exe"), 0));
        assert_eq!(find("v2", 1, None), (None, 1));
        assert_eq!(find("v2", 1, Some(&["b.exe"])), (name("b.exe"), 1));
        // 하루가 지나면 다시 묻고, 막혔으면 저장해 둔 것을 쓴다.
        assert_eq!(find("v2", FRESH + 1, None), (name("b.exe"), 1));
        assert_eq!(find("v2", FRESH + 1, Some(&["c.exe"])), (name("c.exe"), 1));
    }

    #[test]
    fn 막히면_버전과_받을_수_있는_시각을_알린다() {
        let text = |wait| {
            let tag = "v1%2B2".into();
            Limited { tag, wait }.to_string()
        };
        for text in [text(Some(600)), text(None)] {
            assert!(text.contains("v1+2") && text.contains(LIMITED), "{text}");
        }
        assert!(text(Some(600)).ends_with("부터 받을 수 있습니다."));
        assert_eq!(clock(21 * 3600 + 35 * 60 + 1), (21, 36));
        assert_eq!(clock(24 * 3600 + 60), (0, 1));
    }
}
