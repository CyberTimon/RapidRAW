# RapidRAW · MoPhoto 原生 Agent 接口

本分支让 Codex、DeepSeek Harness（DSH）等本地智能体直接使用 RapidRAW 的无界面 CLI 功能，不需要先打开编辑器、右键连接照片或点击确认框。RapidRAW 原版 CLI 仍负责真正的 JPEG/PNG/TIFF/WebP 渲染与导出；轻量 Python Bridge 负责授权目录内的扫描、参数读写、预览、备份、并发冲突检查。

推荐入口是 `rapidraw_mcp.py`，或由它构建的独立 Windows 程序 `Windows/mophoto.exe mcp ...`。旧的编辑器右键连接 `server.py` 仅作可选实验保留，不再是前提。

## 1. 直接给 Codex 注册

下面的命令把发布目录里的独立程序注册为用户级 stdio MCP。无需管理员，不开端口，不常驻后台，不修改安全策略。把 `--root` 换成你允许智能体访问的本地照片目录。

```powershell
$mcp = 'C:\Users\olk\Documents\Codex\2026-12-24\github-plugin-github-openai-curated-remote\outputs\MoPhoto\Windows\mophoto.exe'
$rr = 'E:\RapidRAW\RapidRAW.exe'
codex mcp add rapidraw -- "$mcp" mcp --root 'E:\12-26' --rapidraw "$rr"
codex mcp get rapidraw
```

重新打开 Codex 会话后，工具会以 `rapidraw_scan`、`rapidraw_preview`、`rapidraw_export` 等名字出现。也可以直接对 Codex 说：

> 用 rapidraw 工具看看当前授权目录有哪些照片，读一下 DSC_1574.JPG 的参数，先给一张 960 像素预览。导出前先告诉我文件和格式；修改参数时先给提案摘要，等我同意再提交。

Codex 的工具审批默认会逐次确认写入；请保留该审批，不要用全局绕过参数替它自动批准。本机安装时未替换你的 Codex 用户配置里的其他 MCP 服务。

## 2. 直接给 DeepSeek Harness 使用

本目录的 [DSH 插件](dsh-plugin/README.md) 是仅含配置的 bundle，只插入 `@deepseek-ai/dsh-mcp-client` 的一行 stdio 配置：`command` 指向 `Windows/mophoto.exe`，参数为 `mcp --root E:/12-26 --rapidraw E:/RapidRAW/RapidRAW.exe`，单次工具超时 10 分钟。

本机已安装并启用 `@local/rapidraw-cli`，真实 DSH 会话里已经可以直接调用 `mcp__rapidraw__rapidraw_*`。换照片目录时，修改 [cordis.patch.yml](dsh-plugin/cordis.patch.yml) 中的 `--root` 后在 DSH 插件管理里重新加载；换安装位置时同时修改 `command` 和 `--rapidraw`。不启用的插件不会注册工具，也不会启动 MCP 子进程。

## 3. 不依赖已构建程序的源代码入口

Python 3.12+ 安装依赖后可直接运行：

```powershell
python -m pip install -r requirements.txt
python rapidraw_mcp.py --root E:\12-26 --rapidraw E:\RapidRAW\RapidRAW.exe
```

这条命令说的是 stdio JSON-RPC，应由 MCP 宿主启动，不是给人直接敲命令操作的交互界面。`mophoto.py` 也有同样入口：`python mophoto.py mcp --root ... --rapidraw ...`；PyInstaller 构建产物就是它的打包版本。

日常不想开终端时，可在 DSH 或 Codex 会话里直接用自然语言让智能体调用：

```text
列出授权目录里的照片，按相机和评分筛选。
给 DSC_1574.JPG 生成一张当前编辑的预览。
用 16 位 TIFF、Display-P3 导出，质量 95，输出到 导出/成片.tif，别覆盖已有文件。
先把曝光调到 0.41 和阴影调到 8 的变更做成提案，我确认摘要后再提交。
列出历史版本，把刚才的改动回滚到原参数。
```

## 4. 工具与参数

全部工具只操作启动时 `--root` 指定的本地目录。照片路径用相对路径，例如 `DSC_1574.JPG` 或 `子目录/照片.NEF`。`--rapidraw` 只接受启动参数指定、文件名必须是 `RapidRAW.exe` 的本机常规文件；工具调用不能改可执行文件、工作目录或授权目录。

