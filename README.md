# EH Web

E-Hentai / ExHentai 的自托管网页客户端，支持手机浏览器和 Rust 编写的 Windows 桌面应用。

## 下载与运行

### Windows 桌面版

从 [GitHub 预发行版下载 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/download/v0.1.0-pre.1/EH-Web-Windows-x64.exe)，双击运行。支持 Windows x64。应用会准备内置的 Node.js 和图片处理组件，自动检查 WebView2，缺少时联网从微软下载安装。

### 网页版

需要 Node.js 22.19.0 或更新版本。在仓库根目录运行 `npm ci` 和 `npm start`，然后打开 `http://127.0.0.1:3000`。Windows PowerShell 可使用 `npm.cmd`。

## 使用说明

- 首次打开时设置 6 位数字访问密码。在「管理」中绑定站点账号或设置代理，代理留空时直连。
- 手机访问时，在电脑端「管理 → 远程访问」开启端口，再用手机浏览器打开页面列出的地址。公网访问请使用 HTTPS，并配置防火墙及必要的端口转发。直连 HTTPS 可使用 `EH_TLS_CERT` 和 `EH_TLS_KEY` 指定 PEM 证书链和私钥。
- 搜索框支持中文标签联想。「分类与筛选」可设置分类、评分和页数。阅读历史按浏览器或桌面应用保存在本机。
- 在服务所在电脑的「管理 → 下载设置」选好目录后，可从画廊发起下载。每页转换成 JPEG，页码补足 8 位，如 `<标题>/00000001.jpeg`。下载管理支持暂停、续传、重新下载和清除记录。清除记录会保留已下载的图片。
- 下载设置可独立停用下载，支持输入 1–50 张并发，以及设置图片宽度和升序写盘。阅读设置可输入 0–100 页预加载，填 0 时关闭。「登录会话」可查看或踢除单个设备的应用会话。

## 从源码构建

需要 Node.js 22.19.0 或更新版本、Rust MSVC 工具链和 Visual Studio C++ Build Tools。在项目根目录运行 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1`，输出 `dist/EH-Web-Windows-x64.exe`。

## 更新记录

### 2026-12-01

- Windows 版支持单文件 EXE，内置网页服务。
- 手机版支持左侧导航，搜索结果可切换卡片与列表。
- 增加「关于」页面，可打开项目仓库。

## 致谢

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供布局图标，按 [Apache 2.0](public/icons/LICENSE) 授权。
