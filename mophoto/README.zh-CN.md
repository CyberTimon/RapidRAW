# RapidRAW · MoPhoto 原生 Agent 接口

本分支让 Codex、DeepSeek Harness（DSH）等本地智能体直接使用 RapidRAW 的无界面 CLI 功能，不需要打开编辑器或操作界面。RapidRAW 原版 CLI 仍负责真正的 JPEG/PNG/TIFF/WebP 渲染与导出；轻量 Python Bridge 负责授权目录内的扫描、参数读写、预览、备份、并发冲突检查。

唯一入口是 `rapidraw_mcp.py`，或由它构建的独立 Windows 程序 `Windows/mophoto.exe mcp ...`。原编辑器右键连接菜单、前端 Hook、Rust 文件通道及旧 `server.py` 已移除。

## 1. 直接给 Codex 注册

下面的命令把发布目录里的独立程序注册为用户级 stdio MCP。无需管理员，不开端口，不常驻后台，不修改安全策略。把 `--root` 换成你允许智能体访问的本地照片目录。

```powershell
$mcp = 'C:\Users\olk\Documents\Codex\2026-12-24\github-plugin-github-openai-curated-remote\outputs\MoPhoto\Windows\mophoto.exe'
$rr = 'E:\RapidRAW\RapidRAW.exe'
codex mcp add rapidraw -- "$mcp" mcp --root 'E:\12-26' --rapidraw "$rr"
codex mcp get rapidraw
```

重新打开 Codex 会话后，工具会以 `rapidraw_scan`、`rapidraw_preview`、`rapidraw_export` 等名字出现。也可以直接对 Codex 说：

> 用 rapidraw 工具看看当前授权目录有哪些照片，读一下 DSC_1574.JPG 的参数，先给一张 960 像素预览。导出并调色都可以直接做，不用每次问我确认。

默认按你的免逐次确认偏好使用：Codex 的 `rapidraw` MCP 已设为自动放行，DSH 当前会话也已不弹逐次确认；模型可在同一轮完成 `propose → commit`。写入仍受服务器 token、过期、锁与备份保护。本机未替换你的 Codex 用户配置里的其他 MCP 服务。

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
把曝光调到 0.41 和阴影调到 8，并直接提交，不用再问我。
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
- **默认免逐次确认**：`propose_*` 计算实际旧值→新值摘要和 token；`commit` 必须同时给出原样摘要与 token。token 仅本次服务进程内存有效、15 分钟到期、成功后立即作废；`expected` 过期、文件被外部改动或并发冲突会拒绝，不会自动重试写入。默认自动执行 `propose → commit`，不需要人工逐次点确认；如某次用户主动要求先审阅，则按该次要求展示摘要。
- **防并发**：每个 sidecar 写操作使用 `.mophoto/history/.../lock` 文件锁；写入前、替换前后核对 revision；临时文件 fsync 后原子替换，避免半截 JSON。不要让两个工具/编辑器与独立 Bridge 同时手写同一张照片的参数；通过本 MCP 并发调用由锁串行化。
- **可回滚**：任何实际改变 sidecar 的成功写入前都保留上一版 `.bak`；新 sidecar 的备份记录是 `*-missing.bak`，回滚它会删除新建的 sidecar。备份位于照片目录的 `.mophoto/history/<哈希>/`。
- **不扩大权限**：没有任意 shell/命令工具、没有任意 Tauri invoke 代理、没有网络监听或端口、没有自动启动项、没有 LUT/外部文件 URL 参数。原版 CLI 以启动它的 MCP 宿主同一普通用户身份运行，仍受宿主工具审批与沙箱策略约束。
- **单实例提示**：原版 RapidRAW GUI 与 headless CLI 共用单实例。执行 `rapidraw_preview(rendered:true)`、`rapidraw_export` 或 NEF 预览前请正常关闭 RapidRAW 编辑器；`rendered:false` 的 JPEG 缩略图不启动 CLI。共享 `.mophoto`、`.rrdata` 目录时不要让 GUI 和 CLI 交替写同一张照片。

