//! 데이터 폴더 읽기와 쓰기.

use std::{
    fs::{self, File},
    io::{ErrorKind, Write},
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, bail};
use serde::{Serialize, de::DeserializeOwned};

use crate::{
    feedback::Draft,
    model::{Config, FORMAT_VERSION, State},
};

pub const DATA_DIR: &str = "HossamAppManager.data";
pub const BACKUP_DIR: &str = "backup";
const FEEDBACK: &str = "feedback-draft.json";

pub struct Store {
    base: PathBuf,
}

impl Store {
    /// `base`는 exe가 있는 폴더다.
    pub fn new(base: impl Into<PathBuf>) -> Self {
        Self { base: base.into() }
    }

    pub fn base(&self) -> &Path {
        &self.base
    }

    pub fn data_dir(&self) -> PathBuf {
        self.base.join(DATA_DIR)
    }

    /// 아직 저장한 적이 없으면 `None`.
    pub fn load_config(&self) -> Result<Option<Config>> {
        let config: Option<Config> = self.read("apps.json")?;
        if let Some(config) = &config {
            check_version("apps.json", config.version)?;
        }
        Ok(config)
    }

    pub fn save_config(&self, config: &Config) -> Result<()> {
        self.write("apps.json", config)
    }

    pub fn load_state(&self) -> Result<State> {
        let state: State = self.read("state.json")?.unwrap_or_default();
        check_version("state.json", state.version)?;
        Ok(state)
    }

    pub fn save_state(&self, state: &State) -> Result<()> {
        self.write("state.json", state)
    }

    /// 「불편한 점 보내기」에서 쓰던 글. 읽지 못하면 빈 글로 시작한다.
    pub fn load_feedback(&self) -> Draft {
        self.read(FEEDBACK).ok().flatten().unwrap_or_default()
    }

    /// 빈 글이면 파일을 지운다. 저장하지 못해도 글은 화면에 남아 있어 실패를 알리지 않는다.
    pub fn save_feedback(&self, draft: &Draft) {
        if draft.is_empty() {
            let _ = fs::remove_file(self.data_dir().join(FEEDBACK));
        } else {
            let _ = self.replace(FEEDBACK, draft, false);
        }
    }

    fn read<T: DeserializeOwned>(&self, name: &str) -> Result<Option<T>> {
        let path = self.data_dir().join(name);
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("{}을(를) 읽지 못했습니다", path.display()));
            }
        };
        // 편집기에 따라 맨 앞에 BOM이 붙는다.
        let text = text.trim_start_matches('\u{feff}');
        serde_json::from_str(text)
            .map(Some)
            .with_context(|| format!("{}의 내용이 올바르지 않습니다", path.display()))
    }

    fn write<T: Serialize>(&self, name: &str, value: &T) -> Result<()> {
        self.replace(name, value, true)
    }

    /// 임시 파일에 다 쓴 뒤 바꿔 끼운다. 도중에 꺼져도 이전 파일이 남는다.
    /// `backup`이면 직전 내용도 남긴다.
    fn replace<T: Serialize>(&self, name: &str, value: &T, backup: bool) -> Result<()> {
        let dir = self.data_dir();
        let path = dir.join(name);
        let save = || -> Result<()> {
            let backups = dir.join(BACKUP_DIR);
            fs::create_dir_all(&backups)?;
            let temp = dir.join(format!("{name}.tmp"));
            let mut file = File::create(&temp)?;
            file.write_all(serde_json::to_string_pretty(value)?.as_bytes())?;
            file.sync_all()?;
            drop(file);
            if backup && path.exists() {
                fs::copy(&path, backups.join(name))?;
            }
            fs::rename(&temp, &path)?;
            Ok(())
        };
        save().with_context(|| format!("{}을(를) 저장하지 못했습니다", path.display()))
    }
}

fn check_version(name: &str, version: u32) -> Result<()> {
    if version != FORMAT_VERSION {
        bail!(
            "{name}의 형식 버전 {version}은(는) 이 프로그램이 지원하지 않습니다(지원 버전 {FORMAT_VERSION})"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 저장하고_다시_읽는다() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        assert_eq!(store.load_config().unwrap(), None);

        let mut config = Config::default();
        store.save_config(&config).unwrap();
        config.settings.menu_hotkey = None;
        store.save_config(&config).unwrap();
        assert_eq!(store.load_config().unwrap(), Some(config));

        // 직전 내용이 백업에 남는다.
        let previous = fs::read_to_string(store.data_dir().join("backup/apps.json")).unwrap();
        assert!(previous.contains("Win+Alt+O"));
        assert!(!store.data_dir().join("apps.json.tmp").exists());
    }

    #[test]
    fn bom이_있어도_읽고_새_버전은_거부한다() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::new(dir.path());
        fs::create_dir_all(store.data_dir()).unwrap();
        let path = store.data_dir().join("apps.json");
        fs::write(&path, "\u{feff}{\"version\":1}").unwrap();
        assert!(store.load_config().unwrap().is_some());
        fs::write(&path, "{\"version\":2}").unwrap();
        assert!(store.load_config().is_err());
    }
}
