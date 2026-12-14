// exe에 버전 정보와 매니페스트를 넣는다. 버전은 Cargo.toml의 값을 쓴다.
fn main() {
    println!("cargo:rerun-if-changed=app.manifest");
    let mut res = winresource::WindowsResource::new();
    res.set("ProductName", "Hossam App Manager")
        .set("FileDescription", "Hossam App Manager")
        .set_manifest_file("app.manifest");
    res.compile().expect("Windows 리소스를 만들지 못했습니다");
}
