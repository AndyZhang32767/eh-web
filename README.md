<p align="center">
  <img src="public/app.png" width="112" alt="EH Web 图标">
</p>

<h1 align="center">EH Web for macOS</h1>

<p align="center">
  <img alt="简体中文 · 当前版本" src="https://img.shields.io/badge/ZH--CN-9c387c.svg">
  <a href="README.zh-TW.md"><img alt="繁體中文" src="https://img.shields.io/badge/ZH--TW-555555.svg"></a>
  <a href="README.en-US.md"><img alt="English (US)" src="https://img.shields.io/badge/EN--US-555555.svg"></a>
</p>

<p align="center">
  <strong><a href="https://github.com/AndyZhang32767/eh-web/releases">查看 macOS 发行版（Apple 芯片）</a></strong>
</p>

EH Web 是一款在 Mac 上运行的自托管画廊阅读器，支持 E-Hentai、ExHentai、nHentai 和 JMComic。桌面应用内置网页服务，可在 Mac 上直接阅读，也可用同一局域网内的 iPhone 或 iPad 访问。

## 安装与使用

当前安装包面向 **Apple 芯片 Mac（arm64）**，最低部署目标为 macOS 13。

1. 在发行版的附件中找到 `EH-Web-Darwin-arm.dmg`。若没有该文件，可按下文说明从源码构建。
2. 打开磁盘映像，将 `EH Web.app` 拖到「应用程序」，然后从该文件夹启动应用。
3. 首次启动时选择语言、设置 6 位数字管理员密码，按引导完成配置。

**在 Mac 上使用**　打开 EH Web 时，控制台会自动启动菜单栏服务。按 ⌘Q 退出控制台后，后台继续提供局域网访问，Dock 中的应用图标随控制台退出。点菜单栏图标可重新打开控制台。要同时退出两个应用，请在菜单栏弹窗中按 ⌘Q 或选择「退出应用」。服务运行期间可在本机浏览器打开 <http://127.0.0.1:32178/>。

**在 iPhone 或 iPad 上使用**　在 Mac 的「管理 → 远程访问」中启用服务，用 Safari 打开页面列出的局域网地址。保持 Mac 唤醒并运行 EH Web。HTTP 仅适用于可信局域网。

## 常用功能

- **搜索与筛选**　输入中文标签查看联想词，在「分类与筛选」中限定分类、评分和页数。
- **阅读与历史**　在「管理 → 阅读设置」中设置预加载页数（0–100，0 表示关闭）。在「历史设置」中调整记录保留条数。
- **下载**　在 Mac 的「管理 → 下载设置」中选择保存目录，设置图片宽度、并发数（1–50）和写入顺序。下载的每页保存为 JPEG。
- **登录会话**　在「管理 → 登录会话」中查看登录设备，或结束某台设备的会话。

桌面应用将配置、词库和阅读历史（`history.json`）保存在 `~/Library/Application Support/EH Web/`。在访达中按 ⇧⌘G，粘贴该路径即可打开。

## 从源码构建

在 Apple 芯片 Mac 上安装 Xcode 命令行工具和支持 Rust 2024 的稳定版 Rust 工具链。以下命令均在仓库根目录执行。

### 打包 macOS 应用

[打包脚本](macos/package.sh) 使用 Cargo 离线构建 Rust 桥接库，因此首次构建前需先下载依赖。脚本还会调用访达设置磁盘映像的窗口布局。

```sh
cargo fetch --locked --target aarch64-apple-darwin --manifest-path macos/bridge/Cargo.toml
bash macos/package.sh
```

生成的安装包位于 `dist/EH-Web-Darwin-arm.dmg`。脚本使用临时签名，未执行 Apple 公证。

### 单独运行网页服务

如只需开发或测试网页，可直接启动 Rust 后端。前两行命令为 macOS 链接器创建 JM 静态库的兼容文件名。

```sh
mkdir -p backend/target/jm-link
ln -sf "$PWD/libs/jm/jcon-darwin.lib" backend/target/jm-link/libjcon-darwin.lib.a
LIBRARY_PATH="$PWD/backend/target/jm-link${LIBRARY_PATH:+:$LIBRARY_PATH}" cargo run --locked --manifest-path backend/Cargo.toml
```

打开 <http://127.0.0.1:3000/>。独立服务默认使用仓库下的 `data/` 目录。可通过 `HOST`、`PORT` 和 `EH_DATA_DIR` 分别指定监听地址、端口和数据目录。

## 反馈与更新

- [GitHub Releases](https://github.com/AndyZhang32767/eh-web/releases) 提供下载和版本更新。
- [GitHub Issues](https://github.com/AndyZhang32767/eh-web/issues) 用于报告问题或提出功能建议。

## 致谢

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供界面图标。

## 许可证

项目采用 [GNU GPL v3](LICENSE)。
