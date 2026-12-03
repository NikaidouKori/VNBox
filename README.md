# VNBox

基于 **Rust + GPUI** 构建的 Windows 原生视觉小说（Visual Novel / Galgame）管理工具。

VNBox 将游戏入库解压、本地 AI 标题清洗与存档探测、多源元数据刮削、Locale Emulator 转区启动、无损补丁叠加、游玩统计以及基于纯 Rust 倒排索引 + 紧凑二进制数据集的 AI 检索推荐助手整合在一个原生 GPU 渲染的桌面客户端中，专注提供轻量、流畅、开箱即用的本地视觉小说管理体验。

<!-- 提示：后续可将应用主界面、详情页与 AI 助手截图放入 docs/ 或 assets/ 后在此补充展示 -->

---

## 核心亮点

- **原生 GPU 渲染与液态玻璃材质**：基于 `GPUI` 与 `gpui-kit` 构建 Windows 原生桌面 UI，集成移植自 `AndroidLiquidGlass` 的 Liquid Glass 实时折射着色器与阻尼弹簧交互控件，支持自定义背景图、封面与横幅（Fanart）及明暗主题自适应。
- **零依赖纯 Rust 离线 AI 引擎**：解耦标题清洗与存档探测为两份极简模型（UTF-8 字节级空洞卷积 `title_tcn.bin` 577 KB + 内嵌 OpenCC 汉字折叠表的 LightGBM 树集成 `save_gbdt.bin` 124 KB，合计仅 **0.68 MB**），纯 Rust 原生推理，彻底移除 ONNX Runtime 与分词器依赖，单条标题清洗约 **4.1 ms**、31 个存档候选排序仅 **1.8 ms**。
- **纯 Rust 倒排引擎驱动的 AI 检索助手**：支持按需下载由 VNDB 官方 Dump 构建的 `VNX1` 紧凑二进制索引

---

## 核心功能

### 1. 游戏库管理与智能检索
- **多种入库方式**：支持直接选择 `.exe` 可执行文件、游戏文件夹或压缩包导入。
- **高速模糊检索**：接入 `ib-matcher`，支持中文拼音、日文罗马字与多语种标题模糊搜索，配合标签筛选与多维度排序。
- **完整详情展示**：记录并展示封面、顶部横幅、作品简介、开发商、游戏引擎、标签、磁盘占用大小、游玩状态与游玩历史。
- **外观个性化**：支持浅色 / 深色 / 跟随系统主题切换，支持自定义全局背景图（自动判定明暗色调）与默认封面/横幅兜底。

### 2. 智能解压与密码本
- **集成 7-Zip 引擎**：内置 `7z.exe` / `7z.dll`，支持常见归档格式与分卷压缩包解压。
- **预检与伪装识别**：解压前自动识别分卷集合与缺失分卷，基于文件魔数检测后缀伪装压缩包（如更改扩展名规避检测的归档）。
- **嵌套递归与密码本**：支持自动递归解压多层嵌套压缩包；内置压缩包密码本，加密归档自动依次尝试候选密码。

### 3. 本地 AI 标题清洗
- **纯 Rust 字节级 TCN 模型**：内置 `resources/vn_model/title_tcn.bin`（`577 KB`，UTF-8 字节级多尺度空洞卷积，零分词器、零外部运行时；未见游戏测试集精确匹配率 **99.75%**，25 条真实压力集 **25/25** 全通过，纯 CPU 单条约 **4.1 ms**）。
- **杂乱命名提取**：自动从包含发布日期、汉化组、社团名、特典标注、版本号或点号/下划线分隔的压缩包、文件夹及可执行文件名中提取纯净游戏标题。
- **PE 版本资源辅助**：针对 `Game.exe` 等通用命名，自动读取 `.exe` 的 `VS_VERSION_INFO` 提取真实标题、原始文件名与开发商信息。

### 4. 多源元数据刮削与 AI 翻译
- **双源聚合检索**：并发查询 **VNDB** 与 **Bangumi（番组计划）**，也支持直接输入平台 ID 精确匹配；支持代理与超时配置。
- **跨库映射与别名补全**：内置 [vn_mapper.db](resources/vn_mapper/README.md)（PotatoDBMapper），在 VNDB、Bangumi、Steam 与月幕 Galgame 之间自动映射 ID 并补全中文别名。
- **高清横幅获取**：支持通过 Steam 与 **SteamGridDB** 获取作品横幅（Fanart）与视觉素材。
- **AI 自动翻译简介**：支持配置 OpenAI 兼容格式的大模型接口，在刮削外文简介时自动翻译为简体中文。

### 5. 转区启动与游玩统计
- **内置 Locale Emulator**：集成并适配 Locale Emulator 运行时，支持按游戏单独配置转区启动，并支持启动游戏时自动最小化主窗口。
- **进程树与时长追踪**：精确监控 Windows 游戏进程树生命周期，自动累计游玩时长与最近游玩时间。
- **数据统计总览**：提供总游玩时长、已通关作品数、全年游玩热力图、常玩制作社团分布以及单作时长排行榜。

