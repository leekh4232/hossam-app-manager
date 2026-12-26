//! 저장소 동기화(받기, 커밋, 올리기). 규칙은 hossam-repo-sync와 같다.
//! 충돌은 풀지 않고 받기 전으로 되돌린다.

use std::{
    path::Path,
    sync::{
        RwLock, RwLockReadGuard,
        atomic::{AtomicBool, Ordering},
        mpsc::{RecvTimeoutError, channel},
    },
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};

use crate::{
    git::{self, Status, git},
    launch,
};

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    /// 받고, 바뀐 파일을 커밋하고, 올린다.
    Sync,
    /// 받기만 한다.
    Pull,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Grade {
    Done,
    /// 짝이 되는 원격 브랜치가 없어 할 일이 없다.
    Skipped,
    /// 사용자가 확인해야 한다.
    Trouble,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Outcome {
    pub grade: Grade,
    pub text: String,
}

/// 동기화를 중지하는 신호. 저장소를 고치는 도중에는 프로그램이 끝나지 않게 막는다.
#[derive(Default)]
pub struct Stop {
    flag: AtomicBool,
    local: RwLock<()>,
}

impl Stop {
    pub fn stop(&self) {
        self.flag.store(true, Ordering::SeqCst);
    }

    pub fn stopped(&self) -> bool {
        self.flag.load(Ordering::SeqCst)
    }

    /// 병합이나 커밋을 하는 중이면 마칠 때까지 기다린다. 인터넷 연결은 기다리지 않는다.
    pub fn wait(&self) {
        self.stop();
        drop(self.local.write());
    }

    fn enter(&self) -> Result<RwLockReadGuard<'_, ()>> {
        let guard = self.local.read().unwrap_or_else(|error| error.into_inner());
        if self.stopped() {
            bail!("중지했습니다");
        }
        Ok(guard)
    }
}

/// 자동으로 만드는 커밋 메시지. 어느 PC에서 올렸는지 알 수 있게 이름을 넣는다.
pub fn message() -> String {
    let now = launch::now();
    let time = now.get(..16).unwrap_or(&now).replace('T', " ");
    let pc = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "unknown".into());
    format!("auto commit {time} ({pc})")
}

pub fn sync(repo: &Path, mode: Mode, message: &str, stop: &Stop) -> Outcome {
    let mut steps = Vec::new();
    let result = run(repo, mode, message, stop, &mut steps);
    let done = steps.join(", ");
    let (grade, text) = match result {
        Ok(Some(reason)) => (Grade::Skipped, format!("건너뛰었습니다: {reason}")),
        Ok(None) if done.is_empty() => (Grade::Done, "이미 최신입니다".into()),
        Ok(None) => (Grade::Done, done),
        Err(error) if done.is_empty() => (Grade::Trouble, format!("{error:#}")),
        Err(error) => (Grade::Trouble, format!("{error:#} ({done})")),
    };
    Outcome { grade, text }
}

/// 할 일이 없는 저장소면 이유를 돌려준다.
fn run(
    repo: &Path,
    mode: Mode,
    message: &str,
    stop: &Stop,
    steps: &mut Vec<String>,
) -> Result<Option<String>> {
    let check = |status: &Status| match status.problem() {
        Some(text) if status.broken() => bail!("{text}"),
        other => Ok(other),
    };
    if let Some(reason) = check(&git::status(repo)?)? {
        return Ok(Some(reason));
    }
    if stop.stopped() {
        bail!("중지했습니다");
    }
    fetch(repo, stop)?;
    let ahead = {
        let _guard = stop.enter()?;
        // 인터넷을 기다리는 사이에 사용자가 작업했을 수 있어 다시 읽는다.
        let status = git::status(repo)?;
        if let Some(reason) = check(&status)? {
            return Ok(Some(reason));
        }
        if mode == Mode::Sync {
            held(repo)?;
        }
        if status.behind > 0 {
            pull(repo, mode, message, steps)?;
            steps.insert(0, format!("커밋 {}개 받음", status.behind));
        }
        if mode == Mode::Pull {
            return Ok(None);
        }
        let count = commit(repo, message)?;
        if count > 0 {
            steps.push(format!("파일 {count}개 커밋함"));
        }
        git::status(repo)?.ahead
    };
    if ahead > 0 {
        if stop.stopped() {
            bail!("올리기 전에 중지했습니다");
        }
        git(repo, &["push", "--quiet"]).context("올리지 못했습니다")?;
        steps.push(format!("커밋 {ahead}개 올림"));
    }
    Ok(None)
}

