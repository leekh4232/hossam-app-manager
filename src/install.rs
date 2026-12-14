//! 새 버전을 받아 확인하고 바꿔 끼운다. 바꾼 파일은 되돌릴 수 있게 한 벌 남긴다.

use std::{
    collections::HashSet,
    fs, io,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::Command,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use zip::ZipArchive;

use crate::{
    exe,
    model::{Installed, Release, Source},
    net,
    store::{BACKUP_DIR, Store},
    update::{Target, glob},
};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const UNDO: &str = "undo.json";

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

/// 파일을 바꾸기 전에 적어 두는 기록. 도중에 꺼져도, 나중에 되돌릴 때도 이것을 본다.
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
    installed: Option<Installed>,
    /// 이름이 바뀌기 전의 exe.
    exe: PathBuf,
}

fn kept_all(store: &Store) -> PathBuf {
    store.data_dir().join(BACKUP_DIR).join("apps")
}

fn kept(store: &Store, id: &str) -> PathBuf {
    kept_all(store).join(id)
}

/// 바꾸는 동안 옛 파일을 두는 곳. id에는 점이 들어가지 않아 이름이 겹치지 않는다.
fn working(store: &Store, id: &str) -> PathBuf {
    kept_all(store).join(format!("{id}.working"))
}

/// 도중에 끊긴 작업을 처음 상태로 돌린다. 프로그램을 켤 때 한 번 부른다.
pub fn recover_all(store: &Store) -> Vec<String> {
    let Ok(entries) = fs::read_dir(kept_all(store)) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().extension().is_some_and(|x| x == "working"))
        .filter_map(|entry| recover(&entry.path()).err())
        .map(|error| format!("{error:#}"))
        .collect()
}

pub fn can_revert(store: &Store, id: &str) -> bool {
    kept(store, id).join(UNDO).is_file()
}

/// 목록에서 지운 앱의 이전 버전을 버린다.
pub fn forget(store: &Store, id: &str) {
    let _ = clear(&kept(store, id));
}

/// VS Code는 버전마다 이름이 다른 폴더를 쓴다. 덮어쓰기만 하면 옛 폴더가 쌓이므로 통째로 바꾼다.
fn whole(target: &Target) -> bool {
    target.spec.source == Source::VsCode
}

/// 바꿀 파일을 쓰고 있는 프로그램인가.
pub fn blocks(target: &Target, running: &Path) -> bool {
    if !whole(target) {
        return same_path(running, &target.exe);
    }
    let Some(dir) = target.exe.parent() else {
        return false;
    };
    let flat = |path: &Path| PathBuf::from(path.to_string_lossy().to_lowercase());
    let Ok(rest) = flat(running).strip_prefix(flat(dir)).map(Path::to_path_buf) else {
        return false;
    };
    !rest.starts_with("data")
}

pub fn busy(target: &Target) -> bool {
    exe::running().iter().any(|(_, path)| blocks(target, path))
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.to_string_lossy().to_lowercase() == b.to_string_lossy().to_lowercase()
}

pub fn install(
    store: &Store,
    target: &Target,
    release: &Release,
    before: Option<&Installed>,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<Done> {
    if busy(target) {
        return Err(Busy.into());
    }
    recover(&working(store, &target.id))?;
    let work = store.data_dir().join("update").join(&target.id);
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
        let package = Package::open(&file, &release.file, &work, target)?;
        if signed && !exe::signed_by_microsoft(&package.dir.join(&package.exe)) {
            bail!("Microsoft의 디지털 서명을 확인하지 못했습니다. 설치하지 않았습니다.");
        }
        // 받는 동안 앱을 켰을 수 있다.
        if busy(target) {
            return Err(Busy.into());
        }
        put(store, target, release, before, &package)
    })();
    let _ = clear(&work);
    result
}

/// 풀어 놓은 새 버전.
struct Package {
    dir: PathBuf,
    /// `dir` 기준의 exe 이름.
    exe: PathBuf,
    /// 넣을 파일이나 폴더. `dir` 기준이다.
    items: Vec<PathBuf>,
}

impl Package {
    fn open(file: &Path, name: &str, work: &Path, target: &Target) -> Result<Self> {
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
            unzip(file, &dir)?;
        } else if lower.ends_with(".7z") {
            untar(file, &dir)?;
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
        let items = if whole(target) {
            children(&dir.join(&root))?
        } else {
            let inside = files
                .iter()
                .filter_map(|path| path.strip_prefix(&root).ok());
            inside.map(Path::to_path_buf).collect()
        };
        Ok(Self {
            exe: PathBuf::from(exe.file_name().unwrap_or(own)),
            dir: dir.join(root),
            items,
        })
    }
}

