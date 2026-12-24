<p align="center">
  <img src="public/app.png" width="112" alt="EH Web icon">
</p>

<h1 align="center">EH Web for macOS</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <img alt="English (US) · Current version" src="https://img.shields.io/badge/EN--US-9c387c.svg">
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases">View macOS releases (Apple silicon)</a></strong>
</p>

EH Web is a self-hosted gallery reader for E-Hentai, ExHentai, nHentai, and JMComic. The Mac app includes a web server so you can read on your Mac or use an iPhone or iPad on the same local network.

## Install and get started

The current build targets **Apple silicon Macs (arm64)** with a minimum deployment target of macOS 13.

1. Look for `EH-Web-Darwin-arm.dmg` in the release assets. If the disk image is unavailable, follow the build instructions below.
2. Open the disk image, drag `EH Web.app` to Applications, and launch it from there.
3. Choose a language, set a six-digit administrator passcode, and complete the setup assistant.

**On your Mac**, launching EH Web starts the menu bar service. Press ⌘Q in the console to quit the Dock app and keep local network access running. Use the menu bar icon to reopen the console. To quit both apps, open the menu bar popover and press ⌘Q or choose **Exit**. While the service is running, you can open <http://127.0.0.1:32178/> in a browser on your Mac.

**On your iPhone or iPad**, enable **Admin → Remote Access** on the Mac, then open the listed local network address in Safari. Keep your Mac awake and EH Web running. Use HTTP only on trusted local networks.

## Common features

- **Search and filter.** Type a Chinese tag to see suggestions. Use **Filters** to narrow results by category, rating, and page count.
- **Reading and history.** Set the number of pages to preload under **Admin → Reader Settings** (0–100, with 0 disabling preloading). Adjust how many history entries to keep in Admin.
- **Downloads.** Under **Admin → Download Settings** on the Mac, choose a folder, image width, concurrent image count (1–50), and write order. Each page is saved as a JPEG.
- **Sessions.** Use **Admin → Sessions** to review signed-in devices or revoke an individual session.

The app stores settings, tag dictionaries, and reading history (`history.json`) in `~/Library/Application Support/EH Web/`. In Finder, press ⇧⌘G and paste the path to open the folder.

## Build from source

On an Apple silicon Mac, install the Xcode Command Line Tools and a stable Rust toolchain that supports the 2024 edition. Run the commands below from the repository root.

### Package the macOS app

The [packaging script](macos/package.sh) builds the Rust bridge in Cargo’s offline mode, so fetch dependencies before the first build. The script also uses Finder to arrange the disk image window.

```sh
cargo fetch --locked --target aarch64-apple-darwin --manifest-path macos/bridge/Cargo.toml
bash macos/package.sh
```

The output is `dist/EH-Web-Darwin-arm.dmg`. The script uses ad hoc signing and does not submit the app for Apple notarization.

### Run the web server separately

For web development or testing, start the Rust backend directly. The first two commands give the JM static library a filename the macOS linker recognizes.

```sh
mkdir -p backend/target/jm-link
ln -sf "$PWD/libs/jm/jcon-darwin.lib" backend/target/jm-link/libjcon-darwin.lib.a
LIBRARY_PATH="$PWD/backend/target/jm-link${LIBRARY_PATH:+:$LIBRARY_PATH}" cargo run --locked --manifest-path backend/Cargo.toml
```

Open the <http://127.0.0.1:3000/>. The standalone server defaults to the repository’s `data/` directory. Set `HOST`, `PORT`, and `EH_DATA_DIR` to override the listening address, port, and data directory.

## Feedback and updates

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) provides downloads and version updates.
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) is for reporting bugs or suggesting features.

## Credits

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) for feature and search logic references.
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) for the Chinese tag dictionary.
- [Google Material Symbols](https://github.com/google/material-design-icons) for UI icons.

## License

This project is licensed under [GNU GPL v3](LICENSE).
