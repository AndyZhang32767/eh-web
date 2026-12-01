fn main() {
    println!("cargo:rerun-if-changed=../public/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon_with_id("../public/app.ico", "1")
            .set("ProductName", "EH Web")
            .set("FileDescription", "EH Web Desktop")
            .compile()
            .expect("failed to compile Windows icon and metadata");
    }
}