### 6. 本地 AI 存档探测与多槽位快照
- **四步协同精准定位**：融合 PE 版本信息、SQLite `Winapp2` 黑名单规则剪枝、内置纯 Rust LightGBM 排序模型（`resources/vn_model/save_gbdt.bin`，`124 KB`，内嵌 OpenCC 繁/日汉字折叠表 + 假名转罗马字多字段特征；31 个候选约 **1.8 ms**；已刮削游戏 Top-1 **99.44%** / Top-3 **99.72%**，未刮削刚导入 Top-1 **92.78%** / Top-3 **97.22%**）以及 Unity / 游玩时间加权，返回 Top-5 高分候选存档目录供一键确认。
- **多槽位无损快照**：存档快照独立保存于 `{install_dir}/_vnbox/saves/{save_id}`，通过目录链接实现多周目、多分支存档的无损切换与还原。

### 7. 无损补丁管理
- **全格式补丁导入**：支持从文件夹、压缩包（含多层嵌套压缩包）或单文件直接导入汉化补丁、CG 解锁或修复补丁。
- **自动识别挂载点**：启发式识别压缩包内真正的补丁根目录与游戏挂载位置，存在歧义时支持手动确认。
- **隔离叠加与还原**：补丁文件统一存放于 `{install_dir}/_vnbox/patches/{patch_id}`，按层级链接叠加到游戏目录，可随时启用、禁用或无损还原原文件。

### 8. AI 视觉小说检索与推荐助手
- **纯 Rust 倒排索引 + 实体匹配引擎**：基于由 [VNBox-ETL](VNBox-ETL/README.md) 从 VNDB 官方 PostgreSQL Dump 转换而来的紧凑二进制索引 `vndb/vndb.vnidx`（`VNX1` 格式：按热度预排序的稠密列存 + Delta/ULEB128 倒排表 + 标签/特征 DAG 树 + Zstd 压缩，约 **8.7 MB**，彻底去除 DuckDB 依赖、离线简介与非必要角色属性）；客户端纯 Rust 位图集合求交微秒级过滤，配合 `nucleo-matcher` + `strsim` 模糊实体匹配。
- **Agent 结构化工具调用**：连接用户配置的 LLM 后，助手通过实体解析、作品/角色多维筛选、详情获取与聚合统计工具回答复杂条件推荐（例如按画师/剧本/声优、角色特征、评分、时长、发售年份组合筛选），并支持自定义人设提示词与多会话历史持久化。
- **应用内在线更新**：检索索引与 `vn_mapper.db` 均支持在设置页面一键检查并下载最新构建。

### 9. 本地整包备份与 WebDAV 云同步
- **整包导入导出**：可将应用数据库、配置资源以及各个游戏的 `_vnbox` 目录（存档快照与补丁数据）打包为标准 ZIP 备份文件，或一键替换恢复。
- **WebDAV 云同步**：支持配置 WebDAV 服务端地址与远端目录，支持手动上传/拉取恢复以及按设定周期自动同步备份。

---

## 项目结构

```text
VNBox/
├── crates/
│   ├── vnbox-core/              # UI 无关的核心业务库（数据库、解压、纯 Rust 离线 AI 引擎、刮削、存档、补丁、备份、AI 检索）
│   └── vnbox-gpui/              # 基于 GPUI 与 gpui-kit 的 Windows 原生桌面前端
├── resources/                   # 内置运行时资源（7z、Locale Emulator、模型、Winapp2 规则、本地数据库）
├── packaging/windows/           # 安装包配置脚本
├── scripts/                     # Windows 打包与资源拉取脚本（package-windows.ps1 / setup-resources.ps1）
└── Cargo.toml                   # Rust Workspace 配置
```

---

## 快速开始（源码运行与开发）

### 环境要求
- **操作系统**：Windows 10 / 11（x64）
- **工具链**：Rust（支持 Rust Edition 2024）

### 常用开发与验证命令

```powershell
# 首次克隆后一键拉取映射库、7-Zip-zstd 与 Locale Emulator（纯 Rust 模型已直接内置于 resources/vn_model/）
.\scripts\setup-resources.ps1

# 运行应用（默认启动 vnbox-gpui）
cargo run

# 代码格式化检查
cargo fmt --all -- --check

# 工作区及测试编译检查
cargo check --workspace --tests

# Clippy 静态检查
cargo clippy --workspace --tests

# 运行核心库测试（压缩包相关测试依赖 resources/7z/7z.exe，AI 推理测试依赖 resources/vn_model/）
cargo test -p vnbox-core
```

