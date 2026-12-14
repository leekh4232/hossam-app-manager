//! 주 창의 폴더 백업 화면.

use std::{
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use hossam_app_manager::backup::{self, Report};

use super::{
    app::{Action, Event, Notifier},
    canvas::{Align, Font, rect},
    surface::{Surface, glyph},
};
use crate::commands::{list, megabytes};

pub struct BackupPage {
    base: PathBuf,
    exe: PathBuf,
    pub output: PathBuf,
    pub zip: bool,
    pub vscode: bool,
    pub ssh: bool,
    has_vscode: bool,
    has_ssh: bool,
    size: Option<u64>,
    progress: (u64, u64, String),
    state: State,
}

enum State {
    Form,
    Running(Job),
    Done(Result<Report, String>),
}

struct Job {
    cancel: Arc<AtomicBool>,
    thread: JoinHandle<()>,
}

impl BackupPage {
    pub fn new(base: &Path, exe: &Path) -> Self {
        Self {
            base: base.into(),
            exe: exe.into(),
            output: PathBuf::new(),
            zip: false,
            vscode: false,
            ssh: false,
            has_vscode: false,
            has_ssh: false,
            size: None,
            progress: Default::default(),
            state: State::Form,
        }
    }

    /// 화면을 열 때마다 부른다. 진행 중이면 그 상태를 그대로 보여 준다.
    pub fn open(&mut self, notifier: Notifier) {
        if self.running() {
            return;
        }
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        self.output = home
            .unwrap_or_else(|| self.base.clone())
            .join(backup::default_file_name(&self.base, self.extension()));
        self.has_vscode = self.base.join(backup::VSCODE_DATA_DIR).is_dir();
        self.has_ssh = self.base.join(backup::SSH_DIR).is_dir();
        // 개인 키는 켜 둔 채 잊지 않도록 열 때마다 다시 고르게 한다.
        self.ssh = false;
        self.state = State::Form;
        let base = self.base.clone();
        thread::spawn(move || notifier.send(Event::FolderSize(backup::folder_size(&base))));
    }

    pub fn running(&self) -> bool {
        matches!(self.state, State::Running(_))
    }

    pub fn extension(&self) -> &'static str {
        if self.zip { "zip" } else { "exe" }
    }

    pub fn set_zip(&mut self, zip: bool) {
        self.zip = zip;
        self.output.set_extension(self.extension());
    }

    pub fn set_size(&mut self, size: u64) {
        self.size = Some(size);
    }

    pub fn start(&mut self, notifier: Notifier) {
        if self.running() {
            return;
        }
        let stub = (!self.zip).then_some(self.exe.as_path());
        let mut options = backup::Options::standard(&self.base, self.output.clone(), stub);
        if self.ssh {
            options.include_ssh();
        }
        if self.vscode {
            options.include_vscode_data();
        }
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        self.progress = Default::default();
        let thread = thread::spawn(move || {
            let mut last = Instant::now();
            let result = backup::create(&options, &mut |now| {
                if last.elapsed() > Duration::from_millis(50) {
                    last = Instant::now();
                    notifier.send(Event::BackupProgress(now.done, now.total, now.name.into()));
                }
                !stop.load(Ordering::Relaxed)
            });
            notifier.send(Event::BackupDone(
                result.map_err(|error| format!("{error:#}")),
            ));
        });
        self.state = State::Running(Job { cancel, thread });
    }

    pub fn set_progress(&mut self, progress: (u64, u64, String)) {
        self.progress = progress;
    }

    /// 사용자가 멈춘 백업이면 `false`.
    pub fn finish(&mut self, result: Result<Report, String>) -> bool {
        let stopped =
            matches!(&self.state, State::Running(job) if job.cancel.load(Ordering::Relaxed));
        let quiet = stopped && result.is_err();
        self.state = if quiet {
            State::Form
        } else {
            State::Done(result)
        };
        !quiet
    }

    pub fn succeeded(&self) -> bool {
        matches!(&self.state, State::Done(Ok(report)) if report.failed.is_empty())
    }

    pub fn stop(&self) {
        if let State::Running(job) = &self.state {
            job.cancel.store(true, Ordering::Relaxed);
        }
    }

    /// 프로그램을 끝내기 전에 부른다. 만들다 만 파일을 지울 때까지 기다린다.
    pub fn stop_and_wait(&mut self) {
        self.stop();
        if let State::Running(job) = std::mem::replace(&mut self.state, State::Form) {
            let _ = job.thread.join();
        }
    }

    pub fn draw(&self, ui: &mut Surface, width: f32, height: f32) {
        let theme = ui.theme;
        let (heading, note) = match &self.state {
            State::Form => (
                "앱 폴더 백업",
                "이 앱과 설정을 포함해 폴더 전체를 파일 하나로 만듭니다.",
            ),
            State::Running(_) => ("백업하는 중", "창을 닫아도 계속 진행합니다."),
            State::Done(Ok(report)) if report.failed.is_empty() => {
                ("백업했습니다", "다른 PC나 외장 디스크에 복사해 두세요.")
            }
            State::Done(Ok(_)) => (
                "일부 파일을 빼고 백업했습니다",
                "아래 파일은 들어 있지 않습니다.",
            ),
            State::Done(Err(_)) => ("백업하지 못했습니다", "이전 백업 파일은 그대로 있습니다."),
        };
        let line = |y: f32, height: f32| rect(16.0, y, width - 32.0, height);
        ui.canvas.text(
            heading,
            Font::Title,
            line(48.0, 32.0),
            theme.ink,
            Align::Left,
        );
        ui.canvas
            .text(note, Font::Body, line(82.0, 20.0), theme.sub, Align::Left);

        let top = 118.0;
        match &self.state {
            State::Form => self.draw_form(ui, width, top),
            State::Running(_) => self.draw_progress(ui, width, top),
            State::Done(Ok(report)) => {
                let text = self.report_text(report);
                ui.canvas
                    .paragraph(&text, Font::Body, line(top, height - top - 70.0), theme.ink);
            }
            State::Done(Err(message)) => {
                ui.canvas.paragraph(
                    message,
                    Font::Body,
                    line(top, height - top - 70.0),
                    theme.ink,
                );
            }
        }

        let bar = height - 57.0;
        ui.line(0.0, bar, width);
        // 오른쪽 단추부터 적는다.
        let buttons: &[(&str, bool, Action)] = match &self.state {
            State::Form => &[
                ("백업 시작", true, Action::StartBackup),
                ("취소", false, Action::Back),
            ],
            State::Running(_) => &[("중지", false, Action::StopBackup)],
            State::Done(Ok(_)) => &[
                ("폴더 열기", true, Action::RevealBackup),
                ("닫기", false, Action::Back),
            ],
            State::Done(Err(_)) => &[("다시 설정", true, Action::ShowBackup)],
        };
        let mut right = width - 16.0;
        for (text, primary, action) in buttons {
            let size = ui.button_width(text);
            let area = rect(right - size, bar + 13.0, size, 32.0);
            ui.button(area, text, *primary, action.clone());
            right -= size + 8.0;
        }
        if matches!(self.state, State::Form) {
            let note = match self.size {
                Some(size) => format!("원본 약 {}", short_size(size)),
                None => "원본 크기를 재는 중".into(),
            };
            let area = rect(16.0, bar + 13.0, right - 16.0, 32.0);
            ui.canvas
                .text(&note, Font::Note, area, theme.sub, Align::Left);
        }
    }

    fn draw_form(&self, ui: &mut Surface, width: f32, top: f32) {
        let theme = ui.theme;
        label(ui, "저장할 곳", top, width);
        let size = ui.button_width("바꾸기");
        let path = rect(12.0, top + 26.0, width - 32.0 - size, 32.0);
        ui.canvas.fill(path, 4.0, theme.card);
        ui.canvas.border(path, 4.0, 1.0, theme.line);
        let inner = rect(22.0, top + 26.0, width - 52.0 - size, 32.0);
        ui.canvas.text(
            &self.output_text(),
            Font::Body,
            inner,
            theme.ink,
            Align::Left,
        );
        let area = rect(width - 12.0 - size, top + 26.0, size, 32.0);
        ui.button(area, "바꾸기", false, Action::PickOutput);

        let mut y = top + 74.0;
        label(ui, "파일 형식", y, width);
        let formats = [
            Choice {
                title: "실행하면 풀리는 exe",
                detail: "다른 PC에서 더블 클릭만 하면 됩니다",
                on: !self.zip,
                danger: false,
                action: Action::Format(false),
            },
            Choice {
                title: "ZIP 파일",
                detail: "결과가 2GB를 넘을 때 고르세요",
                on: self.zip,
                danger: false,
                action: Action::Format(true),
            },
        ];
        y = draw_choices(ui, width, y + 26.0, true, formats.into());

        let mut extras = Vec::new();
        if self.has_vscode {
            extras.push(Choice {
                title: "VS Code 설정과 확장",
                detail: "기본으로는 빼서 용량을 줄입니다",
                on: self.vscode,
                danger: false,
                action: Action::ToggleVscode,
            });
        }
        if self.has_ssh {
            extras.push(Choice {
                title: "SSH 개인 키 (.ssh)",
                detail: "넣으면 이 파일을 남에게 주면 안 됩니다",
                on: self.ssh,
                danger: true,
                action: Action::ToggleSsh,
            });
        }
        if !extras.is_empty() {
            label(ui, "추가로 넣을 것", y + 16.0, width);
            draw_choices(ui, width, y + 42.0, false, extras);
        }
    }

    fn draw_progress(&self, ui: &mut Surface, width: f32, top: f32) {
        let theme = ui.theme;
        let (done, total, name) = &self.progress;
        let (ratio, text) = if *total == 0 {
            (0.0, "파일 목록을 만드는 중".into())
        } else {
            let ratio = *done as f32 / *total as f32;
            let (done, total) = (short_size(*done), short_size(*total));
            (ratio, format!("{:.0}%, {done} / {total}", ratio * 100.0))
        };
        let full = width - 32.0;
        ui.canvas
            .fill(rect(16.0, top + 8.0, full, 6.0), 3.0, theme.line);
        ui.canvas
            .fill(rect(16.0, top + 8.0, full * ratio, 6.0), 3.0, theme.accent);
        let area = rect(16.0, top + 24.0, full, 20.0);
        ui.canvas
            .text(&text, Font::Strong, area, theme.ink, Align::Left);
        let area = rect(16.0, top + 48.0, full, 20.0);
        ui.canvas
            .text(name, Font::Note, area, theme.sub, Align::Left);
    }

    fn report_text(&self, report: &Report) -> String {
        let mut text = format!(
            "{}\n파일 {}개, {} → {}",
            self.output.display(),
            report.files,
            megabytes(report.bytes),
            megabytes(report.output_size)
        );
        if !self.zip && report.output_size > backup::MAX_EXE_SIZE {
            text.push_str(
                "\n\n2GB가 넘어 exe로 실행되지 않을 수 있습니다. 압축 프로그램으로는 열 수 있습니다.",
            );
        }
        if !report.failed.is_empty() {
            text.push_str(&format!(
                "\n\n처리하지 못한 파일 {}개(사용 중일 수 있습니다)\n{}",
                report.failed.len(),
                list(&report.failed)
            ));
        }
        text
    }

    /// 파일 이름이 잘리지 않게 사용자 폴더는 짧게 쓴다.
    fn output_text(&self) -> String {
        let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
        match home.and_then(|home| self.output.strip_prefix(home).ok().map(Path::to_path_buf)) {
            Some(rest) => format!("내 폴더\\{}", rest.display()),
            None => self.output.display().to_string(),
        }
    }
}

