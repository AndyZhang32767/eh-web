<p align="center">
  <img src="public/app.png" width="104" alt="EH Web 圖示">
</p>

<h1 align="center">EH Web</h1>

<p align="center"><strong>一個主機，多裝置瀏覽。可自行架設的網頁閱讀服務。</strong></p>

<p align="center">
  <a href="README.md">简体中文</a> · <strong>繁體中文</strong> · <a href="README.en-US.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/releases"><img src="https://img.shields.io/badge/%E4%B8%8B%E8%BC%89-Windows%20x64-9C387C?style=for-the-badge&logo=windows&logoColor=white" alt="下載 Windows x64 版"></a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/tree/dev-v2"><img src="https://img.shields.io/badge/branch-dev--v2-6E7781?style=flat-square" alt="dev-v2"></a>
  <img src="https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-6E7781?style=flat-square" alt="GPL-3.0"></a>
</p>

## 快速開始

**無須另外部署資料庫或網頁服務。** Windows 桌面版將程式與服務打包成單一 EXE。

1. 前往 [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases)，選擇適合的版本，下載 `EH-Web-Windows-x64.exe`。
2. 按兩下執行，依照首次啟動引導完成設定。
3. 在主機上直接使用，或在啟用區域網路存取後，透過手機、平板及其他電腦的瀏覽器開啟程式提供的存取位址。

<<<<<<< HEAD
- **聯邦搜尋系統（FSS）與 UGI / UCM**：內建完整的 [Federated Search System (FSS)](docs/FSS_ARCHITECTURE.md)，整合 **UTD 離線詞庫**、**UGI 輕量級作品索引**（Series/Work/Edition/Gallery 四級跨站去重與人工拆分）、**UCM 獨立統一分類篩選**（三態包含/排除，預設排除 Cosplay/Misc/Image Set）、**查詢最佳化器**、**五維 Ranking Engine**（貝氏品質、跨站正規化熱度、動態曝光衰減與 60/20/20 探索混排）以及 **Legacy 舊版單站搜尋熱切換與工作階段恢復**。
- **UTD 統一離線標籤詞庫**：預設接入 [Universal Tag Database (UTD)](https://github.com/AndyZhang32767/utd)，採用原生 Rust SQLite 離線查詢，支援簡體中文、繁體中文、英文與日文標籤解析、SHA-256 校驗、完整性檢查與更新失敗自動回滾。
- **外掛化 Provider SDK 與三模式 `tagSearch`**：支援 `specified`、`detailed`、`fuzzy` 搜尋宣告與 `AuthUiSchema` 帳號設定介面，詳見 [Provider SDK 與外掛開發指南](docs/PROVIDER_SDK.md) 及 [plugin/PLUGIN.md](plugin/PLUGIN.md)。
- **768 MB 全域快取與多使用者管理**：預設 768 MB 全域快取預算統一統計圖片、封面、路徑、UGI（64 MB 軟上限，保護歷史/收藏/下載身分）與搜尋工作階段快取；支援 1–50 並行 JPEG 下載、0–100 頁預載與裝置工作階段管理。
=======
> [!NOTE]
> 本文件對應 `dev-v2` 開發分支。Releases 中的正式版與預發行版可能與目前分支不同。
> HTTP 僅適用於可信任的區域網路；如需對外提供服務，請先設定 HTTPS 與存取控制。
>>>>>>> 466297d65c8b99d61b6215f485268b64152711c7

## 專案概況

EH Web 是基於 Rust、可自行架設的桌面程式與網頁服務。由 Windows 主機統一處理網站連線、資料與快取，其他裝置無須安裝專用用戶端，即可透過瀏覽器存取。

| 特色 | 說明 |
| :--- | :--- |
| 跨裝置存取 | Windows 主機執行，其他裝置透過瀏覽器使用。 |
| 多網站架構 | 內建 E-Hentai / ExHentai，支援獨立擴充外掛。 |
| 統一標籤詞庫 | [UTD](https://github.com/AndyZhang32767/utd) 提供離線多語言標籤查詢，支援簡體中文、繁體中文、英文與日文。 |
| 搜尋與閱讀 | 多語言標籤聯想、篩選、跨站搜尋、歷史紀錄、快取、預載與下載管理。 |
| 使用者與裝置管理 | 多使用者權限分組、網站權限及裝置工作階段管理。 |

### 網站與外掛

| 類型 | 來源 | 實作 |
| :--- | :--- | :--- |
| 內建 | E-Hentai、ExHentai | Rust Provider |
| 選用外掛 | nHentai、Hitomi.la | JavaScript |
| 選用外掛 | JMComic（18comic） | JavaScript + `jcon.dll` |

擴充外掛不隨主程式打包，可在 **管理 → 外掛 → 雲端外掛** 中依需求安裝。JavaScript 原始碼可供審查；JMComic 的獨立協定函式庫 `jcon.dll` 未開放原始碼。

## 開發與建置

- [Provider SDK 與統一標籤搜尋](docs/PROVIDER_SDK.md)：`specified`、`detailed`、`fuzzy` 三種搜尋模式，以及並行排程與 WRRF 融合排序。
- [外掛開發與介面規範](plugin/PLUGIN.md)：外掛結構、執行階段介面、驗證及發佈流程。
- [標籤搜尋 JSON Schema](docs/tag-search.schema.json)：`tagSearch` 能力宣告。

<details>
<summary><strong>從原始碼建置 Windows 桌面版</strong></summary>

安裝 `x86_64-pc-windows-msvc` Rust 工具鏈與 Visual Studio C++ Build Tools。在儲存庫根目錄執行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

輸出檔案：`dist/EH-Web-Windows-x64.exe`。

</details>

<details>
<summary><strong>單獨執行網頁服務與測試</strong></summary>

在儲存庫根目錄執行：

```sh
cargo test --manifest-path backend/Cargo.toml
cargo run --locked --manifest-path backend/Cargo.toml
```

開啟 `http://127.0.0.1:3000`。可透過下列環境變數設定服務：

| 變數 | 用途 |
| :--- | :--- |
| `HOST` / `PORT` | 監聽位址 / 連接埠 |
| `EH_DATA_DIR` | 資料目錄 |
| `EH_PLUGIN_DIR` | 外掛目錄 |

</details>

## 回饋與貢獻

歡迎在 [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 回報問題或提出建議，也可以提交 [Pull Request](https://github.com/AndyZhang32767/eh-web/pulls)。版本更新請關注 [Releases](https://github.com/AndyZhang32767/eh-web/releases)。

### 致謝

感謝 [Universal Tag Database](https://github.com/AndyZhang32767/utd)、[EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ)、[EhTagTranslation](https://github.com/EhTagTranslation/Database) 與 [Google Material Symbols](https://github.com/google/material-design-icons) 提供的詞庫、功能參考及介面圖示。

## 授權條款

主專案採用 [GNU General Public License v3.0](LICENSE)（GPL-3.0-only）。

---

<p align="center"><a href="https://github.com/AndyZhang32767/eh-web">EH Web</a> · <a href="https://github.com/AndyZhang32767/eh-web/releases">版本發行</a> · <a href="https://github.com/AndyZhang32767/eh-web/issues">問題回報</a></p>
