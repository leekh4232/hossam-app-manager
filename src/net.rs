//! Windows의 WinHTTP로 내려받기. 프록시 설정과 인증서는 Windows의 것을 쓴다.

use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read, Write},
    path::Path,
};

use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use windows::{
    Win32::Networking::WinHttp::*,
    core::{Error, HSTRING, PCWSTR, w},
};

const BUFFER: usize = 1 << 16;
/// 버전 정보로 이보다 큰 글이 오면 잘못된 응답이다.
const MAX_TEXT: usize = 16 << 20;
/// 이 시간(밀리초) 동안 한 바이트도 오지 않으면 포기한다.
const TIMEOUT: i32 = 30_000;

/// 시험용 서버. 배포하는 exe에는 들어가지 않도록 빌드할 때만 정한다.
pub const TEST_SERVER: Option<&str> = option_env!("HAM_TEST_SERVER");

struct Handle(*mut c_void);

impl Handle {
    fn new(handle: *mut c_void) -> Result<Self> {
        if handle.is_null() {
            return Err(Error::from_thread().into());
        }
        Ok(Self(handle))
    }
}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: new()에서 받은 핸들이다.
        let _ = unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub struct Response {
    pub status: u32,
    /// 응답이 알려 준 길이. 모르면 0.
    pub length: u64,
    request: Handle,
    // 요청보다 나중에 닫아야 한다.
    _connection: Handle,
    _session: Handle,
}

pub fn get(url: &str) -> Result<Response> {
    request(w!("GET"), url)
        .with_context(|| format!("{}에 연결하지 못했습니다", host(url).unwrap_or(url)))
}

/// 내용은 받지 않고 크기만 알아본다.
pub fn size(url: &str) -> Result<u64> {
    let response = request(w!("HEAD"), url)?;
    if response.status != 200 {
        bail!("서버가 거부했습니다({})", response.status);
    }
    Ok(response.length)
}

fn host(url: &str) -> Option<&str> {
    url.split_once("://")?.1.split('/').next()
}

fn request(method: PCWSTR, url: &str) -> Result<Response> {
    let testing = TEST_SERVER.is_some_and(|server| url.starts_with(server));
    let (secure, rest) = match url.split_once("://") {
        Some(("https", rest)) => (true, rest),
        Some(("http", rest)) if testing => (false, rest),
        _ => bail!("https 주소가 아닙니다: {url}"),
    };
    let (server, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
    let (server, port) = match server.split_once(':') {
        Some((server, port)) => (server, port.parse()?),
        None => (server, if secure { 443 } else { 80 }),
    };
    let agent = HSTRING::from(concat!("HossamAppManager/", env!("CARGO_PKG_VERSION")));
    let flags = if secure {
        WINHTTP_FLAG_SECURE
    } else {
        Default::default()
    };
    // SAFETY: 문자열은 호출이 끝날 때까지 살아 있고, 핸들은 Drop에서 거꾸로 닫힌다.
    unsafe {
        let session = Handle::new(WinHttpOpen(
            &agent,
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            None,
            None,
            0,
        ))?;
        WinHttpSetTimeouts(session.0, TIMEOUT, TIMEOUT, TIMEOUT, TIMEOUT)?;
        let connection = Handle::new(WinHttpConnect(session.0, &HSTRING::from(server), port, 0))?;
        // https에서 http로 넘기는 응답은 WinHTTP가 기본으로 거부한다.
        let request = Handle::new(WinHttpOpenRequest(
            connection.0,
            method,
            &HSTRING::from(path),
            None,
            None,
            std::ptr::null(),
            flags,
        ))?;
        WinHttpSendRequest(request.0, None, None, 0, 0, 0)?;
        WinHttpReceiveResponse(request.0, std::ptr::null_mut())?;
        let status = header(&request, WINHTTP_QUERY_STATUS_CODE)
            .and_then(|text| text.parse().ok())
            .context("서버의 응답을 읽지 못했습니다")?;
        let length = header(&request, WINHTTP_QUERY_CONTENT_LENGTH)
            .and_then(|text| text.parse().ok())
            .unwrap_or(0);
        Ok(Response {
            status,
            length,
            request,
            _connection: connection,
            _session: session,
        })
    }
}

/// 짧은 응답 머리말 하나.
fn header(request: &Handle, kind: u32) -> Option<String> {
    let mut buffer = [0u16; 64];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: 버퍼의 크기를 함께 넘긴다.
    unsafe {
        WinHttpQueryHeaders(
            request.0,
            kind,
            PCWSTR::null(),
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&buffer[..size as usize / 2]))
}

impl Response {
    /// 조각마다 `f`를 부른다.
    fn read(&self, mut f: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut buffer = vec![0u8; BUFFER];
        loop {
            let mut read = 0;
            // SAFETY: 버퍼의 크기를 함께 넘긴다.
            unsafe {
                WinHttpReadData(
                    self.request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut read,
                )
            }
            .context("내려받다가 연결이 끊겼습니다")?;
            if read == 0 {
                return Ok(());
            }
            f(&buffer[..read as usize])?;
        }
    }

    pub fn text(&self) -> Result<String> {
        let mut bytes = Vec::new();
        self.read(|part| {
            if bytes.len() + part.len() > MAX_TEXT {
                bail!("응답이 너무 큽니다");
            }
            bytes.extend_from_slice(part);
            Ok(())
        })?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    }
}

/// 파일로 받고 SHA-256을 돌려준다. `progress`가 `false`를 돌려주면 멈춘다.
pub fn download(
    url: &str,
    path: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<String> {
    let response = get(url)?;
    if response.status != 200 {
        bail!("내려받지 못했습니다(서버 응답 {})", response.status);
    }
    let mut file = File::create(path)?;
    let mut hash = Sha256::new();
    let mut done = 0;
    response.read(|part| {
        file.write_all(part)?;
        hash.update(part);
        done += part.len() as u64;
        if !progress(done, response.length) {
            bail!("중지했습니다");
        }
        Ok(())
    })?;
    if response.length > 0 && done != response.length {
        bail!("파일을 끝까지 받지 못했습니다");
    }
    Ok(hex(&hash.finalize()))
}

pub fn hash_file(path: &Path) -> io::Result<String> {
    let mut hash = Sha256::new();
    let mut file = File::open(path)?;
    let mut buffer = vec![0u8; BUFFER];
    loop {
        match file.read(&mut buffer)? {
            0 => break,
            read => hash.update(&buffer[..read]),
        }
    }
    Ok(hex(&hash.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn 암호화되지_않은_주소는_거부한다() {
        for url in ["http://example.com/a", "file:///C:/a", "example.com"] {
            assert!(get(url).is_err(), "{url}");
        }
    }

    #[test]
    fn 파일의_해시를_구한다() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        std::fs::write(&path, "abc").unwrap();
        assert_eq!(
            hash_file(&path).unwrap(),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
