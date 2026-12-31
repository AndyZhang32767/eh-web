# EH Web Federated Search System (FSS) 架构与规格文档

本文档完整记录 EH Web `dev-v2` 的 **Federated Search System (FSS)** 架构、三大核心子系统（UTD / UGI / Ranking Engine）、独立分类映射（UCM）、查询优化器（Query Optimizer）、旧版搜索回退机制、历史记录 v2 迁移以及 768 MB 全局缓存与 UGI 动态配额。

---

## 1. 整体十步搜索流水线

```text
用户输入 + UCM 分类筛选
   │
   ▼ 1. 搜索表达式解析 & 2. UTD 离线 SQLite 概念与多语言解析
   ▼ 3. Query Optimizer 成本优化 + Stage-1 UCM 原生分类下推（单分类站点自动分分支）
   ▼ 4. SearchScheduler 并发召回（首任务立即、后续 >=1s 错峰、默认并发 <=3、429/403 规范处理）
   ▼ 5. 按请求与时间预算补充未知候选元数据（Enrichment）
   ▼ 6. Stage-2 UCM 本地分类校验 + 三态标签严格准入（Matched / Unknown / Contradicted）
   ▼ 7. UGI 跨平台实体聚合（Series → Work → Edition → Gallery，严格冲突拦截）
   ▼ 8. Ranking Engine 五维评分 + 贝叶斯质量 + 跨站归一化热度 + 动态经典降权
   ▼ 9. 混合探索池交错重排（60% 高相关 / 20% 近期 / 20% 长尾，仅限已通过准入候选）
   ▼ 10. 有状态 SearchSession 持久化稳定分页与零重复请求恢复
```

---

## 2. UGI（Universal Gallery Index）数据模型与标题解析

