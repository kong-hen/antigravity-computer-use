import assert from "node:assert/strict";
import { spawn, spawnSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { computeAXDiff, transformTopLevelReplCode } from "../server/cua-runtime.mjs";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const ROOT = path.resolve(__dirname, "..");

/**
 * 启动基于 stdio 的 MCP 服务客户端辅助器（跨平台直连 node scripts/start-mcp.mjs）
 */
function startMcpProcess(extraEnv = {}) {
  const child = spawn(process.execPath, [path.join(ROOT, "scripts/start-mcp.mjs")], {
    cwd: ROOT,
    env: { ...process.env, ...extraEnv },
    stdio: ["pipe", "pipe", "pipe"],
    windowsHide: true,
  });

  let stdoutBuf = "";
  let stderrBuf = "";
  const pending = new Map();

  child.stdout.setEncoding("utf8");
  child.stdout.on("data", (chunk) => {
    stdoutBuf += chunk;
    let idx;
    while ((idx = stdoutBuf.indexOf("\n")) !== -1) {
      const line = stdoutBuf.slice(0, idx).trim();
      stdoutBuf = stdoutBuf.slice(idx + 1);
      if (!line) continue;
      const msg = JSON.parse(line);
      const entry = pending.get(msg.id);
      if (entry) {
        pending.delete(msg.id);
        clearTimeout(entry.timer);
        entry.resolve(msg);
      }
    }
  });

  child.stderr.setEncoding("utf8");
  child.stderr.on("data", (chunk) => {
    stderrBuf += chunk;
  });

  let nextId = 1;
  function request(method, params = {}, timeoutMs = 15000) {
    const id = nextId++;
    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`MCP 请求超时: ${method}\nstderr:\n${stderrBuf}`));
      }, timeoutMs);
      pending.set(id, { resolve, reject, timer });
      child.stdin.write(JSON.stringify({ jsonrpc: "2.0", id, method, params }) + "\n");
    });
  }

  function notify(method, params = {}) {
    child.stdin.write(JSON.stringify({ jsonrpc: "2.0", method, params }) + "\n");
  }

  async function close() {
    child.stdin.end();
    await new Promise((resolve) => {
      const t = setTimeout(() => {
        child.kill("SIGKILL");
        resolve();
      }, 1500);
      child.once("exit", () => {
        clearTimeout(t);
        resolve();
      });
    });
  }

  return { request, notify, close, getStderr: () => stderrBuf };
}

