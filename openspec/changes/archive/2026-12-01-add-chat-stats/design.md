# 设计：add-chat-stats

## 1. 纯离线统计引擎（`crates/core-db/src/analytics.rs`）

1. **只读读取与范围校验**：
   - 通过 `AccountDb::list_sessions()` 与分页 `AccountDb::read_session_messages(..., 500)` 读取已解密本地库，保持零写锁与对微信原目录完全只读；
   - 校验 `start_timestamp <= end_timestamp`，支持 `session_ids` 精准筛选以及按 `include_folded_groups` 控制是否纳入折叠群聊；每页检查 `AtomicBool` 取消标记。
2. **东八区（UTC+8）时间序列与连续天数**：
   - 统一支持秒级与毫秒级 Unix 时间戳按 UTC+8 拆解为自然日 `YYYY-MM-DD`、`YYYY-MM`、纪元整天数 `day_index`、星期（周一=0..周日=6）及小时（0..23）。
   - 对有效 `day_index` 去重排序后线性扫描，精确得出最长连续聊天区间与最近一次连续聊天区间，并记录单日最高消息峰值日（`busiest_day`）。
3. **整型定比与零敏感泄露**：
   - 使用千分比整型（`percent_x10: u32`、`sent_ratio_x10: u32`）输出收发比与消息分布占比，规避浮点精度漂移。
   - 仅从已脱敏的消息正文（排除 `aeskey` / 原始 `<msg><appmsg>` 节点及 `http://` / `https://` 链接）提取分词，绝不在任何统计结构体或日志中输出密钥或敏感 XML。
4. **纯本地离线中文分词与词云**：
   - 针对中文片段内置常用词典执行前向最大匹配（FMM），未命中片段按高频单字停用词边界切分提取有意义二字/三字组合并过滤单字停用词；
   - 针对英文/数字段提取小写 `2..=24` 字符词条，过滤纯数字与英文停用词；
   - 单独提取微信内置 `[表情]`（`1..=12` 字符）统计高频文本表情排行。

## 2. CLI 与 Tauri 只读边界

- `chatfolio-cli stats` 支持针对工作区只读分析或使用 `generate_synthetic_account` 的 `--demo` 输出 JSON/摘要；
- `src-tauri` 注册 `get_chat_stats`（`spawn_blocking`），通过 `viewer::resolve_active_account_and_db_with_paths` 获取只读守卫，支持密码库与明文直导账号，写守卫活跃时返回 `ACCOUNT_BUSY`。

## 3. 数据洞察前端工作台（`ChatStatsWorkspace.tsx`）

- 在主导航加入 `stats`（数据洞察），支持会话下拉、预设/自定义时间筛选与折叠群聊切换；
- 以卡片布局呈现 4 项 KPI 总览、7×24 热力图矩阵与 24 小时柱状汇总、月度收发柱状趋势、联系人/群成员排行榜、16 类媒体分布以及本地中文词云与微信内置表情榜；非桌面浏览器环境提供纯 `wxid_synthetic_*` 交互演示。
