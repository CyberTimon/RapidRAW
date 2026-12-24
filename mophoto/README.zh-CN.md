# RapidRAW · MoPhoto 原生控制预览

本分支是 Windows 试验版，原版 1.7.4 没有连接菜单。请先退出所有 RapidRAW 实例，再运行本分支构建目录中的 RapidRAW.exe。程序会沿用本机的 RapidRAW 图库和偏好，首次试用请用单独文件夹中的照片副本。

## 连接 Codex

1. 准备 Python 3.12 或更新版本。下面的注册命令在你的 PowerShell 中执行一次。最后一个参数必须是照片的直接父目录。注册会添加一条用户级 Codex MCP 配置，可随时移除。
2. 重新打开 Codex 会话，在 RapidRAW 编辑器中打开该目录的 JPG 或 NEF，右键画布，点「MoPhoto · 连接当前照片」。
3. 在 Codex 中说「用 rapidraw_current 读取当前照片，将曝光提高 0.1，先让我在 RapidRAW 确认」。检查照片名和修改前后的值。批准后应用会创建 MoPhoto 历史步骤，可用 Ctrl+Z 撤销。
4. 切换图片、退出编辑视图或右键断开即可结束。只在用户主动连接时轮询。不要让两个实例同时操作同一目录。

~~~powershell
codex mcp add rapidraw -- "E:\python3.12.8\python.exe" "E:\RapidRAW-source\mophoto\server.py" --root "E:\12-26"
codex mcp get rapidraw
~~~

移除时运行 `codex mcp remove rapidraw`。若没有 codex 命令，可在 Codex 的 MCP 设置里导入同样的本地 stdio 命令和参数。普通 ChatGPT 网页不会自动获得本机进程访问权。请注意，宿主 Agent 会收到工具返回的文件名和参数。

## 接口

- rapidraw_current 无参数，返回当前文件名、revision 和 14 项以内的可用数值控件。已禁用的工具以及开尔文模式下的相对白平衡会被排除。
- rapidraw_adjust 传 revision 与 adjustments，例如 {"revision":"刚读取的 UUID","adjustments":{"exposure":0.41,"highlights":-20}}。数值是绝对值。曝光 ±5，颗粒量 0 至 100，其余 ±100。每次都须获用户批准，90 秒过期。修改冲突后重新读取，禁止自动重试写入。
- rapidraw_compare 传 revision，切换应用的对比模式并返回 comparing。再次调用可切回。

stdio 端仅操作指定目录的 .mophoto/live.* 文件，原生端从当前图片路径推导收件目录。文件夹须由你控制且可写。标识和版本用于关联请求与防止误操作，不能替代本机访问控制。异常退出后如残留 live.request.json，先断开、关闭服务，确认没有其他写入者后将该文件移至备份目录。连接期间不要用独立 Bridge 同时写同一张照片的参数。遵循宿主沙箱，遇到权限错误请在有权限的本机环境运行。

## 构建与范围

沿用上游 npm ci、npm run typecheck、npm run build、npm run tauri build -- --no-bundle，使用 Rust 1.100、MSVC 和上游所需资源。分支新增的 Python 适配器只依赖标准库。原生试验版现已连通读参数、确认调色及切换对比。管理、复杂调色及导出仍由独立 Bridge 支持，尚未全部接入原生 MCP。
