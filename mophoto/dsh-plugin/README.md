# RapidRAW CLI for DeepSeek Harness

这个配置型 bundle 只插入一条 `@deepseek-ai/dsh-mcp-client` 记录，以 stdio 方式把 RapidRAW MCP 注册为 `mcp__rapidraw__rapidraw_*`。它不开端口、不常驻、不写入系统权限设置，也不改变 DSH 的沙箱或审批策略。

当前 [cordis.patch.yml](cordis.patch.yml) 指向本机交付目录里的独立 `MoPhoto/Windows/mophoto.exe`，启动参数为 `mcp --root E:/12-26 --rapidraw E:/RapidRAW/RapidRAW.exe`。换照片目录或移动交付目录时编辑该文件的 `--root`、`--rapidraw` 或 `command`，然后在 DSH 的插件管理里重新加载 `@local/rapidraw-cli`。本机已经安装并启用；新机器可在 DSH 插件管理中选择“添加插件”并指定本目录。

使用方式：默认免逐次确认，写入边车按 `rapidraw_propose_*` → `rapidraw_commit` 在同一轮完成，工具说明已要求模型不再逐次停下来等确认；`rapidraw_export` 永远只创建新的输出文件。原版 headless CLI 与编辑器 GUI 共用单实例，渲染预览或导出前先正常退出 RapidRAW 编辑器。完整工具与参数见交付的 `MoPhoto/README.zh-CN.md`。