/// 원격이 답하지 않아도 바로 중지한다. git을 강제로 끝내면 잠금 파일이 남을 수 있어 뒤에서 마치게 둔다.
fn fetch(repo: &Path, stop: &Stop) -> Result<()> {
    let (sender, receiver) = channel();
    let path = repo.to_path_buf();
    thread::spawn(move || {
        let _ = sender.send(git::fetch(&path));
    });
    loop {
        match receiver.recv_timeout(Duration::from_millis(100)) {
            Ok(result) => return result.context("받지 못했습니다"),
            Err(RecvTimeoutError::Timeout) if !stop.stopped() => {}
            Err(_) => bail!("중지했습니다"),
        }
    }
}

/// 모두 커밋하면 안 되는 파일이 있으면 실패한다.
fn held(repo: &Path) -> Result<()> {
    // 이미 저장소에 있는 파일은 사용자가 올리기로 한 것이다. 새 파일만 본다.
    let mut files = git(repo, &["ls-files", "--others", "--exclude-standard", "-z"])?;
    files += &git(
        repo,
        &["diff", "--cached", "--name-only", "--diff-filter=A", "-z"],
    )?;
    let files = files.split('\0').filter(|file| !file.is_empty());
    for file in files {
        // 안에 있는 다른 저장소는 폴더로 나온다. 커밋하면 내용 없이 가리키기만 한다.
        if file.ends_with('/') {
            bail!("안에 다른 저장소가 있어 커밋하지 않았습니다: {file}");
        }
        if secret(file) {
            bail!("비밀 파일로 보여 커밋하지 않았습니다: {file}");
        }
    }
    Ok(())
}

fn secret(file: &str) -> bool {
    let name = file.rsplit('/').next().unwrap_or(file).to_lowercase();
    let sample = [".env.example", ".env.sample", ".env.template"];
    if sample.contains(&&*name) {
        return false;
    }
    let names = [
        ".env",
        "credentials.json",
        "token.json",
        "id_rsa",
        "id_ed25519",
    ];
    names.contains(&&*name)
        || name.starts_with(".env.")
        || [".pem", ".p12", ".pfx"].iter().any(|x| name.ends_with(x))
}

/// 모두 커밋하고 파일의 개수를 돌려준다.
fn commit(repo: &Path, message: &str) -> Result<usize> {
    let stale = stale_submodules(repo)?;
    git(repo, &["add", "--all"])?;
    if !stale.is_empty() {
        let mut args = vec!["reset", "--quiet", "--"];
        args.extend(stale.iter().map(String::as_str));
        git(repo, &args)?;
    }
    let files = git(repo, &["diff", "--cached", "--name-only", "-z"])?;
    let count = files.split_terminator('\0').count();
    if count > 0 {
        git(repo, &["commit", "--quiet", "-m", message]).context("커밋하지 못했습니다")?;
    }
    Ok(count)
}

/// 기록된 커밋보다 뒤처진 서브모듈. 그대로 커밋하면 기록을 과거로 되돌린다.
fn stale_submodules(repo: &Path) -> Result<Vec<String>> {
    let mut stale = Vec::new();
    for line in git(repo, &["ls-files", "--stage", "-z"])?.split('\0') {
        let Some((meta, path)) = line.split_once('\t') else {
            continue;
        };
        let mut meta = meta.split(' ');
        let (Some("160000"), Some(recorded)) = (meta.next(), meta.next()) else {
            continue;
        };
        let dir = repo.join(path);
        if !dir.join(".git").exists() {
            continue;
        }
        let Ok(head) = git(&dir, &["rev-parse", "HEAD"]) else {
            continue;
        };
        let older = ["merge-base", "--is-ancestor", "HEAD", recorded];
        if head.trim() != recorded && git(&dir, &older).is_ok() {
            stale.push(path.into());
        }
    }
    Ok(stale)
}

enum Merge {
    Done,
    /// 커밋하지 않은 변경과 겹쳐 시작하지 못했다.
    Refused(anyhow::Error),
}

