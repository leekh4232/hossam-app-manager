//! 새 버전을 받아 확인하고 바꿔 끼운다. 옛 파일은 다 바꿀 때까지만 남겨 둔다.

use std::{
    fs,
    io::{self, Read, Write},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::{
    exe::{self, same_path},
    model::{Installed, Release, Source},
    net,
    store::{BACKUP_DIR, Store},
    update::{self, Target, glob},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNDO: &str = "undo.json";
const STOPPED: &str = "중지했습니다";

/// 앱이 켜져 있어 바꾸지 않았다.
#[derive(Debug)]
pub struct Busy;

impl std::fmt::Display for Busy {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("켜져 있어 건너뛰었습니다")
    }
}

impl std::error::Error for Busy {}

pub struct Done {
    /// 새 버전에서 파일 이름이 바뀌었으면 새 exe.
    pub renamed: Option<PathBuf>,
    pub installed: Installed,
}

/// 파일을 바꾸기 전에 적어 두는 기록. 도중에 꺼지면 이것을 보고 처음 상태로 돌린다.
#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Undo {
    /// 앱 폴더. 아래 경로는 모두 이 폴더 기준이다.
    dir: PathBuf,
    /// 새로 넣을 것이 들어 있던 곳.
    from: PathBuf,
    /// 새로 넣는 것.
    placed: Vec<PathBuf>,
    /// 옮겨 두는 것.
    moved: Vec<PathBuf>,
}

fn working_all(store: &Store) -> PathBuf {
    store.data_dir().join(BACKUP_DIR).join("apps")
}

/// 바꾸는 동안 옛 파일을 두는 곳.
fn working(store: &Store, id: &str) -> PathBuf {
    working_all(store).join(format!("{}.working", folder_name(id)))
}

/// 새 버전을 받아 푸는 곳.
fn incoming(store: &Store) -> PathBuf {
    store.data_dir().join("update")
}

/// id로 만든 폴더 이름. 손으로 고친 id가 `..`이나 `con`이어도 다른 폴더를 가리키지 않는다.
fn folder_name(id: &str) -> String {
    let safe = id.chars().map(|ch| match ch {
        '-' | '_' => ch.to_string(),
        _ if ch.is_alphanumeric() => ch.to_string(),
        _ => format!("%{:x}", ch as u32),
    });
    format!("app-{}", safe.collect::<String>())
}

/// 도중에 끊긴 작업을 처음 상태로 돌리고, 남은 옛 파일과 받던 새 버전을 지운다. 프로그램을 켤 때 한 번 부른다.
/// 0.1.4까지는 앱마다 이전 버전을 여기에 보관했다.
pub fn recover_all(store: &Store) -> Vec<String> {
    let entries = |dir: PathBuf| fs::read_dir(dir).into_iter().flatten().flatten();
    let failed: Vec<String> = entries(working_all(store))
        .filter_map(|entry| {
            let path = entry.path();
            if path.extension().is_some_and(|x| x == "working")
                && let Err(error) = recover(&path)
            {
                return Some(format!("{error:#}"));
            }
            let _ = clear(&path);
            None
        })
        .collect();
    // 되돌리지 못했으면 다음에 다시 할 수 있게 그대로 둔다. `self`는 이 프로그램의 것이다.
    if failed.is_empty() {
        for entry in entries(incoming(store)) {
            if entry.file_name().to_string_lossy().starts_with("app-") {
                let _ = clear(&entry.path());
            }
        }
    }
    failed
}

/// VS Code는 버전마다 이름이 다른 폴더를 쓴다. 덮어쓰기만 하면 옛 폴더가 쌓이므로 통째로 바꾼다.
fn whole(target: &Target) -> bool {
    target.spec.source == Source::VsCode
}

