#![windows_subsystem = "windows"]
// exe 이름을 HossamAppManager로 쓰기 위한 예외
#![allow(non_snake_case)]

mod commands;
mod dialog;
mod window;

use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match commands::run(&args) {
        Ok(code) => code,
        Err(error) => {
            dialog::error(commands::is_quiet(&args), &format!("{error:#}"));
            ExitCode::from(commands::FAILED)
        }
    }
}
