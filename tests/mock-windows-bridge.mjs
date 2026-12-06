#!/usr/bin/env node
/**
 * Windows 原生桥接器协议模拟器（用于非 Windows 宿主机验证 16 方法 NDJSON 协议与 Node 运行时链路）
 */
import fs from "node:fs";
import os from "node:os";
import path from "node:path";

// 合法 1x1 透明 PNG 二进制
const TINY_PNG = Buffer.from(
  "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==",
  "base64"
);

const recordedCalls = [];
let stateTick = 0;

function writePng(dir, name) {
  const targetDir = dir || path.join(os.tmpdir(), "computer-use-screenshots");
  fs.mkdirSync(targetDir, { recursive: true });
  const filePath = path.join(targetDir, name);
  fs.writeFileSync(filePath, TINY_PNG);
  return {
    id: "shot-1",
    path: filePath,
    url: `file://${filePath}`,
    width: 800,
    height: 600,
    originX: 100,
    originY: 80,
  };
}

function handle(method, params = {}) {
  recordedCalls.push({ method, params });

  switch (method) {
    case "ping":
      return {
        pong: true,
        pid: process.pid,
        platform: "windows",
        windowsVersion: "Windows 10.0.26100",
        dpiAwareness: "PerMonitorV2",
        isElevated: false,
      };
    case "check_permissions":
      return {
        accessibility: true,
        screenRecording: true,
        platform: "windows",
        dpiAwareness: "PerMonitorV2",
        isElevated: false,
        uipiNote: "标准用户权限（模拟）",
      };
    case "list_windows":
      return [
        {
          id: 1048576,
          app: "notepad.exe",
          displayName: "notepad",
          pid: 4321,
          title: "无标题 - 记事本",
          bounds: { x: 100, y: 80, width: 800, height: 600 },
        },
      ];
    case "list_apps":
      return [
        {
          id: "notepad.exe",
          displayName: "notepad",
          path: "C:\\Windows\\System32\\notepad.exe",
          pid: 4321,
          isRunning: true,
          windows: [
            {
              id: 1048576,
              title: "无标题 - 记事本",
              bounds: { x: 100, y: 80, width: 800, height: 600 },
            },
          ],
        },
      ];
    case "get_app_state": {
      stateTick += 1;
      const winId = params.window_id ?? 1048576;
      const text = [
        `[1] Window "无标题 - 记事本" (pos=100,80 size=800x600)`,
        `  [2] Edit "文本编辑器" value="tick=${stateTick}" (pos=110,130 size=780x500)`,
        `  [3] Button "保存" (pos=120,100 size=60x24) actions=[Invoke]`,
      ].join("\n");
      const shot = params.includeScreenshot
        ? writePng(params.screenshotDir, `mock-win-${winId}-${stateTick}.png`)
        : null;
      return {
        app: params.app || "notepad.exe",
        windowId: winId,
        displayName: "notepad",
        title: "无标题 - 记事本",
        pid: 4321,
        text,
        elementCount: 3,
        screenshot: shot,
      };
    }
    case "capture_desktop":
      return writePng(params.screenshotDir, `mock-desktop-${Date.now()}.png`);
    case "click":
      return { clicked: true, params };
    case "drag":
      return { dragged: true, params };
    case "scroll":
      return { scrolled: true, params };
    case "set_value":
      return { set_value: true, params };
    case "type_text":
      return { typed: true, params };
    case "paste":
      return { pasted: true, clipboardRestored: true, params };
    case "press_key":
      return { pressed: true, params };
    case "select_text":
      return { selected: true, params };
    case "perform_secondary_action":
      return { performed: true, params };
    case "reset":
      stateTick = 0;
      return { reset: true, recordedCount: recordedCalls.length };
    case "__get_recorded_calls":
      return recordedCalls;
    default: {
      const err = new Error(`未知方法: ${method}`);
      err.code = "METHOD_NOT_FOUND";
      throw err;
    }
  }
}

let buf = "";
process.stdin.setEncoding("utf8");
process.stdin.on("data", (chunk) => {
  buf += chunk;
  let idx;
  while ((idx = buf.indexOf("\n")) !== -1) {
    const raw = buf.slice(0, idx).trim();
    buf = buf.slice(idx + 1);
    if (!raw) continue;
    let req;
    try {
      req = JSON.parse(raw);
    } catch (err) {
      process.stdout.write(
        JSON.stringify({
          id: null,
          ok: false,
          error: { code: "PARSE_ERROR", message: err.message },
        }) + "\n"
      );
      continue;
    }
    try {
      const result = handle(req.method, req.params);
      process.stdout.write(
        JSON.stringify({ id: req.id ?? null, ok: true, result }) + "\n"
      );
    } catch (err) {
      process.stdout.write(
        JSON.stringify({
          id: req.id ?? null,
          ok: false,
          error: { code: err.code || "INTERNAL_ERROR", message: err.message },
        }) + "\n"
      );
    }
  }
});
