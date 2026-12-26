//! 폴더 안의 git 저장소를 찾고 상태를 읽는다. PC에 설치된 `git`을 부른다.

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};

const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// 안에 저장소가 있어도 사용자가 관리하는 것이 아닌 폴더.
const SKIP: [&str; 4] = ["node_modules", "venv", "__pycache__", "site-packages"];
/// 드라이브 전체를 등록해도 끝없이 찾지 않게 한다.
const DEPTH: usize = 5;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Repo {
    pub path: PathBuf,
    /// 찾기 시작한 폴더 기준의 이름.
    pub name: String,
    /// 아직 읽지 않았으면 `None`.
    pub status: Option<Result<Status, String>>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Status {
    /// 특정 커밋을 꺼내 둔 상태(분리된 HEAD)면 `None`.
    pub branch: Option<String>,
    /// 원격에 짝이 되는 브랜치가 있다.
    pub tracking: bool,
    /// 바뀐 파일의 개수. 새 파일도 센다.
    pub changes: usize,
    pub conflicts: usize,
    /// 아직 올리지 않은 커밋.
    pub ahead: usize,
    /// 아직 받지 않은 커밋. 마지막으로 원격을 확인한 때가 기준이다.
    pub behind: usize,
    /// 끝나지 않은 작업.
    pub unfinished: Option<&'static str>,
    /// 마지막 커밋의 시각(1970년부터의 초)과 제목.
    pub last: Option<(u64, String)>,
}

impl Status {
    /// 충돌했거나 끝내지 않은 작업이 있다. 더 건드리면 안 된다.
    pub fn broken(&self) -> bool {
        self.conflicts > 0 || self.unfinished.is_some()
    }

    /// 사용자가 손봐야 하는 이유. 없으면 `None`.
    pub fn problem(&self) -> Option<String> {
        if self.conflicts > 0 {
            return Some(format!("충돌 {}개", self.conflicts));
        }
        if let Some(text) = self.unfinished {
            return Some(text.into());
        }
        if self.branch.is_none() {
            return Some("분리된 HEAD".into());
        }
        (!self.tracking).then(|| "원격 브랜치 없음".into())
    }
}

/// 이름순으로 돌려준다. 저장소 안쪽과 숨김 폴더는 보지 않는다.
pub fn find(home: &Path) -> Vec<PathBuf> {
    fn walk(dir: &Path, depth: usize, found: &mut Vec<PathBuf>) {
        if dir.join(".git").exists() {
            found.push(dir.into());
            return;
        }
        if depth == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        // 링크는 폴더로 세지 않는다. 자기 위를 가리키는 링크에서 맴돌지 않는다.
        let mut dirs: Vec<PathBuf> = entries
            .flatten()
            .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_dir()))
            .filter(|entry| {
                let name = entry.file_name();
                let name = name.to_string_lossy();
                !name.starts_with('.') && !SKIP.contains(&&*name)
            })
            .map(|entry| entry.path())
            .collect();
        dirs.sort_by_key(|path| path.to_string_lossy().to_lowercase());
        for dir in dirs {
            walk(&dir, depth - 1, found);
        }
    }
    let mut found = Vec::new();
    walk(home, DEPTH, &mut found);
    found
}

/// 바로 아래에 저장소가 있는 폴더인가. 새로 추가하는 폴더에 저장소 표를 권할 때 본다.
pub fn has_repos(home: &Path) -> bool {
    let Ok(entries) = fs::read_dir(home) else {
        return false;
    };
    entries
        .flatten()
        .any(|entry| entry.path().join(".git").exists())
}

/// `home` 기준의 이름. `home` 자체면 폴더 이름.
pub fn name(home: &Path, path: &Path) -> String {
    match path.strip_prefix(home) {
        Ok(rest) if !rest.as_os_str().is_empty() => rest.display().to_string(),
        _ => path.file_name().map_or_else(
            || path.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        ),
    }
}

