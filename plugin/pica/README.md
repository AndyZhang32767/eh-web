# 哔咔漫画插件 · EH Web dev-v2

本说明配套 `pica` 2.0.0pre1，按 EH Web 的 JavaScript 插件 ABI 2 编写。适合在运行 EH Web 的电脑上，通过浏览器搜索哔咔漫画、选择章节和阅读。需要哔咔账号和一项本机服务。**仅复制 Markdown 无法安装插件。**

| 核对对象 | 版本与依据 |
| --- | --- |
| EH Web | [dev-v2 插件规范 · 0051c31](https://github.com/AndyZhang32767/eh-web/blob/0051c31/plugin/PLUGIN.md) · [动态 Provider](https://github.com/AndyZhang32767/eh-web/blob/0051c31/backend/src/plugins/dynamic_provider.rs) |
| Pica Comic Now | [部署文档 · 33ed091](https://github.com/FreeNowOrg/PicaComicNow/tree/33ed091) · [客户端接口](https://github.com/FreeNowOrg/PicaComicNow/blob/33ed091/app/utils/pica-client.ts) |

## 1. 安装与登录

### 启动本机接口

在 EH Web 主机安装 Git 和 Docker，启动 Docker 后在 PowerShell 运行下列命令。端口 3107 仅绑定本机，避开 EH Web 默认的 3000 端口。

```powershell
git clone https://github.com/FreeNowOrg/PicaComicNow.git
Set-Location PicaComicNow
git checkout 33ed091439109e4fcafff3243cef0236d31096ab
docker build -t pica-comic-now:33ed091 .
docker run -d --name eh-pica --restart unless-stopped -p 127.0.0.1:3107:3000 pica-comic-now:33ed091
Invoke-WebRequest -UseBasicParsing http://127.0.0.1:3107/ | Select-Object StatusCode
```

首页返回 200 代表服务已启动。后续用 `docker stop eh-pica` 和 `docker start eh-pica` 停止和启动容器。若 EH Web 也运行在容器中，当前地址指向它自己的容器，本版按 EH Web 直接运行在主机上的方式配置。

### 装入 EH Web

1. 退出 EH Web。解压配套 ZIP 或从 EH Web 仓库获取 `plugin/pica`，把整个 `pica` 文件夹放入 `%LOCALAPPDATA%\Eh-web\plugin\`。若设置了 `EH_PLUGIN_DIR`，用该目录作为插件根目录。源码环境也可以将 `pica` 放进仓库的 `plugin` 目录并将 `EH_PLUGIN_DIR` 指向这个目录。
2. 检查文件层级。插件根目录下应能直接找到以下文件。
   ```text
   pica/
   ├── manifest.json
   ├── plugin.js
   └── assets/icon.svg
   ```
3. 重启 EH Web，在「管理 → 插件 → 已安装插件」检查「哔咔漫画」。检查 EH Web 全局代理设置，当前插件要求代理字段为空。该分支会对回环地址应用全局代理，插件检测到代理时会在发送登录信息前中止请求。全局设置会影响其他站点。
4. 打开哔咔账号面板，使用自己的哔咔账号和密码登录，再点「检查登录」。站点按钮为 **PICA**。同一 EH Web 实例共用一份哔咔登录配置，可通过宿主的站点权限限制使用范围。

登录由本机 Pica Comic Now 转交上游。插件验证用户资料后只把会话令牌和显示名写入宿主配置 `pica`，密码不写入配置。配置文件含有效令牌，请限制文件访问。点击「清除登录」会清空本机凭据。上游返回 401 时重新登录。Pica Comic Now 的通用路由会打印请求参数和请求体，分享容器日志前请检查搜索内容。

## 2. 访问方式与功能范围

浏览器连接 EH Web，插件通过同步桥接 `eh.http` 调用 `http://127.0.0.1:3107/api`。本机服务负责上游协议和鉴权，EH Web 图片代理直接向 CDN 请求图片。此方案依赖本机中转，暂未实现纯 JS 直连哔咔 API。

支持最新列表、关键词搜索、翻页、预览、详情、章节切换和在线阅读。详情展示原始标签。搜索保留原始标题关键词，可将 EH 标签表达式转成普通关键词。未声明 UTD 精确标签检索、云收藏、下载、评论、订阅或外链解析。图片使用原图作为缩略图，长章节可能增加流量。

## 3. 插件契约

入口为同步的 `globalThis.plugin.manifest()` 与 `globalThis.plugin.invoke({ method, ctx, params })`。宿主注入 `ctx.config.pica`，不依赖单个 JS Worker 的内存。以下路径均相对于本机服务的 `/api`，普通请求携带 Authorization 会话头，无账号的图片请求不携带该头。

| 宿主方法 | 本机请求和返回 |
| --- | --- |
| `admin_action` | `login` 以 POST 请求 `/auth/sign-in`，将 username 映射为 email，读取 body.token，再用 GET `/users/profile` 核对。另有 status 和 logout。 |
| `settings_summary`、`auth_status`、`health` | 摘要只含 loggedIn 和 username。实时检查请求用户资料。 |
| `search` | 无关键词时 GET `/comics?page=N&s=dd`，有关键词时 POST `/comics/advanced-search?page=N`，正文含 keyword 与 sort。新版优先读取 ehQuery，兼容旧版 resolvedSearch，保留普通标题输入。UTD 标签来源使用 JM。优先以唯一的 JM 原生名称作为关键词，缺少唯一映射时使用中文译名或原词。将 body.comics.docs 转成 galleries，返回字符串 next、prev 和空 favCats。 |
| `preview`、`gallery` | GET `/comics/{gid}` 获取 body.comic。详情另取 `/comics/{gid}/eps?page=N&limit=100`，按 order 升序排列，返回 cover、thumbs、chapters、activeChapter、detailPage 和 detailPageCount。 |
| `page`、`chapter_page_count` | GET `/comics/{gid}/order/{order}/pages?page=N&limit=30`。读 body.pages.docs 中的 media.fileUrl 和 body.pages.total。页面同时返回 src 和 url，适配实际读取 src 的宿主。 |
| `valid_gallery` | 校验作品与章节的归属，返回 valid。 |
| `matches_image_host`、`image_fetch_spec` | 仅允许 s3、storage1、storage-b、img 四个 picacomic.com 子域名，精确匹配。图片必须使用 HTTPS 和 /static/ 路径。无额外认证头。 |

### 搜索、标识和分页

- 哔咔只接收普通关键词。带命名空间或精确标记的 EH 标签按普通关键词匹配，排除和 OR 条件会返回错误。UTD 查询使用 `jm`，插件、配置和历史仍使用 `pica`。JM 词条作为哔咔关键词搜索，匹配结果以哔咔返回为准。

- `gid` 保留 24 位小写十六进制作品 ID 字符串，避免转换为数字时丢失精度。列表 token 等于 gid，首次打开取 order 最小的章节。
- 章节 ID 和缩略图 ptoken 均为 `gid + "c" + order`。例如第 7 话追加 `c7`。章节页数接口只收到 chapterId，仍可还原作品和章节。此处 token 与账号会话令牌用途不同。
- 搜索页从 1 开始，详情页从 0 开始，阅读页从 1 开始。第 31 张对应第 2 批第 1 张。详情 pages 是当前章节页数，列表 pages 是整部作品页数。上游 limit 偏离 30 时返回错误，避免展示错误页面。
- 403 立即停止，429 保留 Retry-After。缺少点赞数据时返回 null。未知图片域名拒绝加载，避免将宿主图片代理开放给任意域名。

## 4. 验证和排障

已完成 Node.js 语法检查和模拟桥接测试，覆盖登录与退出、摘要脱敏、首页与搜索分页、新旧搜索参数、UTD 关键词转换、乱序分章、跨 30 页边界、越界请求、错误章节归属、图片域名、代理保护、403 和 429。未在 Windows 版 EH Web 内加载，也未使用真实账号验证上游登录和出图。

| 现象 | 检查方法 |
| --- | --- |
| 插件没有出现 | 检查目录层级及宿主数据目录 runtime.log。若编辑过 plugin.js，重新计算 manifest.json 的 sha256 和 size。 |
| 本机服务连接失败 | 确认容器运行、3107 端口映射和全局代理设置。通过 `docker logs --tail 30 eh-pica` 检查服务。 |
| 能搜索但图片空白 | 确认 EH Web 主机能连接图片 CDN，并检查图片域名白名单。自定义 NUXT_PICA_S3_BASE 需要同步调整插件。 |
| 不同章节出现相同缓存页 | [dev-v2 阅读器](https://github.com/AndyZhang32767/eh-web/blob/0051c31/public/app.js) 根据章节能力分开缓存。若使用更早、仅对 JM 分开缓存的宿主，关闭宿主图片页缓存后再换章检查。 |

验收时用自己的账号打开一本多章节作品，依次检查搜索下一页、详情章节顺序、切换两章的第一页、同一章第 30 和 31 页。最后退出账号，确认搜索要求重新登录。

## 5. 开发与分发

本地安装无需修改云端索引。若在 EH Web 完整仓库中维护插件，从仓库根目录执行以下命令，再检查生成的清单和索引差异。

```powershell
node --check plugin/pica/plugin.js
powershell.exe -NoProfile -ExecutionPolicy Bypass -File scripts/update-plugin-index.ps1
```

配套清单的 size 是 plugin.js 的字节数，sha256 对文件原始字节计算。换行符转换也会改变校验值。请勿将个人 config.json、令牌、容器日志或宿主生成的 .source.json 打入分发包。
