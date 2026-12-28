<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 圖示">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <a href="README.md"><img alt="简体中文" src="https://img.shields.io/badge/ZH--CN-555555.svg"></a>
  <img alt="繁體中文 · 目前版本" src="https://img.shields.io/badge/ZH--TW-9c387c.svg">
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">下載 Windows x64 版</a></strong><br>
</p>

EH Web 將桌面程式與網頁服務打包成單一 EXE。Windows 主機負責連線至來源網站並提供網頁介面，其他裝置透過瀏覽器存取。內建 **E-Hentai** 與 **ExHentai**，並可透過可讀程式碼外掛按需擴充 **nHentai**、**Hitomi.la** 與 **JMComic**。

1. **下載並啟動。** 從 [GitHub Releases 下載 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/latest)，在 Windows 上按兩下執行。
2. 根據啟動引導完成設定；如需 NH / Hitomi / JM 擴充站點，請在 **管理 → 外掛 → 雲端外掛** 中按需下載安裝。

> HTTP 遠端存取僅用於可信任的區域網路。對外存取請使用下方的 SSL 設定。

## 核心特色

- **UTD 統一離線標籤詞庫**：預設接入 [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd)，採用原生 Rust SQLite 離線查詢，支援簡體中文、繁體中文、英文與日文標籤解析、SHA-256 校驗、完整性檢查與更新失敗自動回滾，並相容舊版 EhPanda / EhTagTranslation 詞庫設定。
- **外掛化 Provider SDK 與三模式 `tagSearch`**：支援 `specified`（站點原生映射）、`detailed`（基於正規表達式的命名空間轉換）與 `fuzzy`（多同義詞並行檢索）三種搜尋能力宣告，內建通用並行搜尋排程器（≥1 秒錯峰啟動、並行上限控制、Singleflight 去重、HTTP 429/403 規範處理）以及跨站 WRRF 加權排序。詳見 [Provider SDK 與外掛開發指南](docs/PROVIDER_SDK.md)。
- **可讀程式碼外掛體系**：主程式單 EXE 僅內建 EH / EX，擴充外掛自雲端下載至 `%LOCALAPPDATA%\Eh-web\plugin\`。NH 與 Hitomi 為 100% 純可讀 JS 外掛（零 DLL），JM 採用可讀 JS 與執行緒安全 ABI v2 協定庫 `jcon.dll`。
- **篩選、紀錄、快取與下載**：搜尋框支援多語言標籤聯想與精確標籤晶片顯示；支援圖片/封面/路徑分層快取統計、1–50 並行 JPEG 下載、0–100 頁預載、多使用者權限分組與裝置工作階段管理。

### Windows 桌面版

安裝 `x86_64-pc-windows-msvc` Rust 工具鏈與 Visual Studio C++ Build Tools，在 PowerShell 中執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

產出檔案為 `dist/EH-Web-Windows-x64.exe`（不打包 `/plugin`）。

### 單獨執行網頁服務與測試

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

開啟 `http://127.0.0.1:3000`。可用 `HOST`、`PORT`、`EH_DATA_DIR` 與 `EH_PLUGIN_DIR` 分別設定監聽位址、連接埠、資料目錄與外掛目錄。

## 回饋與更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下載與版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用於回報問題或提出功能建議。

## 致謝

- [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd) 提供跨站點多語言統一標籤資料庫。
- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能與搜尋邏輯參考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文標籤詞庫參考。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供介面圖示。

## 授權條款

專案採用 [GNU GPL v3](LICENSE)。
