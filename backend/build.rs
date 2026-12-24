use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn collect(dir: &Path, files: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            collect(&path, files);
        } else {
            files.push(path);
        }
    }
}

fn embed_assets(root: &Path) {
    println!("cargo:rerun-if-changed={}", root.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let mut files = Vec::new();
    collect(root, &mut files);
    let mut entries = format!("static FILES: [Asset; {}] = [\n", files.len());
    let mut names: Vec<_> = files
        .iter()
        .map(|path| {
            path.strip_prefix(root)
                .unwrap()
                .to_str()
                .unwrap()
                .replace('\\', "/")
        })
        .collect();
    names.sort_unstable();
    for (index, name) in names.iter().enumerate() {
        let path = root.join(name);
        let mime = mime_guess::from_path(&path).first_or_octet_stream();
        let raw = fs::read(&path).unwrap();
        // Keep images directly addressable in the executable, without a heap copy.
        let packed = matches!(
            path.extension().and_then(|ext| ext.to_str()),
            Some("js" | "css" | "html")
        );
        let data = if packed {
            miniz_oxide::deflate::compress_to_vec(&raw, 9)
        } else {
            raw
        };
        let file = format!("asset-{index}");
        fs::write(out.join(&file), data).unwrap();
        writeln!(
            entries,
            r#"Asset::new({name:?}, "{mime}", include_bytes!("{file}"), {packed}),"#
        )
        .unwrap();
    }
    entries.push_str("];");
    fs::write(out.join("assets.rs"), entries).unwrap();
}

fn main() {
    embed_assets(Path::new("../public"));
    let jm_lib_dir = fs::canonicalize(Path::new("../libs/jm"))
        .unwrap_or_else(|_| Path::new("../libs/jm").to_path_buf());
    let target_os = env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os == "macos" {
        println!(
            "cargo:rerun-if-changed={}",
            jm_lib_dir.join("jcon-darwin.lib").display()
        );
        println!("cargo:rustc-link-search=native={}", jm_lib_dir.display());
        println!("cargo:rustc-link-lib=static:+verbatim=jcon-darwin.lib");
    } else {
        println!(
            "cargo:rerun-if-changed={}",
            jm_lib_dir.join("jcon.lib").display()
        );
        println!("cargo:rustc-link-search=native={}", jm_lib_dir.display());
        println!("cargo:rustc-link-lib=static=jcon");
    }
}
