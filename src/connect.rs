//! 설치된 AI 프로그램을 찾아 이 앱을 MCP 서버로 등록하거나 뺀다.

use std::{
    fs,
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

use anyhow::{Context, Result, bail};
use serde_json::{Map, Value, json};
use windows::Win32::System::Threading::CREATE_NO_WINDOW;

use crate::{exe, install::retry};

/// AI 프로그램의 설정에 적는 이름.
pub const NAME: &str = "hossam-app-manager";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Client {
    ClaudeCode,
    ClaudeDesktop,
    Codex,
}

impl Client {
    const ALL: [Self; 3] = [Self::ClaudeCode, Self::ClaudeDesktop, Self::Codex];

    pub fn title(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::ClaudeDesktop => "Claude 데스크톱",
            Self::Codex => "Codex",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum State {
    No,
    Yes,
    /// 다른 폴더에 있는 이 앱이나 다른 명령이 같은 이름으로 등록되어 있다.
    Elsewhere,
}

/// 설정 파일을 찾을 자리. 시험할 때 실제 설정을 건드리지 않게 따로 받는다.
pub struct Places {
    home: PathBuf,
    roaming: PathBuf,
    local: PathBuf,
    claude: Option<PathBuf>,
    codex: Option<PathBuf>,
    path: Vec<PathBuf>,
}

impl Places {
    pub fn system() -> Self {
        let folder = |name: &str| {
            let value = std::env::var_os(name).filter(|value| !value.is_empty());
            value.map(PathBuf::from)
        };
        let home = folder("USERPROFILE").unwrap_or_default();
        Self {
            roaming: folder("APPDATA").unwrap_or_else(|| home.join(r"AppData\Roaming")),
            local: folder("LOCALAPPDATA").unwrap_or_else(|| home.join(r"AppData\Local")),
            claude: folder("CLAUDE_CONFIG_DIR"),
            codex: folder("CODEX_HOME"),
            path: std::env::var_os("PATH")
                .map(|path| std::env::split_paths(&path).collect())
                .unwrap_or_default(),
            home,
        }
    }

    /// 설치된 AI 프로그램과 등록 상태.
    pub fn find(&self, exe: &Path) -> Vec<(Client, State)> {
        let found = Client::ALL.into_iter();
        let found = found.filter(|client| self.installed(*client));
        found
            .map(|client| (client, self.state(client, exe)))
            .collect()
    }

    fn installed(&self, client: Client) -> bool {
        match client {
            Client::ClaudeCode => self.claude_cli().is_some(),
            Client::ClaudeDesktop => {
                self.roaming.join("Claude").is_dir() || self.packaged().is_some()
            }
            Client::Codex => self.codex_home().is_dir(),
        }
    }

    fn claude_cli(&self) -> Option<PathBuf> {
        let dirs = [self.home.join(r".local\bin"), self.roaming.join("npm")];
        dirs.iter()
            .chain(&self.path)
            .flat_map(|dir| ["claude.exe", "claude.cmd"].map(|name| dir.join(name)))
            .find(|path| path.is_file())
    }

    /// 스토어 방식으로 설치한 Claude 데스크톱이 실제로 쓰는 설정 폴더.
    fn packaged(&self) -> Option<PathBuf> {
        let list = fs::read_dir(self.local.join("Packages")).ok()?;
        list.flatten()
            .filter(|x| x.file_name().to_string_lossy().starts_with("Claude_"))
            .map(|x| x.path().join(r"LocalCache\Roaming\Claude"))
            .find(|path| path.is_dir())
    }

    fn codex_home(&self) -> PathBuf {
        let home = self.codex.clone();
        home.unwrap_or_else(|| self.home.join(".codex"))
    }

    fn file(&self, client: Client) -> PathBuf {
        match client {
            Client::ClaudeCode => self
                .claude
                .as_ref()
                .unwrap_or(&self.home)
                .join(".claude.json"),
            Client::ClaudeDesktop => self
                .packaged()
                .unwrap_or_else(|| self.roaming.join("Claude"))
                .join("claude_desktop_config.json"),
            Client::Codex => self.codex_home().join("config.toml"),
        }
    }

    /// JSON 설정에 등록된 이 앱의 내용.
    fn server(&self, client: Client) -> Option<Value> {
        let text = fs::read_to_string(self.file(client)).ok()?;
        let mut config: Value = serde_json::from_str(bare(&text)).ok()?;
        let server = config.get_mut("mcpServers")?.get_mut(NAME)?.take();
        server.is_object().then_some(server)
    }

    fn state(&self, client: Client, exe: &Path) -> State {
        let command = if client == Client::Codex {
            let text = fs::read_to_string(self.file(client)).unwrap_or_default();
            let found = section(&text);
            found.map(|(start, end)| toml_command(&text[start..end]))
        } else {
            self.server(client).map(|server| {
                let ours = server["args"] == json!(["--mcp"]);
                ours.then(|| server["command"].as_str().map(String::from))
                    .flatten()
            })
        };
        match command {
            None => State::No,
            Some(Some(path)) if exe::same_path(Path::new(&path), exe) => State::Yes,
            Some(_) => State::Elsewhere,
        }
    }

    pub fn add(&self, client: Client, exe: &Path) -> Result<()> {
        match client {
            Client::ClaudeCode => {
                let before = self.server(client);
                if before.is_some() {
                    self.remove(client)?;
                }
                let exe = exe.to_string_lossy();
                let args = ["add", "--scope", "user", NAME, "--", &exe, "--mcp"];
                if let Err(error) = self.claude(&args) {
                    // 새로 넣지 못했으면 있던 등록을 되돌린다.
                    if let Some(before) = before {
                        let before = before.to_string();
                        self.claude(&["add-json", "--scope", "user", NAME, &before])
                            .context("이전 등록도 되돌리지 못했습니다")?;
                    }
                    return Err(error);
                }
            }
            Client::ClaudeDesktop => self.edit_json(|servers| {
                servers.insert(NAME.into(), entry(exe));
            })?,
            Client::Codex => {
                self.edit_toml(Some(exe))?;
            }
        }
        // 조직의 규칙 등으로 오류 없이 무시될 수 있어 실제로 들어갔는지 본다.
        if self.state(client, exe) != State::Yes {
            bail!("{}의 설정에 등록되지 않았습니다.", client.title());
        }
        Ok(())
    }

    pub fn remove(&self, client: Client) -> Result<()> {
        match client {
            Client::ClaudeCode => self.claude(&["remove", "--scope", "user", NAME]),
            Client::ClaudeDesktop => self.edit_json(|servers| {
                servers.shift_remove(NAME);
            }),
            Client::Codex => self.edit_toml(None),
        }
    }

    /// Claude Code의 설정은 대화마다 바뀌는 큰 파일이라 직접 고치지 않고 Claude Code에 맡긴다.
    fn claude(&self, args: &[&str]) -> Result<()> {
        let cli = self
            .claude_cli()
            .context("Claude Code를 찾지 못했습니다.")?;
        let mut command = Command::new(cli);
        command.arg("mcp").args(args).env("USERPROFILE", &self.home);
        if let Some(claude) = &self.claude {
            command.env("CLAUDE_CONFIG_DIR", claude);
        }
        let output = command
            .current_dir(&self.home)
            .stdin(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW.0)
            .output()
            .context("Claude Code를 실행하지 못했습니다")?;
        if !output.status.success() {
            let text = String::from_utf8_lossy(&output.stderr);
            let line = text.lines().find(|line| !line.trim().is_empty());
            bail!(
                "Claude Code가 거절했습니다. {}",
                line.unwrap_or_default().trim()
            );
        }
        Ok(())
    }

    fn edit_json(&self, edit: impl FnOnce(&mut Map<String, Value>)) -> Result<()> {
        let path = self.file(Client::ClaudeDesktop);
        let text = read(&path)?;
        let mut config: Value = match bare(&text).trim() {
            "" => json!({}),
            text => serde_json::from_str(text).with_context(|| broken(&path))?,
        };
        let servers = config
            .as_object_mut()
            .map(|config| config.entry("mcpServers").or_insert_with(|| json!({})))
            .and_then(Value::as_object_mut);
        edit(servers.with_context(|| broken(&path))?);
        write(&path, &(serde_json::to_string_pretty(&config)? + "\n"))
    }

    /// 주석과 순서를 그대로 두려고 이 앱의 자리만 글로 바꾼다. `exe`가 없으면 지우기만 한다.
    fn edit_toml(&self, exe: Option<&Path>) -> Result<()> {
        let path = self.file(Client::Codex);
        let mut text = read(&path)?;
        while let Some((start, end)) = section(&text) {
            text.replace_range(start..end, "");
        }
        if written_by_hand(&text) {
            bail!(
                "config.toml에 이 앱이나 mcp_servers가 다른 모양으로 적혀 있어 직접 고쳐야 합니다."
            );
        }
        if let Some(exe) = exe {
            let line = if text.contains("\r\n") { "\r\n" } else { "\n" };
            let kept = text.trim_end().len();
            text.truncate(kept);
            if !text.is_empty() {
                text += &line.repeat(2);
            }
            // 승인과 업데이트를 기다릴 수 있게 시간을 늘린다. 기본값은 1분이다.
            let lines = [
                format!("[mcp_servers.{NAME}]"),
                format!("command = {}", json!(exe.to_string_lossy())),
                "args = [\"--mcp\"]".into(),
                "tool_timeout_sec = 1800".into(),
            ];
            for part in lines {
                text += &(part + line);
            }
        }
        write(&path, &text)
    }
}

fn entry(exe: &Path) -> Value {
    json!({"command": exe.to_string_lossy(), "args": ["--mcp"]})
}

/// 그 밖의 AI 프로그램에 붙여 넣을 설정.
pub fn snippet(exe: &Path) -> String {
    let config = json!({"mcpServers": {NAME: entry(exe)}});
    serde_json::to_string_pretty(&config).unwrap_or_default()
}

fn bare(text: &str) -> &str {
    text.trim_start_matches('\u{feff}')
}

fn broken(path: &Path) -> String {
    format!(
        "설정 파일의 내용을 알 수 없어 고치지 않았습니다.\n{}",
        path.display()
    )
}

fn read(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        result => result.with_context(|| broken(path)),
    }
}

/// 임시 파일에 다 쓴 뒤 바꿔 끼운다. 도중에 꺼져도 이전 설정이 남는다.
fn write(path: &Path, text: &str) -> Result<()> {
    // 설정 파일이 링크면 링크는 두고 가리키는 파일을 바꾼다.
    let path = &fs::canonicalize(path).unwrap_or_else(|_| path.into());
    let temp = path.with_extension("ham-tmp");
    fs::write(&temp, text)
        .and_then(|()| retry(|| fs::rename(&temp, path)))
        .with_context(|| format!("설정 파일을 저장하지 못했습니다.\n{}", path.display()))
}

/// 표의 머리줄이면 표의 이름.
fn table(line: &str) -> Option<String> {
    let name = line.trim().strip_prefix('[')?;
    let name = name.trim_start_matches('[').split(']').next()?;
    Some(name.replace(['"', '\'', ' '], ""))
}

fn is_ours(name: &str) -> bool {
    let rest = name.strip_prefix("mcp_servers.");
    let rest = rest.and_then(|rest| rest.strip_prefix(NAME));
    rest.is_some_and(|rest| rest.is_empty() || rest.starts_with('.'))
}

/// 이 앱의 표가 아닌 곳에 이 앱의 설정이 있거나 mcp_servers가 한 줄로 적혀 있다.
/// 그대로 표를 더하면 같은 이름이 겹쳐 Codex가 설정을 읽지 못한다.
fn written_by_hand(text: &str) -> bool {
    let mut inside = String::new();
    text.lines().any(|line| {
        if let Some(name) = table(line) {
            inside = name + ".";
            return false;
        }
        let Some((key, _)) = line.split_once('=') else {
            return false;
        };
        let name = format!("{inside}{}", key.replace(['"', '\'', ' ', '\t'], ""));
        !is_ours(inside.trim_end_matches('.')) && (name == "mcp_servers" || is_ours(&name))
    })
}

/// config.toml에서 이 앱의 표와 그 아래 표가 차지하는 자리.
/// 마지막 설정 뒤의 주석은 다음 표의 것일 수 있어 넣지 않는다.
fn section(text: &str) -> Option<(usize, usize)> {
    let mut found: Option<(usize, usize)> = None;
    let mut place = 0;
    for line in text.split_inclusive('\n') {
        let end = place + line.len();
        let bare = line.trim();
        match (&mut found, table(line)) {
            (None, Some(name)) if is_ours(&name) => found = Some((place, end)),
            (Some(_), Some(name)) if !is_ours(&name) => break,
            // 바로 뒤의 빈 줄은 이 표와 함께 지운다.
            (Some((_, last)), _) if bare.is_empty() && *last == place => *last = end,
            (Some((_, last)), _) if !bare.is_empty() && !bare.starts_with('#') => *last = end,
            _ => {}
        }
        place = end;
    }
    found
}

/// 이 앱의 표에서 실행할 파일을 읽는다. 이 앱이 적은 형식이 아니면 `None`.
fn toml_command(section: &str) -> Option<String> {
    let value = |name: &str| {
        section.lines().find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == name).then(|| value.trim())
        })
    };
    if value("args")?.replace(['"', '\''], "") != "[--mcp]" {
        return None;
    }
    let command = value("command")?;
    match command.strip_prefix('\'') {
        Some(text) => Some(text.strip_suffix('\'')?.into()),
        None => serde_json::from_str(command).ok(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn places(home: &Path) -> Places {
        Places {
            home: home.into(),
            roaming: home.join("Roaming"),
            local: home.join("Local"),
            claude: None,
            codex: None,
            path: Vec::new(),
        }
    }

    const EXE: &str = r"C:\내 앱\HossamAppManager.exe";
    const OTHER: &str = r"D:\HossamAppManager.exe";

    #[test]
    fn 설치된_것만_찾는다() {
        let dir = tempfile::tempdir().unwrap();
        assert!(places(dir.path()).find(Path::new(EXE)).is_empty());
        fs::create_dir_all(dir.path().join(r".local\bin")).unwrap();
        fs::write(dir.path().join(r".local\bin\claude.exe"), "").unwrap();
        fs::write(
            dir.path().join(".claude.json"),
            json!({"mcpServers": {NAME: {"type": "stdio", "command": EXE, "args": ["--mcp"]}}})
                .to_string(),
        )
        .unwrap();
        let places = places(dir.path());
        let found = places.find(Path::new(&EXE.to_uppercase()));
        assert_eq!(found, [(Client::ClaudeCode, State::Yes)]);
        let found = places.find(Path::new(OTHER));
        assert_eq!(found, [(Client::ClaudeCode, State::Elsewhere)]);
    }

    #[test]
    fn 데스크톱_설정의_다른_내용과_순서를_지킨다() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let folder = dir.path().join(r"Roaming\Claude");
        fs::create_dir_all(&folder).unwrap();
        let (client, exe) = (Client::ClaudeDesktop, Path::new(EXE));
        places.add(client, exe).unwrap();
        assert_eq!(places.find(exe), [(client, State::Yes)]);

        let file = folder.join("claude_desktop_config.json");
        let before = "{\n  \"z\": 1,\n  \"mcpServers\": {\n    \"b\": {\n      \"command\": \"b\"\n    },\n    \"a\": {}\n  },\n  \"c\": null\n}\n";
        fs::write(&file, format!("\u{feff}{before}")).unwrap();
        places.add(client, Path::new(OTHER)).unwrap();
        assert_eq!(places.find(exe), [(client, State::Elsewhere)]);
        places.add(client, exe).unwrap();
        assert_eq!(places.find(exe), [(client, State::Yes)]);
        places.remove(client).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), before);

        fs::write(&file, "{ 깨진").unwrap();
        assert!(places.add(client, exe).is_err());
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ 깨진");

        // 스토어 방식은 다른 폴더를 쓴다.
        let packaged = r"Local\Packages\Claude_x\LocalCache\Roaming\Claude";
        fs::create_dir_all(dir.path().join(packaged)).unwrap();
        places.add(client, exe).unwrap();
        assert_eq!(places.find(exe), [(client, State::Yes)]);
        assert_eq!(fs::read_to_string(&file).unwrap(), "{ 깨진");
    }

    #[test]
    fn 코덱스_설정은_자기_자리만_바꾼다() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        fs::create_dir(dir.path().join(".codex")).unwrap();
        let file = dir.path().join(r".codex\config.toml");
        let (client, exe) = (Client::Codex, Path::new(EXE));
        let before = "# 설정\r\nmodel = \"a\"\r\n\r\n[mcp_servers.other]\r\ncommand = 'x'\r\n";
        fs::write(&file, before).unwrap();
        assert_eq!(places.find(exe), [(client, State::No)]);
        places.add(client, exe).unwrap();
        places.add(client, exe).unwrap();
        assert_eq!(places.find(exe), [(client, State::Yes)]);
        assert_eq!(places.find(Path::new(OTHER)), [(client, State::Elsewhere)]);
        let text = fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(before) && text.matches(NAME).count() == 1);

        // 사용자가 손으로 적은 모양도 찾아서 바꾼다.
        let hand = format!(
            "[mcp_servers.\"{NAME}\"]\ncommand = '{EXE}'\nargs = ['--mcp']\n\
             [mcp_servers.{NAME}.env]\nA = \"1\"\n[tail]\nb = 1\n"
        );
        fs::write(&file, &hand).unwrap();
        assert_eq!(places.find(exe), [(client, State::Yes)]);
        places.remove(client).unwrap();
        assert_eq!(fs::read_to_string(&file).unwrap(), "[tail]\nb = 1\n");

        for hand in [
            "mcp_servers = { a = { command = 'x' } }\n".into(),
            format!("mcp_servers.{NAME} = {{ command = 'x' }}\n"),
            format!("[mcp_servers]\n\"{NAME}\".command = 'x'\n"),
        ] {
            fs::write(&file, &hand).unwrap();
            assert!(places.add(client, exe).is_err());
            assert!(places.remove(client).is_err());
            assert_eq!(fs::read_to_string(&file).unwrap(), hand);
        }

        // 표 뒤에 적은 주석은 남긴다.
        let tail = "# 아래는 내가 쓰는 것\n[tail]\nb = 1\n";
        let text = format!(
            "a = 1\n\n[mcp_servers.{NAME}]\n# 설명\ncommand = 'x'\nargs = [\n  '--mcp',\n]\n\n{tail}"
        );
        fs::write(&file, text).unwrap();
        places.remove(client).unwrap();
        assert_eq!(
            fs::read_to_string(&file).unwrap(),
            format!("a = 1\n\n{tail}")
        );
    }

    #[test]
    fn 클로드_코드에_바꿔_넣지_못하면_이전_등록을_되돌린다() {
        let dir = tempfile::tempdir().unwrap();
        let places = places(dir.path());
        let bin = dir.path().join(r".local\bin");
        fs::create_dir_all(&bin).unwrap();
        // 등록만 거절하고 받은 명령을 적어 두는 가짜 Claude Code.
        let script =
            "@echo %2>>\"%~dp0log.txt\"\r\n@if \"%2\"==\"add\" exit /b 1\r\n@exit /b 0\r\n";
        fs::write(bin.join("claude.cmd"), script).unwrap();
        let config = json!({"mcpServers": {NAME: {"command": OTHER, "args": ["--mcp"]}}});
        fs::write(dir.path().join(".claude.json"), config.to_string()).unwrap();
        assert!(places.add(Client::ClaudeCode, Path::new(EXE)).is_err());
        let log = fs::read_to_string(bin.join("log.txt")).unwrap();
        let steps: Vec<_> = log.lines().map(str::trim).collect();
        assert_eq!(steps, ["remove", "add", "add-json"]);
    }

    #[test]
    fn 복사할_설정은_json이다() {
        let config: Value = serde_json::from_str(&snippet(Path::new(EXE))).unwrap();
        assert_eq!(config["mcpServers"][NAME]["command"], EXE);
    }
}