/// 바꿀 파일을 쓰고 있는 프로그램인가.
pub fn blocks(target: &Target, running: &Path) -> bool {
    if !whole(target) {
        let helper = |name: &String| same_path(running, &target.exe.with_file_name(name));
        return same_path(running, &target.exe) || target.spec.helpers.iter().any(helper);
    }
    let Some(dir) = target.exe.parent() else {
        return false;
    };
    let find = |dir: &Path| running.ancestors().skip(1).find(|x| same_path(x, dir));
    // 연결 폴더로 등록했어도 실행 중인 프로그램의 경로는 실제 폴더로 나온다.
    let Some(root) = find(dir).or_else(|| find(&exe::real_path(dir)?)) else {
        return false;
    };
    let rest = running.strip_prefix(root).unwrap_or(running);
    let first = rest.components().next();
    !first.is_some_and(|x| x.as_os_str().eq_ignore_ascii_case("data"))
}

pub fn busy(target: &Target) -> bool {
    exe::running().iter().any(|(_, path)| blocks(target, path))
}

/// 함께 바꿀 exe 가운데 켜져 있는 것. 등록한 exe가 아니어서 `busy`로는 알 수 없다.
fn running_item(dir: &Path, items: &[PathBuf]) -> Option<PathBuf> {
    let is_exe = |item: &&PathBuf| {
        item.extension()
            .is_some_and(|x| x.eq_ignore_ascii_case("exe"))
    };
    let exes: Vec<PathBuf> = items.iter().filter(is_exe).map(|x| dir.join(x)).collect();
    let mut running = exe::running().into_iter().map(|(_, path)| path);
    running.find(|path| exes.iter().any(|exe| same_path(path, exe)))
}

