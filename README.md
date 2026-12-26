> [!TIP]
> **防失联提示**：由于外部环境与不可抗力影响（比如「大手子」）等原因，本仓库和 Releases 随时可能会寄，无法保证一直在线。有需要的朋友建议及时把 **[最新安装包 / 便携版](https://github.com/shixiaogaoya/ChatFolio/releases/latest)** 和**源码**保存到本地，顺手 Fork 或本地 clone 留份备份以防万一。

<p align="center">
  <img src="src-tauri/icons/128x128.png" width="96" height="96" alt="ChatFolio（语册）应用图标">
</p>

<h1 align="center">ChatFolio · 语册</h1>

<p align="center">
  <strong>在 Windows 上只读备份微信 PC 4.x 聊天记录，离线浏览、检索、洞察统计并多格式归档。</strong>
  <br>
  基于 Tauri v2 + Rust · 核心层零联网 · 源目录严格只读 · MPL-2.0
</p>

<p align="center">
  <a href="https://github.com/shixiaogaoya/ChatFolio/releases/latest"><img src="https://img.shields.io/github/v/release/shixiaogaoya/ChatFolio?style=flat-square&color=C96442&label=Release" alt="Latest Release"></a>
  <a href="https://github.com/shixiaogaoya/ChatFolio/releases"><img src="https://img.shields.io/github/downloads/shixiaogaoya/ChatFolio/total?style=flat-square&color=2E6B57&label=Downloads" alt="Total Downloads"></a>
  <a href="https://github.com/shixiaogaoya/ChatFolio/actions/workflows/ci.yml"><img src="https://img.shields.io/github/actions/workflow/status/shixiaogaoya/ChatFolio/ci.yml?style=flat-square&label=CI" alt="CI Status"></a>
  <img src="https://img.shields.io/badge/Windows-10%2F11%20x64-2563EB?style=flat-square" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/Built%20with-Tauri%20v2%20%2B%20Rust-C96442?style=flat-square" alt="Tauri v2 + Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MPL--2.0-64748B?style=flat-square" alt="Mozilla Public License 2.0"></a>
</p>

<p align="center">
  <strong><a href="#下载与快速上手">立即下载</a></strong>
  · <a href="#核心特性">核心特性</a>
  · <a href="#安全与隐私承诺">安全承诺</a>
  · <a href="#界面预览">界面预览</a>
  · <a href="#常见问题">常见问题</a>
  · <a href="#从源码构建">从源码构建</a>
  · <a href="#star-history">Star History</a>
</p>

<p align="center">
  <a href="docs/assets/preview-light.png">
    <picture>
      <source media="(prefers-color-scheme: dark)" srcset="docs/assets/preview-dark.png" />
      <source media="(prefers-color-scheme: light)" srcset="docs/assets/preview-light.png" />
      <img src="docs/assets/preview-light.png" width="900" alt="ChatFolio（语册）三栏聊天浏览界面预览">
    </picture>
  </a>
  <br>
  <sub>三栏聊天浏览与多形态消息卡片 · 自动随 GitHub 外观切换浅 / 深色 · 演示画面使用全合成测试数据</sub>
</p>

---

## 核心特性

- **原生面向微信 PC 4.x 存储结构**
  支持 SQLCipher 4 并行增量解密、`raw_enc_key` 与 `passphrase` 双模式、WAL-only 增量快路径、崩断自愈、运行期 `-wal` 帧解密合并及 `.tmp` 原子落盘，并提供默认开启的本机实时自动监听同步；完整读取 `contact`、`session`、`message_*` / `biz_message_*` 分片与附属库，解码 Zstd 压缩消息与 XML 卡片，并支持外置扫 Key `JSON` 规则表与明文 SQLite 目录直接导入。
- **离线多媒体解码与浏览增强**
  支持 V1 异或、动态 V2（`kvcomm` 或离线 `KeySet` 兜底 + 样本魔数头校验）及 4.x 分桶 `AES-128-CBC` 自定义表情；内置图片灯箱（缩放/旋转/画廊翻页/另存原图）、受控视频播放与文件定位；内置 SILK v3 纯 C 编解码器直转 24kHz WAV，支持进度拖动、倍速与连播并读取本地语音转文字缓存；`WxAM`（`wxgf`）通过完整版内置裁剪版 LGPL `ffmpeg` 或纯净版（Lite）自动探测系统 `PATH` / 手动指定 `ffmpeg` 离线解帧并支持动图表情，未检测到或不可解时诚实降级展示缩略图。
- **三栏虚拟滚动浏览、中文短词检索与全页常驻保活**
  基于 `@tanstack/react-virtual` 构建流畅三栏界面，默认以无会话空态打开、按微信实际未读状态自动消除红点，采用对齐微信的彩色系统与折叠会话图标并自动收纳服务号、订阅号与折叠群聊，支持 16 种消息类型及合并转发递归展开与子媒体预览；独立 `fts.db` 预分词索引同步收录正文与语音转文字结果，支持 **1–2 字中文短词** 与英数前缀秒级查询，搭配多维筛选、连续自动跳转日期区间与一键定位原文；全页面支持切页常驻保活，后台同步、索引、导出与 AI 分析不因切换导航中断，侧边栏统一显示运行状态并保留会话、筛选与滚动位置。
- **纯离线数据洞察与多年度报告**
  全部统计在本地只读库完成：提供消息收发比、连续聊天天数、联系人与群成员互动排行（含群内发言占比）、`24×7` 活跃热力图、月度趋势与媒体类型分布图及本地分词词云；内置多年度报告（自动支持 **2026 及历史各年度** 切换）与可脱离软件打开的 `file://` 纯离线分享报告。
- **纯离线多格式归档导出**
  支持单账号、多账号及全账号按时间区间导出：**`file://` 双击直开分片 HTML**（按月 JSONP 懒加载、跨月搜索、日期时间轴跳转、引用定位原文与哈希去重 `assets/`）、**Markdown 归档**、带 `next_since` 水位游标的 **结构化 JSON**、**Office 办公格式（CSV / XLSX / DOCX / TXT / 联系人名录）**，以及切窗合并去噪后的 **AI 脱敏语料（JSONL ChatML / ShareGPT 与 Prompt 包）**。
- **可选 AI 对话分析工作台（默认关闭）**
  遵循零联网边界，仅桌面端用户显式开启后运行：支持 OpenAI 兼容 HTTPS 接口（默认 `gpt-5.4-mini`）及本机 Ollama / LM Studio，API Key 经 Windows DPAPI 独立加密保存；内置 **2,587 条 `models.dev` 离线模型库** 并支持 7 天定期更新、智能上下文/参数推荐与端点连通/耗时反馈；默认提供「全面分析」，点击「开始分析」后一键在本地自动跳过折叠群、服务号/订阅号与无本人发言推送群并完成隐私脱敏再发起请求，覆盖关系摘要、话题聚类、待办提取、情绪趋势与自定义问答，分析结果支持安全 Markdown 排版渲染与自动导出自包含离线 HTML 报告。
- **双来源接入、双版本分发与主题定制**
  支持本机多账号自动探测、离线目录 + 手填密钥导入，开放 `providers/` 外部 `KeyProvider` 扩展；提供 Windows **完整版 / 纯净版（Lite）** 的 NSIS 安装版（升级直接原地覆盖）与免安装便携版，完整版与纯净版采用双轨独立自更新；默认采用 **浅色 Claude** 暖纸主题（内置「Claude / 经典中性 / 林间松绿 / 静谧晴蓝」四套主题及深浅模式、Windows 原生标题栏随主题同步切换、字体、圆角与密度调节）。

## 安全与隐私承诺

聊天记录备份工具的核心门槛在于信任。ChatFolio 将五条安全红线写入工程与 CI 自动审计，任何违例都会直接阻断构建：

| 安全边界 | 实现与验证方式 |
| :--- | :--- |
| **核心层零联网** | `crates/core-*`（解密、密钥、数据库、媒体、导出、统计）零 HTTP/TLS 依赖，每次提交由 CI [`audit_redlines.py`](scripts/ci/audit_redlines.py) 自动审计；桌面端在线更新检查与可选 AI 对话分析默认均关闭，仅开启并点击「开始分析」后先在本地完成非聊天群过滤与隐私脱敏再请求已配置端点（非回环远端强制 HTTPS） |
| **微信原目录只读** | 全程绝不写入、锁定或修改 `xwechat_files` 原目录；解密副本、媒体缓存与检索索引统一隔离在独立工作目录 |
| **最小权限与零注入** | 本机只读扫 Key 仅申请 `PROCESS_VM_READ \| PROCESS_QUERY_INFORMATION`（`0x0410`），严禁 `PROCESS_ALL_ACCESS`、远程注入或调试器代码 |
| **密钥擦除与脱敏** | 密钥仅在内存短期持有并经 `zeroize` 擦除，本地缓存采用 Windows DPAPI（`vault.dpapi`）加密，日志与界面仅输出 8 位 SHA-256 指纹 |

## 界面预览

<table>
  <tr>
    <td width="50%" align="center">
      <a href="docs/assets/preview-light.png"><img src="docs/assets/preview-light.png" alt="浅色 Claude 主题聊天浏览界面" /></a>
      <br>
      <sub><b>浅色 Claude 主题</b> · 三栏聊天浏览、多形态只读卡片与分组收纳</sub>
    </td>
    <td width="50%" align="center">
      <a href="docs/assets/preview-dark.png"><img src="docs/assets/preview-dark.png" alt="深色模式聊天浏览界面" /></a>
      <br>
      <sub><b>深色阅读模式</b> · 一键切换深浅外观，护眼低对比长文阅读</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <a href="docs/assets/preview-search.png"><img src="docs/assets/preview-search.png" alt="中文短词全文检索界面" /></a>
      <br>
      <sub><b>中文短词全文检索</b> · FTS5 预分词高亮、多维筛选与连续日期输入</sub>
    </td>
    <td width="50%" align="center">
      <a href="docs/assets/preview-stats.png"><img src="docs/assets/preview-stats.png" alt="纯离线数据洞察界面" /></a>
      <br>
      <sub><b>纯离线数据洞察</b> · 24×7 活跃热力图、收发分布与多年度报告</sub>
    </td>
  </tr>
  <tr>
    <td width="50%" align="center">
      <a href="docs/assets/preview-export.png"><img src="docs/assets/preview-export.png" alt="多格式离线导出界面" /></a>
      <br>
      <sub><b>多格式离线导出</b> · HTML / Markdown / JSON / Office / AI 脱敏语料</sub>
    </td>
    <td width="50%" align="center">
      <a href="docs/assets/preview-ai.png"><img src="docs/assets/preview-ai.png" alt="可选 AI 对话分析工作台界面" /></a>
      <br>
      <sub><b>可选 AI 对话分析</b> · 默认关闭、本地过滤脱敏一键分析、Markdown 渲染与离线 HTML 导出</sub>
    </td>
  </tr>
</table>

## 下载与快速上手

前往 [GitHub Releases](https://github.com/shixiaogaoya/ChatFolio/releases) 获取 Windows x64 安装包或免安装便携版（首次使用或不确定建议下载**完整版**；本机已安装 FFmpeg 或偏好轻量体积可选**纯净版 Lite**），建议下载后对照同版本 `SHA256SUMS.txt` 校验文件完整性：

| 分发形态 | 安装包文件名 | 数据目录隔离策略 | 自动更新支持 |
| :--- | :--- | :--- | :--- |
| **NSIS 安装版（完整版）** | `ChatFolio_<version>_x64-setup.exe` | 内置 LGPL FFmpeg；默认存放在 `%LOCALAPPDATA%\ChatFolio\workspace`（可自定义），升级直接原地覆盖 | 支持（`windows-x86_64` 轨道，`minisign` 强验签） |
| **NSIS 安装版（纯净版 Lite）** | `ChatFolio_<version>_x64-lite-setup.exe` | 不含内置 FFmpeg（自动探测系统 `PATH` 或自定义路径）；默认 `%LOCALAPPDATA%\ChatFolio\workspace`，升级原地覆盖 | 支持（`windows-x86_64-lite` 独立轨道，不覆回完整版） |
| **免安装便携版（完整版）** | `ChatFolio-<version>-windows-x64-portable.zip` | 内置 LGPL FFmpeg；解压即用，含 `.chatfolio-portable` 标记，数据隔离在同目录 `data/` 与 `workspace/` | 仅只读检查，拒绝自动覆写 |
| **免安装便携版（纯净版 Lite）** | `ChatFolio-<version>-windows-x64-lite-portable.zip` | 不含内置 FFmpeg（自动探测系统 `PATH` 或自定义路径）；含 `.chatfolio-portable` 标记，数据隔离在同目录 `data/` 与 `workspace/` | 仅只读检查，拒绝自动覆写 |

### 三步完成首次备份与归档

1. **初始化账号**：打开「引导与账号」，选择本机检测到的微信账号，或指定已拷贝的离线 `xwechat_files` 目录（或明文 SQLite 目录）并导入密钥，将数据库副本解密至独立工作目录。
2. **浏览、检索与洞察**：在「聊天浏览」查看会话、灯箱大图与倍速语音；在「全文检索」建立或增量更新 `fts.db` 索引；使用「数据洞察」生成离线统计与多年度报告，本机账号默认开启自动实时同步（也可在「同步管理」一键全库同步），并可按需开启「AI 对话分析」。
3. **离线导出归档**：在「离线导出」选择单/多/全账号、会话范围、时间区间与导出格式：

| 导出格式 | 适用场景与特点 |
| :--- | :--- |
| **HTML** | 解压或移动整个导出目录后**双击 `index.html` 即可浏览**；支持跨月搜索、日期跳转、`assets/` 去重与媒体开关 |
| **Markdown** | 生成结构清晰、易于检索和纳入 Git / 笔记库长期保存的纯文本归档 |
| **JSON** | 输出结构化消息记录，并支持写入与接续 `next_since` 增量导出游标 |
| **Office（CSV / XLSX / DOCX / TXT / 联系人）** | 生成可直接用 Excel / Word 打开的表格、文档与联系人名录（带公式注入防护与脱敏选项） |
| **AI 语料（JSONL / Prompt）** | 按对话间隔切窗合并并经规则脱敏，输出 ChatML / ShareGPT JSONL 与上下文 Prompt 包 |

## 常见问题

<details>
<summary><b>1. 支持哪些 Windows 与微信版本？目前实机验证范围如何？</b></summary>

- 系统要求 **Windows 10 / 11 x64**，面向采用 SQLCipher 4 + `xwechat_files` 存储结构的 **微信 PC 4.x**（不支持旧版 3.x 客户端，也不支持从手机端直接提取）。
- 仓库核心模块已通过全部本地合成单元测试与 CI 门禁，部分真实微信 4.x 边界场景（如特定小版本的偏移适配、真机 `-wal` 并发与长链路升级）仍持续随社区反馈迭代验证；如遇新版本偏移变化，可在 Issue 中附上微信版本号（注意脱敏）反馈。

</details>

<details>
<summary><b>2. 本机扫 Key 未命中怎么办？可以使用自己的密钥或外部工具吗？</b></summary>

- 支持！在「引导与账号」中可以直接 **手动填写** 64 位十六进制单主密钥、按分片填 Per-DB Key 映射及可选离线 V2 图片密钥。
- 若你已有本地合规密钥探测脚本，也可按 [外部 KeyProvider 协议](docs/architecture.md#外部-keyprovider-协议概要) 放入 `workspace/providers/<id>/provider.json`（通过 `stdin`/`stdout` JSON 通信，严禁命令行传密钥），经你确认后由 `core-crypto` 对数据库首页执行 HMAC-SHA512 验真入库。

</details>

<details>
<summary><b>3. Windows 弹出 SmartScreen“已保护你的电脑”提示？</b></summary>

开源个人项目尚未购买商业 EV 代码签名证书，首次运行未签名证书的安装包或便携程序时 Windows Defender SmartScreen 可能弹出提示。请确认下载自官方 GitHub Releases 并核对 `SHA256SUMS.txt` 后，点击「更多信息 → 仍要运行」。

</details>

<details>
<summary><b>4. 为什么部分 WxAM 图片或表情显示为缩略图降级？</b></summary>

- 请确认本机微信目录保留了对应的原图/分桶表情文件（仅在手机端查看过、PC 端未缓存的原图无法凭空恢复）。
- 若使用**纯净版（Lite）**，需确保系统 `PATH` 中已安装可用 `ffmpeg` 或在设置页手动指定路径；未配置 `ffmpeg`、或部分 `WxAM`（`wxgf`）文件缺失或内嵌流损坏导致无法完整解帧时，ChatFolio 会诚实显示 `FallbackThumbnail` 缩略图与诊断提示，避免静默丢图。

</details>

<details>
<summary><b>5. 卸载 NSIS 安装版时会误删我备份的聊天记录吗？</b></summary>

默认不会。普通卸载仅清理安装注册表记忆，保留你的配置与工作区；仅当你在卸载界面明确勾选「删除配置、缓存与默认工作区数据」时，才会移除默认路径 `%LOCALAPPDATA%\ChatFolio\workspace`。你在设置中指定的自定义工作目录（如 `D:\ChatFolio\workspace`）**任何时候都不会被卸载程序删除**。

</details>

## 从源码构建

本地构建需要 Windows 10/11 x64、Node.js 20+（CI 使用 22）、Rust 1.88+（`x86_64-pc-windows-msvc`）、Visual Studio 2022 MSVC Build Tools 与 Windows SDK：

```powershell
git clone https://github.com/shixiaogaoya/ChatFolio.git
cd ChatFolio
npm ci
npm run tauri dev
```

如果只想体验或调试前端界面，安装前端依赖后运行 `npm run dev` 并访问 `http://localhost:1420` 即可进入全合成数据的浏览器演示模式；导入真实账号需要运行 Windows 桌面端。

### 延伸文档

- [架构与技术说明](docs/architecture.md) · Rust 核心 crates 分层、工作目录布局与外部 `KeyProvider` 协议
- [OpenSpec 规范索引](openspec/README.md) · 能力域规格与 31 个已归档小切片（M0–M8、V2.1 实时同步与纯净版双轨发布）的验收留痕
- [参与贡献](.github/CONTRIBUTING.md) · 开发环境、合成测试样本规范与提交前本地门禁
- [安全政策](.github/SECURITY.md) · 工程红线与漏洞私密报告渠道
- [发布指南](docs/release.md) · minisign 密钥、CI 双段打包与首发脱敏核验
- [第三方组件声明](THIRD_PARTY_NOTICES.md) · SILK v3 SDK 与随包 LGPL FFmpeg 合规说明

## Star History

<a href="https://www.star-history.com/#shixiaogaoya/ChatFolio&Date">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/svg?repos=shixiaogaoya/ChatFolio&type=Date&theme=dark" />
    <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/svg?repos=shixiaogaoya/ChatFolio&type=Date" />
    <img alt="Star History Chart" src="https://api.star-history.com/svg?repos=shixiaogaoya/ChatFolio&type=Date" />
  </picture>
</a>

## 使用说明、开源许可与致谢

### 使用说明

请仅处理你有权访问和备份的聊天记录与媒体文件，并妥善保管解密副本与导出文件。分享导出内容前，请留意其中涉及他人的个人信息。软件按现状提供，担保与责任条款见 [LICENSE](LICENSE)。

### 开源许可

ChatFolio 自有代码采用 [Mozilla Public License 2.0（MPL-2.0）](LICENSE)。第三方代码、资源与随包组件适用各自的许可，详见 [第三方组件声明](THIRD_PARTY_NOTICES.md)。

### 项目沿革与致谢

旧版 [MemoTrace](https://github.com/shixiaogaoya/MemoTrace) 源自 [WeChatMsg（留痕）](https://github.com/LC044/WeChatMsg)。ChatFolio 延续这一项目方向，以 Tauri v2、Rust 和 React 重新实现面向微信 PC 4.x 的本地聊天归档工具。感谢原作者 SiYuan、各代项目的贡献者，以及公开分享微信存储和媒体格式研究资料的社区成员。更多说明见 [NOTICE.md](docs/NOTICE.md)。