fn label(ui: &Surface, text: &str, y: f32, width: f32) {
    let area = rect(16.0, y, width - 32.0, 20.0);
    ui.canvas
        .text(text, Font::Label, area, ui.theme.sub, Align::Left);
}

struct Choice {
    title: &'static str,
    detail: &'static str,
    on: bool,
    danger: bool,
    action: Action,
}

/// 선택지를 카드 하나에 쌓고 카드 아래쪽 위치를 돌려준다.
fn draw_choices(ui: &mut Surface, width: f32, top: f32, radio: bool, choices: Vec<Choice>) -> f32 {
    const ROW: f32 = 64.0;
    let theme = ui.theme;
    let bottom = top + ROW * choices.len() as f32;
    let card = rect(12.0, top, width - 24.0, bottom - top);
    ui.canvas.fill(card, 8.0, theme.card);
    for (index, choice) in choices.into_iter().enumerate() {
        let y = top + ROW * index as f32;
        let area = rect(12.0, y, width - 24.0, ROW);
        ui.hot(area, 8.0, choice.action, false);
        if index > 0 {
            ui.line(13.0, y, width - 26.0);
        }
        let mark = rect(26.0, y + 13.0, 18.0, 18.0);
        let radius = if radio { 9.0 } else { 4.0 };
        if !choice.on {
            ui.canvas.border(mark, radius, 1.0, theme.sub);
        } else {
            ui.canvas.fill(mark, radius, theme.accent);
            if radio {
                ui.canvas
                    .fill(rect(31.0, y + 18.0, 8.0, 8.0), 4.0, theme.on_accent);
            } else {
                ui.glyph(glyph::CHECK, Font::IconSmall, mark, theme.on_accent);
            }
        }
        let text = |dy: f32| rect(56.0, y + dy, width - 80.0, 20.0);
        ui.canvas
            .text(choice.title, Font::Body, text(12.0), theme.ink, Align::Left);
        let color = if choice.danger { theme.warn } else { theme.sub };
        ui.canvas
            .text(choice.detail, Font::Note, text(32.0), color, Align::Left);
    }
    ui.canvas.border(card, 8.0, 1.0, theme.line);
    bottom
}

fn short_size(bytes: u64) -> String {
    if bytes >= 1 << 30 {
        format!("{:.1} GB", bytes as f64 / (1u64 << 30) as f64)
    } else {
        format!("{:.0} MB", bytes as f64 / (1u64 << 20) as f64)
    }
}
