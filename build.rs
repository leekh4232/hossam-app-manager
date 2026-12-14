// exe에 버전 정보와 매니페스트를 넣는다. 버전은 Cargo.toml의 값을 쓴다.
fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "Hossam App Manager")
        .set("FileDescription", "Hossam App Manager")
        // 창과 트레이에서 이 번호로 아이콘을 찾는다(window.rs의 ICON_ID).
        .set_icon_with_id("assets/icon.ico", "1")
        .set_manifest_file("app.manifest");
    res.compile().expect("Windows 리소스를 만들지 못했습니다");
}