pub fn install(
    store: &Store,
    target: &Target,
    release: &Release,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Done> {
    if busy(target) {
        return Err(Busy.into());
    }
    recover(&working(store, &target.id))?;
    let work = incoming(store).join(folder_name(&target.id));
    clear(&work)?;
    fs::create_dir_all(&work)?;
    let result = (|| {
        let file = work.join("download");
        let hash = net::download(&release.url, &file, progress)?;
        let signed = target.spec.source != Source::Github;
        if release.sha256.is_empty() && !signed {
            bail!("게시된 해시가 없어 안전한 파일인지 확인할 수 없습니다.");
        }
        if !release.sha256.is_empty() && release.sha256 != hash {
            bail!("받은 파일이 게시된 해시와 다릅니다. 설치하지 않았습니다.");
        }
        // 압축을 푸는 동안에도 중지할 수 있다. 화면에는 가끔만 알린다.
        let mut last = Instant::now();
        let mut go = || {
            if last.elapsed() < Duration::from_millis(100) {
                return true;
            }
            last = Instant::now();
            progress(release.size, release.size)
        };
        let package = Package::open(&file, &release.file, &work, target, &mut go)?;
        if signed && !exe::signed_by_microsoft(&package.dir.join(&package.exe)) {
            bail!("Microsoft의 디지털 서명을 확인하지 못했습니다. 설치하지 않았습니다.");
        }
        // 받는 동안 앱을 켰을 수 있다.
        if busy(target) {
            return Err(Busy.into());
        }
        let dir = target.exe.parent().context("폴더가 없습니다")?;
        if let Some(path) = running_item(dir, &package.items) {
            bail!(
                "같은 묶음에 든 {}이(가) 켜져 있어 바꾸지 않았습니다. 닫고 다시 해 보세요.",
                path.file_name().unwrap_or_default().to_string_lossy()
            );
        }
        // 바꾸기 시작하면 끝까지 한다.
        if !progress(release.size, release.size) {
            bail!(STOPPED);
        }
        put(store, target, release, &package)
    })();
    let _ = clear(&work);
    result
}

/// 풀어 놓은 새 버전.
struct Package {
    dir: PathBuf,
    /// `dir` 기준의 exe 이름.
    exe: PathBuf,
    /// 넣을 파일. `dir` 기준이다.
    items: Vec<PathBuf>,
}

impl Package {
    /// `go`가 `false`면 중지한다.
    fn open(
        file: &Path,
        name: &str,
        work: &Path,
        target: &Target,
        go: &mut dyn FnMut() -> bool,
    ) -> Result<Self> {
        let dir = work.join("new");
        fs::create_dir_all(&dir)?;
        let own = target.exe.file_name().context("파일 이름이 없습니다")?;
        let lower = name.to_lowercase();
        if lower.ends_with(".exe") {
            // 이름에 버전이 들어 있으면 새 이름을 쓴다.
            let versioned = crate::update::without_version(&own.to_string_lossy());
            let exe = if versioned.contains('*') && glob(&versioned, name) {
                PathBuf::from(name)
            } else {
                PathBuf::from(own)
            };
            fs::rename(file, dir.join(&exe))?;
            if fs::read(dir.join(&exe))?.get(..2) != Some(b"MZ") {
                bail!("받은 파일이 exe가 아닙니다.");
            }
            return Ok(Self {
                items: vec![exe.clone()],
                dir,
                exe,
            });
        }
        if lower.ends_with(".zip") {
            unzip(file, &dir, go)?;
        } else if lower.ends_with(".7z") {
            untar(file, &dir, go)?;
        } else {
            bail!("지원하지 않는 압축 형식입니다: {name}");
        }
        fs::remove_file(file)?;
        // 묶음마다 앱이 든 폴더의 깊이가 다르다. 등록한 exe와 이름이 같은 파일로 찾는다.
        let mut files = Vec::new();
        walk(&dir, Path::new(""), &mut files)?;
        let exe = files
            .iter()
            .filter(|path| {
                path.file_name()
                    .is_some_and(|x| x.eq_ignore_ascii_case(own))
            })
            .min_by_key(|path| path.components().count())
            .with_context(|| format!("받은 파일에 {}이(가) 없습니다", own.to_string_lossy()))?;
        let root = exe.parent().unwrap_or(Path::new("")).to_path_buf();
        let inside = files
            .iter()
            .filter_map(|path| path.strip_prefix(&root).ok());
        Ok(Self {
            exe: PathBuf::from(exe.file_name().unwrap_or(own)),
            items: inside.map(Path::to_path_buf).collect(),
            dir: dir.join(root),
        })
    }
}

fn unzip(file: &Path, dir: &Path, go: &mut dyn FnMut() -> bool) -> Result<()> {
    let mut zip = ZipArchive::new(fs::File::open(file)?).context("압축 파일을 열지 못했습니다")?;
    let mut buffer = vec![0; 1 << 16];
    for index in 0..zip.len() {
        let mut entry = zip.by_index(index)?;
        let path = entry
            .enclosed_name()
            .context("폴더 밖을 가리키는 파일이 들어 있어 풀지 않았습니다.")?;
        if entry.is_symlink() {
            bail!("링크가 들어 있어 풀지 않았습니다: {}", path.display());
        }
        let path = dir.join(path);
        if entry.is_dir() {
            fs::create_dir_all(&path)?;
            continue;
        }
        fs::create_dir_all(path.parent().unwrap_or(dir))?;
        let mut out = fs::File::create(&path)?;
        loop {
            if !go() {
                bail!(STOPPED);
            }
            match entry.read(&mut buffer)? {
                0 => break,
                length => out.write_all(&buffer[..length])?,
            }
        }
    }
    Ok(())
}

/// Windows에 든 tar.exe는 7z도 풀고, 폴더 밖을 가리키는 경로를 거부한다.
fn untar(file: &Path, dir: &Path, go: &mut dyn FnMut() -> bool) -> Result<()> {
    let windir = std::env::var_os("WINDIR").context("Windows 폴더를 알 수 없습니다")?;
    let mut child = Command::new(Path::new(&windir).join(r"System32\tar.exe"))
        .arg("-xf")
        .arg(file)
        .arg("-C")
        .arg(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .context("Windows의 tar.exe를 실행하지 못했습니다")?;
    // 오류가 많아도 tar가 출력에 막히지 않게 따로 읽는다.
    let stderr = child.stderr.take();
    let reader = thread::spawn(move || {
        let mut text = Vec::new();
        let _ = stderr.map(|mut stderr| stderr.read_to_end(&mut text));
        text
    });
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if !go() {
            let _ = child.kill();
            child.wait()?;
            bail!(STOPPED);
        }
        thread::sleep(Duration::from_millis(50));
    };
    if !status.success() {
        let text = reader.join().unwrap_or_default();
        let text = String::from_utf8_lossy(&text);
        bail!(
            "압축을 풀지 못했습니다. {}",
            text.lines().next().unwrap_or("")
        );
    }
    Ok(())
}

/// 폴더 안의 모든 파일. 링크가 있으면 멈춘다.
fn walk(root: &Path, inside: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    for entry in fs::read_dir(root.join(inside))? {
        let entry = entry?;
        let path = inside.join(entry.file_name());
        let kind = entry.file_type()?;
        if kind.is_dir() {
            walk(root, &path, files)?;
        } else if kind.is_file() {
            files.push(path);
        } else {
            bail!("링크가 들어 있어 설치하지 않았습니다: {}", path.display());
        }
    }
    Ok(())
}

fn children(dir: &Path) -> Result<Vec<PathBuf>> {
    let entries = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
    Ok(entries.into_iter().map(|x| x.file_name().into()).collect())
}

fn put(store: &Store, target: &Target, release: &Release, package: &Package) -> Result<Done> {
    let dir = target.exe.parent().context("폴더가 없습니다")?;
    let own = PathBuf::from(target.exe.file_name().context("파일 이름이 없습니다")?);
    if package.items.len() > 1 && same_path(dir, store.base()) {
        bail!("여러 파일로 된 앱은 자기 폴더에 따로 있어야 업데이트할 수 있습니다.");
    }
    // 대소문자만 다른 이름은 Windows에서 같은 파일이다.
    let renamed = !package.exe.as_os_str().eq_ignore_ascii_case(&own);
    let (placed, mut moved) = if whole(target) {
        plan_vscode(dir, package)?
    } else {
        let placed = package
            .items
            .iter()
            .filter(|item| !protected(target, item) || !dir.join(item).exists());
        let placed: Vec<PathBuf> = placed.cloned().collect();
        (placed.clone(), placed)
    };
    if renamed {
        moved.push(own);
    }
    moved.retain(|item| dir.join(item).exists());

    let old = working(store, &target.id);
    swap(
        &old,
        &Undo {
            dir: dir.into(),
            from: package.dir.clone(),
            placed,
            moved,
        },
    )?;
    let exe = dir.join(&package.exe);
    let finish = || -> Result<Installed> {
        let sha256 = net::hash_file(&exe).context("새 exe를 읽지 못했습니다")?;
        // 기록이 없으면 다 바꾼 것이다. 옛 파일을 지우다 꺼져도 새 버전이 남는다.
        fs::remove_file(old.join(UNDO))?;
        let _ = clear(&old);
        Ok(Installed {
            version: release.version.clone(),
            sha256,
        })
    };
    match finish() {
        Ok(installed) => Ok(Done {
            renamed: renamed.then_some(exe),
            installed,
        }),
        Err(error) => {
            recover(&old)?;
            Err(error)
        }
    }
}

/// VS Code에서 넣을 것과 치울 것. VS Code의 것으로 확인한 것만 치우고, 사용자가 둔 다른 파일은 남긴다.
fn plan_vscode(dir: &Path, package: &Package) -> Result<(Vec<PathBuf>, Vec<PathBuf>)> {
    let parts = |dir: &Path| -> Result<Vec<PathBuf>> {
        let mut names = children(dir)?;
        names.retain(|name| update::is_vscode_part(dir, name));
        Ok(names)
    };
    // 통째로 치울 폴더.
    let old = parts(dir)?;
    let inside_old = |item: &Path| {
        let first = item.iter().next().unwrap_or_default();
        old.iter()
            .any(|x| x.as_os_str().eq_ignore_ascii_case(first))
    };
    let mut placed = Vec::new();
    for name in children(&package.dir)? {
        let taken = dir.join(&name).exists();
        if taken && name.as_os_str().eq_ignore_ascii_case("data") {
            continue;
        }
        // 없던 폴더는 통째로 옮기고, 있던 폴더에는 파일마다 넣는다.
        if taken && !inside_old(&name) && package.dir.join(&name).is_dir() {
            let items = package.items.iter().filter(|item| item.starts_with(&name));
            placed.extend(items.cloned());
        } else {
            placed.push(name);
        }
    }
    let mut moved = placed.clone();
    // 예전에는 버전 폴더에 든 것이 맨 위에 있었다. 남겨 두면 새 Code.exe가 옛 DLL을 읽는다.
    for version in parts(&package.dir)?
        .iter()
        .filter(|x| !x.ends_with("resources"))
    {
        let items = package.items.iter();
        moved.extend(items.filter_map(|item| Some(item.strip_prefix(version).ok()?.into())));
    }
    moved.sort();
    moved.dedup();
    moved.retain(|item| !inside_old(item) && dir.join(item).is_file());
    moved.extend(old);
    Ok((placed, moved))
}

/// 사용자의 설정과 자료. 경로 전체나 맨 앞 폴더의 이름으로 비교한다.
fn protected(target: &Target, item: &Path) -> bool {
    let first = item.components().next().map(|x| x.as_os_str());
    let first = first.unwrap_or_default().to_string_lossy();
    let path = item.to_string_lossy();
    let name = item.file_name().unwrap_or_default().to_string_lossy();
    let keep = target.spec.keep.iter();
    keep.into_iter()
        .any(|x| glob(x, &first) || glob(x, &path) || glob(x, &name))
}

/// `moved`를 `old`로 옮기고 `placed`를 넣는다. 실패하면 처음 상태로 돌린다.
fn swap(old: &Path, undo: &Undo) -> Result<()> {
    clear(old)?;
    fs::create_dir_all(old)?;
    fs::write(old.join(UNDO), serde_json::to_string_pretty(undo)?)?;
    let out = undo.moved.iter().map(|x| (undo.dir.join(x), old.join(x)));
    let incoming = undo.placed.iter();
    let incoming = incoming.map(|x| (undo.from.join(x), undo.dir.join(x)));
    for (from, to) in out.chain(incoming) {
        if let Err(error) = shift(&from, &to) {
            recover(old)?;
            let text = format!("{}을(를) 바꾸지 못했습니다", from.display());
            return Err(error).context(text);
        }
    }
    Ok(())
}

/// 기록을 보고 처음 상태로 돌린다. 어디까지 바꿨는지는 파일이 있는 자리로 안다.
fn recover(old: &Path) -> Result<()> {
    let text = match fs::read_to_string(old.join(UNDO)) {
        Ok(text) => text,
        // 아직 아무것도 바꾸지 않았거나 이미 다 바꿨다.
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error.into()),
    };
    let restore = || -> Result<()> {
        let undo: Undo = serde_json::from_str(&text)?;
        for item in &undo.placed {
            let (now, source) = (undo.dir.join(item), undo.from.join(item));
            let replaced = old.join(item).exists() || !undo.moved.contains(item);
            if replaced && now.exists() && !source.exists() {
                shift(&now, &source)?;
            }
        }
        for item in undo.moved.iter().filter(|item| old.join(item).exists()) {
            shift(&old.join(item), &undo.dir.join(item))?;
        }
        Ok(())
    };
    restore().with_context(|| {
        format!(
            "업데이트 도중에 멈춘 파일을 되돌리지 못했습니다. 옛 파일은 여기에 있습니다.\n{}",
            old.display()
        )
    })?;
    clear(old)?;
    Ok(())
}

