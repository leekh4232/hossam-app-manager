//! 명령줄 처리와 시작 순서.

use std::{
    path::{Path, PathBuf},
    process::ExitCode,
};

use anyhow::{Context, Result, bail};
use hossam_app_manager::{
    backup::{self, Report},
    install, mcp, model, paths, pstart, selfupdate,
    store::Store,
};

use crate::{dialog, ui};

/// 사용자가 취소함.
const CANCELLED: u8 = 1;
pub const FAILED: u8 = 2;
/// 끝났지만 일부 파일을 처리하지 못함.
const PARTIAL: u8 = 3;

pub fn is_quiet(args: &[String]) -> bool {
    args.iter().any(|arg| {
        let arg = arg.to_ascii_lowercase();
        matches!(
            arg.as_str(),
            "--quiet" | "/y" | "-y" | "--mcp" | selfupdate::FLAG
        )
    })
}

pub fn run(args: &[String]) -> Result<ExitCode> {
    let exe = std::env::current_exe().context("프로그램 위치를 알 수 없습니다")?;
    if let Some(folder) = backup::embedded_folder_name(&exe) {
        return restore(&exe, &folder, args);
    }

    let base = exe.parent().context("프로그램 폴더를 알 수 없습니다")?;
    let store = Store::new(base);
    match args.first().map(String::as_str) {
        None | Some("--tray" | "--no-auto-run" | selfupdate::FLAG) => {
            let start = start_mode(args);
            let Some(only) = ui::SingleInstance::claim(start == ui::Start::Normal)? else {
                return Ok(ExitCode::SUCCESS);
            };
            let updated = matches!(start, ui::Start::Updated { .. });
            if !updated {
                selfupdate::clean(&store, &exe);
            }
            for text in install::recover_all(&store) {
                dialog::warning(is_quiet(args), &text);
            }
            // PStart에서 막 옮겼으면 그 앱들은 PStart가 이미 실행했을 수 있다.
            let imported = first_run(&store).unwrap_or_else(|error| {
                dialog::error(false, &format!("{error:#}"));
                false
            });
            let skip = args.iter().any(|arg| arg == "--no-auto-run");
            let auto_run = !imported && !skip && !updated;
            if let Some(next) = ui::run(store, exe.clone(), start, auto_run)? {
                // 새 버전이 실행 중 표시를 차지할 수 있게 놓아준다.
                drop(only);
                replace_self(&Store::new(base), &exe, next)?;
            }
            Ok(ExitCode::SUCCESS)
        }
        // AI 프로그램이 켜고 stdio로 말한다. 창을 띄우지 않는다.
        Some("--mcp") => {
            mcp::run(&store, &exe)?;
            Ok(ExitCode::SUCCESS)
        }
        Some("--backup") => make_backup(base, &exe, &args[1..]),
        Some("--import-pstart") => {
            import_pstart(&store, is_quiet(args))?;
            Ok(ExitCode::SUCCESS)
        }
        Some(other) => bail!("알 수 없는 옵션입니다: {other}"),
    }
}

/// `--tray`는 창을 열지 않고 트레이에서 시작한다.
fn start_mode(args: &[String]) -> ui::Start {
    let has = |name: &str| args.iter().any(|arg| arg == name);
    if has(selfupdate::FLAG) {
        ui::Start::Updated {
            show: !has("--tray"),
        }
    } else if has("--tray") {
        ui::Start::Tray
    } else {
        ui::Start::Normal
    }
}