### 数据文件说明
- 仓库中的大型二进制文件通过 [`.gitignore`](.gitignore) 排除，克隆源码后请先执行 `.\scripts\setup-resources.ps1` 自动拉取（两份纯 Rust 离线模型 `resources/vn_model/title_tcn.bin` 与 `save_gbdt.bin` 合计仅 0.66 MB，已直接随源码分发）：
  - 跨库 ID 映射数据库（`vn_mapper.db`）：来自 [PotatoDBMapper](https://github.com/GoldenPotato137/PotatoDBMapper)
  - 内置解压与转区工具：来自 [7-Zip-zstd](https://github.com/mcmilk/7-Zip-zstd) 与 [Locale Emulator](https://github.com/xupefei/Locale-Emulator)
- VNDB 检索索引 `resources/vn_search/vndb/`（`vndb.vnidx` + `manifest.json`）来自 [NikaidouKori/VNBox-ETL](https://github.com/NikaidouKori/VNBox-ETL) 的 Release，默认在应用内按需在线下载；如需预置到本地，可追加 `-IncludeVnSearch` 参数拉取，或参考 [VNBox-ETL/README.md](VNBox-ETL/README.md) 自行构建。

---

## Windows 打包说明

- 安装包脚本位于 [packaging/windows/vnbox.iss](packaging/windows/vnbox.iss)，打包入口脚本为 [scripts/package-windows.ps1](scripts/package-windows.ps1)。
- 需要本机安装 [Inno Setup 6](https://jrsoftware.org/isinfo.php)（可通过 `winget install --id JRSoftware.InnoSetup -e` 安装）。
- 打包产物默认输出至 `dist/VNBox-<version>-windows-x64-setup.exe`，包含主程序 `VNBox.exe` 及 `resources/` 下的内置工具、纯 Rust 离线模型与数据库（无需额外检索 DLL）。

```powershell
# 编译并打包为 Windows 安装包（输出到 dist/）
.\scripts\package-windows.ps1

# 跳过重新编译，快速打包并额外生成便携版 ZIP
.\scripts\package-windows.ps1 -SkipBuild -PortableZip

# 仅生成免安装便携版 ZIP 压缩包
.\scripts\package-windows.ps1 -OnlyPortable

# 额外内置 VNDB 紧凑二进制检索索引，安装后无需再在线下载检索数据
# （需先运行 setup-resources.ps1 -IncludeVnSearch）
.\scripts\package-windows.ps1 -BundleVnSearchData
```

---

## 技术栈与致谢

| 领域 | 选型 / 组件 |
| :--- | :--- |
| 语言与桌面框架 | Rust (Edition 2024)、[GPUI (fork)](https://github.com/NikaidouKori/gpui)、[gpui-kit (fork)](https://github.com/NikaidouKori/gpui-kit) |
| 本地存储与检索 | SQLite (`sqlx`)、纯 Rust `VNX1` 倒排索引引擎（Delta + ULEB128 + `ruzstd`）、`nucleo-matcher` + `strsim`（VNDB 实体检索）、`ib-matcher`（拼音 / 罗马字匹配） |
| 离线 AI 推理 | 纯 Rust 零外部运行时推理引擎：UTF-8 字节级空洞卷积 `TitleByteTCN`（INT8 `VNT1`，577 KB）+ 内嵌 OpenCC 折叠表的 LightGBM 树集成 `SaveGbdtModel`（`VNG2`，124 KB） |
| 网络与同步 | `reqwest`、SSE 流式对话 (`eventsource-stream`)、WebDAV、`zip` |
| 系统集成 | 7-Zip、Locale Emulator、Windows API (`windows` / `pelite`) |

**Fork 依赖说明**：
- [`NikaidouKori/gpui`](https://github.com/NikaidouKori/gpui)：基于 [`sonorahq/gpui`](https://github.com/sonorahq/gpui)（Apache-2.0），在 Windows DirectX 渲染器中移植了 [`Kyant0/AndroidLiquidGlass`](https://github.com/Kyant0/AndroidLiquidGlass)（Apache-2.0）的液态玻璃着色器（折射、7 波段色散、鲜艳度与边缘高光）。
- [`NikaidouKori/gpui-kit`](https://github.com/NikaidouKori/gpui-kit)：基于 [`longbridge/gpui-kit`](https://github.com/longbridge/gpui-kit) `v0.7.3`（Apache-2.0），仅修改 `Cargo.toml` 依赖以适配上述 `gpui` fork。

**致谢项目与数据源**：
- [Zed / GPUI](https://github.com/zed-industries/zed)、[sonorahq/gpui](https://github.com/sonorahq/gpui)、[longbridge/gpui-kit](https://github.com/longbridge/gpui-kit) 与 [Kyant0/AndroidLiquidGlass](https://github.com/Kyant0/AndroidLiquidGlass)
- [Ludusavi Manifest](https://github.com/mtkennerly/ludusavi-manifest) 与 Winapp2 社区规则
- [7-Zip](https://www.7-zip.org/) / [7-Zip-zstd](https://github.com/mcmilk/7-Zip-zstd) 与 [Locale Emulator](https://github.com/xupefei/Locale-Emulator)

---

## 许可证

本项目基于 [Apache License 2.0](LICENSE) 开源，第三方组件与上游项目的版权及归属声明详见 [NOTICE](NOTICE)。

内置的第三方运行时工具与数据文件（如 `resources/7z/License.txt`、`resources/LE/COPYING*.txt` 与 `resources/vn_mapper/README.md`）各自遵循其原有许可协议与使用条款。