async function runTests() {
  let passed = 0;
  async function test(name, fn) {
    try {
      await fn();
      passed++;
      console.log(`[PASS] ${name}`);
    } catch (err) {
      console.error(`[FAIL] ${name}:`, err);
      process.exitCode = 1;
    }
  }

  // 1. 单元测试：AX 树行级 Diff 引擎
  await test("AX 树行级 Diff 引擎逻辑正确", () => {
    const tree1 = [
      "[1] AXWindow \"Notes\" (pos=0,0 size=800x600)",
      "  [2] AXButton \"新建\" (pos=10,10 size=60x24) actions=[AXPress]",
      "  [3] AXTextField \"搜索\" (pos=80,10 size=200x24) value=\"\"",
      "  [4] AXStaticText \"备忘录列表\"",
    ].join("\n");

    const tree2 = [
      "[1] AXWindow \"Notes\" (pos=0,0 size=800x600)",
      "  [2] AXButton \"新建\" (pos=10,10 size=60x24) actions=[AXPress]",
      "  [3] AXTextField \"搜索\" (pos=80,10 size=200x24) value=\"待办\"",
      "  [4] AXStaticText \"备忘录列表\"",
    ].join("\n");

    const first = computeAXDiff(undefined, tree1);
    assert.equal(first.isDiff, false);
    assert.equal(first.text, tree1);

    const same = computeAXDiff(tree1, tree1);
    assert.equal(same.isDiff, true);
    assert.equal(same.changed, false);
    assert.match(same.text, /无变化/);

    const diff = computeAXDiff(tree1, tree2);
    assert.equal(diff.isDiff, true);
    assert.equal(diff.changed, true);
    assert.match(diff.text, /-   \[3\] AXTextField "搜索".*value=""/);
    assert.match(diff.text, /\+   \[3\] AXTextField "搜索".*value="待办"/);

    const forced = computeAXDiff(tree1, tree2, { disableDiffing: true });
    assert.equal(forced.isDiff, false);
    assert.equal(forced.text, tree2);
  });

  // 2. 单元测试：顶层代码持久化改写器
  await test("REPL 顶层代码改写器支持 let/const/var/解构/function/class", () => {
    const transformed = transformTopLevelReplCode(
      [
        "let a = 1;",
        "const { x, y: z = 2 } = { x: 10 };",
        "var arr = [1, 2];",
        "for (let i = 0; i < 2; i++) { const inner = i; }",
        "function greet(name) { return name; }",
        "class Box {}",
      ].join("\n")
    );
    assert.match(transformed, /globalThis\.a = a/);
    assert.match(transformed, /globalThis\.x = x/);
    assert.match(transformed, /globalThis\.z = z/);
    assert.match(transformed, /globalThis\.arr = arr/);
    assert.match(transformed, /globalThis\.greet = greet/);
    assert.match(transformed, /globalThis\.Box = Box/);
    assert.doesNotMatch(transformed, /globalThis\.i = i/);
    assert.doesNotMatch(transformed, /globalThis\.inner = inner/);
  });

  // 3. Stop Hook 合同测试：node scripts/turn-ended.mjs（跨平台主入口）
  await test("Stop Hook turn-ended.mjs 接收 camelCase JSON 且返回 {} 与退出码 0", () => {
    // 创建临时过期截图与新截图测试安全清理逻辑
    const tmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cua-hook-test-"));
    const oldPng = path.join(tmpDir, "expired.png");
    const freshPng = path.join(tmpDir, "fresh.png");
    fs.writeFileSync(oldPng, "old");
    fs.writeFileSync(freshPng, "fresh");
    const twoHoursAgo = new Date(Date.now() - 2 * 3600 * 1000);
    fs.utimesSync(oldPng, twoHoursAgo, twoHoursAgo);

    const res = spawnSync(process.execPath, [path.join(ROOT, "scripts/turn-ended.mjs")], {
      cwd: ROOT,
      input: JSON.stringify({
        conversationId: "test-conv",
        hookEventName: "Stop",
        terminationReason: "NO_TOOL_CALL",
        continuationActive: false,
        fullyIdle: true,
      }),
      env: { ...process.env, CUA_SCREENSHOT_DIR: tmpDir },
      encoding: "utf8",
      windowsHide: true,
    });

    assert.equal(res.status, 0);
    assert.deepEqual(JSON.parse(res.stdout.trim()), {});
    assert.equal(fs.existsSync(oldPng), false, "超过 1 小时的临时截图应被清理");
    assert.equal(fs.existsSync(freshPng), true, "未过期截图不应被误删");

    fs.rmSync(tmpDir, { recursive: true, force: true });
  });

  // 4. 端到端 MCP 协议与运行时验收
  const mcp = startMcpProcess();
  try {
    await test("MCP 协议握手 (initialize -> notifications/initialized -> ping)", async () => {
      const initRes = await mcp.request("initialize", {
        protocolVersion: "2024-11-05",
        capabilities: {},
        clientInfo: { name: "smoke-test", version: "1.0.0" },
      });
      assert.equal(initRes.result.protocolVersion, "2024-11-05");
      assert.ok(initRes.result.capabilities?.tools);
      assert.equal(initRes.result.serverInfo?.name, "computer-use-cua");

      mcp.notify("notifications/initialized", {});
      const pingRes = await mcp.request("ping", {});
      assert.deepEqual(pingRes.result, {});
    });

    await test("tools/list 精确暴露 3 个工具 (js, js_reset, check_permissions)", async () => {
      const listRes = await mcp.request("tools/list", {});
      const names = listRes.result.tools.map((t) => t.name).sort();
      assert.deepEqual(names, ["check_permissions", "js", "js_reset"]);
    });

    await test("check_permissions 返回结构化辅助功能与屏幕录制权限状态", async () => {
      const callRes = await mcp.request("tools/call", {
        name: "check_permissions",
        arguments: {},
      });
      assert.equal(callRes.result.isError, false);
      const text = callRes.result.content[0].text;
      const jsonMatch = text.match(/\{[\s\S]*?\}/);
      assert.ok(jsonMatch, "响应应包含 JSON 对象");
      const perms = JSON.parse(jsonMatch[0]);
      assert.equal(typeof perms.accessibility, "boolean");
      assert.equal(typeof perms.screenRecording, "boolean");
    });

    await test("js 顶层 let/const/var 与 async await 在多次调用间持久化", async () => {
      const step1 = await mcp.request("tools/call", {
        name: "js",
        arguments: {
          title: "声明持久化变量",
          code: `
            let counter = await Promise.resolve(40);
            const label = "cua-smoke";
            var flag = true;
            const { nested } = { nested: "ok" };
            function addTwo(n) { return n + 2; }
            nodeRepl.write("step1-done");
          `,
        },
      });
      assert.equal(step1.result.isError, false);
      assert.equal(step1.result.content[0].text, "step1-done");

      const step2 = await mcp.request("tools/call", {
        name: "js",
        arguments: {
          title: "读取持久化变量",
          code: `
            counter = addTwo(counter);
            nodeRepl.write(JSON.stringify({ counter, label, flag, nested }));
          `,
        },
      });
      assert.equal(step2.result.isError, false);
      assert.deepEqual(JSON.parse(step2.result.content[0].text), {
        counter: 42,
        label: "cua-smoke",
        flag: true,
        nested: "ok",
      });

      const step3 = await mcp.request("tools/call", {
        name: "js",
        arguments: {
          title: "验证同变量名可重新 let 声明",
          code: `
            let counter = 100;
            nodeRepl.write(String(counter));
          `,
        },
      });
      assert.equal(step3.result.isError, false);
      assert.equal(step3.result.content[0].text, "100");
    });

    await test("cua.listApps()、cua.listWindows() 与 sky.list_apps() 均可正常工作", async () => {
      const res = await mcp.request("tools/call", {
        name: "js",
        arguments: {
          title: "验证 cua 与 sky listApps 及 listWindows",
          code: `
            const cuaApps = await cua.listApps({ emit: false });
            const skyApps = await sky.list_apps({ emit: false });
            const windows = await cua.listWindows({ emit: false });
            nodeRepl.write(JSON.stringify({
              cuaCount: cuaApps.length,
              skyCount: skyApps.length,
              windowsCount: windows.length,
              target: sky.target,
              computerTarget: cua.computer.target
            }));
          `,
        },
      });
      assert.equal(res.result.isError, false);
      const summary = JSON.parse(res.result.content[0].text);
      const expectedTarget = process.platform === "win32" ? "windows" : "mac";
      assert.ok(summary.cuaCount > 0, "cua.listApps() 应至少返回一个应用");
      assert.equal(summary.cuaCount, summary.skyCount);
      assert.ok(Array.isArray(summary) === false && summary.windowsCount >= 0);
      assert.equal(summary.target, expectedTarget);
      assert.equal(summary.computerTarget, expectedTarget);
    });

    await test("js_reset 清空持久化变量与状态", async () => {
      const resetRes = await mcp.request("tools/call", {
        name: "js_reset",
        arguments: {},
      });
      assert.equal(resetRes.result.isError, false);

      const checkRes = await mcp.request("tools/call", {
        name: "js",
        arguments: {
          code: `
            nodeRepl.write(JSON.stringify({
              counterType: typeof counter,
              labelType: typeof label,
              flagType: typeof flag,
              nestedType: typeof nested
            }));
          `,
        },
      });
      assert.equal(checkRes.result.isError, false);
      assert.deepEqual(JSON.parse(checkRes.result.content[0].text), {
        counterType: "undefined",
        labelType: "undefined",
        flagType: "undefined",
        nestedType: "undefined",
      });
    });
  } finally {
    await mcp.close();
  }

  // 5. Windows 协议全链路验收（通过 mock-windows-bridge 验证 windowId / screenshotId / DPI / UIPI）
  const winTmpDir = fs.mkdtempSync(path.join(os.tmpdir(), "cua-win-mock-"));
  const winMcp = startMcpProcess({
    CUA_BRIDGE_PATH: process.execPath,
    CUA_BRIDGE_ARGS: JSON.stringify([path.join(ROOT, "tests/mock-windows-bridge.mjs")]),
    CUA_PLATFORM: "windows",
    CUA_SCREENSHOT_DIR: winTmpDir,
  });

  try {
    await winMcp.request("initialize", {
      protocolVersion: "2024-11-05",
      capabilities: {},
      clientInfo: { name: "win-smoke", version: "1.0.0" },
    });
    winMcp.notify("notifications/initialized", {});

    await test("Windows 模式 check_permissions 返回 DPI 与 UIPI 报告", async () => {
      const res = await winMcp.request("tools/call", {
        name: "check_permissions",
        arguments: {},
      });
      assert.equal(res.result.isError, false);
      const text = res.result.content[0].text;
      assert.match(text, /PerMonitorV2/);
      assert.match(text, /UAC\/UIPI/);
    });

    await test("Windows 模式支持 listWindows、getApp({ windowId })、screenshotId 与 capture_desktop", async () => {
      const res = await winMcp.request("tools/call", {
        name: "js",
        arguments: {
          title: "Windows 多窗口与截图坐标验证",
          code: `
            const wins = await cua.listWindows({ emit: false });
            const app = await cua.getApp({ windowId: wins[0].id }, { emit: false });
            const diffText = await app.getAXState({ emit: false });
            const shotBytes = await app.getScreenshot({ emit: false });
            await app.click([40, 20], { screenshotId: "shot-1" });
            const desktopShots = await cua.computer.get_screenshot();
            nodeRepl.write(JSON.stringify({
              target: cua.computer.target,
              skyTarget: sky.target,
              winCount: wins.length,
              boundWindowId: app.windowId,
              diffContainsAdd: diffText.includes("tick=2"),
              shotSize: shotBytes.length,
              desktopCount: desktopShots.length,
              desktopHasDataUrl: desktopShots[0].data_url.startsWith("data:image/png;base64,")
            }));
          `,
        },
      });
      assert.equal(res.result.isError, false);
      const out = JSON.parse(res.result.content[0].text);
      assert.deepEqual(out, {
        target: "windows",
        skyTarget: "windows",
        winCount: 1,
        boundWindowId: 1048576,
        diffContainsAdd: true,
        shotSize: 70,
        desktopCount: 1,
        desktopHasDataUrl: true,
      });
    });
  } finally {
    await winMcp.close();
    fs.rmSync(winTmpDir, { recursive: true, force: true });
  }

  console.log(`\n全部冒烟测试通过：${passed} 项`);
  if (process.exitCode && process.exitCode !== 0) {
    process.exit(process.exitCode);
  }
}

runTests().catch((err) => {
  console.error("冒烟测试运行异常:", err);
  process.exit(1);
});
