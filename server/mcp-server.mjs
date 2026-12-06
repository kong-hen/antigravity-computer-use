import process from "node:process";
import { BridgeClient } from "./bridge-client.mjs";
import { CuaRuntime } from "./cua-runtime.mjs";

const SUPPORTED_PROTOCOL_VERSIONS = [
  "2025-06-18",
  "2025-03-26",
  "2024-11-05",
  "2024-10-07",
];

const SERVER_INSTRUCTIONS = [
  "Use the `js` tool to inspect and control native macOS or Windows desktop applications via `cua`, `sky`, and `nodeRepl`.",
  "Always call `check_permissions` before automating UI if permissions/elevation are unverified or an accessibility/screenshot/UIPI error occurs.",
  "Prefer Antigravity's built-in browser subagent for web tasks; use this server for native desktop apps.",
  "Stop immediately and hand control back to the user if any CAPTCHA or human verification challenge appears.",
].join(" ");

const TOOLS = [
  {
    name: "js",
    description:
      "在持久化的 Node.js VM 沙箱中执行 JavaScript 代码以读取或控制 macOS / Windows 原生桌面应用。支持顶层 await 与顶层 let/const/var 变量跨调用持久化，预置全局对象 `cua`、`sky` 与 `nodeRepl`。",
    inputSchema: {
      type: "object",
      properties: {
        code: {
          type: "string",
          description: "要执行的 JavaScript 代码（支持顶层 await 与跨调用变量持久化）。",
        },
        title: {
          type: "string",
          minLength: 1,
          maxLength: 80,
          description: "可选：本步操作的简短标题说明。",
        },
        timeout_ms: {
          type: "integer",
          minimum: 1,
          description: "可选：执行超时时间（毫秒，默认 60000）。",
        },
      },
      required: ["code"],
      additionalProperties: false,
    },
  },
  {
    name: "js_reset",
    description: "重置持久化 JavaScript REPL 上下文并清空所有应用/窗口的 AX/UIA 树缓存。",
    inputSchema: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
    annotations: {
      readOnlyHint: true,
    },
  },
  {
    name: "check_permissions",
    description:
      "只读检查当前桌面自动化权限状态（macOS 检查辅助功能与屏幕录制权限；Windows 检查 UI Automation、屏幕捕获、DPI 感知及 UAC/UIPI 提权状态），不会触发系统权限弹窗。",
    inputSchema: {
      type: "object",
      properties: {},
      additionalProperties: false,
    },
    annotations: {
      readOnlyHint: true,
    },
  },
];

const bridgeClient = new BridgeClient();
const runtime = new CuaRuntime({ bridgeClient });

/**
 * 向 stdout 发送单行 JSON-RPC 2.0 响应
 * @param {object} payload
 */
function writeJsonRpc(payload) {
  process.stdout.write(JSON.stringify(payload) + "\n");
}

function sendResult(id, result) {
  writeJsonRpc({ jsonrpc: "2.0", id, result });
}

function sendError(id, code, message, data) {
  writeJsonRpc({
    jsonrpc: "2.0",
    id,
    error: {
      code,
      message,
      ...(data !== undefined ? { data } : {}),
    },
  });
}

function formatPermissionsReport(perms) {
  const isWin = perms.platform === "windows" || process.platform === "win32";
  if (isWin) {
    const lines = [
      JSON.stringify(perms, null, 2),
      "",
      `UI Automation (UIA3): ${perms.accessibility ? "可用" : "不可用"}`,
      `屏幕捕获 (PrintWindow / BitBlt): ${perms.screenRecording ? "可用" : "不可用"}`,
      `DPI 感知模式: ${perms.dpiAwareness || "PerMonitorV2"}`,
      perms.isElevated
        ? "进程权限 (UAC/UIPI): 已管理员提权（可操控普通与提权窗口）"
        : "进程权限 (UAC/UIPI): 标准用户权限（不可操控以管理员身份运行的窗口，遇到 UIPI 阻断时需以管理员身份启动宿主或降权运行目标应用）",
    ];
    return lines.join("\n");
  }

  const lines = [
    JSON.stringify(perms, null, 2),
    "",
    perms.accessibility
      ? "辅助功能（Accessibility）: 已授权"
      : "辅助功能（Accessibility）: 未授权 -> 请前往 系统设置 -> 隐私与安全性 -> 辅助功能 为当前宿主应用授权",
    perms.screenRecording
      ? "屏幕录制（Screen Recording）: 已授权"
      : "屏幕录制（Screen Recording）: 未授权 -> 如需截图请前往 系统设置 -> 隐私与安全性 -> 屏幕录制 为当前宿主应用授权",
  ];
  return lines.join("\n");
}

