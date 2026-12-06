#!/usr/bin/env node
/**
 * Antigravity Stop 生命周期钩子（跨平台 Node.js 版）：
 * 安全清理超过 1 小时的过期临时截图，并在 stdout 立即返回 {}
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

function cleanupDir(dir, maxAgeMs = 3600 * 1000) {
  if (!dir) return;
  const resolved = path.resolve(dir);
  const home = path.resolve(os.homedir());
  const rootDir = path.parse(resolved).root;
  if (resolved === rootDir || resolved === home) return;
  if (!fs.existsSync(resolved)) return;

  const now = Date.now();
  const walk = (current, depth) => {
    if (depth > 2) return;
    let entries;
    try {
      entries = fs.readdirSync(current, { withFileTypes: true });
    } catch {
      return;
    }
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) {
        walk(full, depth + 1);
      } else if (entry.isFile() && entry.name.toLowerCase().endsWith(".png")) {
        try {
          const stat = fs.statSync(full);
          if (now - stat.mtimeMs > maxAgeMs) {
            fs.unlinkSync(full);
          }
        } catch {
          // 忽略并发删除或占用异常
        }
      }
    }
  };

  walk(resolved, 0);
}

// 安全排空 stdin（Antigravity 传入 camelCase JSON），防止管道异常
async function drainStdin() {
  if (process.stdin.isTTY) return;
  await new Promise((resolve) => {
    const timer = setTimeout(resolve, 250);
    process.stdin.resume();
    process.stdin.on("data", () => {});
    process.stdin.once("end", () => {
      clearTimeout(timer);
      resolve();
    });
    process.stdin.once("error", () => {
      clearTimeout(timer);
      resolve();
    });
  });
}

await drainStdin();

try {
  cleanupDir(path.join(os.tmpdir(), "computer-use-screenshots"));
  if (process.env.CUA_SCREENSHOT_DIR) {
    cleanupDir(process.env.CUA_SCREENSHOT_DIR);
  }
  if (process.env.PLUGIN_DATA) {
    cleanupDir(path.join(process.env.PLUGIN_DATA, "screenshots"));
  }
} catch {
  // 钩子清理不可影响 Agent 停止流程
}

process.stdout.write("{}\n");
process.exit(0);