| 工具 | 类别 | 用途 |
| --- | --- | --- |
| `rapidraw_status` | 只读 | 授权目录、CLI 路径、最近任务摘要和版本 |
| `rapidraw_scan` | 只读 | 扫描根目录（可选递归）中的 JPEG/NEF；按相机、镜头、评分、日期过滤；`limit`/`offset` 分页 |
| `rapidraw_catalog` | 只读 | 以 SQLite 只读模式查询 RapidRAW 本地图库索引，结果仍被当前授权目录限制 |
| `rapidraw_info` | 只读 | 尺寸、EXIF 摘要、镜头、日期、评分、标签、sidecar 是否存在、revision |
| `rapidraw_get_edits` | 只读 | 完整 `.rrdata` 参数和新 revision；`expected` 以此为准 |
| `rapidraw_history` | 只读 | 已校验备份版本名，新的在前 |
| `rapidraw_preview` | 只读渲染 | 用原版 CLI 渲染当前编辑，或以 `rendered:false` 取原片快速缩略图；返回文本元数据与 MCP 图片内容 |
| `rapidraw_export` | 写入新文件 | 调原版 headless CLI 导出 JPEG/PNG/TIFF/WebP；默认 quality 90、sRGB、JPEG，不覆盖 |
| `rapidraw_contact_sheet` | 写入新文件 | 多张 JPEG 联系表，用于浏览选片 |
| `rapidraw_compare_sheet` | 写入新文件 | 2–8 张照片并列比较图，可带标题 |
| `rapidraw_propose_edit` | 只读提案 | 按 `expected` 生成绝对 `set` 或相对 `delta` 调整、可含 HSL/点曲线/颜色分级/白平衡；不写文件 |
| `rapidraw_propose_rate` | 只读提案 | 0–5 星评分变更提案，不写文件 |
| `rapidraw_propose_rollback` | 只读提案 | 回滚到某个已验证备份（默认最新），不写文件 |
| `rapidraw_commit` | 写入 sidecar | 只能用 `propose_*` 返回的 `plan_token` 与原样 `confirm` 摘要提交 |

### 导出选项

`rapidraw_export` 支持 `format`: `jpeg`、`png`、`tiff`、`webp`；`quality` 1–100；`colorSpace`: `srgb`、`display-p3`、`adobe-rgb`、`prophoto-rgb`、`rec2020`；TIFF 可用 `tiffBitDepth` 8 或 16；可选 `keepMetadata`、`timeout`、`retries`。输出扩展名必须匹配格式（`.jpg/.jpeg`、`.png`、`.tif/.tiff`、`.webp`）。支持临时 `set`/`delta` 导出试片：只改隔离的源副本，原 `.rrdata` 不变；建议总带上从读参数得到的 `expected`。

已有输出文件一律拒绝：没有覆盖选项。`rapidraw_preview` 的渲染临时文件位于 `.mophoto-preview-*.jpg`，读完立刻删除；预览和导出会在隐藏的 `.mophoto/last.json` 记一份任务摘要。

### 调色范围

坚持与独立 Bridge 相同的白名单 Schema（[task.schema.json](task.schema.json)），不把任意 JSON 甩给 CLI。当前接受白名单数值：`exposure`（±5）、`contrast`/`highlights`/`shadows`/`whites`/`blacks`/`temperature`/`tint`/`vibrance`/`saturation`/`clarity`/`dehaze`/`vignetteAmount`（±100）、`grainAmount`/`grainSize`/`grainRoughness`（0–100，前两者原来的独立范围均保留），以及 `curves`（红/绿/蓝/luma 点曲线）、`hsl`（8 个颜色区的 hue/saturation/luminance）、`colorGrading`（全局/阴影/中间调/高光、混合、平衡）、`whiteBalance`（开尔文 2000–50000 + tint ±150）与 `temperature`/`tint` 相对白平衡互斥规则。`delta` 是数值型增减，`set` 做深层合并；未知字段拒绝。

## 5. 安全、并发与回滚