fn unzip(file: &Path, dir: &Path) -> Result<()> {
    let mut zip = ZipArchive::new(fs::File::open(file)?).context("압축 파일을 열지 못했습니다")?;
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
        io::copy(&mut entry, &mut fs::File::create(&path)?)?;
    }
    Ok(())
}

/// Windows에 든 tar.exe는 7z도 풀고, 폴더 밖을 가리키는 경로를 거부한다.
fn untar(file: &Path, dir: &Path) -> Result<()> {
    let windir = std::env::var_os("WINDIR").context("Windows 폴더를 알 수 없습니다")?;
    let output = Command::new(Path::new(&windir).join(r"System32\tar.exe"))
        .arg("-xf")
        .arg(file)
        .arg("-C")
        .arg(dir)
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("Windows의 tar.exe를 실행하지 못했습니다")?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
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

fn put(
    store: &Store,
    target: &Target,
    release: &Release,
    before: Option<&Installed>,
    package: &Package,
) -> Result<Done> {
    let dir = target.exe.parent().context("폴더가 없습니다")?;
    let own = PathBuf::from(target.exe.file_name().context("파일 이름이 없습니다")?);
    if package.items.len() > 1 && same_path(dir, store.base()) {
        bail!("여러 파일로 된 앱은 자기 폴더에 따로 있어야 업데이트할 수 있습니다.");
    }
    let placed: Vec<PathBuf> = package
        .items
        .iter()
        .filter(|item| !protected(target, item) || !dir.join(item).exists())
        .cloned()
        .collect();
    let mut moved: Vec<PathBuf> = if whole(target) {
        children(dir)?
    } else {
        placed.clone()
    };
    if package.exe != own {
        moved.push(own.clone());
    }
    moved.retain(|item| !(whole(target) && protected(target, item)) && dir.join(item).exists());

    let old = working(store, &target.id);
    let renamed = package.exe != own;
    swap(
        &old,
        &Undo {
            dir: dir.into(),
            from: package.dir.clone(),
            placed,
            moved,
            installed: before.cloned(),
            exe: own,
        },
    )?;
    let exe = dir.join(&package.exe);
    let finish = || -> Result<Installed> {
        let sha256 = net::hash_file(&exe).context("새 exe를 읽지 못했습니다")?;
        let kept = kept(store, &target.id);
        clear(&kept)?;
        shift(&old, &kept)?;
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

/// 사용자의 설정과 자료. 경로 전체나 맨 앞 폴더의 이름으로 비교한다.
fn protected(target: &Target, item: &Path) -> bool {
    let first = item.components().next().map(|x| x.as_os_str());
    let first = first.unwrap_or_default().to_string_lossy();
    if whole(target) {
        return first.eq_ignore_ascii_case("data");
    }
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
        // 기록을 쓰기 전이면 아직 아무것도 바꾸지 않았다.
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

/// 파일이나 폴더를 옮긴다. 백신이 방금 만든 파일을 잠깐 잡고 있을 수 있어 몇 번 더 해 본다.
pub(crate) fn shift(from: &Path, to: &Path) -> io::Result<()> {
    if let Some(parent) = to.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut tries = 0;
    loop {
        match fs::rename(from, to) {
            Err(error) if error.kind() == io::ErrorKind::CrossesDevices => {
                copy(from, to)?;
                return if from.is_dir() {
                    fs::remove_dir_all(from)
                } else {
                    fs::remove_file(from)
                };
            }
            Err(error) if error.kind() == io::ErrorKind::PermissionDenied && tries < 10 => {
                tries += 1;
                thread::sleep(Duration::from_millis(200));
            }
            result => return result,
        }
    }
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

/// 되돌린 뒤의 exe와 그때의 설치 기록을 돌려준다.
pub fn revert(store: &Store, target: &Target) -> Result<(PathBuf, Option<Installed>)> {
    if busy(target) {
        return Err(Busy.into());
    }
    let kept = kept(store, &target.id);
    let text = fs::read_to_string(kept.join(UNDO)).context("보관한 이전 버전이 없습니다")?;
    let undo: Undo = serde_json::from_str(&text)?;
    recover(&working(store, &target.id))?;
    let dir = target.exe.parent().context("폴더가 없습니다")?;
    let mut seen = HashSet::new();
    let mut out = undo.placed;
    out.extend(undo.moved.iter().cloned());
    out.retain(|item| dir.join(item).exists() && seen.insert(item.clone()));
    let trash = working(store, &target.id);
    swap(
        &trash,
        &Undo {
            dir: dir.into(),
            from: kept.clone(),
            placed: undo.moved,
            moved: out,
            installed: None,
            exe: undo.exe.clone(),
        },
    )?;
    // 기록부터 지운다. 여기서 꺼져도 되돌린 상태가 남는다.
    fs::remove_file(trash.join(UNDO))?;
    let _ = clear(&trash);
    let _ = clear(&kept);
    Ok((dir.join(undo.exe), undo.installed))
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
    fn package(dir: &Path, files: &[&str], exe: &str, whole: bool) -> Package {
        for file in files {
            write(&dir.join(file), "새것");
        }
        Package {
            dir: dir.into(),
            exe: exe.into(),
            items: if whole {
                children(dir).unwrap()
            } else {
                files.iter().map(PathBuf::from).collect()
            },
        }
    }

    #[test]
    fn 설정은_지키고_되돌릴_수_있다() {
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
        let package = package(&temp.path().join("new"), &files, "a.exe", false);
        let done = put(&store, &target, &release(), None, &package).unwrap();
        assert!(done.renamed.is_none() && done.installed.version == "v2");
        assert_eq!(read(app.join("a.exe")), "새것");
        assert_eq!(read(app.join("a.ini")), "옛것");
        assert_eq!(read(app.join(r"plugins\mine.js")), "옛것");
        assert_eq!(read(app.join(r"plugins\new.js")), "새것");

        assert!(can_revert(&store, "a"));
        revert(&store, &target).unwrap();
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert_eq!(read(app.join(r"lang\ko.txt")), "없음");
        assert_eq!(read(app.join("사용자.txt")), "옛것");
        assert!(!can_revert(&store, "a"));
    }

    #[test]
    fn 통째로_바꿔도_data는_남는다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        let app = temp.path().join("VSCode");
        for file in ["Code.exe", r"c1\old.txt", r"data\settings.json"] {
            write(&app.join(file), "옛것");
        }
        let target = target(app.join("Code.exe"), Source::VsCode, &[]);
        let files = ["Code.exe", r"c2\new.txt"];
        let package = package(&temp.path().join("new"), &files, "Code.exe", true);
        put(&store, &target, &release(), None, &package).unwrap();
        assert!(!app.join("c1").exists());
        assert_eq!(read(app.join(r"c2\new.txt")), "새것");
        assert_eq!(read(app.join(r"data\settings.json")), "옛것");
        assert!(blocks(&target, &app.join(r"BIN\code-tunnel.exe")));
        assert!(!blocks(&target, &app.join(r"data\x\y.exe")));

        revert(&store, &target).unwrap();
        assert_eq!(read(app.join(r"c1\old.txt")), "옛것");
        assert!(!app.join("c2").exists());
        assert_eq!(read(app.join(r"data\settings.json")), "옛것");
    }

    #[test]
    fn 이름에_버전이_있으면_새_이름으로_바꾼다() {
        let temp = tempfile::tempdir().unwrap();
        let store = Store::new(temp.path());
        // 파일 하나짜리 앱은 이 프로그램과 같은 폴더에 있어도 된다.
        write(&temp.path().join("App_1.0.exe"), "옛것");
        let target = target(temp.path().join("App_1.0.exe"), Source::Github, &[]);
        let dir = temp.path().join("new");
        let package = package(&dir, &["App_2.0.exe"], "App_2.0.exe", false);
        let done = put(&store, &target, &release(), None, &package).unwrap();
        let renamed = done.renamed.unwrap();
        assert_eq!(renamed, temp.path().join("App_2.0.exe"));
        assert!(!target.exe.exists());
        let target = Target {
            exe: renamed,
            ..target
        };
        assert_eq!(
            revert(&store, &target).unwrap().0,
            temp.path().join("App_1.0.exe")
        );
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
            installed: None,
            exe: "a.exe".into(),
        };
        assert!(swap(&old, &undo).is_err());
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert_eq!(read(new.join("a.exe")), "새것");

        // 새 a.exe까지 넣고 b.dll은 옮기기 전에 PC가 꺼진 상태.
        undo.placed.pop();
        swap(&old, &undo).unwrap();
        fs::rename(old.join("b.dll"), app.join("b.dll")).unwrap();
        assert_eq!(read(app.join("a.exe")), "새것");
        assert!(recover_all(&store).is_empty());
        assert_eq!(read(app.join("a.exe")), "옛것");
        assert_eq!(read(app.join("b.dll")), "옛것");
        assert!(!old.exists());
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
            Package::open(&make(names), "x.zip", &work, &target)
        };
        let package = open(&["A-2.0/A.exe", "A-2.0/lang/ko.txt"], "1").unwrap();
        assert!(package.dir.ends_with("A-2.0"));
        assert!(package.items.contains(&PathBuf::from(r"lang\ko.txt")));
        assert!(open(&["b.exe"], "2").is_err());
        assert!(open(&["a.exe", "../밖.txt"], "3").is_err());
        assert!(!temp.path().join("밖.txt").exists());
    }
}
