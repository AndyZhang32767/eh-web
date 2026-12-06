# EH Web

 ### E-Hentai / ExHentai 的 Windows 端应用，兼容 Nhentai 和 Jmcomic
 ### 可以通过 web 向局域网提供Eh/Ex的接入服务

<a href="https://github.com/AndyZhang32767/eh-web"><img src="public/app.png" width="400" height="400" alt="EH Web 图标"></a>

iOS 版不想ipa签名的福音，本应用可以通过局域网开放 web 访问服务，并设置远程访问密码以防止意外发生。

本项目支持 eh ex nh jm 三个站点的互搜
其中已完成eh/ex/nh的标签自动转换，对于jm可单向转换

## 下载与运行

1. **下载并启动。** 从 [GitHub Releases 下载 `EH-Web-Windows-x64.exe`](https://github.com/AndyZhang32767/eh-web/releases/latest)，在 Windows 上双击运行。
2. **设置访问密码。** 首次启动时按提示设置 6 位数字管理员密码。按需在「管理 → 站点账号」登录 EH 账号或配置 NH API Key。只在电脑上用的话，到这里就可以了。
3. **用手机访问（可选）。** 让手机和电脑连接同一个可信 Wi-Fi。在电脑端打开「管理 → 远程访问」，勾选「允许其他设备访问」，选择「HTTP（局域网）」后点「应用访问设置」。在手机浏览器打开下方显示的电脑局域网地址，输入访问密码。

> 只在可信局域网内使用。**不要把访问端口暴露到公网**，也不需要在路由器上做端口转发。

## 常用功能

- 搜索框支持中文标签联想，并以圆角标签显示已识别的精确标签。「分类与筛选」可设置分类、评分和页数。阅读历史保存在服务端数据目录的 `history.json`，可在「管理 → 阅读历史设置」调整保留条数。
- 在服务所在电脑的「管理 → 下载设置」选好目录后，可从画廊发起下载。每页转换成 JPEG。
- 下载设置可独立停用下载，支持输入 1–50 张并发，以及设置图片宽度和升序写盘。阅读设置可输入 0–100 页预加载，填 0 时关闭。「登录会话」可查看或踢除单个设备的应用会话。

## 共享给舍友

- 如果您是一位大善人，希望共享给舍友使用您的额度

- 打开管理界面，滑到最底下，检视"用户管理"
 
- 给您的好友添加一个备注和密码

- 您的朋友打开时，只需要输入密码即可进入其界面

- NOTICE 您朋友的收藏和历史记录均独立（保存在本地），只有您（管理员）才能读取您登录账号的历史和收藏


## 从源码构建

桌面版需要 Rust MSVC 工具链和 Visual Studio C++ Build Tools。后端与网页资源直接编译到 EXE 中。在项目根目录运行 `powershell.exe -NoProfile -ExecutionPolicy Bypass -File desktop/package.ps1`，输出 `dist/EH-Web-Windows-x64.exe`。

只运行网页服务时，在项目根目录执行 `cargo run --locked --manifest-path backend/Cargo.toml`，然后打开 `http://127.0.0.1:3000`。可用 `HOST`、`PORT` 和 `EH_DATA_DIR` 指定监听地址、端口和数据目录。Rust 版读取已有的配置、词库和下载记录。

## 更新记录

### 2026-12-01

- Windows 版支持单文件 EXE，内置网页服务。
- 手机版支持左侧导航，搜索结果可切换卡片与列表。
- 项目以 GPL v3 协议开源。

## 致谢

- [EhViewer_CN_SXJ](https://github.com/xiaojieonly/Ehviewer_CN_SXJ) 提供功能与搜索逻辑参考。
- [EhTagTranslation](https://github.com/EhTagTranslation/Database) 提供中文标签词库。
- [Google Material Symbols](https://github.com/google/material-design-icons) 提供布局图标。

## 开源协议

本项目以 [GNU GPL v3](LICENSE) 协议发布，许可证全文见 [LICENSE](LICENSE)。
