//! Windows의 WinHTTP로 내려받기. 프록시 설정과 인증서는 Windows의 것을 쓴다.

use std::{
    ffi::c_void,
    fs::File,
    io::{self, Read, Write},
    path::Path,
    sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, sync_channel},
    thread,
    time::Duration,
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
/// 데이터를 기다리는 동안 이만큼마다 중지했는지 본다.
const PATIENCE: Duration = Duration::from_millis(100);
/// 파일에 쓰기를 기다리는 조각의 수.
const QUEUE: usize = 16;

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

struct Request {
    handle: Handle,
    // 요청보다 나중에 닫아야 한다.
    _connection: Handle,
    _session: Handle,
}

pub struct Response {
    pub status: u32,
    /// 응답이 알려 준 길이. 모르면 0.
    pub length: u64,
    request: Request,
}

/// `post`로 받은 답.
pub struct Reply {
    pub status: u32,
    pub text: String,
    /// 요청이 많아 잠시 막았다는 머리말이 있다.
    pub limited: bool,
}

/// 답을 받지 못했다. 까닭에는 보낸 내용이 섞일 수 있어 담지 않는다.
#[derive(Debug)]
pub enum Lost {
    /// 내용을 보내기 전에 실패했다.
    NotSent,
    /// 서버가 받았는지 알 수 없다.
    NoReply,
}

pub fn get(url: &str) -> Result<Response> {
    request(w!("GET"), url).with_context(|| unreachable(url))
}

fn unreachable(url: &str) -> String {
    format!("{}에 연결하지 못했습니다", host(url).unwrap_or(url))
}

/// 내용은 받지 않고 크기만 알아본다.
pub fn size(url: &str) -> Result<u64> {
    let response = request(w!("HEAD"), url)?;
    if response.status != 200 {
        bail!("서버가 거부했습니다({})", response.status);
    }
    Ok(response.length)
}

/// 내용은 받지 않고, 서버가 넘겨준 끝의 주소를 알아본다.
pub fn landing(url: &str) -> Result<(u32, String)> {
    let response = request(w!("HEAD"), url).with_context(|| unreachable(url))?;
    let mut buffer = [0u16; 2048];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: 버퍼의 크기를 함께 넘긴다.
    unsafe {
        WinHttpQueryOption(
            response.request.handle.0,
            WINHTTP_OPTION_URL,
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
        )?
    };
    let text = String::from_utf16_lossy(&buffer[..size as usize / 2]);
    let landed = text.trim_end_matches('\0').to_string();
    Ok((response.status, landed))
}

/// 넘어간 주소로 비밀값이 가지 않게 다른 주소로 넘기는 응답도 그대로 돌려준다.
pub fn post(url: &str, headers: &str, body: &[u8]) -> Result<Reply, Lost> {
    let request = open(w!("POST"), url).map_err(|_| Lost::NotSent)?;
    let headers: Vec<u16> = headers.encode_utf16().collect();
    let size = body.len() as u32;
    let policy = WINHTTP_OPTION_REDIRECT_POLICY_NEVER.to_ne_bytes();
    // SAFETY: 넘기는 값은 호출이 끝날 때까지 살아 있고 크기를 함께 넘긴다.
    unsafe {
        let handle = request.handle.0;
        // 머리말만 먼저 보낸다. 여기까지 실패하면 내용은 나가지 않은 것이 확실하다.
        WinHttpSetOption(Some(handle), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy))
            .and_then(|()| WinHttpSendRequest(handle, Some(&headers), None, 0, size, 0))
            .map_err(|_| Lost::NotSent)?;
        WinHttpWriteData(handle, Some(body.as_ptr().cast()), size, &mut 0)
            .map_err(|_| Lost::NoReply)?;
    }
    let response = receive(request).map_err(|_| Lost::NoReply)?;
    let named = |kind, name| header(&response.request, kind, name);
    let left = named(WINHTTP_QUERY_CUSTOM, w!("X-RateLimit-Remaining"));
    Ok(Reply {
        status: response.status,
        limited: named(WINHTTP_QUERY_RETRY_AFTER, PCWSTR::null()).is_some()
            || left.as_deref() == Some("0"),
        // 상태 코드만으로도 까닭을 알 수 있다.
        text: response.text().unwrap_or_default(),
    })
}

fn host(url: &str) -> Option<&str> {
    url.split_once("://")?.1.split('/').next()
}

fn request(method: PCWSTR, url: &str) -> Result<Response> {
    let request = open(method, url)?;
    // SAFETY: open()에서 받은 핸들이다.
    unsafe { WinHttpSendRequest(request.handle.0, None, None, 0, 0, 0)? };
    receive(request)
}

/// 요청을 준비한다. 아직 연결하지는 않는다.
fn open(method: PCWSTR, url: &str) -> Result<Request> {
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
        let handle = Handle::new(WinHttpOpenRequest(
            connection.0,
            method,
            &HSTRING::from(path),
            None,
            None,
            std::ptr::null(),
            flags,
        ))?;
        Ok(Request {
            handle,
            _connection: connection,
            _session: session,
        })
    }
}

