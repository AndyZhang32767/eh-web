<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 圖示">
</p>

<h1 align="center">EH Web for macOS</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <img alt="繁體中文 · 目前版本" src="https://img.shields.io/badge/ZH--TW-9c387c.svg">
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases">查看 macOS 發行版本（Apple 晶片）</a></strong>
</p>

EH Web 是在 Mac 上執行的自架圖庫閱讀器，支援 E-Hentai、ExHentai、nHentai 和 JMComic。桌面 App 內建網頁服務，可直接在 Mac 上閱讀，也能透過同一區域網路內的 iPhone 或 iPad 瀏覽。

## 安裝與使用

目前的安裝檔適用於 **Apple 晶片 Mac（arm64）**，最低部署目標為 macOS 13。

1. 在發行版本的附件中找到 `EH-Web-Darwin-arm.dmg`。若沒有此檔案，可依下方說明從原始碼建置。
2. 打開磁碟映像檔，將 `EH Web.app` 拖到「應用程式」，再從該檔案夾啟動 App。
3. 首次啟動時選擇語言、設定 6 位數的管理員密碼，並依照指示完成設定。

**在 Mac 上使用**　開啟 EH Web 時，控制台會自動啟動選單列服務。在控制台按 ⌘Q 後，Dock 圖示會消失，區域網路服務會繼續執行。按一下選單列圖示可重新開啟控制台。若要同時結束兩個 App，請在選單列彈出視窗按 ⌘Q 或選擇「結束應用程式」。服務執行期間可用本機瀏覽器開啟 <http://127.0.0.1:32178/>。

**在 iPhone 或 iPad 上使用**　在 Mac 的「管理 → 遠端存取」中啟用服務，再用 Safari 開啟頁面列出的區域網路位址。請讓 Mac 保持喚醒並持續執行 EH Web。HTTP 僅適用於可信任的區域網路。

## 常用功能

- **搜尋與篩選**　輸入中文標籤查看建議，在「分類與篩選」中指定分類、評分和頁數。
- **閱讀與紀錄**　在「管理 → 閱讀設定」中設定預載頁數（0–100，0 表示關閉）。可在管理頁面調整閱讀紀錄的保留筆數。
- **下載**　在 Mac 的「管理 → 下載設定」中選擇儲存位置，設定圖片寬度、同時下載張數（1–50）及寫入順序。每頁儲存為 JPEG。
- **登入工作階段**　在「管理 → 登入工作階段」中查看已登入的裝置，或結束特定裝置的工作階段。

桌面 App 將設定、詞庫與閱讀紀錄（`history.json`）儲存在 `~/Library/Application Support/EH Web/`。在 Finder 中按 ⇧⌘G 並貼上路徑即可開啟。

## 從原始碼建置

在 Apple 晶片 Mac 上安裝 Xcode 命令列工具和支援 Rust 2024 的穩定版 Rust 工具鏈。以下指令皆在儲存庫根目錄執行。

### 打包 macOS App

[打包指令稿](macos/package.sh) 使用 Cargo 離線建置 Rust 橋接程式庫，因此首次建置前需先下載相依套件。指令稿也會透過 Finder 設定磁碟映像檔的視窗配置。

```sh
cargo fetch --locked --target aarch64-apple-darwin --manifest-path macos/bridge/Cargo.toml
bash macos/package.sh
```

安裝檔位於 `dist/EH-Web-Darwin-arm.dmg`。指令稿使用臨時簽署，未執行 Apple 公證。

### 單獨執行網頁服務

若只需開發或測試網頁，可直接啟動 Rust 後端。前兩行指令為 macOS 連結器建立 JM 靜態程式庫的相容檔名。

```sh
mkdir -p backend/target/jm-link
ln -sf "$PWD/libs/jm/jcon-darwin.lib" backend/target/jm-link/libjcon-darwin.lib.a
LIBRARY_PATH="$PWD/backend/target/jm-link${LIBRARY_PATH:+:$LIBRARY_PATH}" cargo run --locked --manifest-path backend/Cargo.toml
```

開啟 <http://127.0.0.1:3000/>。獨立服務預設使用儲存庫下的 `data/` 目錄。可透過 `HOST`、`PORT` 和 `EH_DATA_DIR` 分別指定監聽位址、連接埠與資料目錄。

## 回饋與更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下載與版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用於回報問題或提出功能建議。

## 致謝

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能與搜尋邏輯參考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文標籤詞庫。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供介面圖示。

## 授權條款

專案採用 [GNU GPL v3](LICENSE)。
