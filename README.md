<p align="center">
  <img src="src-tauri/icons/128x128.png" width="80" height="80" alt="MemoTrace 图标">
</p>

<h1 align="center">MemoTrace</h1>

<p align="center">
  在 Windows 上只读备份微信 PC 4.x 聊天记录，在本地浏览、搜索和离线导出。
</p>

<p align="center">
  <img src="https://img.shields.io/badge/Windows-10%2F11%20x64-2563EB?style=flat-square" alt="Windows 10/11 x64">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-MIT-64748B?style=flat-square" alt="MIT 许可证"></a>
</p>

<p align="center">
  <strong><a href="#下载与试用">获取 Windows 版</a></strong>
  · <a href="#使用流程">使用流程</a>
  · <a href="#从源码运行">从源码运行</a>
</p>

<p align="center">
  <a href="docs/assets/shell-preview.png"><img src="docs/assets/shell-preview.png" width="880" alt="MemoTrace 的三栏聊天界面，左侧为功能导航，中间为会话列表，右侧展示合成消息和转发卡片"></a>
  <br>
  <sub>聊天浏览界面 · 浏览器演示使用合成数据</sub>
</p>

## 下载与试用

在 [GitHub Releases](https://github.com/shixiaogaoya/MemoTrace-dev/releases) 选择 Windows x64 安装版或便携版。

- **安装版**（`*-setup.exe`）运行安装程序后打开 MemoTrace。工作目录默认位于 `%LOCALAPPDATA%\MemoTrace\workspace`，可自定义。
- **便携版**（`*-portable.zip`）完整解压后双击 `MemoTrace.exe`。配置和工作目录位于程序同目录的 `data/` 与 `workspace/`。

> [!NOTE]
> [v0.1.0-rc.1](https://github.com/shixiaogaoya/MemoTrace-dev/releases/tag/v0.1.0-rc.1) 是预发布版本，供体验和实机验收，自动更新未启用。目前下载需要仓库访问权限。

## 使用流程

1. 打开「引导与账号」，选择本机微信账号，或指定备份的 `xwechat_files` 目录并手动导入密钥。按引导将数据库副本解密到独立工作目录。
2. 在「聊天浏览」中查看会话、图片、表情、语音和合并转发。在「全文检索」中为账号建立索引，再用关键词查找消息，支持一两个字的中文短词。
3. 用「增量同步」补入新消息，或在「离线导出」中选择账号、时间范围和导出格式。

| 导出格式 | 适合用来 |
| --- | --- |
| **HTML** | 双击 `index.html` 离线浏览。可选择是否附带媒体，移动归档时请保留整个导出目录 |
| **Markdown** | 把聊天记录整理成可读、可搜索的文本归档 |
| **JSON** | 将结构化记录交给脚本处理，或用游标接续上次导出 |

媒体预览取决于本机保留的文件。WxAM 动图无法解码时，界面会尝试显示缩略图。

## 隐私与数据存放

- **微信原目录只读。** 解密副本、检索索引和媒体缓存存放在独立工作目录。
- **聊天记录在本地处理。** 解密、浏览、检索和导出均离线运行。支持更新的桌面构建默认关闭更新检查。
- **密钥在本机加密保存。** 使用 Windows 的数据保护接口（DPAPI）加密密钥缓存。

请仅备份、检索和导出你有权处理的数据。目录布局、账号隔离和密钥处理见 [架构说明](docs/architecture.md)。

## 从源码运行

准备 Windows 10/11 x64、Node.js 20+（CI 使用 22）、Rust 1.88+（`x86_64-pc-windows-msvc`），以及 Visual Studio 2022 MSVC Build Tools 和 Windows SDK。

```powershell
git clone https://github.com/shixiaogaoya/MemoTrace-dev.git
cd MemoTrace-dev
npm ci
npm run tauri dev
```

如果只想预览界面，安装前端依赖后运行 `npm run dev`，在浏览器打开 [http://localhost:1420](http://localhost:1420)。浏览器模式使用合成数据，导入真实账号需要启动 Windows 桌面端。

## 项目文档与贡献

- [贡献指南](CONTRIBUTING.md) · 开发环境、测试数据和提交前检查
- [架构说明](docs/architecture.md) · Rust 核心、桌面端和工作目录布局
- [OpenSpec 规范索引](openspec/README.md) · 功能规格与各切片的验收记录
- [发布指南](docs/release.md) · Windows 打包、签名更新和发布核验
- [持续集成](https://github.com/shixiaogaoya/MemoTrace-dev/actions/workflows/ci.yml) · 构建和测试记录

欢迎反馈兼容问题，或贡献文档、合成测试样本和代码。反馈时可以附上 Windows 版本、微信 PC 版本和可复现步骤，请先移除个人信息及密钥。

## 许可与致谢

MemoTrace 是使用 Tauri、Rust 和 React 独立实现的社区开源重写版，采用 [MIT 许可证](LICENSE)。感谢原留痕项目 `LC044/WeChatMsg`、SiYuan 及公开研究微信存储格式的社区贡献者。第三方组件与随包 FFmpeg 的许可见 [第三方许可](THIRD_PARTY_NOTICES.md) 和 [致谢声明](NOTICE.md)。
