# Computer Use 桌面自动化规则

- **职责边界**：需要读取或操控本地 macOS 或 Windows 原生桌面应用 UI 时，启用 `computer-use` 技能并通过 `computer-use-cua` MCP 工具（`check_permissions`、`js`、`js_reset`）执行。
- **优先专用路径**：存在专用 CLI、API 或集成技能时优先使用；浏览器与网页自动化任务优先交由 Antigravity 内置 `browser` 子代理或 `chrome-devtools` 插件，不作为原生桌面点击的默认替代。
- **禁止私自绕道**：执行桌面 UI 操作时，除非用户明确指定，否则不要改用 `osascript`、AppleScript、JXA、System Events 或 PowerShell UIA 脚本替代 `computer-use-cua`。
- **权限前置检查**：执行操作前或遇到权限/UIPI 错误时先调用 `check_permissions`；缺少授权或受管理员提权限制时清晰指引用户处理，严禁尝试绕过。
- **安全红线（人工接管 CAPTCHA）**：遇到任何 CAPTCHA、人机验证或反爬挑战，严禁尝试点击、求解或绕过，必须立即停止并交给用户亲自处理。
- **高风险操作先确认**：涉及删除数据、对外发送消息/表单、金融交易、安装/运行新软件、修改系统/安全设置、创建凭据或向第三方传输敏感数据时，必须先向用户确认风险与细节再执行。
