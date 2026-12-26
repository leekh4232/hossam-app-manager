//! 앱마다 새 버전이 나오는 곳을 알아내고 확인한다. 설치는 `install`이 한다.

use std::{
    collections::HashSet,
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::Deserialize;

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
pub fn check(target: &Target, installed: Option<&Installed>) -> Result<Checked> {
    if !target.exe.is_file() {
        bail!("파일이 없습니다.");
    }
    match target.spec.source {
        Source::Github => check_github(target, installed),
        Source::VsCode => check_vscode(target),
        Source::Sysinternals => check_zoomit(target),
        Source::None => bail!("출처가 없습니다."),
    }
}

// ── GitHub ─────────────────────────────────────────────

#[derive(Deserialize)]
struct GithubRelease {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Debug, Clone, Deserialize)]
struct Asset {
    name: String,
    size: u64,
    browser_download_url: String,
    /// `sha256:…`. 오래된 릴리스에는 없다.
    digest: Option<String>,
}

/// 로그인 없이 조회하면 한 시간에 60번까지만 된다.
#[derive(Debug)]
pub struct Limited;

impl std::fmt::Display for Limited {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("GitHub 조회 횟수를 넘었습니다. 한 시간 뒤에 다시 확인하세요.")
    }
}

impl std::error::Error for Limited {}

/// 공개한 릴리스가 없으면 `None`.
fn latest(repo: &str) -> Result<Option<GithubRelease>> {
    let server = net::TEST_SERVER.unwrap_or("https://api.github.com");
    let response = net::get(&format!("{server}/repos/{repo}/releases/latest"))?;
    match response.status {
        200 => Ok(Some(
            serde_json::from_str(&response.text()?).context("GitHub의 응답을 읽지 못했습니다")?,
        )),
        404 => Ok(None),
        403 | 429 => Err(Limited.into()),
        other => bail!("GitHub가 응답하지 않습니다({other})"),
    }
}

fn check_github(target: &Target, installed: Option<&Installed>) -> Result<Checked> {
    let release = latest(&target.spec.repo)?.context("공개한 릴리스가 없습니다.")?;
    let local = target.exe.file_name().unwrap_or_default().to_string_lossy();
    let asset = choose(&release.assets, &target.spec.asset, &local)?;
    let digest = sha256(&asset);
    let hash = net::hash_file(&target.exe)?;
    let same = digest == hash;
    let ours = installed.filter(|installed| installed.sha256 == hash);
    let current = if same {
        release.tag_name.clone()
    } else if let Some(installed) = ours {
        installed.version.clone()
    } else if !target.spec.version_file.is_empty() {
        read_version(&target.exe.with_file_name(&target.spec.version_file)).unwrap_or_default()
    } else {
        exe::version(&target.exe).unwrap_or_default()
    };
    // 버전을 모르는 exe는 게시된 파일과 다르면 옛 버전으로 본다.
    let outdated = !same && (current.is_empty() || exe::newer(&release.tag_name, &current));
    Ok(Checked {
        current,
        found: outdated.then_some(Release {
            version: release.tag_name,
            url: asset.browser_download_url,
            file: asset.name,
            size: asset.size,
            sha256: digest,
        }),
    })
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
pub fn check_self() -> Result<Option<Release>> {
    let Some(release) = latest(SELF_REPO)? else {
        return Ok(None);
    };
    if !exe::newer(&release.tag_name, env!("CARGO_PKG_VERSION")) {
        return Ok(None);
    }
    let asset = choose(&release.assets, SELF_ASSET, "")?;
    Ok(Some(Release {
        sha256: sha256(&asset),
        version: release.tag_name,
        url: asset.browser_download_url,
        file: asset.name,
        size: asset.size,
    }))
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
}