## 6. 功能清单：已实现 / 未实现及验证

### 已实现

- **浏览与管理辅助**：状态/版本、目录扫描分页、相机/镜头/评分/日期筛选、只读图库目录查询、照片信息、读取与列出备份。
- **查看**：渲染当前编辑的小图并以 MCP 图片块返回；也可取原片缩略图；生成联系表和比较图。
- **修改参数**：白名单基础数值调色、点曲线、HSL、颜色分级、相对/开尔文白平衡、颗粒、评分；新建 sidecar 自动带 RapidRAW 完整默认参数。
- **导出**：真实原版 CLI headless 导出 JPEG/PNG/TIFF/WebP，quality 1–100，5 种颜色空间，TIFF 8/16 位，`keepMetadata`，也可用临时 `set`/`delta` 导出试片而不改原参数。
- **提案与恢复**：只读提案、旧值→新值摘要、15 分钟一次性 token、原样 `confirm` 提交、revision 冲突检查、文件锁、原子写入、备份回滚、新建 sidecar 可回滚到 missing、导出拒绝覆盖。
- **宿主接入**：DSH 配置型插件已安装并完成真实会话调用；Codex stdio MCP 已注册。独立 PyInstaller `mophoto.exe` 包含 MCP，无需 Python 运行时。
- **验证**：29 项 Python 单测通过；typecheck、ESLint、Vite 构建、`i18n:runtime-check`、rustfmt 与离线 `cargo check --release` 通过；真实 DSH 会话验证了 JPG 曝光 0.31→0.41→回滚、预览与导出，以及真实 Nikon Z30 公共 NEF 样本的预览、导出、新建完整 sidecar、亮度变化与回滚。

### 未实现 / 未验证

- **GUI 专属摄影能力未接入**：AI 降噪/放大/防抖、蒙版与裁切编辑、预设/图库整理、实时直方图、编辑器内Ctrl+Z 历史等；不应把原版 CLI 没有的能力算作已完成。
- **原版 CLI 其余选项未接入 MCP**：JXL/AVIF/HDR 输出、`--export-original`/`--edit` 外部编辑会话、目录递归批量导出。
- **没有破坏性文件管理**：没有删除、移动、重命名、批量整理照片的工具；只有只读浏览、参数与评分修改、新文件导出及参数回滚。
- **Codex 真实工具执行未验收**：本机曾尝试真实 Codex CLI 会话，工具注册/MCP 握手成功，但账号额度在真正执行工具前用尽；随后按用户允许用真实 DSH 会话完成等价验收。额度恢复后仍需新开会话试一次。
- **默认不弹人工确认**：服务器强制两阶段提案/提交、一次性 token 与冲突检查；自动模式下无需用户逐次确认，安全依靠授权根目录、白名单、只读原片、备份回滚与不覆盖导出。如需临时审阅，请在当次对话里明确要求模型先展示摘要再提交。

## 7. 代码入口

- `rapidraw_mcp.py`：本地 stdio MCP，MCP 2024-11-05/2025-03-26/2025-06-18/2025-11-25 握手，14 个工具与图片内容块
- `bridge/`：独立 Python Bridge 及安全存储/渲染/校验代码；`bridge/defaultAdjustments.json` 为新建 sidecar 提供 RapidRAW 完整默认参数模板
- `mophoto.py`：CLI/GUI 入口，`mcp` 子命令交给上述 MCP；`MoPhotoBridge.exe` 是无控制台 GUI，Codex/DSH 请使用 `mophoto.exe`
- `dsh-plugin/`：可安装的 DSH 配置 bundle 源目录

重新打包（需要 PyInstaller 与 requirements.txt 中依赖）：在本目录运行 `python -m PyInstaller --clean MoPhoto.spec`（spec 位于独立 Bridge 交付构建目录），把 `dist/Windows` 复制到交付的 `MoPhoto/Windows`。右键连接的原生代码已从前端、Rust 后端与文案中移除，原有 Tauri 右键实验构建不再随交付提供。
