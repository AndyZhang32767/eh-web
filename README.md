<p align="center">
  <img src="public/app.png" width="104" alt="EH Web 图标">
</p>

<h1 align="center">EH Web</h1>

<p align="center">自托管漫画阅读器。在一台 Windows 电脑上运行，用手机、平板或电脑的浏览器阅读。</p>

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

1. 打开 [Releases](https://github.com/AndyZhang32767/eh-web/releases)。想用本文介绍的跨站搜索和首页推荐，请选标有 **Pre-release** 的 2.0 版本，在 **Assets** 下下载 `EH-Web-Windows-x64.exe`。
2. 双击运行，按首次启动向导完成设置。程序自带网页服务和数据库，在这台电脑上就能开始阅读。
3. 要在手机或平板上阅读，请让设备连到同一个局域网，开启局域网访问，再用浏览器打开控制台显示的局域网地址。阅读期间请保持主机和 EH Web 运行。

> 本页对应 `dev-v2`。预发布版可能还没包含最近的改动。要运行分支上的最新代码，请看[从源码运行](#从源码运行)。

如果手机打不开页面，先检查地址。手机上的 `127.0.0.1` 指向手机自己，访问电脑需要用电脑的局域网 IP。HTTP 仅限可信局域网使用，对外开放前请配置 HTTPS 和访问控制。

## 添加站点

EH Web 内置 E-Hentai 和 ExHentai。要搜索其他站点，打开 **管理 → 插件 → 云端插件**，按需安装。也可以在「已安装插件」里查看本机的插件。

| 可选站点 | 插件目录 | 运行方式 |
| --- | --- | --- |
| nHentai | [nh](plugin/nh) | JavaScript |
| Hitomi.la | [ht](plugin/ht) | JavaScript |
| JMComic（18comic） | [jm](plugin/jm) | JavaScript 和 Windows x64 协议库 `jcon.dll` |

桌面版不捆绑这些插件。各插件的 JavaScript 源码可在仓库查看，JMComic 使用的 `jcon.dll` 为闭源组件。

## 搜索与阅读

在搜索框里输入标题、作者或标签。例如，输入「汉语」，从候选列表中选中语言标签，再加上作者，就可以同时搜索多个站点。[UTD](https://github.com/AndyZhang32767/utd) 提供本地标签联想，各站点插件负责把选中的标签转换成本站的查询写法。

- **查看结果**。先返回的作品会先显示，向下滚动时自动加载后续结果。高级搜索里可以排除不想看的分类。
- **挑选版本**。同一作品的不同上传版本可能会合并到一张卡片。点击卡片上的来源或版本数量，对照封面、标题、站点和页数，选择要读的版本。
- **继续阅读**。在不同设备上访问同一台主机并登录同一账号，可以从历史记录找回阅读进度，也可以收藏作品或加入下载队列。管理员可以按用户组分配站点权限。

### 为什么综合排序里偶尔会出现低分作品？

## V2 尝鲜

V2 版本支持更全面的统一搜索，插件管理，用户画像，自动推荐。想提前体验，可以查看 [V2 尝鲜分支（dev-v2）](https://github.com/AndyZhang32767/eh-web/tree/dev-v2)。

## 常用功能

所有来源都查完后，如果当前档没有可展示的作品，搜索会跳过空档，直接从有结果的最高档开始展示，再按档次向下排列。同一档内先按所选方式排序，再分页。结果栏会显示当前档次。插件是否允许放宽门槛，由插件自己声明。

## 首页推荐

在 **管理 → 偏好推荐** 中，可以先设置喜欢的标签、作者和页数范围。普通推荐无需下载视觉模型。

| 想做什么 | 打开哪个面板 |
| --- | --- |
| 选择参与推荐的分类，屏蔽标签或作者 | 个人偏好与屏蔽 |
| 设置每天刷新推荐的时间 | 推荐刷新与策略 |
| 下载本地 DINOv2 模型，设置每天计算视觉偏好的时间 | 视觉模型与向量 |
| 查看封面样本、聚类标签和兴趣变化轨迹 | 视觉偏好画像 |

**已有阅读历史？** 下载模型并勾选「启用本地视觉推荐」后，在「视觉偏好画像」中点击「从阅读历史生成向量」。程序会在后台读取历史记录，必要时从原站补齐封面和标签，然后在本机提取封面特征。任务可以暂停、继续，也可以单独重试失败的记录。

「刷新画像图」只更新图表。「重建用户画像」会用已有的学习样本重新计算偏好。缺少向量样本时，请先从阅读历史生成向量。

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
