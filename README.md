# Hossam App Manager

휴대용 앱을 폴더째 들고 다니며 실행하고 업데이트하는 Windows 전용 앱 실행기입니다.

> [!IMPORTANT]
> **개발 초기 단계입니다.** 지금은 빈 창만 열리며, 아래 기능은 아직 구현되지 않았습니다.

## 만들 기능

- **빠른 실행:** 트레이 메뉴, 검색, 전역 단축키로 등록한 앱을 실행합니다.
- **일괄 업데이트:** GitHub 릴리스 등으로 배포되는 앱의 새 버전을 확인하고 한 번에 설치합니다.
- **AI 제어:** 내장 MCP 서버로 AI가 등록된 앱을 찾고 실행합니다. 업데이트나 항목 변경에는 사용자 승인이 필요합니다.
- **휴대성:** exe 하나로 동작하고, 폴더를 다른 PC로 옮겨도 그대로 쓸 수 있습니다.
- **PStart 가져오기:** 기존 `PStart.xml`의 항목을 옮겨 옵니다.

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
