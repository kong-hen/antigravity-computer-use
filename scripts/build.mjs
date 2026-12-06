#!/usr/bin/env node
/**
 * 跨平台编译原生桌面桥接器（macOS 使用 swiftc，Windows 使用 cargo）
 */
import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");
const BIN_DIR = path.join(ROOT, "bin");

function runCommand(cmd, args, cwd = ROOT) {
  const res = spawnSync(cmd, args, {
    cwd,
    stdio: "inherit",
    windowsHide: true,
  });
  if (res.error) {
    throw res.error;
  }
  if (res.status !== 0) {
    process.exit(res.status ?? 1);
  }
}

export function buildForCurrentPlatform(options = {}) {
  const args = options.args ?? process.argv.slice(2);
  fs.mkdirSync(BIN_DIR, { recursive: true });

  if (args.includes("--check-windows")) {
    console.error("正在执行 Windows 原生桥接器静态交叉检查 (x86_64-pc-windows-msvc)...");
    runCommand("cargo", [
      "check",
      "--manifest-path",
      path.join(ROOT, "native/windows-bridge/Cargo.toml"),
      "--target",
      "x86_64-pc-windows-msvc",
    ]);
    console.error("Windows 原生桥接器交叉检查通过。");
    return;
  }

  if (process.platform === "darwin") {
    const outPath = path.join(BIN_DIR, "macos-cua-bridge");
    console.error("正在编译 macOS 原生桥接引擎...");
    runCommand("swiftc", [
      "-swift-version",
      "5",
      "-O",
      "-framework",
      "AppKit",
      "-framework",
      "ApplicationServices",
      "-framework",
      "CoreGraphics",
      path.join(ROOT, "native/MacOSCuaBridge.swift"),
      "-o",
      outPath,
    ]);
    console.error(`编译完成：${outPath}`);
    return;
  }

  if (process.platform === "win32") {
    const manifest = path.join(ROOT, "native/windows-bridge/Cargo.toml");
    const builtExe = path.join(
      ROOT,
      "native/windows-bridge/target/release/windows-cua-bridge.exe"
    );
    const destExe = path.join(BIN_DIR, "windows-cua-bridge.exe");

    console.error("正在编译 Windows 原生桥接引擎 (Rust Release)...");
    runCommand("cargo", ["build", "--release", "--manifest-path", manifest]);

    if (!fs.existsSync(builtExe)) {
      throw new Error(`未找到编译产物: ${builtExe}`);
    }
    fs.copyFileSync(builtExe, destExe);
    console.error(`编译完成：${destExe}`);
    return;
  }

  throw new Error(`暂不支持在当前平台构建原生桥接器: ${process.platform}`);
}

const isDirectRun =
  process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isDirectRun) {
  try {
    buildForCurrentPlatform();
  } catch (err) {
    console.error(`[build] 构建失败: ${err.message}`);
    process.exit(1);
  }
}
