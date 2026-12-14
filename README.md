# <img src="docs/assets/icon-64.png" width="32" height="32" alt=""> Hossam App Manager

휴대용 앱을 폴더째 들고 다니며 실행하고 업데이트하는 Windows 전용 앱 실행기입니다.

> [!IMPORTANT]
> **개발 초기 단계입니다.** 앱 실행과 폴더 백업은 동작하지만, 항목 추가와 편집 화면은 아직 없습니다.

## 지금 되는 기능

- **빠른 실행:** 트레이 메뉴나 주 창에서 앱, 폴더, 사이트를 엽니다. `ㅍㄹ`처럼 초성으로도 찾습니다.
- **PStart 가져오기:** exe를 `PStart.xml`이 있는 폴더에 넣고 처음 실행하면 앱 목록을 가져올지 묻습니다. 원본은 바꾸지 않습니다.
- **폴더 백업:** 주 창의 "폴더 백업"에서 exe가 있는 폴더를 통째로 압축합니다. 결과 exe를 다른 PC에서 실행하면 그대로 풀립니다.

명령줄에서도 백업할 수 있습니다.

```powershell
HossamAppManager.exe --backup
```

| 백업 옵션 | 하는 일 |
|---|---|
| `--zip` | exe 대신 일반 ZIP 파일로 만듦 |
| `--out-dir 폴더` | 결과를 둘 폴더. 기본은 사용자 폴더 |
| `--exclude 경로` | 뺄 파일이나 폴더. 여러 번 쓸 수 있음 |
| `--include-ssh` | 기본으로 빠지는 `.ssh` 폴더까지 포함 |
| `--include-vscode-data` | 기본으로 빠지는 `VSCode\data`의 내용까지 포함 |
| `--quiet` | 창 없이 실행 |

백업 exe는 `/y`(묻지 않고 풀기)와 `/target:폴더`(풀 위치)를 받습니다.

> [!WARNING]
> `--include-ssh`로 만든 백업에는 SSH 개인 키가 들어 있습니다. 다른 사람에게 주지 마세요.

## 만들 기능

- **항목 편집:** 앱, 폴더, 사이트를 추가하고 고칩니다. 브라우저 즐겨찾기를 가져오고 전역 단축키를 지정합니다.
- **일괄 업데이트:** GitHub 릴리스 등으로 배포되는 앱의 새 버전을 확인하고 한 번에 설치합니다.
- **AI 제어:** 내장 MCP 서버로 AI가 등록된 앱을 찾고 실행합니다. 업데이트나 항목 변경에는 사용자 승인이 필요합니다.
- **휴대성:** exe 하나로 동작하고, 폴더를 다른 PC로 옮겨도 그대로 쓸 수 있습니다.
- **VS Code 업데이트:** 휴대용 VS Code를 설정과 확장을 지키면서 최신 버전으로 바꿉니다.

자세한 내용과 진행 순서는 [설계 문서](DESIGN.md)에 있습니다.

## 소스로 빌드하기

Windows 10 이상, [Rust](https://rustup.rs), Visual Studio Build Tools의 "C++를 사용한 데스크톱 개발"이 필요합니다.

```powershell
cargo build --release
```

결과 파일은 `target\release\HossamAppManager.exe`입니다.

## 자동 빌드

- `main`에 push하거나 Pull Request를 열면 검사와 빌드를 하고, 시험용 exe를 Actions 실행 화면에 올립니다.
- `v*` 태그를 push하면 릴리스를 만들고 exe와 SHA-256 파일을 첨부합니다. 태그는 `Cargo.toml`의 버전과 같아야 합니다.
