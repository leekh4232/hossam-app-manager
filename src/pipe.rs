//! AI 프로그램의 중계 프로세스와 상주 중인 앱을 잇는 명명된 파이프. 같은 사용자만 연결할 수 있다.

use std::{
    fs::{File, OpenOptions},
    io::{Read, Write},
    os::windows::{
        fs::OpenOptionsExt,
        io::{AsRawHandle, FromRawHandle},
    },
    path::Path,
    thread,
    time::Duration,
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use windows::{
    Win32::{
        Foundation::{
            CloseHandle, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL, LocalFree,
        },
        Security::{
            Authorization::{
                ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
                SDDL_REVISION_1,
            },
            GetTokenInformation, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES, TOKEN_QUERY,
            TOKEN_USER, TokenUser,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
        },
        System::{
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeServerProcessId,
                PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
                PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, PeekNamedPipe,
            },
            Threading::{GetCurrentProcess, OpenProcessToken},
        },
    },
    core::{HSTRING, PWSTR},
};

use crate::exe;

/// 확인하는 간격. 사람이 느끼지 못할 만큼 짧게 둔다.
const STEP: Duration = Duration::from_millis(15);

/// 폴더마다 다른 이름을 쓴다. 다른 폴더에 있는 이 앱과 섞이지 않는다.
pub fn name(base: &Path) -> String {
    let base = base.canonicalize().unwrap_or_else(|_| base.into());
    let hash = Sha256::digest(base.to_string_lossy().to_lowercase());
    let id: String = hash.iter().take(8).map(|x| format!("{x:02x}")).collect();
    format!(r"\\.\pipe\HossamAppManager.{id}")
}

/// 연결을 받을 자리. 하나를 넘겨주기 전에 다음 자리를 만들어 두어 끊기는 순간이 없다.
pub struct Listener {
    name: String,
    next: File,
}

impl Listener {
    pub fn new(name: &str) -> Result<Self> {
        Ok(Self {
            name: name.into(),
            next: create(name, true)?,
        })
    }

    /// 연결될 때까지 기다린다.
    pub fn accept(&mut self) -> Result<File> {
        // SAFETY: 살아 있는 파이프의 핸들이다.
        let result = unsafe { ConnectNamedPipe(HANDLE(self.next.as_raw_handle()), None) };
        let next = create(&self.name, false)?;
        let pipe = std::mem::replace(&mut self.next, next);
        match result {
            Err(error) if error.code() != ERROR_PIPE_CONNECTED.to_hresult() => Err(error.into()),
            _ => Ok(pipe),
        }
    }
}

fn create(name: &str, first: bool) -> Result<File> {
    let rule = HSTRING::from(format!("D:P(A;;GA;;;{})", user()?));
    let mut descriptor = PSECURITY_DESCRIPTOR::default();
    let mut mode = PIPE_ACCESS_DUPLEX;
    if first {
        // 다른 프로그램이 같은 이름을 먼저 차지했으면 실패한다.
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    // SAFETY: 보안 정보는 파이프를 만든 뒤에 돌려주고, 새 핸들은 File이 닫는다.
    unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            &rule,
            SDDL_REVISION_1,
            &mut descriptor,
            None,
        )?;
        let security = SECURITY_ATTRIBUTES {
            nLength: size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: descriptor.0,
            bInheritHandle: false.into(),
        };
        let pipe = CreateNamedPipeW(
            &HSTRING::from(name),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            1 << 16,
            1 << 16,
            0,
            Some(&security),
        );
        let error = windows::core::Error::from_thread();
        LocalFree(Some(HLOCAL(descriptor.0)));
        if pipe.is_invalid() {
            return Err(error).context("AI 연결을 준비하지 못했습니다");
        }
        Ok(File::from_raw_handle(pipe.0))
    }
}

/// 지금 사용자의 SID.
fn user() -> Result<String> {
    // SAFETY: 버퍼의 크기를 함께 넘기고, 받은 핸들과 글은 바로 돌려준다.
    unsafe {
        let mut token = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut token)?;
        // TOKEN_USER 뒤에 SID가 이어진다. 포인터가 들어 있어 8바이트로 맞춘다.
        let mut buffer = [0u64; 32];
        let mut size = 0;
        let result = GetTokenInformation(
            token,
            TokenUser,
            Some(buffer.as_mut_ptr().cast()),
            size_of_val(&buffer) as u32,
            &mut size,
        );
        let _ = CloseHandle(token);
        result?;
        let sid = (*buffer.as_ptr().cast::<TOKEN_USER>()).User.Sid;
        let mut text = PWSTR::null();
        ConvertSidToStringSidW(sid, &mut text)?;
        let found = text.to_string();
        LocalFree(Some(HLOCAL(text.0.cast())));
        Ok(found?)
    }
}