详见 [UGI 技术文档](UGI_FLOW.md)：[跨站聚合样例](UGI_FLOW.md#01-作品与版本) · [判重流程图](UGI_FLOW.md#02-判重流程) · [封面对照图](UGI_FLOW.md#03-封面识别) · [索引与人工纠错](UGI_FLOW.md#04-索引与纠错)。

UGI 独立保存于 `<EH_DATA_DIR>/ugi.sqlite`（WAL + `auto_vacuum = INCREMENTAL`），与 `utd.sqlite` 完全隔离：

- **四级实体层级**：
  - `Series`：同系列作品集合（按 `series_key` 生成系列 ID，另存原作概念 ID）。
  - `Work`：独立单部作品；**明确不同章节号/卷号（如 `Vol. 1` vs `Vol. 8`、`III` vs `IV`）属于不同 `Work`**。
  - `Edition`：同一作品的不同语言、翻译组或发行版本（如 `[Chinese] [山樱汉化]` vs `[English]`）。
  - `Gallery`：平台原生上传记录，主键严格为 `(provider_id, native_id)`。
- **结构化 TitleParser**（[backend/src/gallery_index/title_parser.rs](../backend/src/gallery_index/title_parser.rs)）：
  - 复用 `downloads.rs` 的 `normalize_title`、`match_key`、`legacy_space_match_key` 与 `strip_duplicate_suffix`。
  - 支持全角/半角、嵌套括号、截断尾括号、双语分隔（` _ ` / ` | ` / `   `）、展会活动、社团/作者、原作、罗马数字与中文卷号、章节范围 `(1-50)` 及总集篇识别，并结合 UTD 补齐作者/社团/原作 Concept ID。
- **多阶段跨平台匹配权重与硬冲突守卫**（[backend/src/gallery_index/identity.rs](../backend/src/gallery_index/identity.rs)）：
  - 默认证据权重：核心标题 **40%**、作者 **25%**、本地媒体指纹 **15%**、系列与章节 **10%**、页数 **5%**、社团或原作 **5%**。
  - 自动配对时跳过手动拆分对、卷章冲突、合集与单章、双方页数均为正且相差 ≥ 12 页的配对。文本通道通常拒绝作者冲突，标题相似但缺少佐证时可记为 `pending_links`。文本未确认时仍可尝试封面通道，后者不复查作者。
  - 提供人工拆分 `POST /api/ugi/split`（写入永久 `gallery_splits` 防回合并）与人工确认 `POST /api/ugi/confirm`。

---

## 3. UCM（Universal Category Mapping）独立分类系统

分类与 UTD 标签命名空间严格分离（[backend/src/search/categories.rs](../backend/src/search/categories.rs)）：

- 11 个语言无关的标准分类 ID：`doujinshi`、`manga`、`artist_cg`、`game_cg`、`western`、`non_h`、`image_set`、`cosplay`、`asian_porn`、`misc`、`unknown`。
- Provider 在 `capabilities.catalog.categoryMapping` 声明原生分类规则（`exact` / `overlap` / `inferred` / `unknown`）。
- 三态筛选语义：多选 `include` 为 OR，`exclude` 优先级高于 `include`，分类筛选与标签搜索为 AND，`unknown` 绝不强制归入 `misc`，由 `unknownPolicy`（`exclude` / `separate` / `include`）明确处理；默认全局排除 `cosplay`、`misc`、`image_set`。
- 支持旧版 EH `f_cats` 位掩码无损迁移。

---

## 4. Query Optimizer 查询优化器

位于 [backend/src/search/optimizer.rs](../backend/src/search/optimizer.rs)，叠加在既有 `planner.rs` 之上：

- 维护轻量级 `ProviderStatsTracker`（历史耗时、失败率、缓存命中、已观测标签结果数）。
- 基于命名空间与历史结果数估计标签选择性（`artist/group/character > parody > female/male > other > language`）。
- 优先使用站点原生精确语法；当模糊/无原生 OR 站点的多标签组合会引发笛卡尔积爆炸时，自动选取**最高选择性锚点标签**进行远端召回，其余低选择性条件转入本地元数据严格校验与预算内详情补充，溢出分支保存为 `deferred_branches`，受搜索预算约束不无限扩展。

---

## 5. Ranking Engine 公式、曝光衰减与探索机制

- **五维默认权重**（[backend/src/search/relevance.rs](../backend/src/search/relevance.rs)）：
  - 标签相关性 **65%**（0.6 × 最低概念置信度 + 0.4 × 平均概念置信度）
  - 作品质量 **10%**（贝叶斯加权评分 $Q = \frac{nR + mC}{n + m}$，不虚构无评分数平台的 $n$，无评分取中性先验）
  - 发布时间 **10%**
  - 跨站归一化热度 **5%**（站内 $\ln(1+x)$ 百分位归一化，缺失指标使用中性先验）
  - 曝光与新鲜度 **10%**
- **动态经典降权**（[backend/src/search/exposure.rs](../backend/src/search/exposure.rs)）：
  - 独立 `exposure.sqlite` 仅在实际展示时记录曝光（`POST /api/search/exposure`），不写入阅读历史。
  - 时间衰减恢复公式：$\text{PenaltyFactor} = 1 - \alpha \cdot e^{-\text{days}/\tau}$（默认 $\alpha = 0.35, \tau = 30\text{ 天}$）。
  - 无历史新用户通过查询相对热度去偏防止经典作品垄断前排；精确标题与直接 ID 搜索自动跳过推荐降权。
- **混合探索池**：综合排序默认按 **60% 高相关 / 20% 近期 / 20% 长尾** 交错编排，仅对已通过严格标签与分类准入的候选生效。

---

## 6. 历史记录 v2 迁移、旧版搜索回退与 768 MB 全局缓存

- **历史迁移**（[backend/src/history.rs](../backend/src/history.rs)）：`history.json` 与 `search_history.json` 引入 `schemaVersion: 2`，在截断前自动备份 `.v1.bak`，完整保留所有原有字段、未识别旧字段、未安装插件记录与原始搜索表达式，启动时非破坏性关联至受保护的 UGI Work ID。
- **Legacy Search 回退**：通过 `GET/POST /api/search/settings` 或前端一键切换 `federated` / `legacy` 模式，无需重启，共享同一 Provider SDK，并保留会话缓存与滚动位置恢复。
- **768 MB 全局缓存与 UGI 动态配额**（[backend/src/cache.rs](../backend/src/cache.rs)）：
  - 新安装与未自定义配置默认全局缓存提升至 **768 MB**（已自定义 `cache.maxMb` 的旧配置升级时保持不变）。
  - UGI 磁盘占用（含 `.sqlite` / `-wal` / `-shm`，动态软目标 **12%**，身份映射内存缓存上限 **4 MiB**）与搜索会话缓存统一纳入全局预算，零重复统计。
  - 清理缓存与软上限淘汰严格保护阅读历史、收藏、下载及人工确认的作品身份；管理页提供「清理全部可清理缓存」与「清理 UGI 临时数据」两个独立入口。

## 六、Preference Engine 与新版评分模型（`backend/src/search/preferences.rs`、`relevance.rs`）

- 按用户隔离持久化个人偏好与屏蔽规则（`preferences_<scope>.json`），属于永久业务数据，清理缓存不删除。
- 默认综合排序中**不再直接加分发布时间**（发布时间保留在「最新发布」模式及新作品探索通道）；热度仅用于召回与去偏。
- 搜索模式默认权重：目标标签契合 30% / 封面画风偏好 20% / 其他标签组合偏好 15% / 作者偏好 15% / 贝叶斯质量 10% / 语言与阅读成本 10%。
- 推荐模式默认权重：封面画风偏好 25% / 标签与组合偏好 25% / 作者偏好 20% / 贝叶斯质量 15% / 语言与阅读成本 10% / 探索价值 5%。
- 缺失指标（包括默认禁用的本地封面画风分析模型）采用中性先验与置信度再分配，不产生惩罚且不伪造相似度。
- 支持快速（Stage 1）与完整（Stage 2+，含曝光衰减、经典去偏与 MMR 多样性重排）两阶段评分，共享统一模型与字段。

## 七、渐进式流式搜索与三区位置稳定（`backend/src/search/streaming.rs`、`priority.rs`、`public/fss.js`）

- 以 `FuturesUnordered` 取代阻塞式 `join_all` 全量等待，提供 SSE（`GET /api/search/stream/:sessionId`）及自动轮询降级（`GET /api/search/sessions/:sessionId/events?after=seq`），事件带单调递增 `seq` 与协议版本。
- 阶段 1 快速首屏在最快 Provider 返回后立即输出 `initial_results`，不等待慢速站点或全量详情补全；阶段 2 持续接收后续站点并通过 `batch_results`、`work_merged`、`item_updated` 增量更新；阶段 3 按需维持 1–2 页储备缓冲（`POST /api/search/sessions/:sessionId/more`）。
- 前端划分「已浏览 / 当前可视 / 待展示」三区：已浏览与可视区域只允许原地更新来源/评分/页数/合并版本，绝不因后台批次跳动卡片位置；更高排名到达时以「有新的相关结果」提示条由用户主动刷新。
- 6 级任务优先级协调器（`TaskPriorityCoordinator`）：主动阅读与图片加载 > 主动搜索 > 手动刷新推荐 > 当前页补全与预取 > 后台定时推荐 > 低优先级索引维护，高优先级任务自动抢占并暂停后台推荐。

## 八、独立推荐系统与定时后台刷新（`backend/src/search/recommendation.rs`）

- 首页默认进入「推荐 (For You)」，提供「推荐 / 搜索」切换，界面不暴露技术术语。
- 6 通道候选召回预算（标签组合 30% / 喜好与订阅作者 20% / 相似与画风 20% / 高质量长尾 15% / 新作品探索 10% / 热门 5%），冷启动自动混合高质量与跨站多元候选并提供可跳过偏好卡片。
- 启动时即时加载上次成功快照（不阻塞服务启动/窗口/登录），随后异步增量刷新并原子替换；刷新失败或部分站点离线时保留旧快照。
- 支持多时段本地时区定时刷新（默认 `08:00`、`12:00`、`18:00`、`22:00`）、单用户单飞锁，以及休眠/离线错过多个时段自动合并补刷一次。

## 九、全局动态缓存管理（`backend/src/cache_manager.rs`、`backend/src/cache.rs`）

- 在原有 Queue Pop Out 基础上增量升级为 `GlobalCacheManager`，取消各类缓存固定配额，所有可淘汰缓存共享 768 MB 全局动态预算（保留 `0 MB` 关闭图片缓存的兼容语义），支持插件动态注册新缓存类型。
- **Weighted SLRU**：逻辑分为试用队列（Probation）与高价值队列（Protected）；新对象进入 Probation，经真实重复访问晋升至 Protected，后台预读不抬高访问频率；综合最近访问、时间衰减频率、对象大小、网络/计算重建成本、类型权重、TTL 与活跃 Pin 保护计算淘汰顺序。
- **高低水位与原子预留**：High Watermark 95%、Low Watermark 85%、Hard Limit 100%；写入前执行 `try_reserve` 原子空间预留，超限时触发批量 Pop Out 或优雅降级为非持久化流式读取。
- **三层数据隔离**：永久业务数据（历史、收藏、下载、个人偏好与用户偏好向量、UGI 受保护关联、独立 `models/` 模型权重）严格免于淘汰；活跃任务通过 `PinGuard` 临时保护；视觉 Embedding 缓存按 `(content_id, model_version, preprocess_version)` 独立建键并享有高保留权重。

## 十、UGI 封面图像识别与分品类独立 Pop Queue（[fingerprint.rs](../backend/src/gallery_index/fingerprint.rs)、[cache_manager.rs](../backend/src/cache_manager.rs)）

- **封面特征**：UGI 基础指纹为 176 B（SHA-256 32 B、全局 pHash 8 B、全局 dHash 8 B、4×4 分块 pHash 128 B），默认匹配阈值 75%。搜索和推荐只比较已缓存的基础指纹；独立封面登记在取得原图后可按需追加 ORB 与 RANSAC 校验。
- **固定锚点与 First Match Wins**：搜索聚合按本批建簇顺序比对锚点；独立封面登记按库内 `scan_seq`、`work_id` 排序。首次命中即停止，不替换或平均锚点指纹。缓存淘汰顺序不决定作品归属。
- **解除 UGI 64 MB 固定上限，升级六类动态比例软配额**：图片 55% / 封面 20% / 路径 2% / UGI 索引与指纹 12% / 视觉 Embedding 8% / 搜索与推荐 3%，无物理空间预留，全局空间充裕时自由借用；高水位（95%）触发全局调度优先从超额占比最高的品类独立 SLRU 队列尾部 Pop Out 至低水位（85%）。

## 十一、本地视觉 Embedding 与动态用户画像系统（`backend/src/visual/mod.rs`、`backend/src/search/user_profile.rs`）

- **本地 DINOv2 Small 8-bit 量化 ONNX 推理**：
  - 使用 Rust `ort = "=2.0.0-rc.15"`（`load-dynamic` + `api-20`）加载本地独立 `<data_dir>/models/runtime/onnxruntime.dll`（v1.20.1），零 Python 依赖、全部用户共享单一推理会话（CPU、2 线程、并发 1、空闲自动释放内存），模型独立于可淘汰缓存存放于 `<data_dir>/models/`。
  - 模型和运行库共用独立的下载客户端，每次下载读取「网络」中已保存的 HTTP 代理（留空直连），每个请求超时 180 秒，最多跟随 10 次重定向。模型和官方 `onnxruntime-win-x64-1.20.1.zip` 均校验大小和 SHA256，校验通过后才解压运行库，模型和 DLL 分别原子写入。EH/EX 客户端仍手动处理重定向。
  - **ONNX Runtime x64 CPU 兼容性实测**：经实测验证 `onnx-community/dinov2-small` 仓库的 `onnx/model_int8.onnx` 含 signed INT8 `ConvInteger(10)` 节点，不被 ONNX Runtime x64 CPU EP 支持；同仓库同体积（精确 `24,446,700 B`，Apache-2.0，SHA256 `c179f8f7f592449c4c1bca4cd124a7538021428c5ffb89afde9503935b197efb`）的 8-bit 量化版 `onnx/model_quantized.onnx`（与 `model_uint8.onnx` 字节一致）使用 `uint8` `ConvInteger`，在 Windows x64 CPU 原生稳定运行。
  - 预处理严格遵循 `preprocessor_config.json`（EXIF 方向校正 → 白底 RGB → Bicubic 短边 256 → 中心裁剪 224×224 → `1/255` + ImageNet 均值/方差归一化），提取全局 CLS Token 并执行 L2 归一化（384 维）。
  - 特征缓存以 IEEE-754 FP16 二进制 `.f16` 存入全局缓存 `visual_embedding` 类别（裸向量精确 `768 B`，含版本头单文件 `855 B`），跨用户复用且与封面缓存 POP、用户画像生命周期完全解耦。
- **独立用户动态画像与 Spherical K-Means**：
  - 每位用户独立持久化 `user_profiles/profile_<scope>.json`，支持单独导出 JSON、开关个性化学习与重置画像（不删除阅读历史/收藏/下载）。
  - 同一作品按累计读过的不同页面计分。作品总页数默认至少 21 页，读过一页即可计为有效样本，负向和中性反馈也计数。0 页或总页数未知不计入。1–14 页为 `p / 14 - 1`，15–18 页为 0，19、20 页分别为 0.125、0.25，之后线性增长至末页和第 40 页中较早者，最高为 1。短篇完读保留 0.35 的弱反馈，不计入成熟样本。
  - 显式反馈权重（喜欢 `+5` / 收藏 `+3` / 完读后重复阅读并主动退出 `+2` / 普通点击 `+0.1` / 不喜欢 `-5`）受单作品贡献上限约束；正向中心（动态 1–8 个）、30 天短期中心、负向中心分开维护，支持相似度合并（`cos >= 0.90`）、高离散度分裂与半衰期衰减（365/180/90/14 天）。
  - **首次启动历史引导**：首次启动且无用户画像时，自动从 EH Web 本地阅读历史提取有效阅读样本（及已缓存封面向量）初始化画像；若无历史记录则直接跳过。
- **主动召回、累计 20 命中队列与 CTR 自动校准回退**：
  - 标签、组合与作者查询覆盖已启用且有权限的站点。每轮最多 12 个搜索分支，按站点交错分配。最近 24 小时内反复使用的标签和组合会按频次、产出和时间降低优先级。
  - 个性化视觉推荐需要模型就绪及正向中心。先复用缓存，每轮最多为 60 个候选补算封面向量，并发 2，单项限时 6 秒，整轮补算预算 30 秒。视觉权重为配置值乘以候选向量覆盖率和画像混合系数。
  - 视觉推荐只累计视觉评分已知且高于中性值 0.5 的不同作品。默认累计 20 部再发布，剩余候选留到下一轮。普通推荐首次允许不足一批。跨轮合并后重新执行 MMR，再从队首加入新作品，超过队列上限（默认 200）时从尾部移除。
  - 首页有效交互判定（`IntersectionObserver` 曝光 `>= 50%` 持续 `>= 1s` 且前台可见，并以滚动或点击门控有效访问；直接点击补记 1 次曝光），每 100 次有效曝光单次结算：`CTR >= 5%` 正向保存稳定快照、`2% <= CTR < 5%` 中性保持、`CTR < 2%` 触发 80/20 快照插值并递增 6 维偏移计数向量（整体达 3 回退至 `RECOVERY`，需在回退后重新累积成熟样本方可恢复 `PERSONALIZED`）。
  - 管理界面新增独立一级模块「偏好推荐」（本地缓存 M3 图标），集中提供视觉模型管理、动态画像校准、推荐刷新与 12 项可调策略参数、个人偏好与硬屏蔽规则；首页左上角点击 `EH Web` 切回推荐，个性化生效时在「刷新推荐」左侧显示专属图标提示。

### 实测性能基准（Windows x64 Release，CPU 2 线程，并发 1）

| 指标 | 实测数值 |
|---|---:|
| 模型文件大小（`model_quantized.onnx`） | 24,446,700 B（23.31 MiB） |
| ONNX Runtime 运行库（`onnxruntime.dll` v1.20.1） | 11,569,696 B（11.03 MiB） |
| ONNX 会话冷加载耗时 | 102 ms |
| 首次冷推理总耗时（加载 + 预处理 + 推理） | 174 ms |
| 单图热推理耗时（含预处理） | 59 ms |
| 4 图批量推理耗时 | 107 ms（均摊 26.8 ms/张） |
| 纯 ONNX 平均推理耗时 | 36.0 ms/张 |
| 单条 FP16 向量体积（裸数据 / `.f16` 磁盘文件） | 768 B / 855 B |
| 10,000 张封面 FP16 存储估算（裸数据 / 磁盘） | 7.32 MiB / 8.15 MiB |
| 自动化回归与新功能测试 | 111 / 111 全部通过（0 警告） |

---

## 十二、解耦式历史回填、向量提取与动态画像可视化（`backend/src/search/history_import.rs`、`profile_viz.rs`、`user_profile.rs`）

### 12.1 三项职责完全解耦

在「视觉模型与向量」与「视觉偏好画像」面板均提供三个独立入口，避免将图形渲染、后台向量提取与画像重建混为一谈：

1. **刷新画像图**（`GET /api/profile/visualization`）：仅基于当前用户已有兼容 DINOv2 向量执行 PCA 投影与可视化渲染，不触发网络采集、不提取新向量、不修改学习样本。
2. **从阅读历史生成向量**（`POST /api/profile/history-import/start`）：非阻塞后台增量回填任务，严格按原始阅读时间从旧到新处理当前账号全部有效阅读历史，优先补全缺失元数据与封面向量，绝不重置既有画像、显式反馈、收藏、CTR 校准记录、偏移计数或屏蔽规则。
3. **重建用户画像**（`POST /api/profile/rebuild`）：经用户确认后，基于当前账号已有的全部完整学习样本（同时重放 `REALTIME` 与 `HISTORY_ESTIMATED` 样本）重新计算兴趣权重、视觉偏好中心、聚类、历史轨迹与 Procrustes 对齐 PCA 投影，并在全部成功构建后原子替换；若缺少有效向量或失败，保持原画像不变。

### 12.2 独立字段缺失判定与 5 级元数据补全

修复此前仅在封面 URL 为空时才请求 Provider 详情的问题，对 `thumb`、`tags`、`authors`、`language`、`category`、`total_pages`、`title` 各自独立判空，按优先级依次补全：

```text
历史记录已有字段
  → UGI 作品元数据（lookup_work_id / get_work）
  → 本地元数据缓存（history_import/meta_cache.json）
  → Provider Preview（app.providers.preview）
  → Provider Gallery Detail（app.providers.gallery）
```

原生标签经统一 UTD 标准化（`standardize_tags_with_utd`）：保留原生标签与 UTD Concept ID，支持一对多与多对多映射，不强行绑定歧义标签，同一作品内每个概念至多计权一次，无法匹配的原生标签独立中性保留且不视作负反馈；缺失标签不阻止视觉向量提取。

### 12.3 历史数据可靠性分级与 4 级向量复用

复用既有 `compute_reading_interest_score` 计分曲线（含短篇完读与 20–40 页递增上限），不建立第二套评分系统：

- **`REALTIME`**：新版阅读器实测的独立阅读页数与显式反馈，可信度系数 `1.0`。
- **`HISTORY_ESTIMATED`**：由旧版历史 `page` 与 `total` 推算出的阅读行为，默认乘以可配置可信度系数 `historyEstimatedConfidence = 0.6`，在画布轨迹中以虚线与标签明确区别于实时轨迹。
- **`UNKNOWN`**：缺少有效阅读页或总页数时归入未知进度，保留封面视觉向量与元数据样本，但不产生强正/负向兴趣权重，也不计入 21 页成熟样本数。

封面向量按 4 级优先级复用并校验（`model_version`、`preprocess_version`、384 维、有限值、非零范数）：

1. 当前用户已有样本中针对同一 UGI Work ID 的兼容向量；
2. 跨用户共享的 FP16 Embedding 缓存（`GlobalCacheManager`）；
3. 本地封面磁盘缓存（`cache::read_cover_with_mode`）；
4. 经 Provider 客户端拉取远程封面（`fetch_cover_bytes`）并执行 DINOv2 推理后写回统一缓存。

### 12.4 非阻塞异步任务管理器与新增 API

`HistoryImportManager` 为每位用户维护独立持久化检查点（`history_import/job_<scope>.json`）与并发锁：支持多用户同时运行并严格遵守 `dynamicProfile` 与 `allowedSites` 限制；网络拉取与推理按小批量（3 条）流水线并发执行，并与 `TaskPriorityCoordinator` 协同让位于用户主动搜索/阅读，随后严格按原始时间顺序提交至 `DynamicUserProfileService::ingest_history_backfill_item`；服务重启后将中断的 `running` 检查点自动恢复为 `paused` 以支持无损断点续传。

新增与调整接口（全部受登录态与 `dynamicProfile` 权限保护）：

| 方法与路径 | 说明 |
|---|---|
| `POST /api/profile/history-import/start` | 启动当前用户的非阻塞增量历史向量回填任务（已运行时返回现有任务状态） |
| `GET /api/profile/history-import/status` | 查询任务状态、阶段、已耗时/ETA、10 项处理统计、失败数与 `vizRevision` |
| `POST /api/profile/history-import/pause` | 暂停任务并持久化当前检查点 |
| `POST /api/profile/history-import/resume` | 从检查点（含服务重启后恢复的暂停任务）继续执行 |
| `POST /api/profile/history-import/cancel` | 取消任务，保留全部已提交的学习样本 |
| `POST /api/profile/history-import/retry-failed` | 仅针对失败记录重新执行元数据与封面向量补全，不重复计权 |
| `POST /api/profile/rebuild` | 基于已有学习样本原子重建用户画像（保留 CTR 与校准记录） |
| `POST /api/profile/rebuild-from-history` | 非阻塞兼容别名，委托至 `history-import/start` 避免长请求超时 |

后台累计达到 `>= 3` 个有效向量时立即初始化稳定 PCA 基准并递增 `vizRevision`，此后每累计新批次递增一次；前端监听 `vizRevision` 自动增量刷新二维画像图并保留当前缩放、平移与选中状态。