/// 파일이나 폴더를 옮긴다.
pub(crate) fn shift(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    match retry(|| fs::rename(from, to)) {
        Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
            copy(from, to)?;
            if from.is_dir() {
                fs::remove_dir_all(from)
            } else {
                fs::remove_file(from)
            }
        }
        result => result,
    }
}

/// 백신이나 동기화 프로그램이 파일을 잠깐 잡고 있을 수 있어 몇 번 더 해 본다.
pub(crate) fn retry<T>(mut work: impl FnMut() -> io::Result<T>) -> io::Result<T> {
    let mut tries = 0;
    loop {
        match work() {
            Err(error) if held(&error) && tries < 10 => {
                tries += 1;
                thread::sleep(Duration::from_millis(200));
            }
            result => return result,
        }
    }
}

/// 권한 없음, 공유 위반, 잠금 위반.
fn held(error: &io::Error) -> bool {
    matches!(error.raw_os_error(), Some(5 | 32 | 33))
}

fn copy(from: &Path, to: &Path) -> io::Result<()> {
    if !from.is_dir() {
        return fs::copy(from, to).map(|_| ());
    }
    fs::create_dir_all(to)?;
    for entry in fs::read_dir(from)? {
        let name = entry?.file_name();
        copy(&from.join(&name), &to.join(&name))?;
    }
    Ok(())
}

