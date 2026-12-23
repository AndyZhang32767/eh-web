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
  <a href="https://github.com/AndyZhang32767/eh-web/releases/latest"><img alt="總下載量" src="https://img.shields.io/github/downloads/AndyZhang32767/eh-web/total.svg"></a>
</p>

EH Web 將桌面程式和網頁服務打包成單一 EXE。Windows 主機負責連線至來源網站並提供網頁介面，其他裝置可透過瀏覽器存取。支援 E-Hentai、ExHentai、nHentai 和 JMComic。

## 快速開始

1. 從 [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 下載 `EH-Web-Windows-x64.exe`，按兩下執行。
2. 首次開啟時設定 6 位數的存取密碼。在「管理」中依需求綁定 EH 帳號、填寫 nHentai API 資訊或設定代理伺服器。代理欄位留空時會直接連線。
3. 若要使用手機或平板，請先連上與 Windows 主機相同的區域網路。在主機開啟「管理 → 远程访问」，啟用連接埠，再用裝置的瀏覽器開啟畫面顯示的區域網路位址並輸入密碼。請讓主機上的程式保持執行。

> [!IMPORTANT]
> 明文 HTTP 僅適合可信任的區域網路。對外存取請設定 SSL。

在「管理 → SSL 設定」填寫外部 HTTPS 網址及 EH Web 的 HTTPS 監聽連接埠，上傳 PEM 站點憑證、私鑰及選填的中繼憑證鏈。「套用 SSL 設定」會重新啟動 HTTPS 監聽服務，並重新整理已開啟的頁面。支援直連或同機 Nginx 反向代理。[Nginx 設定範例](README.md#sslnginx-与分享链接)

啟用 SSL 後，點選畫廊的「分享」即可複製連結。持有連結的人可免登入瀏覽該畫廊。「分享連結管理」可選取個別或全部連結，並進行複製、重設或刪除。

## 功能

| 功能 | 說明 |
| --- | --- |
| 跨站搜尋 | EH、EX、NH 支援自動轉換標籤。JM 的標籤目前支援單向轉換。 |
| 中文標籤與篩選 | 支援中文標籤建議與精確標籤辨識，可依分類、評分和頁數篩選。 |
| 瀏覽器閱讀 | 搜尋結果可切換卡片和清單檢視。可預先載入 0–100 頁，設為 0 即可關閉。 |
| 閱讀紀錄 | 伺服器端的閱讀紀錄存於資料目錄的 `history.json`，可在「管理 → 阅读历史设置」調整保留筆數。 |
| 下載到主機 | 在「管理 → 下载设置」選擇儲存目錄。每頁會轉為 JPEG，可設定同時下載 1–50 張圖片、圖片寬度與依序寫入磁碟，也可以關閉下載。 |
| 訪客與登入工作階段 | 可為訪客建立獨立密碼，並檢視或移除個別裝置的登入工作階段。 |

### 新增訪客

在「管理 → 用户管理」為訪客設定備註與存取密碼，再提供區域網路位址。訪客的收藏和閱讀紀錄會保存在各自的瀏覽器中。管理員綁定的網站帳號收藏和紀錄由管理員存取。可在「登录会话」中移除個別裝置的登入工作階段。

## 從原始碼建置

先複製儲存庫，再到專案根目錄執行對應的指令。

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows 桌面版

安裝 `x86_64-pc-windows-msvc` Rust 工具鏈與 Visual Studio C++ Build Tools，接著在 PowerShell 執行以下指令。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

輸出檔案為 `dist/EH-Web-Windows-x64.exe`。

### 單獨執行網頁服務

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

開啟 `http://127.0.0.1:3000`。可用 `HOST`、`PORT` 和 `EH_DATA_DIR` 分別設定監聽位址、連接埠與資料目錄。Rust 後端可讀取既有的設定、詞庫和下載紀錄。

## 回饋與更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下載與版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 可回報問題或提出功能建議。

## 致謝

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能與搜尋邏輯參考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文標籤詞庫。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供介面圖示。

## 授權條款

本專案採用 [GNU GPL v3](LICENSE)。
