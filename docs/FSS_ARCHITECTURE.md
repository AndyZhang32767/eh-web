# EH Web Federated Search System (FSS) 架构与规格文档

本文档完整记录 EH Web `dev-v2` 的 **Federated Search System (FSS)** 架构、三大核心子系统（UTD / UGI / Ranking Engine）、独立分类映射（UCM）、查询优化器（Query Optimizer）、旧版搜索回退机制、历史记录 v2 迁移以及 768 MB 全局缓存与 64 MB UGI 预算规范。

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

UGI 独立保存于 `<EH_DATA_DIR>/ugi.sqlite`（WAL + `auto_vacuum = INCREMENTAL`），与 `utd.sqlite` 完全隔离：

- **四级实体层级**：
  - `Series`：同系列作品集合（按规范系列名与原作 Concept ID 聚合）。
  - `Work`：独立单部作品；**明确不同章节号/卷号（如 `Vol. 1` vs `Vol. 8`、`III` vs `IV`）属于不同 `Work`**。
  - `Edition`：同一作品的不同语言、翻译组或发行版本（如 `[Chinese] [山樱汉化]` vs `[English]`）。
  - `Gallery`：平台原生上传记录，主键严格为 `(provider_id, native_id)`。
- **结构化 TitleParser**（[backend/src/gallery_index/title_parser.rs](../backend/src/gallery_index/title_parser.rs)）：
  - 复用 `downloads.rs` 的 `normalize_title`、`match_key`、`legacy_space_match_key` 与 `strip_duplicate_suffix`。
  - 支持全角/半角、嵌套括号、截断尾括号、双语分隔（` _ ` / ` | ` / `   `）、展会活动、社团/作者、原作、罗马数字与中文卷号、章节范围 `(1-50)` 及总集篇识别，并结合 UTD 补齐作者/社团/原作 Concept ID。
- **多阶段跨平台匹配权重与硬冲突守卫**（[backend/src/gallery_index/identity.rs](../backend/src/gallery_index/identity.rs)）：
  - 默认证据权重：核心标题 **40%**、作者 **25%**、本地媒体指纹 **15%**、系列与章节 **10%**、页数 **5%**、社团与发行信息 **5%**。
  - 硬冲突拦截：章节号不同 → 不同 Work；合集与单章 → `contains` 包含关系，绝不直接去重；作者明确不同 → 拒绝自动合并；仅标题相似而缺少佐证 → 保留 `pending_links` 待人工确认；所有匹配均直接与聚类锚点比对，避免传递链误合并。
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
- **768 MB 全局缓存与 64 MB UGI 软上限**（[backend/src/cache.rs](../backend/src/cache.rs)）：
  - 新安装与未自定义配置默认全局缓存提升至 **768 MB**（已自定义 `cache.maxMb` 的旧配置升级时保持不变）。
  - UGI 磁盘占用（含 `.sqlite` / `-wal` / `-shm`，软上限 **64 MB**，内存缓存上限 **4 MB**）与搜索会话缓存统一纳入全局预算，零重复统计。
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

- 在原有 Queue Pop Out 基础上增量升级为 `GlobalCacheManager`，取消各类缓存固定配额，所有可淘汰缓存共享 768 MB 全局动态预算（保留 UGI 64 MB 软上限与 `0 MB` 关闭图片缓存的兼容语义），支持插件动态注册新缓存类型。
- **Weighted SLRU**：逻辑分为试用队列（Probation）与高价值队列（Protected）；新对象进入 Probation，经真实重复访问晋升至 Protected，后台预读不抬高访问频率；综合最近访问、时间衰减频率、对象大小、网络/计算重建成本、类型权重、TTL 与活跃 Pin 保护计算淘汰顺序。
- **高低水位与原子预留**：High Watermark 95%、Low Watermark 85%、Hard Limit 100%；写入前执行 `try_reserve` 原子空间预留，超限时触发批量 Pop Out 或优雅降级为非持久化流式读取。
- **三层数据隔离**：永久业务数据（历史、收藏、下载、个人偏好与用户偏好向量、UGI 受保护关联、独立 `models/` 模型权重）严格免于淘汰；活跃任务通过 `PinGuard` 临时保护；视觉 Embedding 缓存按 `(content_id, model_version, preprocess_version)` 独立建键并享有高保留权重。