async function handleToolCall(params = {}) {
  const name = params.name;
  const args = params.arguments ?? {};

  if (name === "check_permissions") {
    try {
      const perms = await bridgeClient.call("check_permissions", {});
      return {
        content: [{ type: "text", text: formatPermissionsReport(perms) }],
        isError: false,
      };
    } catch (err) {
      return {
        content: [
          {
            type: "text",
            text: `检查桌面权限失败${err.code ? ` [${err.code}]` : ""}: ${err.message}`,
          },
        ],
        isError: true,
      };
    }
  }

  if (name === "js_reset") {
    await runtime.reset();
    return {
      content: [
        { type: "text", text: "已重置 JS REPL 上下文并清空 AX 树缓存。" },
      ],
      isError: false,
    };
  }

  if (name === "js") {
    if (typeof args.code !== "string" || args.code.length === 0) {
      return {
        content: [{ type: "text", text: "参数错误：code 必须为非空字符串。" }],
        isError: true,
      };
    }

    try {
      const { outputs } = await runtime.execute(args.code, {
        title: args.title,
        timeoutMs: args.timeout_ms,
      });

      const content = outputs.map((item) => {
        if (item.type === "image") {
          return {
            type: "image",
            data: item.data,
            mimeType: item.mimeType || "image/png",
          };
        }
        return {
          type: "text",
          text: item.text ?? "",
        };
      });

      if (content.length === 0) {
        content.push({ type: "text", text: "(执行完成，无输出)" });
      }

      return { content, isError: false };
    } catch (err) {
      const detail = err.code ? `[${err.code}] ${err.message}` : err.message;
      return {
        content: [{ type: "text", text: `JS 执行错误: ${detail}` }],
        isError: true,
      };
    }
  }

  const unknownErr = new Error(`未知工具: ${name}`);
  unknownErr.rpcCode = -32602;
  throw unknownErr;
}

async function handleRequest(msg) {
  const { id, method, params } = msg;
  const isNotification = id === undefined || id === null;

  if (typeof method !== "string") {
    if (!isNotification) {
      sendError(id, -32600, "Invalid Request: missing method");
    }
    return;
  }

  // 处理通知类消息（无需回包）
  if (method === "notifications/initialized" || method.startsWith("notifications/")) {
    return;
  }

  if (isNotification) {
    return;
  }

  try {
    switch (method) {
      case "initialize": {
        const requested = params?.protocolVersion;
        const protocolVersion = SUPPORTED_PROTOCOL_VERSIONS.includes(requested)
          ? requested
          : "2024-11-05";
        sendResult(id, {
          protocolVersion,
          capabilities: {
            tools: {},
          },
          serverInfo: {
            name: "computer-use-cua",
            version: "1.0.0",
          },
          instructions: SERVER_INSTRUCTIONS,
        });
        break;
      }

      case "ping": {
        sendResult(id, {});
        break;
      }

      case "tools/list": {
        sendResult(id, { tools: TOOLS });
        break;
      }

      case "tools/call": {
        const result = await handleToolCall(params);
        sendResult(id, result);
        break;
      }

      default: {
        sendError(id, -32601, `Method not found: ${method}`);
      }
    }
  } catch (err) {
    sendError(id, err.rpcCode || -32603, err.message || "Internal error");
  }
}

// 逐行读取 stdin 的 NDJSON 消息；通过串行队列保持请求顺序一致
let stdinBuffer = "";
let queue = Promise.resolve();

process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  stdinBuffer += chunk;
  let idx;
  while ((idx = stdinBuffer.indexOf("\n")) !== -1) {
    const rawLine = stdinBuffer.slice(0, idx).trim();
    stdinBuffer = stdinBuffer.slice(idx + 1);
    if (!rawLine) continue;

    let parsed;
    try {
      parsed = JSON.parse(rawLine);
    } catch (err) {
      sendError(null, -32700, `Parse error: ${err.message}`);
      continue;
    }

    queue = queue.then(() => handleRequest(parsed)).catch((err) => {
      process.stderr.write(`[mcp-server] 未捕获请求异常: ${err.stack || err.message}\n`);
    });
  }
});

async function shutdown() {
  await bridgeClient.close();
  process.exit(0);
}

process.stdin.on("end", () => {
  queue.finally(shutdown);
});

process.on("SIGINT", shutdown);
process.on("SIGTERM", shutdown);
