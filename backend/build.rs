use std::env;
use std::fmt::Write;
use std::fs;
use std::path::{Path, PathBuf};

fn crc32(bytes: &[u8]) -> u32 {
    let mut crc = 0xffff_ffffu32;
    for &b in bytes {
        crc ^= u32::from(b);
        for _ in 0..8 {
            let mask = (crc & 1).wrapping_neg();
            crc = (crc >> 1) ^ (0xedb8_8320 & mask);
        }
    }
    !crc
}

fn gzip_pack(raw: &[u8]) -> Vec<u8> {
    let deflated = miniz_oxide::deflate::compress_to_vec(raw, 10);
    let mut out = Vec::with_capacity(10 + deflated.len() + 8);
    // Standard RFC 1952 gzip header (10 bytes, OS=0xff, XFL=2 max compression)
    out.extend_from_slice(&[0x1f, 0x8b, 0x08, 0x00, 0, 0, 0, 0, 0x02, 0xff]);
    out.extend_from_slice(&deflated);
    out.extend_from_slice(&crc32(raw).to_le_bytes());
    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
    out
}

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
        let etag = format!("\"eh-{:08x}-{:x}\"", crc32(&raw), raw.len());
        // Compress text/vector/uncompressed icon assets as ready-to-serve gzip at max deflate level;
        // keep already-compressed raster/font assets direct.
        let ext = path.extension().and_then(|ext| ext.to_str());
        let packed = !matches!(ext, Some("png" | "jpg" | "jpeg" | "webp" | "woff2"));
        let data = if packed { gzip_pack(&raw) } else { raw };
        let file = format!("asset-{index}");
        fs::write(out.join(&file), data).unwrap();
        writeln!(
            entries,
            r#"Asset::new({name:?}, "{mime}", {etag:?}, include_bytes!("{file}"), {packed}),"#
        )
        .unwrap();
    }
    entries.push_str("];");
    fs::write(out.join("assets.rs"), entries).unwrap();
}

fn pack_utd_fold_table() {
    let src = Path::new("src/utd/ts_characters.txt");
    println!("cargo:rerun-if-changed={}", src.display());
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let raw = fs::read(src).unwrap();
    let packed = miniz_oxide::deflate::compress_to_vec(&raw, 10);
    fs::write(out.join("ts_characters.bin"), packed).unwrap();
}

fn main() {
    embed_assets(Path::new("../public"));
    pack_utd_fold_table();
}
