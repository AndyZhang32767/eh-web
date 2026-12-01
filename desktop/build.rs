fn main() {
    println!("cargo:rerun-if-changed=../public/app.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon_with_id("../public/app.ico", "1")
            .set("ProductName", "Eh Web 控制台")
            .set("FileDescription", "Eh Web 控制台")
            .compile()
            .expect("failed to compile Windows icon and metadata");
    }
}
