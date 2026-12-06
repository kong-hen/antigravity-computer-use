import { spawn } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

/**
 * 按当前操作系统解析默认原生桥接可执行文件路径
 * @returns {string}
 */
export function resolveDefaultBridgePath(platform = process.platform) {
  if (platform === "darwin") {
    return path.resolve(__dirname, "../bin/macos-cua-bridge");
  }
  if (platform === "win32") {
    return path.resolve(__dirname, "../bin/windows-cua-bridge.exe");
  }
  const err = new Error(`当前平台暂不支持原生桌面桥接: ${platform}（仅支持 macOS 与 Windows）`);
  err.code = "UNSUPPORTED_PLATFORM";
  throw err;
}

function parseBridgeArgsEnv() {
  const raw = process.env.CUA_BRIDGE_ARGS;
  if (!raw) return [];
  try {
    const parsed = JSON.parse(raw);
    return Array.isArray(parsed) ? parsed.map(String) : [];
  } catch {
    return [];
  }
}

/**
 * 管理常驻原生桌面桥接子进程（macOS / Windows 通用 NDJSON RPC 客户端）
 */
export class BridgeClient {
  /**
   * @param {object} [options]
   * @param {string} [options.bridgePath] 原生桥接可执行文件路径（默认读取 CUA_BRIDGE_PATH 或按平台解析）
   * @param {string[]} [options.bridgeArgs] 附加命令行参数（用于测试注入或自定义启动参数）
   * @param {number} [options.defaultTimeoutMs] 默认 RPC 超时时间（毫秒）
   */
  constructor(options = {}) {
    this._customBridgePath = options.bridgePath || process.env.CUA_BRIDGE_PATH || "";
    this.bridgeArgs = Array.isArray(options.bridgeArgs)
      ? options.bridgeArgs.map(String)
      : parseBridgeArgsEnv();
    this.defaultTimeoutMs = options.defaultTimeoutMs ?? 30000;
    this._child = null;
    this._nextId = 1;
    this._pending = new Map();
    this._stdoutBuffer = "";
    this._stderrBuffer = "";
    this._closing = false;
  }

  get bridgePath() {
    return this._customBridgePath || resolveDefaultBridgePath();
  }

  /**
   * 确保桥接子进程处于运行状态；若意外退出则在下一次调用时自动重启
   */
  _ensureStarted() {
    if (this._closing) {
      throw new Error("BridgeClient 正在关闭，无法发起新的调用");
    }
    if (this._child && !this._child.killed && this._child.exitCode === null) {
      return;
    }

    const targetPath = this.bridgePath;
    if (this.bridgeArgs.length === 0 && !fs.existsSync(targetPath)) {
      const err = new Error(
        `未找到原生桥接可执行文件: ${targetPath}，请先运行 node scripts/build.mjs`
      );
      err.code = "BRIDGE_NOT_FOUND";
      throw err;
    }

    const child = spawn(targetPath, this.bridgeArgs, {
      stdio: ["pipe", "pipe", "pipe"],
      windowsHide: true,
    });
    this._child = child;
    this._stdoutBuffer = "";
    this._stderrBuffer = "";

    child.stdout.setEncoding("utf8");
    child.stdout.on("data", (chunk) => this._handleStdout(chunk));

    child.stderr.setEncoding("utf8");
    child.stderr.on("data", (chunk) => this._handleStderr(chunk));

    child.on("error", (err) => {
      process.stderr.write(
        `[bridge-client] 子进程启动或通信异常: ${err.message}\n`
      );
      this._rejectAllPending(err, "BRIDGE_SPAWN_ERROR");
      if (this._child === child) {
        this._child = null;
      }
    });

    child.on("exit", (code, signal) => {
      if (!this._closing) {
        process.stderr.write(
          `[bridge-client] 原生桥接子进程意外退出 (code=${code}, signal=${signal})，将在下次调用时自动重启\n`
        );
      }
      const exitErr = new Error(
        `原生桥接子进程已退出 (code=${code}, signal=${signal})`
      );
      this._rejectAllPending(exitErr, "BRIDGE_EXITED");
      if (this._child === child) {
        this._child = null;
      }
    });
  }

