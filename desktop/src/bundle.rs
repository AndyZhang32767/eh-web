use std::fs;
use std::io;
use std::path::{Path, PathBuf};

const ARCHIVE: &[u8] = include_bytes!(env!(
    "EH_DESKTOP_BUNDLE",
    "Run desktop/package.ps1 to build the standalone application"
));
const REVISION: &str = env!("EH_DESKTOP_BUNDLE_HASH");

pub fn install(data: &Path) -> io::Result<PathBuf> {
    let bundles = data.join("bundles");
    let revision = &REVISION[..24];
    fs::create_dir_all(&bundles)?;
    // Publish a repaired copy beside an incomplete cache, which may still have open handles.
    let mut candidates = std::iter::once(bundles.join(revision))
        .chain((1..=32).map(|n| bundles.join(format!("{revision}-{n}"))));
    let installed = loop {
        let candidate = candidates
            .next()
            .ok_or_else(|| io::Error::other("无法找到可用的应用运行目录。"))?;
        if ready(&candidate) {
            return Ok(candidate);
        }
        if !candidate.try_exists()? {
            break candidate;
        }
    };
    let staging = tempfile::Builder::new()
        .prefix("install-")
        .tempdir_in(&bundles)?;
    let mut archive = tar::Archive::new(flate2::read::GzDecoder::new(ARCHIVE));
    archive.set_preserve_mtime(false);
    archive.unpack(staging.path())?;
    if !ready(staging.path()) {
        return Err(io::Error::other("应用内嵌的运行文件不完整。"));
    }

    // Publish the complete bundle in one rename. Another launch may have installed it first.
    if let Err(error) = fs::rename(staging.path(), &installed)
        && !ready(&installed)
    {
        return Err(error);
    }
    Ok(installed)
}

fn ready(root: &Path) -> bool {
    root.join("runtime/node.exe").is_file()
        && root.join("web/server/index.js").is_file()
        && root.join("web/public/index.html").is_file()
        && root.join("web/node_modules/express/package.json").is_file()
        && root.join("web/node_modules/sharp/package.json").is_file()
        && fs::read_dir(root.join("web/node_modules/@img/sharp-win32-x64/lib")).is_ok_and(
            |entries| {
                entries.flatten().any(|entry| {
                    entry.path().extension().is_some_and(|ext| ext == "node")
                        && entry.path().is_file()
                })
            },
        )
}
