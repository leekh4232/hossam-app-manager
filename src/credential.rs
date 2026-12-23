//! Windows 자격 증명 관리자에 글 하나를 보관한다.
//!
//! `cmdkey` 같은 명령을 부르면 비밀값이 명령줄 인자로 다른 프로세스에 보이므로 함수를 직접 부른다.

use anyhow::{Context, Result};
use windows::{
    Win32::{
        Foundation::ERROR_NOT_FOUND,
        Security::Credentials::{
            CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW, CredDeleteW, CredFree,
            CredReadW, CredWriteW,
        },
    },
    core::{HSTRING, PCWSTR, PWSTR, w},
};

const TARGET: PCWSTR = w!("io.github.leekh4232.app-manager.feedback");
const FAILED: &str = "Windows 자격 증명 관리자를 쓸 수 없습니다";

/// 비밀값을 보관하는 곳. 시험할 때는 메모리에 둔다.
pub trait Vault: Send + Sync {
    /// 보관한 값이 없으면 `None`.
    fn load(&self) -> Result<Option<String>>;
    fn save(&self, value: &str) -> Result<()>;
    /// 보관한 값이 없으면 아무 일도 하지 않는다.
    fn delete(&self) -> Result<()>;
}

pub struct CredentialManager;

/// 항목이 없으면 `false`.
fn found(result: windows::core::Result<()>) -> Result<bool> {
    match result {
        Err(error) if error.code() == ERROR_NOT_FOUND.to_hresult() => Ok(false),
        other => other.map(|()| true).context(FAILED),
    }
}

impl Vault for CredentialManager {
    fn load(&self) -> Result<Option<String>> {
        let mut item: *mut CREDENTIALW = std::ptr::null_mut();
        // SAFETY: 성공하면 받은 구조체를 다 읽은 뒤에 한 번만 돌려준다.
        unsafe {
            if !found(CredReadW(TARGET, CRED_TYPE_GENERIC, None, &mut item))? {
                return Ok(None);
            }
            let (data, size) = ((*item).CredentialBlob, (*item).CredentialBlobSize as usize);
            let text = if data.is_null() {
                String::new()
            } else {
                String::from_utf8_lossy(std::slice::from_raw_parts(data, size)).into_owned()
            };
            CredFree(item.cast());
            Ok(Some(text))
        }
    }

    fn save(&self, value: &str) -> Result<()> {
        let comment = HSTRING::from("Hossam App Manager");
        let item = CREDENTIALW {
            Type: CRED_TYPE_GENERIC,
            TargetName: PWSTR(TARGET.0.cast_mut()),
            Comment: PWSTR(comment.as_ptr().cast_mut()),
            UserName: PWSTR(w!("github").0.cast_mut()),
            CredentialBlobSize: value.len() as u32,
            CredentialBlob: value.as_ptr().cast_mut(),
            // 이 PC의 이 사용자만 쓴다. 다른 PC로 옮겨 가지 않는다.
            Persist: CRED_PERSIST_LOCAL_MACHINE,
            ..Default::default()
        };
        // SAFETY: 구조체가 가리키는 값은 호출이 끝날 때까지 살아 있고, 이 함수는 읽기만 한다.
        unsafe { CredWriteW(&item, 0) }.context(FAILED)
    }

    fn delete(&self) -> Result<()> {
        // SAFETY: 이름은 정적 문자열이다.
        found(unsafe { CredDeleteW(TARGET, CRED_TYPE_GENERIC, None) }).map(|_| ())
    }
}
