# Computer Use (Antigravity 跨平台原生桌面插件)

本插件为 Antigravity 提供 **macOS** 与 **Windows** 原生桌面应用自动化控制能力（分别基于 macOS Accessibility + CoreGraphics 与 Windows UI Automation + Win32 API），用于读取与操作本地桌面应用界面。

> 网页与浏览器自动化任务请优先使用 Antigravity 内置的 `browser` 子代理（或 `chrome-devtools` 插件）；本插件专注于原生桌面应用。

## 为什么放弃闭源 `SkyComputerUseService`

在前期移植调研与实测中，我们验证了原版闭源 `SkyComputerUseService` / `Codex Computer Use.app` 无法在 Antigravity 下独立运行，存在两层硬阻塞：

1. **进程签名与父进程 Team ID 校验**：`SkyComputerUseService` 的 UNIX Socket IPC 会校验证书签名与父/负责进程的 `TeamIdentifier`（要求 OpenAI `2DC432GLL2`），外部宿主（如 Antigravity）发起调用会被直接拒绝（`Sender process is not authenticated`）。
2. **`codex app-server` 强耦合**：即便通过签名进程启动，服务内部仍强依赖 `codex app-server` 进行鉴权与会话协商，脱离 Codex 宿主后会直接退出。

因此，本插件采用**零第三方 npm 依赖的跨平台开源原生架构**：上层使用纯 Node.js ESM 实现 MCP 服务端、持久化 `node:vm` REPL 与行级控件树 Diff 引擎；底层按操作系统分别调用系统原生公开 API 编译的独立轻量桥接器（macOS 为 Swift 二进制，Windows 为 Rust 二进制），完整兼容 `cua` 新版 API 与 `sky` 经典 API。

## 整体架构

```text
Antigravity (MCP Client)
  └── stdio JSON-RPC 2.0 ──▶ node scripts/start-mcp.mjs
                                └── server/mcp-server.mjs (js / js_reset / check_permissions)
                                      └── server/cua-runtime.mjs (node:vm 持久化 REPL + 控件树 Diff)
                                            └── server/bridge-client.mjs (跨平台 NDJSON RPC 客户端)
                                                  ├── macOS: bin/macos-cua-bridge (Swift: AXUIElement / CGEvent / screencapture)
                                                  └── Windows: bin/windows-cua-bridge.exe (Rust: UIA3 / SendInput / PrintWindow)
```

### 目录结构

- `plugin.json`：Antigravity 插件清单（严格遵循白名单字段）。
- `mcp_config.json`：使用跨平台 `node` 启动 `scripts/start-mcp.mjs`，注册 `computer-use-cua` MCP 服务。
- `hooks.json`：`Stop` 生命周期钩子，触发 `node scripts/turn-ended.mjs` 清理超过 1 小时的临时截图。
- `native/MacOSCuaBridge.swift`：macOS 原生辅助功能、截图与键鼠事件桥接服务。
- `native/windows-bridge/`：Windows 原生桥接器 Cargo 工程（`windows 0.62` crate，支持 Per-Monitor V2 DPI、多屏虚拟桌面坐标、UIA3、`PrintWindow`、全格式剪贴板恢复与 UIPI 检测）。
- `server/`：零依赖 Node.js ESM MCP 服务端与持久化 JS 运行时。
- `skills/computer-use/`：面向 Agent 的跨平台操作规范与 API 参考文档。
- `rules/AGENTS.md`：常驻路由边界与安全红线规则。
- `scripts/`：跨平台 Node 脚本（`build.mjs`、`start-mcp.mjs`、`turn-ended.mjs`、`doctor.mjs`、`install.mjs`）及 macOS 兼容 `.sh` 包装脚本。
- `.github/workflows/build-and-test.yml`：`macos-latest` 与 `windows-latest` 双矩阵自动构建与测试流水线。
- `tests/`：端到端自动化冒烟测试（含真实 macOS 闭环与模拟 Windows 协议全链路验证）。

## 系统权限与运行注意事项

### macOS
1. **辅助功能（Accessibility，必需）**：前往 **系统设置 -> 隐私与安全性 -> 辅助功能**，开启宿主应用（Antigravity / 终端）开关。
2. **屏幕录制（Screen Recording，按需）**：前往 **系统设置 -> 隐私与安全性 -> 屏幕录制**，开启宿主应用开关（未授权时仅影响截图，不影响纯 AX 树操作）。

### Windows
1. **无需额外系统隐私授权开关**：Windows UI Automation 与 `SendInput` 默认对同权限桌面窗口可用。
2. **DPI 感知**：`windows-cua-bridge.exe` 进程入口自动启用 `PerMonitorV2` DPI 感知，防止高分屏缩放引起坐标偏移。
3. **UAC / UIPI 限制**：受 Windows UIPI 安全机制限制，普通权限启动的进程无法向“以管理员身份运行”的窗口发送键鼠或修改控件。如需操作提权窗口，请以管理员身份运行宿主或降权启动目标应用。

## 编译、安装与诊断（macOS & Windows 通用）

### 0. 克隆仓库

```bash
git clone https://github.com/kong-hen/antigravity-computer-use.git
cd antigravity-computer-use
```

### 1. 编译原生桥接器

- **macOS**（需 Xcode Command Line Tools / `swiftc`）：
  ```bash
  node scripts/build.mjs
  ```
- **Windows**（需 Rust `cargo` + MSVC Build Tools）：
  ```powershell
  node scripts/build.mjs
  ```
- **在 macOS 上交叉检查 Windows Rust 源码编译**：
  ```bash
  node scripts/build.mjs --check-windows
  ```

### 2. 环境与权限诊断

```bash
node scripts/doctor.mjs
```

### 3. 一键编译并安装到 Antigravity

```bash
node scripts/install.mjs
```

自动编译当前平台原生桥接器（产物位于 `bin/`），并将插件同步到 `~/.gemini/config/plugins/computer-use/`（Windows 为 `%USERPROFILE%\.gemini\config\plugins\computer-use\`）后执行完整性校验。

### 4. 运行自动化测试

```bash
node tests/smoke-test.mjs
cargo test --manifest-path native/windows-bridge/Cargo.toml
```