  /**
   * 解析来自桥接器 stdout 的 NDJSON 行
   * @param {string} chunk
   */
  _handleStdout(chunk) {
    this._stdoutBuffer += chunk;
    let idx;
    while ((idx = this._stdoutBuffer.indexOf("\n")) !== -1) {
      const rawLine = this._stdoutBuffer.slice(0, idx).trim();
      this._stdoutBuffer = this._stdoutBuffer.slice(idx + 1);
      if (!rawLine) continue;

      let msg;
      try {
        msg = JSON.parse(rawLine);
      } catch (err) {
        process.stderr.write(
          `[bridge-client] 忽略无法解析的 stdout 行: ${rawLine} (${err.message})\n`
        );
        continue;
      }

      const entry = this._pending.get(msg.id);
      if (!entry) continue;

      this._pending.delete(msg.id);
      clearTimeout(entry.timer);

      if (msg.ok) {
        entry.resolve(msg.result);
      } else {
        const err = new Error(msg.error?.message || "原生桥接器返回未知错误");
        err.code = msg.error?.code || "BRIDGE_RPC_ERROR";
        entry.reject(err);
      }
    }
  }

  /**
   * 转发桥接器 stderr 日志到宿主 stderr
   * @param {string} chunk
   */
  _handleStderr(chunk) {
    this._stderrBuffer += chunk;
    let idx;
    while ((idx = this._stderrBuffer.indexOf("\n")) !== -1) {
      const line = this._stderrBuffer.slice(0, idx);
      this._stderrBuffer = this._stderrBuffer.slice(idx + 1);
      if (line.length > 0) {
        process.stderr.write(`[native-cua-bridge] ${line}\n`);
      }
    }
  }

  /**
   * 拒绝所有等待中的请求
   * @param {Error} baseErr
   * @param {string} code
   */
  _rejectAllPending(baseErr, code) {
    for (const [id, entry] of this._pending.entries()) {
      clearTimeout(entry.timer);
      const err = new Error(baseErr.message);
      err.code = code;
      entry.reject(err);
      this._pending.delete(id);
    }
  }

  /**
   * 向原生桥接器发送单个 NDJSON RPC 请求
   * @param {string} method 方法名
   * @param {object} [params] 参数对象
   * @param {number} [timeoutMs] 超时时间（毫秒）
   * @returns {Promise<any>}
   */
  call(method, params = {}, timeoutMs = this.defaultTimeoutMs) {
    this._ensureStarted();
    const child = this._child;
    const id = this._nextId++;
    const payload = JSON.stringify({ id, method, params }) + "\n";

    return new Promise((resolve, reject) => {
      const timer = setTimeout(() => {
        if (this._pending.has(id)) {
          this._pending.delete(id);
          const timeoutErr = new Error(
            `桥接调用超时 (${method}, ${timeoutMs}ms)`
          );
          timeoutErr.code = "BRIDGE_TIMEOUT";
          reject(timeoutErr);
        }
      }, timeoutMs);

      this._pending.set(id, { resolve, reject, timer });

      try {
        child.stdin.write(payload, "utf8");
      } catch (err) {
        clearTimeout(timer);
        this._pending.delete(id);
        err.code = err.code || "BRIDGE_WRITE_ERROR";
        reject(err);
      }
    });
  }

  /**
   * 优雅关闭常驻桥接子进程
   */
  async close() {
    this._closing = true;
    this._rejectAllPending(new Error("BridgeClient 已关闭"), "BRIDGE_CLOSED");

    const child = this._child;
    this._child = null;
    if (!child || child.exitCode !== null) {
      return;
    }

    await new Promise((resolve) => {
      const forceTimer = setTimeout(() => {
        try {
          if (process.platform === "win32") {
            child.kill();
          } else {
            child.kill("SIGKILL");
          }
        } catch {
          // 忽略已退出进程异常
        }
        resolve();
      }, 1000);

      child.once("exit", () => {
        clearTimeout(forceTimer);
        resolve();
      });

      try {
        child.stdin.end();
        if (process.platform === "win32") {
          child.kill();
        } else {
          child.kill("SIGTERM");
        }
      } catch {
        clearTimeout(forceTimer);
        resolve();
      }
    });
  }
}
