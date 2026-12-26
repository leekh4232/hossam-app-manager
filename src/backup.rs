//! 앱 폴더 통째로 백업하고 되살리기.
//!
//! exe 백업은 이 프로그램의 exe 뒤에 ZIP을 이어 붙인 파일이다. 실행하면 자기 뒤의
//! ZIP을 알아보고 압축을 푼다. ZIP의 목차는 파일 끝에 있어 압축 프로그램으로도 열린다.

use std::{
    ffi::OsString,
    fs::{self, File, FileTimes, OpenOptions},
    io::{self, BufReader, BufWriter, Read, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use anyhow::{Context, Result, bail, ensure};
use windows::Win32::{
    Foundation::FILETIME,
    Storage::FileSystem::{FileTimeToLocalFileTime, LocalFileTimeToFileTime},
    System::{
        SystemInformation::GetLocalTime,
        WindowsProgramming::{DosDateTimeToFileTime, FileTimeToDosDateTime},
    },
};
use zip::{DateTime, ZipArchive, ZipWriter, write::SimpleFileOptions};

use crate::{
    exe::same_path,
    install::retry,
    paths,
    store::{BACKUP_DIR, DATA_DIR},
};

/// ZIP 주석의 시작. 뒤에 원래 폴더 이름이 붙는다. 이 표시로 백업 exe인지 구분한다.
const MARK: &str = "HossamAppManager backup:";
/// 이보다 크면 Windows가 exe로 실행하지 못할 수 있다.
pub const MAX_EXE_SIZE: u64 = (1 << 31) - 1;
const BUFFER: usize = 1 << 20;

pub struct Options {
    /// 백업할 폴더.
    pub source: PathBuf,
    pub output: PathBuf,
    /// exe 백업이면 앞에 붙일 프로그램. ZIP 백업이면 `None`.
    pub stub: Option<PathBuf>,
    /// 통째로 뺄 파일과 폴더(`source` 기준 상대 경로).
    pub exclude: Vec<String>,
    /// 내용만 빼고 빈 폴더로 남길 폴더. VS Code는 `data` 폴더가 있어야 휴대용으로 동작한다.
    pub empty: Vec<String>,
}

impl Options {
    /// 기본으로 뺄 것을 채운다. `exe`를 주면 실행하면 풀리는 백업이 된다.
    pub fn standard(source: &Path, output: PathBuf, exe: Option<&Path>) -> Self {
        Self {
            source: source.into(),
            output,
            stub: exe.map(Into::into),
            exclude: default_exclude(),
            empty: vec![VSCODE_DATA_DIR.into()],
        }
    }

    /// 뺄 파일이나 폴더. `source` 기준의 상대 경로와 절대 경로를 모두 받는다.
    pub fn exclude(&mut self, path: &str) -> Result<()> {
        let full = paths::normalize(&self.source.join(path));
        let rest = paths::strip_prefix_ignore_case(&full, &paths::normalize(&self.source));
        let rest = rest.filter(|rest| !rest.as_os_str().is_empty());
        let rest = rest.with_context(|| format!("백업할 폴더 안의 경로가 아닙니다: {path}"))?;
        self.exclude.push(rest.display().to_string());
        Ok(())
    }

    pub fn include_ssh(&mut self) {
        self.exclude.retain(|name| name != SSH_DIR);
    }

    pub fn include_vscode_data(&mut self) {
        self.empty.clear();
    }
}

/// 폴더 안 파일 크기의 합. 읽지 못한 것은 세지 않는다.
pub fn folder_size(dir: &Path) -> u64 {
    let Ok(children) = fs::read_dir(dir) else {
        return 0;
    };
    children
        .flatten()
        .map(|child| match child.file_type() {
            Ok(kind) if kind.is_dir() => folder_size(&child.path()),
            Ok(kind) if kind.is_file() => child.metadata().map_or(0, |data| data.len()),
            _ => 0,
        })
        .sum()
}

/// 개인 키를 실수로 배포하지 않도록 기본으로 뺀다.
pub const SSH_DIR: &str = ".ssh";
pub const VSCODE_DATA_DIR: &str = "VSCode/data";

fn default_exclude() -> Vec<String> {
    vec![
        SSH_DIR.into(),
        format!("{DATA_DIR}/{BACKUP_DIR}"),
        // 내려받는 중인 새 버전.
        format!("{DATA_DIR}/update"),
    ]
}

/// `앱폴더이름_yymmdd.exe`
pub fn default_file_name(source: &Path, extension: &str) -> String {
    // SAFETY: 인자가 없고 값만 돌려준다.
    let now = unsafe { GetLocalTime() };
    format!(
        "{}_{:02}{:02}{:02}.{extension}",
        folder_name(source),
        now.wYear % 100,
        now.wMonth,
        now.wDay
    )
}

pub struct Progress<'a> {
    pub done: u64,
    pub total: u64,
    pub name: &'a str,
}

/// 진행 상황을 받는 함수. `false`를 돌려주면 취소한다.
pub type OnProgress<'a> = &'a mut dyn FnMut(Progress) -> bool;

#[derive(Debug, Default)]
pub struct Report {
    pub files: usize,
    pub bytes: u64,
    /// 결과 파일의 크기. 압축을 풀 때는 0이다.
    pub output_size: u64,
    /// 처리하지 못한 파일과 이유.
    pub failed: Vec<String>,
}

pub fn create(options: &Options, progress: OnProgress) -> Result<Report> {
    ensure!(
        options.source.is_dir(),
        "백업할 폴더가 없습니다: {}",
        options.source.display()
    );
    let mut partial = OsString::from(&options.output);
    partial.push(".partial");
    let partial = PathBuf::from(partial);

    if let Some(parent) = options.output.parent() {
        fs::create_dir_all(parent)?;
    }
    // 다 만든 뒤에 이름을 바꾼다. 실패하거나 취소해도 이전 백업은 그대로다.
    let result = write_backup(options, &partial, progress).and_then(|mut report| {
        report.output_size = fs::metadata(&partial)?.len();
        retry(|| fs::rename(&partial, &options.output))
            .with_context(|| format!("{}을(를) 만들지 못했습니다", options.output.display()))?;
        Ok(report)
    });
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

fn write_backup(options: &Options, partial: &Path, progress: OnProgress) -> Result<Report> {
    let mut report = Report::default();
    let mut entries = Vec::new();
    Walker {
        options,
        skip: [partial, &options.output],
        entries: &mut entries,
        failed: &mut report.failed,
    }
    .walk(&options.source, "")?;
    let total = entries.iter().map(|entry| entry.size).sum();

    let mut file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(true)
        .open(partial)
        .with_context(|| format!("{}을(를) 만들지 못했습니다", partial.display()))?;
    if let Some(stub) = &options.stub {
        let mut stub = File::open(stub).context("백업 exe에 넣을 프로그램을 읽지 못했습니다")?;
        io::copy(&mut stub, &mut file)?;
    }

    let mut zip = ZipWriter::new(BufWriter::with_capacity(BUFFER, file));
    zip.set_comment(format!("{MARK}{}", folder_name(&options.source)))?;

    let mut buffer = vec![0; BUFFER];
    let mut done = 0;
    let mut written = 0;
    for entry in &entries {
        if !progress(Progress {
            done,
            total,
            name: &entry.name,
        }) {
            bail!("취소했습니다");
        }
        let options = SimpleFileOptions::default()
            .last_modified_time(entry.modified)
            // 복사하는 동안 파일이 커질 수 있어 한계인 4GB보다 일찍 64비트 형식을 쓴다.
            .large_file(entry.size > 3 << 30);
        if entry.directory {
            zip.add_directory(&entry.name, options)?;
            written += 1;
            continue;
        }

        let mut source = match File::open(&entry.path) {
            Ok(file) => file,
            Err(error) => {
                report.failed.push(format!("{} ({error})", entry.name));
                done += entry.size;
                continue;
            }
        };
        zip.start_file(&entry.name, options)?;
        let mut size = 0;
        let read_error = loop {
            match source.read(&mut buffer) {
                Ok(0) => break None,
                Ok(count) => {
                    zip.write_all(&buffer[..count])?;
                    size += count as u64;
                    let now = Progress {
                        done: done + size.min(entry.size),
                        total,
                        name: &entry.name,
                    };
                    if !progress(now) {
                        bail!("취소했습니다");
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => break Some(error),
            }
        };
        done += entry.size;
        match read_error {
            // 앞부분만 든 파일을 정상 백업처럼 남기지 않는다.
            Some(error) => {
                zip.abort_file()?;
                report.failed.push(format!("{} ({error})", entry.name));
            }
            None => {
                report.files += 1;
                report.bytes += size;
                written += 1;
            }
        }
    }

    let file = zip
        .finish()?
        .into_inner()
        .map_err(io::IntoInnerError::into_error)?;
    file.sync_all()?;
    drop(file);

    let archive = ZipArchive::new(BufReader::new(File::open(partial)?))
        .context("만든 백업을 다시 열지 못했습니다")?;
    ensure!(
        archive.len() == written,
        "만든 백업의 파일 수가 맞지 않습니다"
    );
    Ok(report)
}

struct Entry {
    path: PathBuf,
    /// ZIP 안의 이름. 구분 기호는 `/`다.
    name: String,
    directory: bool,
    size: u64,
    modified: DateTime,
}

struct Walker<'a> {
    options: &'a Options,
    skip: [&'a Path; 2],
    entries: &'a mut Vec<Entry>,
    failed: &'a mut Vec<String>,
}

impl Walker<'_> {
    fn walk(&mut self, dir: &Path, prefix: &str) -> Result<()> {
        let mut children = fs::read_dir(dir)?.collect::<io::Result<Vec<_>>>()?;
        children.sort_by_key(|child| child.file_name());

        for child in children {
            let path = child.path();
            let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
                self.failed
                    .push(format!("{} (이름을 읽을 수 없음)", path.display()));
                continue;
            };
            let name = format!("{prefix}{file_name}");
            let skip = self.skip.iter().any(|skip| same_path(skip, &path));
            if skip || matches_any(&self.options.exclude, &name) {
                continue;
            }
            let (kind, metadata) = match child
                .file_type()
                .and_then(|kind| Ok((kind, child.metadata()?)))
            {
                Ok(found) => found,
                Err(error) => {
                    self.failed.push(format!("{name} ({error})"));
                    continue;
                }
            };
            // 링크를 따라가면 폴더 밖의 파일이 들어오거나 끝없이 돌 수 있다.
            if kind.is_symlink() {
                self.failed.push(format!("{name} (링크는 백업하지 않음)"));
                continue;
            }
            if !kind.is_dir() {
                self.entries.push(Entry {
                    modified: zip_time(&metadata),
                    path,
                    name,
                    directory: false,
                    size: metadata.len(),
                });
                continue;
            }
            if !matches_any(&self.options.empty, &name) {
                let count = self.entries.len();
                let failures = self.failed.len();
                if let Err(error) = self.walk(&path, &format!("{name}/")) {
                    self.failed.push(format!("{name} ({error})"));
                }
                if self.entries.len() > count || self.failed.len() > failures {
                    continue;
                }
            }
            // 파일이 있는 폴더는 풀 때 저절로 생기므로 빈 폴더만 따로 적는다.
            self.entries.push(Entry {
                modified: zip_time(&metadata),
                path,
                name,
                directory: true,
                size: 0,
            });
        }
        Ok(())
    }
}

/// 파일 끝에 붙은 백업이 있으면 원래 폴더 이름을 돌려준다.
pub fn embedded_folder_name(exe: &Path) -> Option<String> {
    const EOCD_SIZE: usize = 22;
    let mut file = File::open(exe).ok()?;
    let length = file.metadata().ok()?.len();
    file.seek(SeekFrom::Start(length.saturating_sub(2048)))
        .ok()?;
    let mut tail = Vec::new();
    file.read_to_end(&mut tail).ok()?;

    let mark = MARK.as_bytes();
    let at = tail.windows(mark.len()).rposition(|part| part == mark)?;
    // 목차 끝 표시 바로 뒤, 파일의 맨 끝까지가 주석이어야 진짜 백업이다.
    let footer = &tail[at.checked_sub(EOCD_SIZE)?..at];
    let comment_length = usize::from(u16::from_le_bytes([footer[20], footer[21]]));
    if !footer.starts_with(b"PK\x05\x06") || comment_length != tail.len() - at {
        return None;
    }
    String::from_utf8(tail[at + mark.len()..].to_vec()).ok()
}

/// 백업을 `target`에 푼다. 같은 이름의 파일은 덮어쓰고, 다른 파일은 건드리지 않는다.
pub fn extract(archive: &Path, target: &Path, progress: OnProgress) -> Result<Report> {
    let mut zip = ZipArchive::new(BufReader::with_capacity(BUFFER, File::open(archive)?))
        .context("백업 내용을 읽지 못했습니다")?;
    fs::create_dir_all(target)
        .with_context(|| format!("{} 폴더를 만들지 못했습니다", target.display()))?;

    let mut total = 0;
    for index in 0..zip.len() {
        total += zip.by_index_raw(index)?.size();
    }

    let mut report = Report::default();
    let mut done = 0;
    for index in 0..zip.len() {
        let mut entry = match zip.by_index(index) {
            Ok(entry) => entry,
            Err(error) => {
                report.failed.push(format!("{index}번째 항목 ({error})"));
                continue;
            }
        };
        let name = entry
            .name()
            .map_or_else(|_| format!("{index}번째 항목"), |name| name.into_owned());
        let size = entry.size();
        let mut cancelled = false;
        let result = extract_entry(&mut entry, target, &mut |written| {
            let now = Progress {
                done: done + written,
                total,
                name: &name,
            };
            cancelled = !progress(now);
            !cancelled
        });
        if cancelled {
            bail!("취소했습니다. 이미 푼 파일은 그대로 남아 있습니다");
        }
        done += size;
        match result {
            Ok(true) => {
                report.files += 1;
                report.bytes += size;
            }
            Ok(false) => {}
            Err(error) => report.failed.push(format!("{name} ({error:#})")),
        }
    }
    Ok(report)
}

/// 파일을 풀었으면 `true`, 폴더를 만들었으면 `false`.
fn extract_entry<R: Read>(
    entry: &mut zip::read::ZipFile<R>,
    target: &Path,
    on_write: &mut dyn FnMut(u64) -> bool,
) -> Result<bool> {
    // `..`이나 드라이브 이름으로 대상 폴더 밖에 쓰는 것을 막는다. `:`은 숨은 스트림에 쓸 수 있다.
    let relative = entry
        .enclosed_name()
        .filter(|path| !path.as_os_str().is_empty() && !path.to_string_lossy().contains(':'))
        .context("잘못된 경로")?;
    let path = target.join(relative);
    if entry.is_dir() {
        fs::create_dir_all(&path)?;
        return Ok(false);
    }
    fs::create_dir_all(path.parent().context("잘못된 경로")?)?;

    // 옆에 다 푼 뒤 바꿔 끼운다. 도중에 실패해도 기존 파일이 잘리지 않는다.
    let mut temp = OsString::from(&path);
    temp.push(".ham-partial");
    let temp = PathBuf::from(temp);
    let modified = entry.last_modified().and_then(system_time);
    let mut write = || -> Result<()> {
        let mut file = File::create(&temp)?;
        let mut buffer = vec![0; BUFFER];
        let mut written = 0;
        loop {
            let count = entry.read(&mut buffer)?;
            if count == 0 {
                break;
            }
            file.write_all(&buffer[..count])?;
            written += count as u64;
            ensure!(on_write(written), "취소");
        }
        if let Some(modified) = modified {
            file.set_times(FileTimes::new().set_modified(modified))?;
        }
        drop(file);
        clear_readonly(&path)?;
        fs::rename(&temp, &path)?;
        Ok(())
    };
    let result = write();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result.map(|()| true)
}

fn clear_readonly(path: &Path) -> io::Result<()> {
    let Ok(metadata) = fs::metadata(path) else {
        return Ok(());
    };
    let mut permissions = metadata.permissions();
    if permissions.readonly() {
        // Windows에서는 읽기 전용 속성만 지운다. 다른 사용자의 권한은 바뀌지 않는다.
        #[allow(clippy::permissions_set_readonly_false)]
        permissions.set_readonly(false);
        fs::set_permissions(path, permissions)?;
    }
    Ok(())
}

fn folder_name(source: &Path) -> String {
    source.file_name().map_or_else(
        || "backup".into(),
        |name| name.to_string_lossy().into_owned(),
    )
}

fn matches_any(list: &[String], name: &str) -> bool {
    let name = name.to_lowercase();
    list.iter()
        .any(|item| item.replace('\\', "/").trim_matches('/').to_lowercase() == name)
}

/// 1601년부터 UNIX 기준 시각까지의 간격.
const EPOCH_GAP: Duration = Duration::from_secs(11_644_473_600);

/// ZIP은 시간대 없이 현지 시각을 2초 단위로 저장한다.
fn zip_time(metadata: &fs::Metadata) -> DateTime {
    let convert = || {
        let since = metadata.modified().ok()?.duration_since(UNIX_EPOCH).ok()? + EPOCH_GAP;
        let ticks = u64::try_from(since.as_nanos() / 100).ok()?;
        let utc = FILETIME {
            dwLowDateTime: ticks as u32,
            dwHighDateTime: (ticks >> 32) as u32,
        };
        let mut local = FILETIME::default();
        let (mut date, mut time) = (0, 0);
        // SAFETY: 모든 포인터가 이 함수의 지역 변수를 가리킨다.
        unsafe {
            FileTimeToLocalFileTime(&utc, &mut local).ok()?;
            FileTimeToDosDateTime(&local, &mut date, &mut time).ok()?;
        }
        DateTime::try_from_msdos(date, time).ok()
    };
    convert().unwrap_or_default()
}

fn system_time(value: DateTime) -> Option<SystemTime> {
    let (mut local, mut utc) = (FILETIME::default(), FILETIME::default());
    // SAFETY: 모든 포인터가 이 함수의 지역 변수를 가리킨다.
    unsafe {
        DosDateTimeToFileTime(value.datepart(), value.timepart(), &mut local).ok()?;
        LocalFileTimeToFileTime(&local, &mut utc).ok()?;
    }
    let ticks = u64::from(utc.dwHighDateTime) << 32 | u64::from(utc.dwLowDateTime);
    let since = Duration::from_micros(ticks / 10).checked_sub(EPOCH_GAP)?;
    UNIX_EPOCH.checked_add(since)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn put(root: &Path, name: &str, text: &str) {
        let path = root.join(name);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, text).unwrap();
    }

    fn sample(root: &Path) -> PathBuf {
        let source = root.join("내 앱");
        put(&source, "HossamAppManager.exe", "MZ 프로그램");
        put(&source, "모두의 프린터/a.txt", "가나다");
        put(&source, ".ssh/id_ed25519", "비밀");
        put(&source, "VSCode/Code.exe", "code");
        put(&source, "VSCode/data/user.json", "설정");
        fs::create_dir_all(source.join("빈 폴더")).unwrap();
        source
    }

    fn options(root: &Path, source: &Path) -> Options {
        Options {
            source: source.into(),
            output: root.join("out/백업.exe"),
            stub: Some(source.join("HossamAppManager.exe")),
            exclude: default_exclude(),
            empty: vec![VSCODE_DATA_DIR.into()],
        }
    }

    #[test]
    fn 백업을_만들고_되살린다() {
        let root = tempfile::tempdir().unwrap();
        let source = sample(root.path());
        let old = UNIX_EPOCH + Duration::from_secs(1_600_000_000);
        let file = OpenOptions::new()
            .write(true)
            .open(source.join("모두의 프린터/a.txt"))
            .unwrap();
        file.set_modified(old).unwrap();
        drop(file);

        let options = options(root.path(), &source);
        let report = create(&options, &mut |_| true).unwrap();
        assert!(report.failed.is_empty(), "{:?}", report.failed);
        assert_eq!(report.files, 3);
        assert_eq!(
            embedded_folder_name(&options.output).as_deref(),
            Some("내 앱")
        );
        assert_eq!(
            embedded_folder_name(&source.join("HossamAppManager.exe")),
            None
        );

        // 대상에만 있는 파일은 남고, 읽기 전용 파일도 덮어쓴다.
        let target = root.path().join("복원");
        put(&target, "기존.txt", "그대로");
        put(&target, "VSCode/Code.exe", "옛 버전");
        let locked = target.join("VSCode/Code.exe");
        let mut permissions = fs::metadata(&locked).unwrap().permissions();
        permissions.set_readonly(true);
        fs::set_permissions(&locked, permissions).unwrap();

        let restored = extract(&options.output, &target, &mut |_| true).unwrap();
        assert!(restored.failed.is_empty(), "{:?}", restored.failed);
        let read = |name: &str| fs::read_to_string(target.join(name)).unwrap();
        assert_eq!(read("모두의 프린터/a.txt"), "가나다");
        assert_eq!(read("VSCode/Code.exe"), "code");
        assert_eq!(read("기존.txt"), "그대로");
        assert!(target.join("빈 폴더").is_dir());
        assert!(target.join("VSCode/data").is_dir());
        assert!(!target.join("VSCode/data/user.json").exists());
        assert!(!target.join(".ssh").exists());
        assert_eq!(
            fs::metadata(target.join("모두의 프린터/a.txt"))
                .unwrap()
                .modified()
                .unwrap(),
            old
        );
    }

    #[test]
    fn 읽다가_실패한_파일은_백업에_남기지_않는다() {
        let root = tempfile::tempdir().unwrap();
        let source = sample(root.path());
        // 열 수는 있지만 읽을 수는 없는 상태를 만든다.
        let locked = OpenOptions::new()
            .read(true)
            .write(true)
            .open(source.join("VSCode/Code.exe"))
            .unwrap();
        locked.lock().unwrap();

        let options = options(root.path(), &source);
        let report = create(&options, &mut |_| true).unwrap();
        assert_eq!(report.failed.len(), 1, "{:?}", report.failed);
        assert!(report.failed[0].starts_with("VSCode/Code.exe"));
        let target = root.path().join("복원");
        assert!(
            extract(&options.output, &target, &mut |_| true)
                .unwrap()
                .failed
                .is_empty()
        );
        assert!(!target.join("VSCode/Code.exe").exists());
        assert!(target.join("모두의 프린터/a.txt").exists());
    }

    #[test]
    fn 취소하면_이전_백업이_그대로_남는다() {
        let root = tempfile::tempdir().unwrap();
        let source = sample(root.path());
        let options = options(root.path(), &source);
        put(root.path(), "out/백업.exe", "이전 백업");
        assert!(create(&options, &mut |_| false).is_err());
        assert_eq!(fs::read_to_string(&options.output).unwrap(), "이전 백업");
        assert_eq!(fs::read_dir(root.path().join("out")).unwrap().count(), 1);
    }

    #[test]
    fn 뺄_것을_어떻게_적어도_알아듣는다() {
        let root = tempfile::tempdir().unwrap();
        let source = sample(root.path());
        put(&source, "이전 백업.EXE", "이전 백업");
        let mut options = options(root.path(), &source);
        // 결과 파일의 대소문자를 다르게 골라도 이전 백업을 넣지 않는다.
        options.output = source.join("이전 백업.exe");
        let printer = source.join("모두의 프린터").display().to_string();
        options.exclude(&printer.to_uppercase()).unwrap();
        options.exclude(r".\VSCode\").unwrap();
        for outside in [r"..\밖", ".", r"Z:\다른 곳"] {
            assert!(options.exclude(outside).is_err(), "{outside}");
        }
        let report = create(&options, &mut |_| true).unwrap();
        let target = root.path().join("복원");
        extract(&options.output, &target, &mut |_| true).unwrap();
        assert_eq!(report.files, 1);
        assert!(target.join("HossamAppManager.exe").exists());
    }

    #[test]
    fn 대상_폴더_밖에는_쓰지_않는다() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("나쁜.zip");
        let mut zip = ZipWriter::new(File::create(&path).unwrap());
        for name in ["../밖.txt", "C:/밖.txt", "정상.txt:숨김", "정상.txt"] {
            zip.start_file(name, SimpleFileOptions::default()).unwrap();
            zip.write_all(b"x").unwrap();
        }
        zip.finish().unwrap();
        let target = root.path().join("안");
        let report = extract(&path, &target, &mut |_| true).unwrap();
        assert!(target.join("정상.txt").exists());
        assert!(!root.path().join("밖.txt").exists());
        assert!(!Path::new("C:/밖.txt").exists());
        let inside: Vec<_> = fs::read_dir(&target)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        println!("{inside:?} {:?}", report.failed);
        assert!(report.failed.iter().any(|line| line.contains("숨김")));
    }
}
