//! 저장된 경로와 실제 경로 사이의 변환.

use std::path::{Component, Path, PathBuf};

/// 저장된 경로를 실제 절대 경로로 바꾼다. 상대 경로의 기준은 exe가 있는 폴더(`base`)다.
pub fn resolve(base: &Path, stored: &str) -> PathBuf {
    normalize(&base.join(expand_env(stored)))
}

/// 절대 경로를 저장할 형태로 바꾼다. 폴더를 다른 PC로 옮겨도 동작하도록
/// `base` 안이면 상대 경로로, 사용자 폴더 안이면 `%USERPROFILE%`로 시작하게 쓴다.
pub fn to_stored(base: &Path, absolute: &Path) -> String {
    let profile = std::env::var_os("USERPROFILE").map(PathBuf::from);
    to_stored_with(base, absolute, profile.as_deref())
}

fn to_stored_with(base: &Path, absolute: &Path, profile: Option<&Path>) -> String {
    let path = normalize(absolute);
    if let Some(rest) = strip_prefix_ignore_case(&path, &normalize(base)) {
        return if rest.as_os_str().is_empty() {
            ".".into()
        } else {
            rest.display().to_string()
        };
    }
    if let Some(profile) = profile
        && let Some(rest) = strip_prefix_ignore_case(&path, &normalize(profile))
    {
        return Path::new("%USERPROFILE%").join(rest).display().to_string();
    }
    path.display().to_string()
}

/// `%이름%`을 환경 변수 값으로 바꾼다. 없는 변수는 그대로 둔다.
pub fn expand_env(text: &str) -> String {
    let mut out = String::new();
    let mut rest = text;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        let value = after.find('%').and_then(|end| {
            // 빈 이름(%%)이나 '='가 든 이름은 var()에 넘길 수 없다.
            let name = &after[..end];
            let valid = !name.is_empty() && !name.contains(['=', '\0']);
            let value = valid.then(|| std::env::var(name).ok()).flatten()?;
            Some((value, end))
        });
        match value {
            Some((value, end)) => {
                out.push_str(&value);
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// 디스크를 보지 않고 `.`과 `..`만 정리한다. 없는 파일의 경로도 다룰 수 있어야 한다.
pub fn normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other),
        }
    }
    out
}

fn strip_prefix_ignore_case(path: &Path, prefix: &Path) -> Option<PathBuf> {
    let mut parts = path.components();
    for expected in prefix.components() {
        let actual = parts.next()?;
        let same = actual.as_os_str().to_string_lossy().to_lowercase()
            == expected.as_os_str().to_string_lossy().to_lowercase();
        if !same {
            return None;
        }
    }
    Some(parts.as_path().to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = r"C:\Users\me\Apps";

    #[test]
    fn 상대_경로는_기준_폴더에서_찾는다() {
        let base = Path::new(BASE);
        assert_eq!(
            resolve(base, r"VSCode\Code.exe"),
            Path::new(r"C:\Users\me\Apps\VSCode\Code.exe")
        );
        assert_eq!(resolve(base, r"..\Apps"), Path::new(BASE));
        assert_eq!(resolve(base, "."), Path::new(BASE));
        assert_eq!(resolve(base, r"D:\x.exe"), Path::new(r"D:\x.exe"));
    }

    #[test]
    fn 옮겨도_동작하는_형태로_저장한다() {
        let store = |p: &str| {
            to_stored_with(
                Path::new(BASE),
                Path::new(p),
                Some(Path::new(r"C:\Users\me")),
            )
        };
        assert_eq!(
            store(r"c:\users\ME\apps\모두의 프린터\a.exe"),
            r"모두의 프린터\a.exe"
        );
        assert_eq!(store(BASE), ".");
        assert_eq!(store(r"C:\Users\me\Desktop"), r"%USERPROFILE%\Desktop");
        assert_eq!(store(r"D:\x.exe"), r"D:\x.exe");
        // 이름 앞부분만 같은 폴더를 안쪽으로 착각하면 안 된다.
        assert_eq!(
            store(r"C:\Users\me\Apps2\a.exe"),
            r"%USERPROFILE%\Apps2\a.exe"
        );
    }

    #[test]
    fn 환경_변수를_푼다() {
        let windir = std::env::var("WINDIR").unwrap();
        assert_eq!(
            expand_env(r"%windir%\notepad.exe"),
            format!(r"{windir}\notepad.exe")
        );
        assert_eq!(expand_env("100%"), "100%");
        assert_eq!(
            expand_env("%없는변수%%windir%"),
            format!("%없는변수%{windir}")
        );
    }
}
