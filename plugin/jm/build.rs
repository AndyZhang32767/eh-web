use std::fs;
use std::path::Path;

fn main() {
    let jm_lib_dir = fs::canonicalize(Path::new("libs")).expect("plugin/jm/libs directory");
    println!(
        "cargo:rerun-if-changed={}",
        jm_lib_dir.join("jcon.lib").display()
    );
    println!("cargo:rustc-link-search=native={}", jm_lib_dir.display());
    println!("cargo:rustc-link-lib=static=jcon");
}
