# UGI 统一画廊索引

**Universal Gallery Index** · [FSS 第 7 步](FSS_ARCHITECTURE.md) · [源码](../backend/src/gallery_index/mod.rs#L1569) · [测试](../backend/tests/fss_full.rs#L221)

UGI 把同一作品的跨站上传和不同译本归到一个 `workId` 下。搜索与推荐按作品排序，读者仍可选择版本和来源。

[01 作品与版本](#01-作品与版本)　 [02 判重流程](#02-判重流程)　 [03 封面识别](#03-封面识别)　 [04 索引与纠错](#04-索引与纠错)　 [05 排查与验证](#05-排查与验证)

## 01 作品与版本

**6 条上传 → 4 部作品 → 1 部写入临时索引。** 这是在空索引中运行[跨站聚合测试](../backend/tests/fss_full.rs#L221)的结果。前三条记录指向同一卷，分为中、英两个版本。其余三条各自独立，仍会返回给排序引擎，但这次不会为它们创建数据库记录。

[![第 III 卷三条上传合成中英文两个版本，另三条各成一部作品；手工拆出英文来源后分为两个作品](assets/ugi/editions.svg)](assets/ugi/editions.svg)

*图 1　跨站聚合与拆分。图中按版本排列来源。点击文中图片可查看原图。*

### 四层数据模型

| 层级 | 判定依据 | 样例 |
| --- | --- | --- |
| 系列 `Series` | 可选的系列键 | 第 III、IV 卷共享系列 |
| 作品 `Work` | 相同作品身份 | 不同卷、合集各自独立 |
| 版本 `Edition` | 语言、首个翻译组、首个发行类型 | 第 III 卷分中、英两版 |
| 上传 `Gallery` | 站点与原生 ID 的组合 | `eh:1001` 与 `eh:1002` 是两条上传 |

### 从标题到索引键

以图 1 中的 `eh:1001` 为例。站点报告 28 页，语言为 `chinese`。[标题解析器](../backend/src/gallery_index/title_parser.rs#L428)收到的原文是：

> (C108) [Kedama Gyuunyuu (Tamano Kedama)] Zenbu Kimi no Sei da. III [Chinese] [山樱汉化] [Digital]

解析器提取展会 `C108`、社团 `Kedama Gyuunyuu` 和作者 `Tamano Kedama`，再由 [UTD 词典](../backend/src/gallery_index/title_parser.rs#L701)补充可解析的概念 ID。标题中的罗马数字 `III` 转为卷号 `3`，但没有从核心标题键中删除。

| 索引键 | 实际值 |
| --- | --- |
| 核心标题 | `zenbukiminoseidaiii` |
| 系列 | `zenbukiminoseida` |
| [版本](../backend/src/gallery_index/mod.rs#L200) | `chinese\|山樱汉化\|digital` |

<details>
<summary>查看 ID 生成规则与实际返回的作品 JSON</summary>

[常规建簇](../backend/src/gallery_index/mod.rs#L1780)优先沿用已知 `workId`。否则，[`stable_hash_id`](../backend/src/gallery_index/mod.rs#L193)对以下输入计算 SHA-256，取前 16 个十六进制字符，添加类型前缀：

- `sr_`：`series_key`
- `wk_`：`provider_id:native_id:core_title_key`
- `ed_`：`work_id:edition_key`

新作品 ID 与首条站点记录有关，不能只对标题做哈希来重建身份。人工拆分时另用含时间戳的输入生成 `wk_split_…`。

下面节选本例首个 [`UgiWorkCluster`](../backend/src/gallery_index/mod.rs#L109) 的字段，置信度四舍五入到两位小数。这里的 `editions[].galleries` 来自聚合结果；作品查询接口则直接返回扁平的 `galleries` 数组。

```json
{
  "workId": "wk_f4102d88149f2f78",
  "seriesId": "sr_d750c3ce30c58d27",
  "volumeOrChapter": "3",
  "representative": { "providerId": "eh", "gid": "1001" },
  "sources": ["eh", "nh"],
  "languages": ["chinese", "english"],
  "editions": [
    {
      "editionId": "ed_089365d4cc7078e6",
      "language": "chinese", "translator": "山樱汉化", "releaseType": "Digital",
      "galleries": [
        { "providerId": "eh", "nativeId": "1001", "pages": 28, "confidence": 1.0 },
        { "providerId": "eh", "nativeId": "1002", "pages": 29, "confidence": 0.85 }
      ]
    },
    {
      "editionId": "ed_154d9aa3f3fc9eaf",
      "language": "english", "releaseType": "Digital",
      "galleries": [
        { "providerId": "nh", "nativeId": "555001", "pages": 28, "confidence": 0.85 }
      ]
    }
  ]
}
```

</details>

## 02 判重流程

[普通搜索](../backend/src/search/session.rs#L722)和[流式搜索](../backend/src/search/streaming.rs#L1170)把确定匹配、可能匹配分成两批，分别调用 `aggregate_candidates`。[推荐](../backend/src/search/recommendation.rs#L1389)也用该函数聚合自己的候选池。**搜索准入判断是否符合查询，UGI 判断是否为同一作品。**

[![依次查已知映射、文本锚点和缓存封面；首个命中加入已有作品，均未命中则新建本批作品簇](assets/ugi/matching.svg)](assets/ugi/matching.svg)

*图 2　单条记录的决策顺序。一次函数调用就是一批；本批归到同一作品的记录组成作品簇，第一条记录是锚点。*

### 判重步骤与固定锚点

1. **查映射：** [`lookup_work_id`](../backend/src/gallery_index/mod.rs#L490) 先查内存，再查 SQLite。只有 `by_work_id` 中已存在对应的本批作品簇时，才直接加入。
2. **找锚点：** [文本召回](../backend/src/gallery_index/mod.rs#L1628)从 `block_index` 取核心标题键、系列键和首个作者概念 ID 对应的候选并集，去重后按建簇顺序比较。若 A 是锚点，B 已并入 A，C 仍需与 A 比较，不能仅凭与 B 相似而并入。
3. **查封面：** 文本没有确认时，才扫描本批有缓存指纹的锚点。文本和封面都跳过当前记录与锚点之间的手动拆分对。任一路径首次确认就停止，不会收集全部候选再取最高分。
4. **分版本：** 未命中时建立新簇，命中时保留原锚点。聚合器按版本键收纳来源，生成代表记录、版本、语言和站点列表，交给排序引擎。[前端](../public/fss.js#L496)用 `workId` 标识卡片。

<details>
<summary>展开调用关系：搜索准入、推荐与排序</summary>

```mermaid
flowchart TD
    S[普通或流式搜索] --> F[分类和标签准入]
    F --> C[确定匹配池]
    F --> P[可能匹配池]
    C -->|单独调用| U[UGI 按批次聚合]
    P -->|单独调用| U
    R[推荐候选池] -->|单独调用| U
    U --> W[UgiWorkCluster：代表记录、版本、来源、语言]
    W --> K[偏好过滤与排序]
    K --> V[按作品展示，可展开版本和来源]
```

输入项是 `(GallerySummary, 规范分类列表, 可选媒体指纹)`。当前搜索和推荐入口把第三项设为 `None`。若已有封面指纹，UGI 可取其 SHA-256 作为精确比对证据。`clusters`、`by_work_id` 和 `block_index` 每次调用都会重新创建。

</details>

### 文本判定：先检查冲突，再计算分数

[`evaluate_pair`](../backend/src/gallery_index/identity.rs#L169) 对相同站点和原生 ID 直接确认。其他配对先检查作者、合集属性、卷章与页数。作者明确不同时通常拒绝，但作者与对方社团交叉匹配或精确指纹相同时有例外。

| [评分项](../backend/src/gallery_index/identity.rs#L369) | 权重 | 英文版与中文锚点（图 1） | 得分 |
| --- | ---: | --- | ---: |
| 核心标题 | 40% | [标题相似度](../backend/src/gallery_index/title_parser.rs#L733)为 1 | 0.40 |
| 作者 | 25% | 均为 Tamano Kedama | 0.25 |
| 精确指纹 | 15% | 未提供 | 0.00 |
| 系列与卷章 | 10% | 均为第 III 卷 | 0.10 |
| 页数 | 5% | 均为 28 页 | 0.05 |
| 社团或原作 | 5% | 社团一致 | 0.05 |
| **合计** | **100%** | **同作，分为两个版本** | **0.85** |

语言不同不扣分，而是产生不同的版本键。`confidence` 是命中路径的分值，锚点默认为 1.0，不是同作概率。

**判定顺序：** 佐证指作者、社团、精确指纹或原作至少一项匹配。通过冲突检查后，按表格自上而下取第一个成立的条件。

| 通过冲突检查后的条件 | 文本结果 |
| --- | --- |
| 指纹相同，且（标题相似度 ≥ 0.55 或作者匹配） | 确认同作 |
| 标题相似度 ≥ 0.82、有佐证、总分 ≥ 0.65 | 确认同作 |
| 标题相似度 ≥ 0.85、无佐证 | 待确认 |
| 标题相似度 ≥ 0.72、有佐证、总分 ≥ 0.50 | 待确认 |
| 其余情况 | 拒绝该配对，继续扫描 |

只有 `ConfirmedSameWork` 立即选中作品簇。`PendingConfirmation` 暂存疑似配对，`ContainsRelation` 可记录包含关系；两者均继续扫描。`Rejected` 和 `SameSeriesDifferentWork` 只跳过当前锚点。

### 边界样例：相差 12 页，跳过哪条记录？

[页差边界测试](../backend/tests/ugi_cover_and_cache_queues.rs#L951)依次传入三条标题均为 `[SameArtist] Identical Title Work` 的记录，不提供封面。两边页数都为正时，差值 **≥ 12 页** 就跳过这个锚点，而不是丢弃当前上传。

| 按顺序输入 | 与锚点比较 | 结果 |
| --- | --- | --- |
| `eh:m1` · 20 页 | 暂无锚点 | 新建 A |
| `nh:m2` · 32 页 | 与 A 差 12 页，跳过 A | 新建 B |
| `jm:m3` · 43 页 | 与 A 差 23 页，跳过 A；与 B 差 11 页，文本评分通过 | 加入 B |

差 11 页只代表没有触发硬性拦截，**不代表页数加分或必定合并**。页数加分还要求差值不超过 4 页，或差值占较大页数的比例不超过 12%。

## 03 封面识别

[封面写入缓存](../backend/src/cache.rs#L1058)时提取基础指纹。搜索先查 Gallery 指纹，再查 URL 指纹；两者都没有就跳过封面比较。**搜索仅比较基础指纹，独立封面登记才可能追加几何校验。**

[![合成封面和三个变体：替换四块得 75.73%，替换五块得 69.48%，裁剪后基础指纹失配，几何校验恢复匹配](assets/ugi/cover-boundary.png)](assets/ugi/cover-boundary.png)

*图 3　[合成封面边界测试](../backend/tests/ugi_cover_and_cache_queues.rs#L181)。图中是本次运行的最终相似度，不是所有图片替换同样数量的分块都会得到的固定分数。*

### 两条路径的区别

| 比较项 | [搜索和推荐](../backend/src/gallery_index/mod.rs#L1697) | [独立封面登记](../backend/src/gallery_index/mod.rs#L946) |
| --- | --- | --- |
| 触发时机 | 文本没有确认 | 显式调用登记函数 |
| 比较范围 | 本批有指纹的锚点 | 库内同算法版本的锚点 |
| 扫描顺序 | 本批建簇顺序 | `scan_seq`，再按 `work_id` |
| 图像证据 | 已缓存的基础指纹 | 基础指纹，按需追加 ORB 与 RANSAC |

两条路径都检查手动拆分、合集属性、卷章标识不一致（含单侧缺失）、双方已知但不同的章节范围，以及正页数相差至少 12 页的情况。

> **作者冲突不是全局否决。** 封面通道不复查作者。因此文本因作者不同而拒绝后，仍可能凭封面命中；图 1 的同名异作者样例没有提供封面。

### 为什么 12 个匹配块得到 75.73%？

1. **提取：** [指纹生成](../backend/src/gallery_index/fingerprint.rs#L254)对原图字节计算 SHA-256，将图像转为 `256 × 256` 灰度图。基础载荷由 SHA-256（32 B）、全局 pHash（8 B）、全局 dHash（8 B）和 16 个分块 pHash（128 B）组成。有效纹理掩码、尺寸和算法版本另存，不包含在 176 B 内。
2. **比较：** [基础指纹比较](../backend/src/gallery_index/fingerprint.rs#L428)在 SHA-256 相同时直接命中。否则两图有效块的并集和交集都要至少有 6 块。对应有效块的 pHash 汉明距离 ≤ 12 记为匹配，分母为有效块并集数量；空白对空白不计分。全局 pHash 可修正最终分数，dHash 在此函数中作为证据返回，不直接加权。
3. **阈值：** 12/16 的离散比例是 75%，本例全局 pHash 与部分匹配修正后得到 75.73%，默认通过，但阈值升到 85% 就失败。11/16 修正后为 69.48%，默认失败。[配置项 `coverMatchThreshold`](../backend/src/lib.rs#L1257) 的范围为 0.50–0.99，仅影响图像比较，不改变文本总分门槛。

<details>
<summary>查看裁剪样例、几何校验条件与批量提交顺序</summary>

锚点由 `make_synthetic_cover(101, 256, 256)` 生成，替换块来自种子 202，从左到右、从上到下依次替换。裁剪样本从 `(24, 24)` 起取 `208 × 208`，以 JPEG 质量 80 编码。

裁剪造成网格错位，基础相似度为 0。测试显式调用 [`compare_covers_with_orb`](../backend/src/gallery_index/fingerprint.rs#L552)，得到 15 个几何内点，校验后为 1.0。独立登记对已有归属直接返回；其余配对在基础比较未命中或相似度低于 0.85、可取得双方原图时，才尝试几何校验。精确 SHA-256 命中或纹理块不足会提前返回。

[`commit_cover_scan_batch`](../backend/src/gallery_index/mod.rs#L1420) 按 `scan_order`、站点和原生 ID 排序待处理的输入。它决定先处理哪张图；库内的 `scan_seq` 决定先尝试哪个锚点。两者都不是缓存淘汰顺序。

</details>

## 04 索引与纠错

[服务启动](../backend/src/lib.rs#L2626)时打开 `<EH_DATA_DIR>/ugi.sqlite`，与 `utd.sqlite` 分开。SQLite 使用 WAL 和增量回收；[文件打开失败](../backend/src/gallery_index/mod.rs#L398)时回退到内存数据库，此时重启不会保留新写入的数据。

### 什么情况下写入索引？

| 入口 | 处理方式 |
| --- | --- |
| [搜索与推荐](../backend/src/gallery_index/mod.rs#L1834) | 批次结束后保存确认的多记录簇，每批另存最多 32 对待确认关系。单条结果仍可返回。 |
| [阅读历史](../backend/src/history.rs#L378)与[历史导入](../backend/src/search/history_import.rs#L1365) | [登记函数](../backend/src/gallery_index/mod.rs#L532)优先保护已有映射；否则查找最多 16 条核心标题键相同的库内记录，文本评估后复用或新建受保护作品。 |
| [人工拆分](../backend/src/gallery_index/mod.rs#L1990) | 为指定上传新建受保护的作品和版本，记录它与原作品其他上传之间的拆分对。 |
| [人工确认](../backend/src/gallery_index/mod.rs#L2067) | 让指定上传 B 指向 A 所属的作品，移除 A、B 之间的拆分和待确认记录。不会迁移 B 原作品的其他上传。 |

<details>
<summary>展开数据流与 SQLite 表速查</summary>

```mermaid
flowchart TD
    S[搜索或推荐] -->|多记录簇与待确认配对| D[(ugi.sqlite)]
    H[阅读与历史导入] -->|登记受保护身份| D
    M[人工纠错] -->|拆分或确认| D
    D -->|查站点和原生 ID| L[后续聚合与历史关联]
    D -->|按需回收| E[清理临时数据，保留受保护记录和拆分对]
```

[建表代码](../backend/src/gallery_index/mod.rs#L218)中有四组表：

| 作用 | 表名 |
| --- | --- |
| 作品层级 | `series`、`works`、`editions`、`galleries` |
| 身份裁决 | `gallery_splits`、`pending_links` |
| 封面证据 | `cover_url_fingerprints`、`gallery_fingerprints`、`work_anchor_fingerprints` |
| 作品间关系 | `work_relations`，本批聚合未写入此表 |

`galleries` 同时保存 `work_id` 和 `edition_id`。拆分对与待确认对按[站点、原生 ID 排序](../backend/src/gallery_index/mod.rs#L384)，从任一方向查询都能定位同一对记录。

</details>

### 样例：拆出英文版后，数据库有什么变化？

沿用图 1 的全新测试库，调用 `split_gallery("nh", "555001")`。新作品获得独立 ID，与 `eh:1001`、`eh:1002` 分别写入一条拆分记录。再次只提交 `eh:1001` 和 `nh:555001` 时，测试断言得到两个作品。

| `GET /api/ugi/stats` 字段 | 首次聚合后 | 拆分后 |
| --- | ---: | ---: |
| 临时作品 `temporaryWorks` | 1 | 1 |
| 受保护作品 `protectedWorks` | 0 | 1 |
| 已登记上传 `totalGalleries` | 3 | 3 |
| 待确认配对 `pendingLinks` | 0 | 0 |

**拆分只改变归属，不复制上传。** 上表是数据库统计，不是搜索结果计数。单条结果未写入索引时，按该 `workId` 查询详情可能返回 404。

<details>
<summary>展开 HTTP 接口、权限及拆分与确认的请求样例</summary>

[路由定义](../backend/src/lib.rs#L1922) · [访问控制](../backend/src/lib.rs#L858) · [前端拆分入口](../public/fss.js#L256)

**读取** · 需要动态资料库访问权限

- `GET /api/ugi/stats`：索引健康、空间和计数。
- `GET /api/ugi/work/{workId}`：[作品及已登记来源](../backend/src/gallery_index/mod.rs#L2363)。

**维护** · 仅限管理员

- `POST /api/ugi/split`：拆出一条上传。
- `POST /api/ugi/confirm`：将 B 关联至 A 的作品。
- `POST /api/admin/cache/clear-ugi`：[清理临时数据](../public/management.js#L386)并返回缓存状态。

下列请求会修改作品归属，请仅在隔离测试库中使用已登记的样例 ID。

**拆分请求体**

```json
{ "providerId": "nh", "nativeId": "555001" }
```

成功时返回 `ok: true` 和新 `workId`。缺少必填参数返回 400，指定上传不在索引中返回 404。

**人工确认请求体**

```json
{
  "providerA": "eh", "nativeA": "1001",
  "providerB": "nh", "nativeB": "555001"
}
```

返回的 `workId` 是 A 所属的作品。这个请求只清除 A、B 这一对的拆分限制，不会同时清除 B 与 `eh:1002` 的拆分记录。它不是整个拆分事务的逆操作。

</details>

### 缓存回收

[UGI 与指纹的软目标](../backend/src/cache_manager.rs#L33)是全局缓存的 **12%**，不固定预留空间。身份映射的内存缓存上限为 **4 MiB**。全局高、低水位分别为 95% 和 85%。[调度器](../backend/src/cache.rs#L640)在估算总量仍高于低水位且 UGI 超额时，会尝试按批回收临时记录。

[手动清理](../backend/src/gallery_index/mod.rs#L2318)会删除待确认配对、URL 指纹和未受保护的上传等临时数据，保留受保护记录及拆分对。若只淘汰原始封面文件，已保存的 UGI 指纹不会随之删除。

## 05 排查与验证

1. **人工确认是否完整？** [`confirm_same_work`](../backend/src/gallery_index/mod.rs#L2067) 查 A 后更新 B 的 `work_id`，未同步重建 B 的 `edition_id`，也未检查更新行数。若 B 未落库，接口可能返回成功但映射没有持久化。排查时应同时核对 `galleries` 和 `editions`。
2. **待确认能保留多久？** [批量回收](../backend/src/gallery_index/mod.rs#L2262)先删超过 7 天的配对，随后无条件清空 `pending_links`，因此 7 天不是最短保留期。
3. **为什么包含关系不完整？** [当前聚合](../backend/src/gallery_index/mod.rs#L1671)只在已有锚点是合集时向结果的 `contains_work_ids` 追加单章；这条路径没有写入 `work_relations`。不可依赖它查询完整的双向关系。

<details>
<summary>用只读 SQL 核对上传、版本和作品归属</summary>

在一致的 SQLite 测试快照上执行。第一条查看图 1 的三个来源；第二条查找没有对应版本或所属作品不一致的记录。正常情况下第二条应返回零行。

```sql
SELECT provider_id, native_id, work_id, edition_id, protected
FROM galleries
WHERE (provider_id, native_id) IN (
    ('eh', '1001'), ('eh', '1002'), ('nh', '555001')
)
ORDER BY provider_id, native_id;

SELECT g.provider_id, g.native_id, g.work_id, g.edition_id,
       e.work_id AS edition_work_id
FROM galleries AS g
LEFT JOIN editions AS e ON e.edition_id = g.edition_id
WHERE e.edition_id IS NULL OR e.work_id <> g.work_id;
```

</details>

<details>
<summary>复现 7 项测试：标题、聚合与拆分、封面、页差、缓存和历史导入</summary>

在 `backend/` 下运行。`--offline` 要求已缓存依赖；首次构建如缺少依赖，可去掉该参数。

```sh
cargo test --offline --locked --test fss_full title_parser_extracts
cargo test --offline --locked --test fss_full ugi_handles_cross_site
cargo test --offline --locked --test ugi_cover_and_cache_queues
cargo test --offline --locked --test history_import_and_profile scenario_06_same_work
```

图 1 与统计表使用 [FSS 样例](../backend/tests/fss_full.rs#L221)，图 3 使用[图像测试](../backend/tests/ugi_cover_and_cache_queues.rs#L181)。上述命令验证测试中的断言，不会导出图片。要核对完整数值，在本地调试器中查看 `clusters`、`ugi.stats()`、`ev_12`、`ev_11` 和 `ev_crop`。

</details>

---

[返回顶部](#ugi-统一画廊索引) · [FSS 架构](FSS_ARCHITECTURE.md) · [站点接口](PROVIDER_SDK.md)