- **不改原片**：只读取 JPEG/NEF；写入只有同目录 `.rrdata` sidecar 或用户明确指定的新导出文件。没有删除、移动、重命名照片的工具。
- **目录边界**：`--root` 必须存在且为本地绝对目录；拒绝 UNC、`..`、盘符/绝对路径注入、`.mophoto` 作为输入、保留设备名、符号链接、junction/重解析点、硬链接，以及越界输出。
- **用户审阅流程**：`propose_*` 计算实际旧值→新值摘要和 token；`commit` 必须同时给出原样摘要与 token。token 仅本次服务进程内存有效、15 分钟到期、成功后立即作废；`expected` 过期、文件被外部改动、窗口切走等冲突会拒绝，不会自动重试写入。**宿主仍应把 `rapidraw_commit` 设为逐次人工确认，提案 token 本身不能证明用户实际点过同意。**
- **防并发**：每个 sidecar 写操作使用 `.mophoto/history/.../lock` 文件锁；写入前、替换前后核对 revision；临时文件 fsync 后原子替换，避免半截 JSON。不要让两个工具/编辑器与独立 Bridge 同时手写同一张照片的参数；通过本 MCP 并发调用由锁串行化。
- **可回滚**：任何实际改变 sidecar 的成功写入前都保留上一版 `.bak`；新 sidecar 的备份记录是 `*-missing.bak`，回滚它会删除新建的 sidecar。备份位于照片目录的 `.mophoto/history/<哈希>/`。
- **不扩大权限**：没有任意 shell/命令工具、没有任意 Tauri invoke 代理、没有网络监听或端口、没有自动启动项、没有 LUT/外部文件 URL 参数。原版 CLI 以启动它的 MCP 宿主同一普通用户身份运行，仍受宿主工具审批与沙箱策略约束。
- **单实例提示**：原版 RapidRAW GUI 与 headless CLI 共用单实例。执行 `rapidraw_preview(rendered:true)`、`rapidraw_export` 或 NEF 预览前请正常关闭 RapidRAW 编辑器；`rendered:false` 的 JPEG 缩略图不启动 CLI。共享 `.mophoto`、`.rrdata` 目录时不要让 GUI 和 CLI 交替写同一张照片。

## 6. 已验证与边界

- 29 项 Python 单测通过：原有独立 Bridge 18 项 + CLI MCP 11 项（白名单、扫描/信息、提案/错字确认、一次性 token、并发冲突、过期、评分、新建 sidecar、回滚、隔离试片、PNG 导出校验、扩展 CLI 参数、图片返回、`mophoto.py mcp` 入口）。
- 真实 DSH 会话已调用：状态、扫描、读取编辑、提案/提交曝光 0.31→0.41、图片预览、原版 CLI JPEG 导出、历史备份、回滚到原始 revision；真实 Nikon Z30 公共 NEF 样本上已验证无 sidecar → 创建完整默认参数 sidecar → 渲染亮度变化 → 回滚删除 sidecar，NEF 原文件哈希不变。验收图片在交付根目录 `验收/`。
- 原版 CLI 的 JPEG/PNG/TIFF/WebP、sRGB/Display-P3 颜色空间与 TIFF 8/16 位已实际跑通；输出尺寸、非空像素与 JPEG 末尾由 Bridge 校验。JXL/AVIF/HDR 输出、`--export-original`、`--edit` 外部编辑会话及目录递归批量导出**尚未接到 MCP**。可从 CLI 原生命令使用，不在当前工具白名单内。
- 尚未覆盖 GUI 专属 AI 降噪/放大/防抖、蒙版/裁切编辑界面、预设/图库整理、实时直方图、编辑器内 Ctrl+Z 历史等；它们是原生编辑器功能，不是原版 headless CLI 的功能，不应把打开面板说成执行。独立 Bridge 的联系表/比较图与参数 Schema 已可用，原版 GUI 的原生右键实验接口保留但非主路径。
- 本机曾尝试真实 Codex CLI 会话：工具注册/MCP 握手成功，但账号额度在真正执行工具前用尽，未把 Codex 工具调用算作通过；随后按用户允许改用真实 DSH 会话完成等价验收。

## 7. 代码入口

- `rapidraw_mcp.py`：本地 stdio MCP，MCP 2024-11-05/2025-03-26/2025-06-18/2025-11-25 握手，14 个工具与图片内容块
- `bridge/`：独立 Python Bridge 及安全存储/渲染/校验代码；`bridge/defaultAdjustments.json` 为新建 sidecar 提供 RapidRAW 完整默认参数模板
- `mophoto.py`：CLI/GUI 入口，`mcp` 子命令交给上述 MCP；`MoPhotoBridge.exe` 是无控制台 GUI，Codex/DSH 请使用 `mophoto.exe`
- `server.py`：仅旧的原生编辑器右键连接实验，3 个工具 `rapidraw_current`/`rapidraw_adjust`/`rapidraw_compare`，只在用户主动连接时轮询，不属于无界面快速接入
- `dsh-plugin/`：可安装的 DSH 配置 bundle 源目录

重新打包（需要 PyInstaller 与 requirements.txt 中依赖）：在本目录运行 `python -m PyInstaller --clean MoPhoto.spec`（spec 位于独立 Bridge 交付构建目录），把 `dist/Windows` 复制到交付的 `MoPhoto/Windows`。无需重新编译 Tauri 即可更新 MCP 与 Bridge；Tauri 原生右键实验沿用 `065dc83` 的构建步骤。