fn clear(dir: &Path) -> io::Result<()> {
    match fs::remove_dir_all(dir) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::Update;

    fn write(path: &Path, text: &str) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn read(path: PathBuf) -> String {
        fs::read_to_string(path).unwrap_or_else(|_| "없음".into())
    }

    fn target(exe: PathBuf, source: Source, keep: &[&str]) -> Target {
        Target {
            id: "a".into(),
            name: "A".into(),
            exe,
            spec: Update {
                source,
                keep: keep.iter().map(|x| x.to_string()).collect(),
                ..Update::default()
            },
            auto: false,
        }
    }

    fn release() -> Release {
        Release {
            version: "v2".into(),
            ..Release::default()
        }
    }

    /// 압축을 푼 결과처럼 꾸민다.
    fn package(dir: &Path, files: &[&str], exe: &str) -> Package {
        for file in files {
            write(&dir.join(file), "새것");
        }
        Package {
            dir: dir.into(),
            exe: exe.into(),
            items: files.iter().map(PathBuf::from).collect(),
        }
    }

    #[test]
    fn 설정은_지키고_옛_파일은_남기지_않는다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        let app = temp.path().join("app");
        for file in ["a.exe", "a.ini", r"plugins\mine.js", "사용자.txt"] {
            write(&app.join(file), "옛것");
        }
        let target = target(app.join("a.exe"), Source::Github, &["*.ini", "plugins"]);
        let files = [
            "a.exe",
            "a.ini",
            r"plugins\mine.js",
            r"plugins\new.js",
            r"lang\ko.txt",
        ];
        let package = package(&temp.path().join("new"), &files, "a.exe");
        let done = put(&store, &target, &release(), &package).unwrap();
        assert!(done.renamed.is_none() && done.installed.version == "v2");
        assert_eq!(read(app.join("a.exe")), "새것");
        assert_eq!(read(app.join("a.ini")), "옛것");
        assert_eq!(read(app.join(r"plugins\mine.js")), "옛것");
        assert_eq!(read(app.join(r"plugins\new.js")), "새것");
        assert_eq!(read(app.join("사용자.txt")), "옛것");
        assert!(children(&working_all(&store)).unwrap().is_empty());
    }

    #[test]
    fn vscode는_자기_것만_바꾸고_사용자의_파일은_남긴다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        let app = temp.path().join("VSCode");
        const PRODUCT: &str = r"resources\app\product.json";
        for file in [
            "Code.exe",
            "ffmpeg.dll",
            r"locales\ko.pak",
            r"bin\code.cmd",
            r"bin\내 도구.cmd",
            r"aaaaaaa111\old.txt",
            r"data\settings.json",
            r"내 자료\메모.txt",
            "메모 100%.txt",
            r"다른 VSCode\Code.exe",
        ] {
            write(&app.join(file), "옛것");
        }
        // 옛 버전 폴더, 예전 구조의 resources, 사용자가 복사해 둔 VS Code.
        for place in ["aaaaaaa111", ".", "다른 VSCode"] {
            let text = r#"{"commit":"aaaaaaa111222"}"#;
            write(&app.join(place).join(PRODUCT), text);
        }
        // 대소문자를 다르게 등록해도 같은 파일이다.
        let target = target(app.join("code.exe"), Source::VsCode, &[]);
        let new = temp.path().join("new");
        let files = [
            "Code.exe",
            r"bin\code.cmd",
            r"bbbbbbb111\ffmpeg.dll",
            r"bbbbbbb111\locales\ko.pak",
            r"bbbbbbb111\resources\app\product.json",
        ];
        let package = package(&new, &files, "Code.exe");
        write(
            &new.join("bbbbbbb111").join(PRODUCT),
            r#"{"commit":"bbbbbbb111222"}"#,
        );
        let done = put(&store, &target, &release(), &package).unwrap();
        assert!(done.renamed.is_none());
        for gone in ["aaaaaaa111", "resources", "ffmpeg.dll", r"locales\ko.pak"] {
            assert!(!app.join(gone).exists(), "{gone}");
        }
        for file in ["Code.exe", r"bin\code.cmd", r"bbbbbbb111\ffmpeg.dll"] {
            assert_eq!(read(app.join(file)), "새것", "{file}");
        }
        for file in [
            r"bin\내 도구.cmd",
            r"data\settings.json",
            r"내 자료\메모.txt",
            "메모 100%.txt",
            r"다른 VSCode\Code.exe",
        ] {
            assert_eq!(read(app.join(file)), "옛것", "{file}");
        }
        assert!(blocks(&target, &app.join(r"BIN\code-tunnel.exe")));
        assert!(!blocks(&target, &app.join(r"data\x\y.exe")));
    }

    #[test]
    fn 연결_폴더로_등록한_vscode도_켜진_것을_안다() {
        let temp = tempfile::tempdir().unwrap();
        let real = exe::real_path(temp.path()).unwrap().join("VSCode-1.9");
        write(&real.join("Code.exe"), "옛것");
        let link = temp.path().join("연결");
        let made = Command::new("cmd")
            .args(["/c", "mklink", "/J"])
            .args([&link, &real])
            .output()
            .unwrap();
        assert!(made.status.success());
        let target = target(link.join("Code.exe"), Source::VsCode, &[]);
        assert!(blocks(&target, &real.join("Code.exe")));
        assert!(!blocks(&target, &real.join(r"data\x.exe")));
    }

    #[test]
    fn 이상한_id도_작업_폴더_밖을_가리키지_않는다() {
        for (id, name) in [
            ("..", "app-%2e%2e"),
            ("", "app-"),
            ("con", "app-con"),
            (r"a\b", "app-a%5cb"),
            ("모두의-프린터", "app-모두의-프린터"),
        ] {
            assert_eq!(folder_name(id), name);
        }
    }

    #[test]
    fn 같은_묶음의_exe가_켜져_있으면_찾는다() {
        let own = std::env::current_exe().unwrap();
        let name = PathBuf::from(own.file_name().unwrap());
        let dir = own.parent().unwrap();
        assert!(running_item(dir, &["없는 것.exe".into(), name]).is_some());
        assert!(running_item(dir, &["없는 것.exe".into(), "a.dll".into()]).is_none());
    }

    #[test]
    fn 따로_켜진_도우미가_있으면_바꾸지_않는다() {
        let temp = tempfile::tempdir().unwrap();
        let path = |name: &str| temp.path().join(name);
        for name in ["a.exe", "b.exe", "c.exe"] {
            write(&path(name), "옛것");
        }
        let mut target = target(path("a.exe"), Source::Github, &[]);
        target.spec.helpers = vec!["b.exe".into()];
        assert!(blocks(&target, &path("a.exe")));
        assert!(blocks(&target, &path("b.exe")));
        assert!(!blocks(&target, &path("c.exe")));
    }

    #[test]
    fn 이름에_버전이_있으면_새_이름으로_바꾼다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        // 파일 하나짜리 앱은 이 프로그램과 같은 폴더에 있어도 된다.
        write(&temp.path().join("App_1.0.exe"), "옛것");
        let target = target(temp.path().join("App_1.0.exe"), Source::Github, &[]);
        let dir = temp.path().join("new");
        let package = package(&dir, &["App_2.0.exe"], "App_2.0.exe");
        let done = put(&store, &target, &release(), &package).unwrap();
        let renamed = done.renamed.unwrap();
        assert_eq!(renamed, temp.path().join("App_2.0.exe"));
        assert!(!target.exe.exists());
    }

    #[test]
    fn 도중에_멈추면_처음_상태로_돌아간다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        let (app, new) = (temp.path().join("app"), temp.path().join("new"));
        write(&app.join("a.exe"), "옛것");
        write(&app.join("b.dll"), "옛것");
        write(&new.join("a.exe"), "새것");
        let old = working(&store, "a");
        let mut undo = Undo {
            dir: app.clone(),
            from: new.clone(),
            placed: vec!["a.exe".into(), "없는 파일".into()],
            moved: vec!["a.exe".into(), "b.dll".into()],
        };
        assert!(swap(&old, &undo).is_err());
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert_eq!(read(new.join("a.exe")), "새것");

        let download = incoming(&store).join("app-a").join("download");
        let own = incoming(&store).join("self").join("download");
        write(&download, "받던 것");
        write(&own, "이 프로그램의 새 버전");
        write(&old.join(UNDO), "깨진 기록");
        assert_eq!(recover_all(&store).len(), 1);
        assert!(download.exists());
        clear(&old).unwrap();

        // 새 a.exe까지 넣고 b.dll은 옮기기 전에 PC가 꺼진 상태.
        undo.placed.pop();
        swap(&old, &undo).unwrap();
        fs::rename(old.join("b.dll"), app.join("b.dll")).unwrap();
        assert_eq!(read(app.join("a.exe")), "새것");
        assert!(recover_all(&store).is_empty());
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert_eq!(read(app.join("b.dll")), "옛것");
        assert!(!old.exists() && !download.exists() && own.exists());

        // 다 바꾸고 옛 파일을 지우기 전에 꺼진 상태와, 예전에 보관한 이전 버전.
        write(&old.join("a.exe"), "더 옛것");
        write(&working_all(&store).join("a").join("undo.json"), "{}");
        assert!(recover_all(&store).is_empty());
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert!(children(&working_all(&store)).unwrap().is_empty());
    }

    #[test]
    fn 묶음에서_앱_폴더를_찾고_밖을_가리키면_거부한다() {
        use std::io::Write;
        let temp = tempfile::tempdir().unwrap();
        let target = target(temp.path().join("a.exe"), Source::Github, &[]);
        let make = |names: &[&str]| {
            let path = temp.path().join("download");
            let mut zip = zip::ZipWriter::new(fs::File::create(&path).unwrap());
            for name in names {
                let options = zip::write::SimpleFileOptions::default();
                zip.start_file(*name, options).unwrap();
                zip.write_all("새것".as_bytes()).unwrap();
            }
            zip.finish().unwrap();
            path
        };
        let open = |names: &[&str], work: &str| {
            let work = temp.path().join(work);
            fs::create_dir_all(&work).unwrap();
            Package::open(&make(names), "x.zip", &work, &target, &mut || true)
        };
        let package = open(&["A-2.0/A.exe", "A-2.0/lang/ko.txt"], "1").unwrap();
        assert!(package.dir.ends_with("A-2.0"));
        assert!(package.items.contains(&PathBuf::from(r"lang\ko.txt")));
        assert!(open(&["b.exe"], "2").is_err());
        assert!(open(&["a.exe", "../밖.txt"], "3").is_err());
        assert!(!temp.path().join("밖.txt").exists());

        // 압축을 푸는 도중에 중지한다.
        let (work, mut left) = (temp.path().join("4"), 2);
        fs::create_dir_all(&work).unwrap();
        let file = make(&["1.txt", "2.txt", "a.exe"]);
        let mut go = || {
            left -= 1;
            left > 0
        };
        let stopped = Package::open(&file, "x.zip", &work, &target, &mut go);
        assert_eq!(stopped.err().unwrap().to_string(), STOPPED);
        assert!(!work.join(r"new\a.exe").exists());
        let stopped = Package::open(&file, "x.7z", &work, &target, &mut || false);
        assert_eq!(stopped.err().unwrap().to_string(), STOPPED);
    }
}