pub(crate) fn git(repo: &Path, args: &[&str]) -> Result<String> {
    let output = Command::new("git")
        // 다른 곳에서 커밋하는 중이면 방해하지 않게 잠그지 않고 읽는다.
        .args(["--no-optional-locks", "-c", "core.quotepath=false"])
        // 연결이 끊긴 채 1분이 지나면 포기한다.
        .args(["-c", "http.lowSpeedLimit=1", "-c", "http.lowSpeedTime=60"])
        .args(args)
        .current_dir(repo)
        // 비밀번호를 물으면서 멈춰 있지 않게 한다. 저장된 로그인 정보만 쓴다.
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GCM_INTERACTIVE", "never")
        // ssh는 물을 창을 띄우지 못하면 바로 실패한다. 없는 프로그램을 적지 않으면 Windows의 ssh는
        // 보이지 않는 콘솔에 묻고 끝없이 기다린다.
        .env("SSH_ASKPASS_REQUIRE", "force")
        .env("SSH_ASKPASS", r"C:\hossam-app-manager\no-askpass")
        .stdin(Stdio::null())
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .context("git을 실행하지 못했습니다. Git for Windows가 설치되어 있어야 합니다.")?;
    if !output.status.success() {
        bail!("{}", reason(&String::from_utf8_lossy(&output.stderr)));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// git이 남긴 여러 줄에서 실패한 이유를 고른다.
fn reason(text: &str) -> &str {
    if text.contains("[rejected]") {
        return "그사이 원격이 바뀌었습니다. 다시 동기화해 주세요";
    }
    if text.contains("terminal prompts disabled") || text.contains("Authentication failed") {
        return "로그인이 필요합니다. 터미널에서 git pull을 한 번 실행해 로그인해 주세요";
    }
    if text.contains("Host key verification failed") {
        return "처음 접속하는 서버입니다. 터미널에서 git fetch를 한 번 실행해 서버를 확인해 주세요";
    }
    if text.contains("Permission denied (") {
        return "SSH 키로 로그인하지 못했습니다. 터미널에서 git fetch를 한 번 실행해 확인해 주세요";
    }
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let marks = ["fatal:", "error:", "! ["];
    let marked = |line: &&str| marks.iter().any(|mark| line.starts_with(mark));
    let line = lines.clone().find(marked).or_else(|| lines.next());
    line.unwrap_or("git이 실패했습니다")
}

pub fn status(repo: &Path) -> Result<Status> {
    let args = [
        "status",
        "--porcelain=v2",
        "--branch",
        "-z",
        "--untracked-files=all",
    ];
    let mut status = parse(&git(repo, &args)?);
    status.unfinished = unfinished(repo);
    // 커밋이 하나도 없으면 실패한다.
    status.last = git(repo, &["log", "-1", "--format=%ct %s"])
        .ok()
        .and_then(|text| {
            let (time, subject) = text.trim_end().split_once(' ')?;
            Some((time.parse().ok()?, subject.into()))
        });
    Ok(status)
}

/// `git status --porcelain=v2 --branch -z`의 출력을 읽는다.
fn parse(text: &str) -> Status {
    let mut status = Status::default();
    let mut lines = text.split('\0');
    while let Some(line) = lines.next() {
        if let Some(name) = line.strip_prefix("# branch.head ") {
            status.branch = (name != "(detached)").then(|| name.into());
        } else if let Some(counts) = line.strip_prefix("# branch.ab ") {
            // 원격에 짝이 되는 브랜치가 실제로 있을 때만 나오는 줄이다.
            let mut counts = counts.split(' ').map(|x| x[1..].parse().unwrap_or(0));
            status.tracking = true;
            status.ahead = counts.next().unwrap_or(0);
            status.behind = counts.next().unwrap_or(0);
        } else {
            match line.as_bytes().first() {
                Some(b'1' | b'?') => status.changes += 1,
                Some(b'2') => {
                    status.changes += 1;
                    // 이름을 바꾼 파일은 옛 이름이 한 칸 더 나온다.
                    lines.next();
                }
                Some(b'u') => status.conflicts += 1,
                _ => {}
            }
        }
    }
    status
}

pub(crate) fn unfinished(repo: &Path) -> Option<&'static str> {
    let mut dir = repo.join(".git");
    // 서브모듈과 worktree에서는 실제 위치를 적은 파일이다.
    if dir.is_file() {
        let text = fs::read_to_string(&dir).ok()?;
        dir = repo.join(text.strip_prefix("gitdir:")?.trim());
    }
    [
        ("MERGE_HEAD", "병합하는 중"),
        ("rebase-merge", "리베이스하는 중"),
        ("rebase-apply", "리베이스하는 중"),
        ("CHERRY_PICK_HEAD", "체리픽하는 중"),
        ("REVERT_HEAD", "되돌리는 중"),
    ]
    .into_iter()
    .find(|(name, _)| dir.join(name).exists())
    .map(|(_, text)| text)
}

/// 원격의 새 커밋을 확인한다. 작업 중인 파일은 바꾸지 않는다.
pub fn fetch(repo: &Path) -> Result<()> {
    if git(repo, &["remote"])?.trim().is_empty() {
        return Ok(());
    }
    git(repo, &["fetch", "--quiet"]).map(|_| ())
}

/// 원격 저장소의 웹 페이지.
pub fn web_page(repo: &Path) -> Result<String> {
    let url = git(repo, &["remote", "get-url", "origin"]).context("원격 저장소가 없습니다.")?;
    to_web(url.trim()).with_context(|| format!("웹 페이지를 알 수 없는 주소입니다: {}", url.trim()))
}

fn to_web(url: &str) -> Option<String> {
    let rest = if let Some(rest) = url.strip_prefix("https://") {
        // 주소에 든 로그인 정보를 브라우저로 넘기지 않는다.
        let (host, path) = rest.split_once('/')?;
        format!("{}/{path}", host.rsplit('@').next()?)
    } else if let Some(rest) = url.strip_prefix("ssh://") {
        let (host, path) = rest.split_once('/')?;
        let host = host.rsplit('@').next()?.split(':').next()?;
        format!("{host}/{path}")
    } else {
        let (host, path) = url.split_once(':')?;
        // C:\repo 같은 경로가 아니라 git@github.com:소유자/저장소다.
        format!("{}/{path}", host.split_once('@')?.1)
    };
    Some(format!("https://{}", rest.trim_end_matches(".git")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 상태_출력을_읽는다() {
        let text = "# branch.oid abc\0# branch.head main\0# branch.upstream origin/main\0\
            # branch.ab +2 -3\x001 .M N... 100644 100644 100644 a b 한 글.txt\0\
            2 R. N... 100644 100644 100644 a b R100 새.txt\0옛.txt\0? 1번.txt\0\
            u UU N... 1 2 3 4 a b c d.txt\0";
        let status = parse(text);
        assert_eq!(status.branch.as_deref(), Some("main"));
        assert_eq!((status.ahead, status.behind), (2, 3));
        assert_eq!((status.changes, status.conflicts), (3, 1));
        assert_eq!(status.problem().as_deref(), Some("충돌 1개"));
        let status = parse("# branch.oid abc\0# branch.head (detached)\0");
        assert_eq!(status.problem().as_deref(), Some("분리된 HEAD"));
        let status = parse("# branch.oid abc\0# branch.head x\0# branch.upstream origin/x\0");
        assert!(!status.tracking);
    }

    #[test]
    fn 실패한_이유를_고른다() {
        let ssh = "ssh_askpass: exec(C:\\x): No such file or directory\r\n\
            Host key verification failed.\r\nfatal: Could not read from remote repository.";
        assert!(reason(ssh).starts_with("처음 접속하는"));
        let key = "git@github.com: Permission denied (publickey).\nfatal: Could not read";
        assert!(reason(key).starts_with("SSH 키로"));
        let web = "error: cannot run C:\\x: No such file or directory\n\
            fatal: could not read Username for 'https://a': terminal prompts disabled";
        assert!(reason(web).starts_with("로그인이 필요합니다"));
        assert_eq!(reason("힌트\nfatal: 까닭\n"), "fatal: 까닭");
    }

    #[test]
    fn 저장소를_찾고_상태를_읽는다() {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        let run = |repo: &Path, args: &[&str]| git(repo, args).unwrap();
        for dir in ["하나", r"묶음\둘", r"node_modules\셋", r"하나\안쪽", "그냥"] {
            fs::create_dir_all(home.join(dir)).unwrap();
        }
        for dir in ["하나", r"묶음\둘", r"node_modules\셋", r"하나\안쪽"] {
            run(&home.join(dir), &["init", "-q", "-b", "main"]);
        }
        let found = find(home);
        let names: Vec<_> = found.iter().map(|path| name(home, path)).collect();
        assert_eq!(names, [r"묶음\둘", "하나"]);
        assert!(has_repos(home) && !has_repos(&home.join("그냥")));
        assert_eq!(find(&found[1]), [found[1].clone()]);

        let repo = home.join(r"묶음\둘");
        assert_eq!(status(&repo).unwrap().last, None);
        fs::write(repo.join("a.txt"), "a").unwrap();
        run(&repo, &["add", "."]);
        let user = ["-c", "user.name=t", "-c", "user.email=t@example.com"];
        run(&repo, &[&user[..], &["commit", "-qm", "첫 커밋"]].concat());
        fs::write(repo.join("b.txt"), "b").unwrap();
        let status = status(&repo).unwrap();
        assert_eq!((status.changes, status.ahead), (1, 0));
        assert_eq!(status.last.as_ref().unwrap().1, "첫 커밋");
        assert_eq!(status.problem().as_deref(), Some("원격 브랜치 없음"));
        fetch(&repo).unwrap();
        assert!(web_page(&repo).is_err());
    }

    #[test]
    fn 원격_주소를_웹_주소로_바꾼다() {
        let web = |url: &str| to_web(url).unwrap_or_default();
        let page = "https://github.com/a/b";
        assert_eq!(web("git@github.com:a/b.git"), page);
        assert_eq!(web("https://user:secret@github.com/a/b.git"), page);
        assert_eq!(web("ssh://git@github.com:22/a/b"), page);
        assert_eq!(web(r"C:\repo"), "");
    }
}