/// 받아 둔 새 버전으로 바꾼다. 켜지지 않으면 이유를 알리고 이전 버전을 다시 켠다.
fn replace_self(store: &Store, exe: &Path, next: ui::Next) -> Result<()> {
    let Err(error) = selfupdate::switch(store, exe, next.show) else {
        return Ok(());
    };
    // 같은 버전을 다시 권하지 않는다. 적지 못해도 이전 버전은 다시 켠다.
    if let Ok((mut state, _)) = store.load_state() {
        let record = state.apps.entry(selfupdate::ID.into()).or_default();
        record.skipped = next.version;
        let _ = store.save_state(&state);
    }
    // 함께 실행할 앱은 이미 켰다.
    std::process::Command::new(exe)
        .arg("--no-auto-run")
        .args((!next.show).then_some("--tray"))
        .spawn()?;
    dialog::error(false, &format!("{error:#}"));
    Ok(())
}

/// 저장된 목록이 없고 PStart를 쓰던 폴더라면 가져올지 묻는다. 가져왔으면 `true`.
fn first_run(store: &Store) -> Result<bool> {
    if store.load_config()?.is_none()
        && store.base().join("PStart.xml").is_file()
        && dialog::confirm(
            "이 폴더에서 PStart 설정을 찾았습니다.\n\n등록된 앱 목록을 가져올까요?\n\
             원본 PStart.xml은 바꾸지 않습니다.",
        )
    {
        import_pstart(store, false)?;
        return Ok(true);
    }
    Ok(false)
}

fn import_pstart(store: &Store, quiet: bool) -> Result<()> {
    if store.load_config()?.is_some() {
        bail!("이미 저장된 앱 목록이 있어 가져오지 않았습니다");
    }
    let imported = pstart::import(&store.base().join("PStart.xml"), store.base())?;
    // 목록을 나중에 저장한다. 목록 파일이 있으면 가져오기가 모두 끝났다는 뜻이 된다.
    store.save_state(&imported.state)?;
    store.save_config(&imported.config)?;

    let count = model::apps(&imported.config.items).len();
    let text = format!("앱 {count}개를 가져왔습니다.");
    if imported.warnings.is_empty() {
        dialog::info(quiet, &text);
    } else {
        dialog::warning(
            quiet,
            &format!(
                "{text}\n\n확인이 필요한 항목:\n{}",
                list(&imported.warnings)
            ),
        );
    }
    Ok(())
}

fn make_backup(base: &Path, exe: &Path, args: &[String]) -> Result<ExitCode> {
    let quiet = is_quiet(args);
    let mut options = backup::Options::standard(base, PathBuf::new(), None);
    let mut out_dir =
        PathBuf::from(std::env::var_os("USERPROFILE").context("사용자 폴더를 알 수 없습니다")?);
    let mut zip = false;

    let mut args = args.iter();
    while let Some(arg) = args.next() {
        let mut next = || {
            args.next()
                .with_context(|| format!("{arg} 뒤에 값이 필요합니다"))
        };
        match arg.as_str() {
            "--quiet" => {}
            "--zip" => zip = true,
            "--out-dir" => out_dir = std::path::absolute(paths::expand_env(next()?))?,
            "--exclude" => options.exclude(next()?)?,
            "--include-ssh" => options.include_ssh(),
            "--include-vscode-data" => options.include_vscode_data(),
            other => bail!("알 수 없는 옵션입니다: {other}"),
        }
    }

    let extension = if zip { "zip" } else { "exe" };
    let output = out_dir.join(backup::default_file_name(base, extension));
    if !quiet
        && !dialog::confirm(&format!(
            "다음 폴더를 통째로 백업합니다.\n\n원본: {}\n결과: {}\n\n\
             켜져 있는 앱은 먼저 닫는 것이 좋습니다. 계속할까요?",
            base.display(),
            output.display()
        ))
    {
        return Ok(ExitCode::from(CANCELLED));
    }

    options.output = output.clone();
    options.stub = (!zip).then(|| exe.into());
    let progress = dialog::ProgressWindow::open(quiet, "앱 폴더 백업");
    let report = backup::create(&options, &mut |now| progress.update(&now))?;
    drop(progress);

    let mut text = format!(
        "백업했습니다.\n\n{}\n파일 {}개, {} → {}",
        output.display(),
        report.files,
        megabytes(report.bytes),
        megabytes(report.output_size)
    );
    if !zip && report.output_size > backup::MAX_EXE_SIZE {
        text.push_str(
            "\n\n2GB가 넘어 exe로 실행되지 않을 수 있습니다. 압축 프로그램으로는 열 수 있습니다. \
             --zip 옵션을 쓰면 일반 ZIP 파일로 만듭니다.",
        );
    }
    Ok(finish(quiet, text, &report))
}

