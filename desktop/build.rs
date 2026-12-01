fn main() {
    println!("cargo:rerun-if-changed=../public/app.ico");
    println!("cargo:rerun-if-env-changed=EH_DESKTOP_BUNDLE");
    println!("cargo:rerun-if-env-changed=EH_DESKTOP_BUNDLE_HASH");
    if let Some(bundle) = std::env::var_os("EH_DESKTOP_BUNDLE") {
        println!(
            "cargo:rerun-if-changed={}",
            std::path::Path::new(&bundle).display()
        );
    }
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        winresource::WindowsResource::new()
            .set_icon_with_id("../public/app.ico", "1")
            .set("ProductName", "EH Web")
            .set("FileDescription", "EH Web Desktop")
            .compile()
            .expect("failed to compile Windows icon and metadata");
    }
}
