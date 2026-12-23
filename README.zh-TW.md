<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 圖示">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <img alt="繁體中文 · 目前版本" src="https://img.shields.io/badge/ZH--TW-9c387c.svg">
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">在 Windows 上執行，用同一區域網路中的手機、平板或電腦瀏覽圖庫。</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">下載 Windows x64 版</a></strong><br>
</p>

EH Web 將桌面程式和網頁服務打包成單一 EXE。Windows 主機負責連線至來源網站並提供網頁介面，其他裝置透過瀏覽器存取。支援 E-Hentai、ExHentai、nHentai 和 JMComic。

1. **下載並啟動。** 從 [GitHub Releases 下載 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/latest)，在 Windows 上按兩下執行。
2. 根據啟動引導完成設定

> HTTP 遠端存取僅用於可信任的區域網路。對外存取請使用下方的 SSL 設定。

## 常用功能

- 搜尋框支援中文標籤聯想，並以圓角標籤顯示已識別的精確標籤。「分類與篩選」可設定分類、評分和頁數。閱讀紀錄儲存在伺服端資料目錄的 `history.json`，可在「管理 → 閱讀歷史設定」調整保留筆數。
- 在服務所在電腦的「管理 → 下載設定」選好目錄後，可從圖庫發起下載。每頁轉換為 JPEG。
- 下載設定可獨立停用下載，支援輸入 1–50 張並行下載，以及設定圖片寬度和升序寫入磁碟。閱讀設定可輸入 0–100 頁預載，填 0 時關閉。「登入工作階段」可檢視或踢除單一裝置的應用工作階段。

## 共享給室友

先複製儲存庫，再於專案根目錄執行對應指令。

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows 桌面版

安裝 `x86_64-pc-windows-msvc` Rust 工具鏈與 Visual Studio C++ Build Tools，在 PowerShell 中執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

產出檔案為 `dist/EH-Web-Windows-x64.exe`。

### 單獨執行網頁服務

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

開啟 `http://127.0.0.1:3000`。可用 `HOST`、`PORT` 和 `EH_DATA_DIR` 分別設定監聽位址、連接埠與資料目錄。Rust 後端可讀取既有的設定、詞庫和下載紀錄。

## 回饋與更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下載與版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用於回報問題或提出功能建議。

## 致謝

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能與搜尋邏輯參考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文標籤詞庫。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供介面圖示。

## 授權條款

專案採用 [GNU GPL v3](LICENSE)。
