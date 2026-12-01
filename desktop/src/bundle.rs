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
    let installed = bundles.join(&REVISION[..24]);
    if ready(&installed) {
        return Ok(installed);
    }

    fs::create_dir_all(&bundles)?;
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
}
