#!/usr/bin/env node
/**
 * 跨平台启动 Computer Use MCP 服务端（macOS & Windows 通用）
 * 注意：所有诊断与自动编译日志必须输出到 stderr，严禁污染 stdout JSON-RPC 管道。
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

let dataDir = process.env.PLUGIN_DATA || path.join(os.tmpdir(), "computer-use-data");
for (const arg of process.argv.slice(2)) {
  if (arg.startsWith("--data-dir=")) {
    const val = arg.slice("--data-dir=".length);
    if (val) dataDir = val;
  }
}

process.env.CUA_DATA_DIR = dataDir;
process.env.CUA_ROOT = ROOT;
try {
  fs.mkdirSync(dataDir, { recursive: true });
} catch {
  // 忽略目录创建非致命错误
}

function defaultBridgeForPlatform() {
  if (process.platform === "darwin") {
    return path.join(ROOT, "bin/macos-cua-bridge");
  }
  if (process.platform === "win32") {
    return path.join(ROOT, "bin/windows-cua-bridge.exe");
  }
  return "";
}

const bridgeBin = process.env.CUA_BRIDGE_PATH || defaultBridgeForPlatform();
const hasCustomArgs = Boolean(process.env.CUA_BRIDGE_ARGS);

if (bridgeBin && !hasCustomArgs && !fs.existsSync(bridgeBin)) {
  const buildScript = path.join(ROOT, "scripts/build.mjs");
  if (fs.existsSync(buildScript)) {
    process.stderr.write(
      `[computer-use] 未检测到原生桥接器 (${path.basename(bridgeBin)})，正在自动编译...\n`
    );
    const buildRes = spawnSync(process.execPath, [buildScript], {
      cwd: ROOT,
      // 关键：将子进程 stdout 重定向至 stderr，防止污染 MCP JSON-RPC stdout
      stdio: ["ignore", process.stderr, process.stderr],
      windowsHide: true,
    });
    if (buildRes.status !== 0) {
      process.stderr.write(
        `[computer-use] 自动编译原生桥接器失败（退出码 ${buildRes.status}）。请手动运行 node "${buildScript}" 查看详情。\n`
      );
      process.exit(buildRes.status ?? 1);
    }
  }
}

if (bridgeBin) {
  process.env.CUA_BRIDGE_PATH = bridgeBin;
}

await import(pathToFileURL(path.join(ROOT, "server/mcp-server.mjs")).href);
