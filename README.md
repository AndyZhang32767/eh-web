<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center">
  <img alt="简体中文 · 当前版本" src="https://img.shields.io/badge/ZH--CN-9c387c.svg">
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">在 Windows 上运行，用同一局域网里的手机、平板或电脑浏览画廊。</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases/latest">下载 Windows x64 版</a></strong><br>
  <a href="https://github.com/AndyZhang32767/eh-web/releases/latest"><img alt="总下载量" src="https://img.shields.io/github/downloads/AndyZhang32767/eh-web/total.svg"></a>
</p>

EH Web 将桌面程序和网页服务打包进单个 EXE。Windows 主机负责连接来源站点并提供网页界面，其他设备用浏览器访问。支持 E-Hentai、ExHentai、nHentai 和 JMComic。

## 快速开始

1. 在 [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 下载 `EH-Web-Windows-x64.exe`，双击运行。
2. 首次打开时设置 6 位数字访问密码。在「管理」里按需绑定 EH 账号、填写 nHentai API 信息或设置代理。代理留空时直连。
3. 要用手机或平板访问，请让设备连接到与 Windows 主机相同的局域网。在电脑端打开「管理 → 远程访问」，启用访问端口，然后在设备浏览器中打开界面显示的局域网地址并输入访问密码。保持主机程序运行。

> [!IMPORTANT]
> 请将服务限制在可信局域网内。避免通过路由器端口转发或公网隧道直接暴露服务。

## 功能

| 功能 | 说明 |
| --- | --- |
| 跨站搜索 | EH、EX、NH 支持标签自动转换。JM 的标签转换目前为单向。 |
| 中文标签和筛选 | 支持中文标签联想与精确标签识别，可按分类、评分、页数筛选。 |
| 浏览器阅读 | 搜索结果支持卡片和列表视图。可设置 0–100 页预加载，填 0 关闭。 |
| 阅读历史 | 服务端历史存于数据目录中的 `history.json`，可在「管理 → 阅读历史设置」调整保留条数。 |
| 下载到主机 | 在「管理 → 下载设置」选择保存目录。每页转换为 JPEG，可设置 1–50 张并发、图片宽度和升序写盘，也可以关闭下载。 |
| 访客和会话 | 可为访客创建独立密码，查看并移除单台设备的应用会话。 |

### 添加访客

在「管理 → 用户管理」为访客创建备注和访问密码，再把局域网地址发给对方。访客的收藏和历史保存在各自的浏览器中，管理员绑定的站点账号的收藏和历史由管理员访问。在「登录会话」中可移除单台设备的应用会话。

## 从源码构建

先克隆仓库，然后在项目根目录执行对应命令。

```sh
git clone https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### Windows 桌面版

安装 `x86_64-pc-windows-msvc` Rust 工具链和 Visual Studio C++ Build Tools，在 PowerShell 中运行：

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

生成文件为 `dist/EH-Web-Windows-x64.exe`。

### 单独运行网页服务

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

打开 `http://127.0.0.1:3000`。可用 `HOST`、`PORT` 和 `EH_DATA_DIR` 分别设置监听地址、端口和数据目录。Rust 后端可以读取已有的配置、词库和下载记录。

## 反馈与更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下载和版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用于报告问题或提出功能建议。

## 致谢

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供界面图标。

## 许可证

项目采用 [GNU GPL v3](LICENSE)。
