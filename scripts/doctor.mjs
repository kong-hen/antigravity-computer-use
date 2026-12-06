#!/usr/bin/env node
/**
 * 跨平台 Computer Use 插件环境与权限诊断脚本（macOS & Windows 通用）
 */
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

let errors = 0;
const pass = (msg) => console.log(`[通过] ${msg}`);
const warn = (msg) => console.log(`[提示] ${msg}`);
const fail = (msg) => {
  console.log(`[失败] ${msg}`);
  errors++;
};

console.log("=== Computer Use 跨平台插件环境诊断 ===");
console.log(`运行平台: ${process.platform} (${process.arch})`);
console.log(`插件根目录: ${ROOT}`);

pass(`Node.js 可用: ${process.execPath} (${process.version})`);

let bridgeBin = process.env.CUA_BRIDGE_PATH || "";
if (process.platform === "darwin") {
  const swiftRes = spawnSync("swiftc", ["--version"], { encoding: "utf8" });
  if (swiftRes.status === 0) {
    pass(`swiftc 可用 (${swiftRes.stdout.split(/\r?\n/)[0].trim()})`);
  } else {
    fail("未找到 swiftc，请安装 Xcode Command Line Tools (xcode-select --install)");
  }
  bridgeBin = bridgeBin || path.join(ROOT, "bin/macos-cua-bridge");
} else if (process.platform === "win32") {
  const cargoRes = spawnSync("cargo", ["--version"], {
    encoding: "utf8",
    windowsHide: true,
  });
  if (cargoRes.status === 0) {
    pass(`cargo 可用 (${cargoRes.stdout.trim()})`);
  } else {
    warn("未找到 cargo（仅影响重新编译，如已自带 bin/windows-cua-bridge.exe 仍可直接运行）");
  }
  bridgeBin = bridgeBin || path.join(ROOT, "bin/windows-cua-bridge.exe");
} else {
  warn(`当前平台 ${process.platform} 非原生目标平台（仅 macOS / Windows 支持桌面控制）`);
}

if (bridgeBin) {
  if (fs.existsSync(bridgeBin)) {
    pass(`原生桥接器已就绪: ${bridgeBin}`);
  } else {
    fail(`缺少原生桥接可执行文件: ${bridgeBin}（请运行 node scripts/build.mjs）`);
  }
}

for (const rel of ["plugin.json", "mcp_config.json", "hooks.json"]) {
  const full = path.join(ROOT, rel);
  if (!fs.existsSync(full)) {
    fail(`缺少配置文件: ${rel}`);
    continue;
  }
  try {
    JSON.parse(fs.readFileSync(full, "utf8"));
    pass(`JSON 语法合法: ${rel}`);
  } catch (err) {
    fail(`JSON 语法错误 (${rel}): ${err.message}`);
  }
}

const iconPath = path.join(ROOT, "assets/logo.svg");
if (fs.existsSync(iconPath) && fs.statSync(iconPath).size > 0) {
  pass("图标文件就绪且非空: assets/logo.svg");
} else {
  fail("图标文件缺失或为空: assets/logo.svg");
}

for (const rel of [
  "server/mcp-server.mjs",
  "server/cua-runtime.mjs",
  "server/bridge-client.mjs",
  "scripts/start-mcp.mjs",
  "scripts/turn-ended.mjs",
  "skills/computer-use/SKILL.md",
  "rules/AGENTS.md",
]) {
  if (fs.existsSync(path.join(ROOT, rel))) {
    pass(`文件存在: ${rel}`);
  } else {
    fail(`缺少必要文件: ${rel}`);
  }
}

async function probeBridge() {
  if (!bridgeBin || !fs.existsSync(bridgeBin)) return;
  console.log("");
  console.log("=== 系统权限与桥接健康检测（只读，不触发弹窗） ===");

  const responses = await new Promise((resolve) => {
    const child = spawn(bridgeBin, [], {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    let buf = "";
    const out = [];
    const timer = setTimeout(() => {
      try {
        child.kill();
      } catch {}
      resolve(out);
    }, 5000);

    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => {
      buf += chunk;
      let idx;
      while ((idx = buf.indexOf("\n")) !== -1) {
        const line = buf.slice(0, idx).trim();
        buf = buf.slice(idx + 1);
        if (!line) continue;
        try {
          out.push(JSON.parse(line));
        } catch {}
        if (out.length >= 2) {
          clearTimeout(timer);
          try {
            child.stdin.end();
            child.kill();
          } catch {}
          resolve(out);
          return;
        }
      }
    });

    child.on("error", () => {
      clearTimeout(timer);
      resolve(out);
    });

    child.stdin.write(JSON.stringify({ id: 1, method: "ping", params: {} }) + "\n");
    child.stdin.write(
      JSON.stringify({ id: 2, method: "check_permissions", params: {} }) + "\n"
    );
  });

  if (responses.length === 0) {
    warn(`未能从 ${path.basename(bridgeBin)} 读取响应`);
    return;
  }

  for (const msg of responses) {
    if (msg.id === 1 && msg.ok) {
      const r = msg.result;
      pass(
        `桥接器响应正常 (PID=${r.pid}, platform=${r.platform || process.platform}, os=${r.macosVersion || r.windowsVersion || "unknown"})`
      );
    }
    if (msg.id === 2 && msg.ok) {
      const r = msg.result;
      if (r.platform === "windows" || process.platform === "win32") {
        pass(`DPI 感知模式: ${r.dpiAwareness || "PerMonitorV2"}`);
        console.log(
          r.isElevated
            ? "[通过] UAC/UIPI 状态: 管理员提权运行"
            : "[提示] UAC/UIPI 状态: 标准用户权限（无法操控管理员提权窗口）"
        );
      } else {
        console.log(
          r.accessibility
            ? "[通过] 辅助功能（Accessibility）权限: 已授权"
            : "[警告] 辅助功能（Accessibility）权限: 未授权 -> 请前往 系统设置 -> 隐私与安全性 -> 辅助功能 授权"
        );
        console.log(
          r.screenRecording
            ? "[通过] 屏幕录制（Screen Recording）权限: 已授权"
            : "[警告] 屏幕录制（Screen Recording）权限: 未授权 -> 如需截图请前往 系统设置 -> 隐私与安全性 -> 屏幕录制 授权"
        );
      }
    }
  }
}

await probeBridge();

console.log("");
if (errors > 0) {
  console.log(`诊断完成：发现 ${errors} 个错误，请根据上述提示修复。`);
  process.exit(1);
}
console.log("诊断完成：插件基础组件全部正常。");
process.exit(0);
