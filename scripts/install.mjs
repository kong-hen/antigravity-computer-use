#!/usr/bin/env node
/**
 * 跨平台编译并安装 Computer Use 插件到 Antigravity 全局插件目录
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { buildForCurrentPlatform } from "./build.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");
const DEST =
  process.env.CUA_INSTALL_DIR ||
  path.join(os.homedir(), ".gemini", "config", "plugins", "computer-use");

const skipBuild = process.argv.includes("--skip-build");

if (!skipBuild) {
  console.log("=== 1. 编译当前平台原生桥接器 ===");
  buildForCurrentPlatform({ args: [] });
} else {
  console.log("=== 1. 跳过构建（--skip-build） ===");
}

console.log(`=== 2. 同步插件文件到 ${DEST} ===`);
const EXCLUDED_TOP = new Set([".git", ".github", "tests", ".DS_Store"]);

function shouldExclude(srcPath) {
  const rel = path.relative(ROOT, srcPath).replace(/\\/g, "/");
  if (!rel) return false;
  const parts = rel.split("/");
  if (EXCLUDED_TOP.has(parts[0])) return true;
  if (parts.includes(".DS_Store")) return true;
  if (
    parts[0] === "native" &&
    parts[1] === "windows-bridge" &&
    parts[2] === "target"
  ) {
    return true;
  }
  return false;
}

if (fs.existsSync(DEST)) {
  for (const entry of fs.readdirSync(DEST, { withFileTypes: true })) {
    const srcCounterpart = path.join(ROOT, entry.name);
    if (EXCLUDED_TOP.has(entry.name) || !fs.existsSync(srcCounterpart)) {
      fs.rmSync(path.join(DEST, entry.name), { recursive: true, force: true });
    }
  }
  const oldTarget = path.join(DEST, "native", "windows-bridge", "target");
  if (fs.existsSync(oldTarget)) {
    fs.rmSync(oldTarget, { recursive: true, force: true });
  }
} else {
  fs.mkdirSync(DEST, { recursive: true });
}

fs.cpSync(ROOT, DEST, {
  recursive: true,
  force: true,
  filter: (src) => !shouldExclude(src),
});

console.log("=== 3. 安装目录只读校验 ===");
let failed = false;

const requiredFiles = [
  "plugin.json",
  "mcp_config.json",
  "hooks.json",
  "assets/logo.svg",
  "server/mcp-server.mjs",
  "server/cua-runtime.mjs",
  "server/bridge-client.mjs",
  "scripts/start-mcp.mjs",
  "scripts/turn-ended.mjs",
  "scripts/build.mjs",
  "scripts/doctor.mjs",
  "scripts/install.mjs",
  "skills/computer-use/SKILL.md",
  "rules/AGENTS.md",
];

if (!skipBuild) {
  if (process.platform === "darwin") {
    requiredFiles.push("bin/macos-cua-bridge");
  } else if (process.platform === "win32") {
    requiredFiles.push("bin/windows-cua-bridge.exe");
  }
}

for (const rel of requiredFiles) {
  const full = path.join(DEST, rel);
  if (!fs.existsSync(full) || fs.statSync(full).size === 0) {
    console.error(`[失败] 安装目录缺少或为空: ${full}`);
    failed = true;
  } else {
    console.log(`[通过] 已就位: ${rel}`);
  }
}

for (const jsonRel of ["plugin.json", "mcp_config.json", "hooks.json"]) {
  try {
    JSON.parse(fs.readFileSync(path.join(DEST, jsonRel), "utf8"));
    console.log(`[通过] JSON 语法合法: ${jsonRel}`);
  } catch (err) {
    console.error(`[失败] JSON 语法校验失败 (${jsonRel}): ${err.message}`);
    failed = true;
  }
}

if (failed) {
  console.error("安装校验失败，请检查上述错误信息。");
  process.exit(1);
}

console.log("");
console.log(`安装完成！目标目录：${DEST}`);
console.log(
  `提示：可运行 node "${path.join(DEST, "scripts/doctor.mjs")}" 检查权限状态，并在 Antigravity 中启用或刷新插件。`
);
