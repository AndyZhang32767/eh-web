use std::fs;
use std::path::Path;

fn watch(dir: &Path) {
    println!("cargo:rerun-if-changed={}", dir.display());
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                watch(&path);
            } else {
                println!("cargo:rerun-if-changed={}", path.display());
            }
        }
    }
}

fn main() {
    watch(Path::new("../public"));
    let jm_lib_dir = fs::canonicalize(Path::new("../libs/jm"))
        .unwrap_or_else(|_| Path::new("../libs/jm").to_path_buf());
    println!("cargo:rerun-if-changed={}", jm_lib_dir.join("jcon.lib").display());
    println!("cargo:rustc-link-search=native={}", jm_lib_dir.display());
    println!("cargo:rustc-link-lib=static=jcon");
}