/// 보낸 요청의 응답을 기다린다.
fn receive(request: Request) -> Result<Response> {
    // SAFETY: open()에서 받은 핸들이다.
    unsafe { WinHttpReceiveResponse(request.handle.0, std::ptr::null_mut())? };
    let number = |kind| header(&request, kind, PCWSTR::null());
    let status = number(WINHTTP_QUERY_STATUS_CODE)
        .and_then(|text| text.parse().ok())
        .context("서버의 응답을 읽지 못했습니다")?;
    let length = number(WINHTTP_QUERY_CONTENT_LENGTH)
        .and_then(|text| text.parse().ok())
        .unwrap_or(0);
    Ok(Response {
        status,
        length,
        request,
    })
}

/// 짧은 응답 머리말 하나. `name`은 `WINHTTP_QUERY_CUSTOM`일 때만 쓴다.
fn header(request: &Request, kind: u32, name: PCWSTR) -> Option<String> {
    let mut buffer = [0u16; 64];
    let mut size = size_of_val(&buffer) as u32;
    // SAFETY: 버퍼의 크기를 함께 넘긴다.
    unsafe {
        WinHttpQueryHeaders(
            request.handle.0,
            kind,
            name,
            Some(buffer.as_mut_ptr().cast()),
            &mut size,
            std::ptr::null_mut(),
        )
        .ok()?;
    }
    Some(String::from_utf16_lossy(&buffer[..size as usize / 2]))
}

impl Response {
    pub fn header(&self, name: PCWSTR) -> Option<String> {
        header(&self.request, WINHTTP_QUERY_CUSTOM, name)
    }

    /// 조각마다 `f`를 부른다.
    fn read(&self, mut f: impl FnMut(&[u8]) -> Result<()>) -> Result<()> {
        let mut buffer = vec![0u8; BUFFER];
        loop {
            let (mut ready, mut read) = (0, 0);
            // 온 만큼만 읽는다. 버퍼를 채우라고 하면 조금씩 오는 동안 돌아오지 않는다.
            // SAFETY: 버퍼의 크기를 넘지 않게 읽는다.
            unsafe {
                WinHttpQueryDataAvailable(self.request.handle.0, &mut ready).and_then(|()| {
                    WinHttpReadData(
                        self.request.handle.0,
                        buffer.as_mut_ptr().cast(),
                        ready.min(BUFFER as u32),
                        &mut read,
                    )
                })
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

/// 응답이 알려 준 전체 길이와 받은 조각.
type Part = Result<(u64, Vec<u8>)>;

/// 파일로 받고 SHA-256을 돌려준다. `progress`가 `false`를 돌려주면 멈춘다.
/// WinHTTP가 기다리는 동안에는 끼어들 수 없어 따로 받는다. 멈추면 그 스레드는 기다리던 것이 오거나
/// 시간이 다 되었을 때 스스로 끝난다.
pub fn download(
    url: &str,
    path: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<String> {
    let (sender, parts) = sync_channel(QUEUE);
    let url = url.to_owned();
    thread::spawn(move || {
        if let Err(error) = fetch(&url, &sender) {
            let _ = sender.send(Err(error));
        }
    });
    save(&parts, path, progress)
}

fn fetch(url: &str, sender: &SyncSender<Part>) -> Result<()> {
    let response = get(url)?;
    if response.status != 200 {
        bail!("내려받지 못했습니다(서버 응답 {})", response.status);
    }
    let send = |part: &[u8]| -> Result<()> {
        sender.send(Ok((response.length, part.to_vec())))?;
        Ok(())
    };
    // 내용이 하나도 오지 않아도 길이는 알린다.
    send(&[])?;
    response.read(send)
}

fn save(
    parts: &Receiver<Part>,
    path: &Path,
    progress: &mut dyn FnMut(u64, u64) -> bool,
) -> Result<String> {
    let mut file = File::create(path)?;
    let mut hash = Sha256::new();
    let (mut done, mut total) = (0, 0);
    loop {
        match parts.recv_timeout(PATIENCE) {
            Ok(part) => {
                let (length, part) = part?;
                file.write_all(&part)?;
                hash.update(&part);
                done += part.len() as u64;
                total = length;
            }
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => break,
        }
        if !progress(done, total) {
            bail!("중지했습니다");
        }
    }
    if total > 0 && done != total {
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
    fn 데이터를_기다리는_동안에도_중지한다() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a");
        let (sender, parts) = sync_channel(QUEUE);
        sender.send(Ok((10, b"abc".to_vec()))).unwrap();
        let mut calls = 0;
        // 첫 조각 뒤로는 아무것도 오지 않는다.
        let result = save(&parts, &path, &mut |done, total| {
            assert_eq!((done, total), (3, 10));
            calls += 1;
            calls < 3
        });
        assert_eq!(result.unwrap_err().to_string(), "중지했습니다");
        drop(sender);
        // 다 받기 전에 끊겼다.
        let (sender, parts) = sync_channel(QUEUE);
        sender.send(Ok((10, b"abc".to_vec()))).unwrap();
        drop(sender);
        assert!(save(&parts, &path, &mut |_, _| true).is_err());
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