/// 상주 중인 앱에 연결한다. 켜져 있지 않으면 `None`.
/// `server`가 아닌 프로그램이 같은 이름을 쓰고 있으면 요청을 보내지 않고 오류를 돌려준다.
pub fn connect(name: &str, server: &Path) -> Result<Option<File>> {
    for _ in 0..40 {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            // 받는 쪽이 이 사용자의 권한을 빌려 쓰지 못하게 한다.
            .security_qos_flags(SECURITY_IDENTIFICATION.0)
            .open(name);
        match file {
            Ok(file) => {
                let mut id = 0;
                // SAFETY: 방금 연 파이프의 핸들이다.
                unsafe { GetNamedPipeServerProcessId(HANDLE(file.as_raw_handle()), &mut id)? };
                let found = exe::image(id).unwrap_or_default();
                if !exe::same_path(&found, server) {
                    bail!(
                        "다른 프로그램이 이 앱의 연결 이름을 쓰고 있어 요청을 보내지 않았습니다."
                    );
                }
                return Ok(Some(file));
            }
            Err(error) if error.raw_os_error() == Some(ERROR_PIPE_BUSY.0 as i32) => {
                thread::sleep(Duration::from_millis(50));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error).context("실행 중인 앱에 연결하지 못했습니다"),
        }
    }
    bail!("실행 중인 앱이 바빠서 연결하지 못했습니다.")
}

/// 읽을 수 있는 바이트 수. 상대가 끊었으면 `None`.
fn waiting(pipe: &File) -> Option<u32> {
    let mut size = 0;
    // SAFETY: 크기만 묻는다. 읽지 않으므로 버퍼가 없어도 된다.
    unsafe {
        let pipe = HANDLE(pipe.as_raw_handle());
        PeekNamedPipe(pipe, None, 0, None, Some(&mut size), None).ok()?;
    }
    Some(size)
}

pub fn connected(pipe: &File) -> bool {
    waiting(pipe).is_some()
}

/// 한 줄을 읽는다. 상대가 끊었거나 `keep`이 `false`가 되면 `None`.
pub fn read_line(
    mut pipe: &File,
    limit: usize,
    mut keep: impl FnMut() -> bool,
) -> Result<Option<String>> {
    let mut text = Vec::new();
    loop {
        match waiting(pipe) {
            None => return Ok(None),
            Some(0) if !keep() => return Ok(None),
            Some(0) => thread::sleep(STEP),
            Some(size) => {
                let start = text.len();
                text.resize(start + size as usize, 0);
                pipe.read_exact(&mut text[start..])?;
                if text.last() == Some(&b'\n') {
                    return Ok(Some(String::from_utf8(text)?));
                }
                if text.len() > limit {
                    bail!("요청이 너무 깁니다.");
                }
            }
        }
    }
}

pub fn write_line(mut pipe: &File, text: &str) -> Result<()> {
    pipe.write_all(format!("{text}\n").as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 한_줄씩_주고받는다() {
        let dir = tempfile::tempdir().unwrap();
        let name = name(dir.path());
        let own = std::env::current_exe().unwrap();
        assert!(connect(&name, &own).unwrap().is_none());

        let mut listener = Listener::new(&name).unwrap();
        assert!(Listener::new(&name).is_err(), "이름을 두 번 차지했다");
        let server = thread::spawn(move || {
            for _ in 0..2 {
                let pipe = listener.accept().unwrap();
                let text = read_line(&pipe, 1 << 20, || true).unwrap().unwrap();
                write_line(&pipe, &format!("받음: {}", text.trim_end())).unwrap();
                pipe.sync_all().unwrap();
            }
            // 보내지 않고 끊거나 너무 길게 보내는 쪽에 붙잡히지 않는지 본다.
            let pipe = listener.accept().unwrap();
            assert_eq!(read_line(&pipe, 100, || true).unwrap(), None);
            let pipe = listener.accept().unwrap();
            assert!(read_line(&pipe, 100, || true).is_err());
        });
        for text in ["안녕", &"가".repeat(100_000)] {
            let pipe = connect(&name, &own).unwrap().unwrap();
            write_line(&pipe, text).unwrap();
            let answer = read_line(&pipe, 1 << 20, || true).unwrap().unwrap();
            assert_eq!(answer, format!("받음: {text}\n"));
        }
        let quiet = connect(&name, &own).unwrap().unwrap();
        thread::sleep(Duration::from_millis(50));
        drop(quiet);
        let long = connect(&name, &own).unwrap().unwrap();
        let _ = (&long).write_all(&[b'a'; 200]);
        server.join().unwrap();
    }

    #[test]
    fn 다른_프로그램에는_보내지_않는다() {
        let dir = tempfile::tempdir().unwrap();
        let name = name(dir.path());
        let _listener = Listener::new(&name).unwrap();
        assert!(connect(&name, Path::new(r"C:\Windows\explorer.exe")).is_err());
    }
}
