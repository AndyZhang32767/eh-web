<p align="center">
  <img src="public/app.png" width="104" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center">一个为周围网络设备提供E-Hentai接入服务的服务端应用</p>

<p align="center">
  <strong>简体中文</strong> · <a href="README.zh-TW.md">繁體中文</a> · <a href="README.en-US.md">English</a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/releases"><img src="https://img.shields.io/badge/%E4%B8%8B%E8%BD%BD-Windows%20x64-9C387C?style=for-the-badge&logo=windows&logoColor=white" alt="下载 Windows x64 版"></a>
</p>

<p align="center">
  <a href="https://github.com/AndyZhang32767/eh-web/tree/dev-v2"><img src="https://img.shields.io/badge/branch-dev--v2-6E7781?style=flat-square" alt="dev-v2"></a>
  <img src="https://img.shields.io/badge/Rust-000000?style=flat-square&logo=rust&logoColor=white" alt="Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-GPL--3.0-6E7781?style=flat-square" alt="GPL-3.0"></a>
</p>

## 在 Windows 上运行

1. 打开 [Releases](https://github.com/AndyZhang32767/eh-web/releases)，下载最新版本的 `EH-Web-Windows-x64.exe`。
2. 双击运行，按首次启动向导完成设置。
3. 要在手机或平板上阅读，请让设备连到同一个局域网，开启局域网访问，再用浏览器打开控制台显示的局域网地址。阅读期间请保持主机和 EH Web 运行。
4. 若需添加其他漫画源，请前往`管理`->`插件`处下载对应的插件
5. 问电脑需要用电脑的局域网 IP。HTTP 仅限可信局域网使用，对外开放前请配置 HTTPS 和访问控制。

## 搜索与阅读

在搜索框里输入标题、作者或标签。例如，输入「汉语」，从候选列表中选中语言标签，再加上作者，就可以同时搜索多个站点。[UTD](https://github.com/AndyZhang32767/utd) 提供本地标签联想，各站点插件负责把选中的标签转换成本站的查询写法。

- **查看结果**。先返回的作品会先显示，向下滚动时自动加载后续结果。高级搜索里可以排除不想看的分类。
- **挑选版本**。同一作品的不同上传版本可能会合并到一张卡片。点击卡片上的来源或版本数量，对照封面、标题、站点和页数，选择要读的版本。
- **继续阅读**。在不同设备上访问同一台主机并登录同一账号，可以从历史记录找回阅读进度，也可以收藏作品或加入下载队列。管理员可以按用户组分配站点权限。

## 用户画像

点击`管理`->`偏好推荐` 后下滑启用本地视觉推荐，下载模型
对于旧版存在历史记录的用户，可以在置顶点击`从阅读历史生成向量`
### 生成用户画像需要一定的样本数量，满足样本数量后方可自动生成用户样本
系统随后会根据您的用户画像自动推荐新的单行本，并随着您的阅读兴趣改变而自动修正

## 从源码运行

```sh
git clone --branch dev-v2 --single-branch https://github.com/AndyZhang32767/eh-web.git
cd eh-web
```

### 打包 Windows 桌面版

安装 Visual Studio C++ Build Tools 和 Rust 的 `x86_64-pc-windows-msvc` 工具链，在仓库根目录运行以下命令。生成的文件位于 `dist/EH-Web-Windows-x64.exe`。

```powershell
powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1
```

### 单独运行网页服务

```sh
cargo run --locked --manifest-path backend/Cargo.toml
```

默认访问地址为 <http://127.0.0.1:3000>。启动前可用 `HOST` 和 `PORT` 指定监听地址和端口，用 `EH_DATA_DIR` 和 `EH_PLUGIN_DIR` 指定数据目录和插件目录。

运行后端测试的命令是 `cargo test --locked --manifest-path backend/Cargo.toml`。

### 开发文档

- [搜索、作品去重与推荐机制](docs/FSS_ARCHITECTURE.md)
- [站点接口与标签搜索模式](docs/PROVIDER_SDK.md)
- [插件开发、调试与发布](plugin/PLUGIN.md)
- [标签搜索配置格式（JSON Schema）](docs/tag-search.schema.json)

## 反馈与贡献

[提交问题](https://github.com/AndyZhang32767/eh-web/issues)时，请附上版本号或提交号、涉及的站点和复现步骤。遇到搜索问题，请一并注明排序方式、筛选条件和插件版本。贴出日志或截图前，请遮住 Cookie、令牌和个人信息。

代码和文档修改可通过 [Pull Request](https://github.com/AndyZhang32767/eh-web/pulls) 提交。

## 致谢与许可

感谢 [Universal Tag Database](https://github.com/AndyZhang32767/utd)、[EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ)、[EhTagTranslation](https://github.com/EhTagTranslation/Database) 与 [Google Material Symbols](https://github.com/google/material-design-icons) 提供的词库、功能参考及界面图标。

主项目采用 [GNU General Public License v3.0](LICENSE)（GPL-3.0-only）。