/// 원격 브랜치를 병합한다. 충돌하면 받기 전으로 되돌리고 실패한다.
fn pull(repo: &Path, mode: Mode, message: &str, steps: &mut Vec<String>) -> Result<()> {
    let before = git(repo, &["rev-parse", "HEAD"])?;
    let Merge::Refused(error) = merge(repo)? else {
        return Ok(());
    };
    if mode == Mode::Pull {
        return Err(error).context("커밋하지 않은 변경과 겹쳐 받지 못했습니다");
    }
    // 바뀐 파일을 커밋한 뒤 다시 합쳐 본다.
    let count = commit(repo, message)?;
    if count == 0 {
        return Err(error).context("합치지 못했습니다");
    }
    let result = match merge(repo) {
        Ok(Merge::Done) => {
            steps.push(format!("파일 {count}개 커밋함"));
            return Ok(());
        }
        Ok(Merge::Refused(error)) => Err(error).context("합치지 못했습니다"),
        Err(error) => Err(error),
    };
    // 방금 만든 커밋을 풀어 커밋하기 전의 상태로 돌려놓는다. 파일은 그대로다.
    if git::unfinished(repo).is_none() {
        git(repo, &["reset", "--quiet", "--mixed", before.trim()])?;
    }
    result
}

fn merge(repo: &Path) -> Result<Merge> {
    // 병합 커밋에 @{u} 대신 origin/main 같은 이름이 남게 한다.
    let upstream = git(repo, &["rev-parse", "--abbrev-ref", "@{u}"])?;
    let Err(error) = git(repo, &["merge", "--quiet", "--no-edit", upstream.trim()]) else {
        return Ok(Merge::Done);
    };
    if git::unfinished(repo).is_none() {
        return Ok(Merge::Refused(error));
    }
    let count = git::status(repo).map_or(0, |status| status.conflicts);
    git(repo, &["merge", "--abort"]).context("충돌한 병합을 취소하지 못했습니다")?;
    if count == 0 {
        return Err(error).context("합치지 못했습니다");
    }
    bail!("파일 {count}개가 충돌해 받기 전으로 되돌렸습니다")
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf};

    use super::*;

    struct Place {
        _temp: tempfile::TempDir,
        mine: PathBuf,
        other: PathBuf,
    }

    fn run(repo: &Path, args: &[&str]) -> String {
        git(repo, args).unwrap()
    }

    fn write(repo: &Path, file: &str, text: &str) {
        fs::write(repo.join(file), text).unwrap();
    }

    fn read(repo: &Path, file: &str) -> String {
        fs::read_to_string(repo.join(file)).unwrap()
    }

    fn name(repo: &Path) {
        run(repo, &["config", "user.name", "t"]);
        run(repo, &["config", "user.email", "t@example.com"]);
        run(repo, &["config", "commit.gpgsign", "false"]);
    }

    /// 같은 원격을 쓰는 저장소 두 개.
    fn place() -> Place {
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path();
        run(home, &["init", "-q", "--bare", "-b", "main", "remote.git"]);
        run(
            home,
            &[
                "clone",
                "-q",
                "-c",
                "core.autocrlf=false",
                "remote.git",
                "mine",
            ],
        );
        let mine = home.join("mine");
        name(&mine);
        write(&mine, "a.txt", "1\n");
        write(&mine, "b.txt", "1\n");
        commit(&mine, "처음").unwrap();
        run(&mine, &["push", "-q", "-u", "origin", "HEAD:main"]);
        run(
            home,
            &[
                "clone",
                "-q",
                "-c",
                "core.autocrlf=false",
                "remote.git",
                "other",
            ],
        );
        let other = home.join("other");
        name(&other);
        Place {
            _temp: temp,
            mine,
            other,
        }
    }

    /// 다른 PC에서 올린다.
    fn push_other(place: &Place, file: &str, text: &str) {
        write(&place.other, file, text);
        commit(&place.other, "다른 PC").unwrap();
        run(&place.other, &["push", "-q"]);
    }

    fn go(repo: &Path, mode: Mode) -> Outcome {
        sync(repo, mode, "자동", &Stop::default())
    }

    fn left(repo: &Path) -> (usize, usize, usize) {
        let status = git::status(repo).unwrap();
        (status.changes, status.ahead, status.behind)
    }

    #[test]
    fn 받고_커밋하고_올린다() {
        let place = place();
        assert_eq!(go(&place.mine, Mode::Sync).text, "이미 최신입니다");
        push_other(&place, "a.txt", "2\n");
        write(&place.mine, "새 파일.txt", "x");
        write(&place.mine, "b.txt", "2\n");
        let done = go(&place.mine, Mode::Sync);
        let text = "커밋 1개 받음, 파일 2개 커밋함, 커밋 1개 올림";
        assert_eq!((done.grade, &*done.text), (Grade::Done, text));
        assert_eq!(left(&place.mine), (0, 0, 0));
        assert_eq!(read(&place.mine, "a.txt"), "2\n");
        go(&place.other, Mode::Pull);
        assert_eq!(read(&place.other, "b.txt"), "2\n");
    }

    #[test]
    fn 같은_파일의_다른_곳은_커밋한_뒤_합친다() {
        let place = place();
        let lines = |first: &str, last: &str| format!("{first}\n2\n3\n4\n5\n6\n{last}\n");
        push_other(&place, "a.txt", &lines("1", "7"));
        go(&place.mine, Mode::Pull);
        push_other(&place, "a.txt", &lines("1", "일곱"));
        write(&place.mine, "a.txt", &lines("하나", "7"));
        let done = go(&place.mine, Mode::Pull);
        assert_eq!(done.grade, Grade::Trouble);
        assert_eq!(left(&place.mine), (1, 0, 1));
        let done = go(&place.mine, Mode::Sync);
        assert_eq!(done.text, "커밋 1개 받음, 파일 1개 커밋함, 커밋 2개 올림");
        assert_eq!(read(&place.mine, "a.txt"), lines("하나", "일곱"));
    }

    #[test]
    fn 충돌하면_받기_전으로_되돌린다() {
        let place = place();
        push_other(&place, "a.txt", "남\n");
        // 커밋하지 않은 변경이 충돌한다.
        write(&place.mine, "a.txt", "나\n");
        write(&place.mine, "b.txt", "작업 중\n");
        let before = run(&place.mine, &["rev-parse", "HEAD"]);
        let done = go(&place.mine, Mode::Sync);
        assert_eq!(done.grade, Grade::Trouble);
        assert!(done.text.contains("파일 1개가 충돌해"), "{}", done.text);
        assert_eq!(run(&place.mine, &["rev-parse", "HEAD"]), before);
        assert_eq!(left(&place.mine), (2, 0, 1));
        assert_eq!(read(&place.mine, "a.txt"), "나\n");
        // 이미 커밋한 변경이 충돌한다. 다른 파일의 작업은 남는다.
        run(&place.mine, &["commit", "-qm", "나", "a.txt"]);
        let done = go(&place.mine, Mode::Sync);
        assert!(done.text.contains("충돌"), "{}", done.text);
        assert_eq!(left(&place.mine), (1, 1, 1));
        assert_eq!(read(&place.mine, "b.txt"), "작업 중\n");
        assert_eq!(git::unfinished(&place.mine), None);
    }

    #[test]
    fn 비밀_파일과_안쪽_저장소는_커밋하지_않는다() {
        let place = place();
        push_other(&place, "a.txt", "2\n");
        write(&place.mine, ".env", "KEY=1");
        let done = go(&place.mine, Mode::Sync);
        assert_eq!(done.grade, Grade::Trouble);
        assert!(done.text.ends_with(".env"), "{}", done.text);
        assert_eq!(left(&place.mine), (1, 0, 1));
        // 미리 골라 둔(git add) 파일도 막는다.
        run(&place.mine, &["add", ".env"]);
        assert_eq!(go(&place.mine, Mode::Sync).grade, Grade::Trouble);
        run(&place.mine, &["rm", "-q", "-f", ".env"]);
        run(&place.mine, &["init", "-q", "안쪽"]);
        let done = go(&place.mine, Mode::Sync);
        assert!(done.text.contains("다른 저장소"), "{}", done.text);
        for (file, hit) in [
            ("x/.ENV.local", true),
            (".env.example", false),
            ("키/server.PEM", true),
            ("environment.txt", false),
        ] {
            assert_eq!(secret(file), hit, "{file}");
        }
    }

    #[test]
    fn 뒤처진_서브모듈은_되돌리지_않는다() {
        let place = place();
        let allow = ["-c", "protocol.file.allow=always"];
        let remote = place.mine.with_file_name("remote.git");
        let remote = remote.to_str().unwrap();
        let add = ["submodule", "add", "-q", remote, "sub"];
        run(&place.mine, &[&allow[..], &add[..]].concat());
        go(&place.mine, Mode::Sync);
        // 서브모듈만 옛 커밋에 둔다.
        let first = run(&place.mine.join("sub"), &["rev-parse", "HEAD"]);
        go(&place.other, Mode::Pull);
        push_other(&place, "c.txt", "c");
        let sub = place.mine.join("sub");
        run(&sub, &["fetch", "-q"]);
        run(&sub, &["checkout", "-q", "origin/main"]);
        commit(&place.mine, "새 서브모듈").unwrap();
        run(&sub, &["checkout", "-q", first.trim()]);
        write(&place.mine, "d.txt", "d");
        assert_eq!(commit(&place.mine, "자동").unwrap(), 1);
        let files = run(&place.mine, &["show", "--name-only", "--format=", "HEAD"]);
        assert_eq!(files.trim(), "d.txt");
    }

    #[test]
    fn 저장소를_고치는_동안에는_끝내지_않는다() {
        let stop = Stop::default();
        thread::scope(|scope| {
            let guard = stop.enter().unwrap();
            let quit = scope.spawn(|| stop.wait());
            while !stop.stopped() {
                thread::yield_now();
            }
            assert!(!quit.is_finished());
            drop(guard);
        });
        assert!(stop.enter().is_err());
    }

    #[test]
    fn 원격이_답하지_않아도_바로_중지한다() {
        let place = place();
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/x.git", server.local_addr().unwrap());
        run(&place.mine, &["remote", "set-url", "origin", &url]);
        let stop = Stop::default();
        thread::scope(|scope| {
            let done = scope.spawn(|| sync(&place.mine, Mode::Sync, "자동", &stop));
            let _silent = server.accept().unwrap();
            let start = std::time::Instant::now();
            stop.stop();
            assert_eq!(done.join().unwrap().text, "중지했습니다");
            assert!(start.elapsed() < Duration::from_secs(5));
        });
    }

    #[test]
    fn 할_수_없는_저장소는_이유를_알린다() {
        let place = place();
        let stop = Stop::default();
        stop.stop();
        write(&place.mine, "b.txt", "2\n");
        let done = sync(&place.mine, Mode::Sync, "자동", &stop);
        assert_eq!(done.text, "중지했습니다");
        assert_eq!(left(&place.mine), (1, 0, 0));
        run(&place.mine, &["remote", "set-url", "origin", "없는 곳"]);
        let done = go(&place.mine, Mode::Sync);
        assert!(done.text.starts_with("받지 못했습니다"), "{}", done.text);
        run(&place.mine, &["checkout", "-q", "-b", "x"]);
        assert_eq!(go(&place.mine, Mode::Sync).grade, Grade::Skipped);
        run(&place.mine, &["checkout", "-q", "--detach"]);
        assert_eq!(go(&place.mine, Mode::Sync).grade, Grade::Skipped);
        assert!(message().starts_with("auto commit 20"));
        assert_eq!(message().find(" ("), Some(28));
    }

    #[test]
    fn 올리지_못해도_커밋은_남는다() {
        let place = place();
        let hook = place.mine.with_file_name("remote.git").join("hooks");
        write(&hook, "pre-receive", "#!/bin/sh\nexit 1\n");
        write(&place.mine, "b.txt", "2\n");
        let done = go(&place.mine, Mode::Sync);
        assert!(done.text.starts_with("올리지 못했습니다"), "{}", done.text);
        assert!(done.text.ends_with("(파일 1개 커밋함)"), "{}", done.text);
        assert_eq!(left(&place.mine), (0, 1, 0));
        fs::remove_file(hook.join("pre-receive")).unwrap();
        assert_eq!(go(&place.mine, Mode::Sync).text, "커밋 1개 올림");
    }
}