/// 백업 exe를 실행했을 때. `/y`와 `/target:경로`는 이전 백업 도구와 같은 옵션이다.
fn restore(exe: &Path, folder: &str, args: &[String]) -> Result<ExitCode> {
    let quiet = is_quiet(args);
    let mut target = None;
    for arg in args {
        match arg.get(..8) {
            Some(prefix) if prefix.eq_ignore_ascii_case("/target:") => {
                target = Some(std::path::absolute(paths::expand_env(&arg[8..]))?);
            }
            _ if is_quiet(std::slice::from_ref(arg)) => {}
            _ => bail!("알 수 없는 옵션입니다: {arg}"),
        }
    }
    let target = match target {
        Some(target) => target,
        None => {
            PathBuf::from(std::env::var_os("USERPROFILE").context("사용자 폴더를 알 수 없습니다")?)
                .join(folder)
        }
    };
    if !quiet
        && !dialog::confirm(&format!(
            "다음 폴더에 백업을 풉니다.\n\n{}\n\n같은 이름의 파일은 덮어쓰고, 그 밖의 파일은 그대로 둡니다.\n\
             그 폴더에서 실행 중인 앱은 먼저 닫아 주세요.\n\n계속할까요?",
            target.display()
        ))
    {
        return Ok(ExitCode::from(CANCELLED));
    }

    let progress = dialog::ProgressWindow::open(quiet, "백업 풀기");
    let report = backup::extract(exe, &target, &mut |now| progress.update(&now))?;
    drop(progress);
    let text = format!(
        "파일 {}개를 풀었습니다.\n\n{}",
        report.files,
        target.display()
    );
    Ok(finish(quiet, text, &report))
}

fn finish(quiet: bool, text: String, report: &Report) -> ExitCode {
    if report.failed.is_empty() {
        dialog::info(quiet, &text);
        return ExitCode::SUCCESS;
    }
    dialog::warning(
        quiet,
        &format!(
            "{text}\n\n처리하지 못한 파일 {}개(사용 중일 수 있습니다):\n{}",
            report.failed.len(),
            list(&report.failed)
        ),
    );
    ExitCode::from(PARTIAL)
}

/// 알림 창이 화면을 넘지 않게 앞부분만 보여 준다.
pub fn list(lines: &[String]) -> String {
    const LIMIT: usize = 15;
    let mut text = lines
        .iter()
        .take(LIMIT)
        .cloned()
        .collect::<Vec<_>>()
        .join("\n");
    if lines.len() > LIMIT {
        text.push_str(&format!("\n… 외 {}개", lines.len() - LIMIT));
    }
    text
}

pub fn megabytes(bytes: u64) -> String {
    format!("{:.1} MB", bytes as f64 / 1_048_576.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 시작_옵션을_함께_읽는다() {
        let mode = |args: &[&str]| {
            let args: Vec<String> = args.iter().map(|x| x.to_string()).collect();
            start_mode(&args)
        };
        assert!(mode(&[]) == ui::Start::Normal);
        assert!(mode(&["--no-auto-run"]) == ui::Start::Normal);
        assert!(mode(&["--no-auto-run", "--tray"]) == ui::Start::Tray);
        assert!(mode(&["--tray", "--no-auto-run"]) == ui::Start::Tray);
        assert!(mode(&[selfupdate::FLAG]) == ui::Start::Updated { show: true });
        assert!(mode(&[selfupdate::FLAG, "--tray"]) == ui::Start::Updated { show: false });
    }
}
