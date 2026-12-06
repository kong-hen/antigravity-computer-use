import { execFile } from "node:child_process";
import crypto from "node:crypto";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { promisify } from "node:util";
import { fileURLToPath } from "node:url";
import util from "node:util";
import vm from "node:vm";

const execFileAsync = promisify(execFile);
const DEFAULT_SCREENSHOT_DIR = path.join(os.tmpdir(), "computer-use-screenshots");
const ACTION_STABILIZE_MS = 300;

function sleep(ms) {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * 识别图片二进制魔数以推断 MIME 类型
 * @param {Uint8Array} bytes
 * @returns {string}
 */
function detectImageMimeType(bytes) {
  if (!bytes || bytes.length < 4) return "image/png";
  // PNG: 89 50 4E 47
  if (
    bytes[0] === 0x89 &&
    bytes[1] === 0x50 &&
    bytes[2] === 0x4e &&
    bytes[3] === 0x47
  ) {
    return "image/png";
  }
  // JPEG: FF D8 FF
  if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) {
    return "image/jpeg";
  }
  // WEBP: RIFF....WEBP
  if (
    bytes.length >= 12 &&
    bytes[0] === 0x52 &&
    bytes[1] === 0x49 &&
    bytes[2] === 0x46 &&
    bytes[3] === 0x46 &&
    bytes[8] === 0x57 &&
    bytes[9] === 0x45 &&
    bytes[10] === 0x42 &&
    bytes[11] === 0x50
  ) {
    return "image/webp";
  }
  return "image/png";
}

/**
 * 根据文件扩展名推断图片 MIME 类型
 * @param {string} filePath
 * @returns {string}
 */
function mimeTypeFromExtension(filePath) {
  const ext = path.extname(filePath).toLowerCase();
  if (ext === ".jpg" || ext === ".jpeg") return "image/jpeg";
  if (ext === ".webp") return "image/webp";
  return "image/png";
}

/**
 * 计算两棵 AX 文本树的行级 Diff（用于减少重复上下文 Token 消耗）
 * @param {string | undefined | null} prevText 上一次完整 AX 树文本
 * @param {string} nextText 当前完整 AX 树文本
 * @param {object} [options]
 * @param {boolean} [options.disableDiffing]
 * @param {boolean} [options.disableDiff]
 * @returns {{ text: string, isDiff: boolean, changed: boolean }}
 */
export function computeAXDiff(prevText, nextText, options = {}) {
  const forceFull = Boolean(options.disableDiffing || options.disableDiff);
  if (forceFull || prevText == null) {
    return { text: nextText, isDiff: false, changed: true };
  }
  if (prevText === nextText) {
    return {
      text: "[AX Diff] 界面无变化（如需完整树请传入 { disableDiffing: true }）",
      isDiff: true,
      changed: false,
    };
  }

  const prevLines = prevText.split(/\r?\n/);
  const nextLines = nextText.split(/\r?\n/);
  const m = prevLines.length;
  const n = nextLines.length;

  // 若树规模过大，直接回退返回全量树以避免 DP 耗时
  if (m * n > 2_000_000) {
    return { text: nextText, isDiff: false, changed: true };
  }

  // 构建 LCS DP 表
  const dp = Array.from({ length: m + 1 }, () => new Int32Array(n + 1));
  for (let i = m - 1; i >= 0; i--) {
    const row = dp[i];
    const nextRow = dp[i + 1];
    const lineA = prevLines[i];
    for (let j = n - 1; j >= 0; j--) {
      if (lineA === nextLines[j]) {
        row[j] = 1 + nextRow[j + 1];
      } else {
        row[j] = nextRow[j] >= row[j + 1] ? nextRow[j] : row[j + 1];
      }
    }
  }

  // 回溯生成编辑操作序列
  const ops = [];
  let i = 0;
  let j = 0;
  while (i < m && j < n) {
    if (prevLines[i] === nextLines[j]) {
      ops.push({ type: "equal", line: nextLines[j] });
      i++;
      j++;
    } else if (dp[i + 1][j] >= dp[i][j + 1]) {
      ops.push({ type: "del", line: prevLines[i] });
      i++;
    } else {
      ops.push({ type: "add", line: nextLines[j] });
      j++;
    }
  }
  while (i < m) {
    ops.push({ type: "del", line: prevLines[i++] });
  }
  while (j < n) {
    ops.push({ type: "add", line: nextLines[j++] });
  }

  // 仅保留变更点前后各 1 行上下文，避免输出大量未变化节点
  const contextRadius = 1;
  const keep = new Uint8Array(ops.length);
  for (let k = 0; k < ops.length; k++) {
    if (ops[k].type !== "equal") {
      const start = Math.max(0, k - contextRadius);
      const end = Math.min(ops.length - 1, k + contextRadius);
      for (let p = start; p <= end; p++) {
        keep[p] = 1;
      }
    }
  }

  const diffLines = [
    "[AX Diff] 相对上次状态的变更（如需完整树请传入 { disableDiffing: true }）：",
  ];
  let skipped = 0;
  for (let k = 0; k < ops.length; k++) {
    if (!keep[k]) {
      skipped++;
      continue;
    }
    if (skipped > 0) {
      diffLines.push(`  ... (省略 ${skipped} 行未变化节点)`);
      skipped = 0;
    }
    const op = ops[k];
    if (op.type === "del") {
      diffLines.push(`- ${op.line}`);
    } else if (op.type === "add") {
      diffLines.push(`+ ${op.line}`);
    } else {
      diffLines.push(`  ${op.line}`);
    }
  }
  if (skipped > 0) {
    diffLines.push(`  ... (省略 ${skipped} 行未变化节点)`);
  }

  const diffText = diffLines.join("\n");
  // 当大多数节点均发生变化且树较长时，直接返回完整树更清晰且省 Token
  if (nextLines.length >= 8 && diffText.length >= nextText.length) {
    return { text: nextText, isDiff: false, changed: true };
  }

  return { text: diffText, isDiff: true, changed: true };
}

// ============================================================================
// 顶层 JS REPL 持久化改写器：支持顶层 let/const/var/function/class 与顶层 await
// ============================================================================

const IDENT_START_RE = /[A-Za-z_$]/;
const IDENT_CONT_RE = /[A-Za-z0-9_$]/;
const NON_ASI_CONTINUATION_KEYWORDS = new Set(["instanceof", "in", "as"]);

function skipWsAndComments(code, pos, stopOnNewline = false) {
  const len = code.length;
  while (pos < len) {
    const ch = code[pos];
    if (ch === "\n") {
      if (stopOnNewline) return pos;
      pos++;
      continue;
    }
    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\v" || ch === "\f") {
      pos++;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "/") {
      pos += 2;
      while (pos < len && code[pos] !== "\n") pos++;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "*") {
      const start = pos;
      pos += 2;
      let sawNewline = false;
      while (pos < len && !(code[pos] === "*" && code[pos + 1] === "/")) {
        if (code[pos] === "\n") sawNewline = true;
        pos++;
      }
      if (pos < len) pos += 2;
      if (stopOnNewline && sawNewline) return start;
      continue;
    }
    break;
  }
  return pos;
}

function skipString(code, pos, quote) {
  pos++;
  while (pos < code.length) {
    const ch = code[pos];
    if (ch === "\\") {
      pos += 2;
      continue;
    }
    if (ch === quote) {
      return pos + 1;
    }
    pos++;
  }
  return pos;
}

function skipRegex(code, pos) {
  pos++;
  let inClass = false;
  while (pos < code.length) {
    const ch = code[pos];
    if (ch === "\\") {
      pos += 2;
      continue;
    }
    if (ch === "[") {
      inClass = true;
    } else if (ch === "]") {
      inClass = false;
    } else if (ch === "/" && !inClass) {
      pos++;
      while (pos < code.length && /[a-z]/i.test(code[pos])) pos++;
      return pos;
    } else if (ch === "\n") {
      return pos;
    }
    pos++;
  }
  return pos;
}

/**
 * 跳过模板字面量（完整处理嵌套 ${...}）
 */
function skipTemplateLiteral(code, pos) {
  pos++; // skip opening `
  while (pos < code.length) {
    const ch = code[pos];
    if (ch === "\\") {
      pos += 2;
      continue;
    }
    if (ch === "`") {
      return pos + 1;
    }
    if (ch === "$" && code[pos + 1] === "{") {
      pos += 2;
      let depth = 1;
      while (pos < code.length && depth > 0) {
        const c = code[pos];
        if (c === "'" || c === '"') {
          pos = skipString(code, pos, c);
        } else if (c === "`") {
          pos = skipTemplateLiteral(code, pos);
        } else if (c === "/" && code[pos + 1] === "/") {
          pos += 2;
          while (pos < code.length && code[pos] !== "\n") pos++;
        } else if (c === "/" && code[pos + 1] === "*") {
          pos += 2;
          while (pos < code.length && !(code[pos] === "*" && code[pos + 1] === "/")) {
            pos++;
          }
          if (pos < code.length) pos += 2;
        } else if (c === "{") {
          depth++;
          pos++;
        } else if (c === "}") {
          depth--;
          pos++;
        } else {
          pos++;
        }
      }
      continue;
    }
    pos++;
  }
  return pos;
}

function readIdent(code, pos) {
  if (pos >= code.length || !IDENT_START_RE.test(code[pos])) return null;
  let end = pos + 1;
  while (end < code.length && IDENT_CONT_RE.test(code[end])) end++;
  return { name: code.slice(pos, end), end };
}

/**
 * 跳过与当前括号/花括号/方括号对应的表达式块，返回闭合字符之后的位置
 */
function skipBalanced(code, pos, openChar, closeChar) {
  let depth = 1;
  pos++;
  while (pos < code.length && depth > 0) {
    const ch = code[pos];
    if (ch === "'" || ch === '"') {
      pos = skipString(code, pos, ch);
    } else if (ch === "`") {
      pos = skipTemplateLiteral(code, pos);
    } else if (ch === "/" && code[pos + 1] === "/") {
      pos += 2;
      while (pos < code.length && code[pos] !== "\n") pos++;
    } else if (ch === "/" && code[pos + 1] === "*") {
      pos += 2;
      while (pos < code.length && !(code[pos] === "*" && code[pos + 1] === "/")) {
        pos++;
      }
      if (pos < code.length) pos += 2;
    } else if (ch === openChar) {
      depth++;
      pos++;
    } else if (ch === closeChar) {
      depth--;
      pos++;
    } else {
      pos++;
    }
  }
  return pos;
}

/**
 * 跳过解构默认值表达式（停在同级 `,`、`}` 或 `]` 前）
 */
function skipDefaultExpr(code, pos, stopChars) {
  let brace = 0;
  let paren = 0;
  let bracket = 0;
  while (pos < code.length) {
    const ch = code[pos];
    if (ch === "'" || ch === '"') {
      pos = skipString(code, pos, ch);
      continue;
    }
    if (ch === "`") {
      pos = skipTemplateLiteral(code, pos);
      continue;
    }
    if (ch === "/" && code[pos + 1] === "/") {
      pos += 2;
      while (pos < code.length && code[pos] !== "\n") pos++;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "*") {
      pos += 2;
      while (pos < code.length && !(code[pos] === "*" && code[pos + 1] === "/")) {
        pos++;
      }
      if (pos < code.length) pos += 2;
      continue;
    }
    if (brace === 0 && paren === 0 && bracket === 0 && stopChars.includes(ch)) {
      return pos;
    }
    if (ch === "{") brace++;
    else if (ch === "}") brace--;
    else if (ch === "(") paren++;
    else if (ch === ")") paren--;
    else if (ch === "[") bracket++;
    else if (ch === "]") bracket--;
    pos++;
  }
  return pos;
}

/**
 * 从绑定模式（标识符、对象解构、数组解构）提取所有声明的变量名
 */
function parseBindingPattern(code, pos, names) {
  pos = skipWsAndComments(code, pos);
  if (pos >= code.length) return pos;

  const ch = code[pos];
  if (ch === "{") {
    pos++;
    while (pos < code.length) {
      pos = skipWsAndComments(code, pos);
      if (pos >= code.length) break;
      if (code[pos] === "}") return pos + 1;
      if (code[pos] === ",") {
        pos++;
        continue;
      }
      if (code.startsWith("...", pos)) {
        pos += 3;
        pos = parseBindingPattern(code, pos, names);
        continue;
      }
      if (code[pos] === "[") {
        // 计算属性名 [expr]: target
        pos = skipBalanced(code, pos, "[", "]");
        pos = skipWsAndComments(code, pos);
        if (code[pos] === ":") {
          pos = parseBindingPattern(code, pos + 1, names);
        }
      } else {
        let keyIdent = readIdent(code, pos);
        if (!keyIdent) {
          // 字符串或数字属性名 "foo": target
          if (code[pos] === "'" || code[pos] === '"') {
            pos = skipString(code, pos, code[pos]);
          } else {
            while (pos < code.length && !/[:,}\s]/.test(code[pos])) pos++;
          }
          pos = skipWsAndComments(code, pos);
          if (code[pos] === ":") {
            pos = parseBindingPattern(code, pos + 1, names);
          }
        } else {
          pos = skipWsAndComments(code, keyIdent.end);
          if (code[pos] === ":") {
            pos = parseBindingPattern(code, pos + 1, names);
          } else {
            names.push(keyIdent.name);
          }
        }
      }
      pos = skipWsAndComments(code, pos);
      if (code[pos] === "=") {
        pos = skipDefaultExpr(code, pos + 1, ",}");
      }
    }
    return pos;
  }

  if (ch === "[") {
    pos++;
    while (pos < code.length) {
      pos = skipWsAndComments(code, pos);
      if (pos >= code.length) break;
      if (code[pos] === "]") return pos + 1;
      if (code[pos] === ",") {
        pos++;
        continue;
      }
      if (code.startsWith("...", pos)) {
        pos += 3;
        pos = parseBindingPattern(code, pos, names);
      } else {
        pos = parseBindingPattern(code, pos, names);
      }
      pos = skipWsAndComments(code, pos);
      if (code[pos] === "=") {
        pos = skipDefaultExpr(code, pos + 1, ",]");
      }
    }
    return pos;
  }

  const ident = readIdent(code, pos);
  if (ident) {
    names.push(ident.name);
    return ident.end;
  }
  return pos;
}

/**
 * 判断换行后的下一个 token 是否会阻止 ASI（自动分号插入）
 */
function nextTokenContinuesExpression(code, pos) {
  const p = skipWsAndComments(code, pos, false);
  if (p >= code.length) return false;
  const ch = code[p];
  if (".+-*/%&|^?:,=<>(".includes(ch) || ch === "[" || ch === "`") {
    // 排除一元/递增前导符 ++ / -- 或正则？在 REPL 场景中若下一行是 [1,2] 也按 JS ASI 规则不插入分号
    return true;
  }
  if (code.startsWith("?.", p) || code.startsWith("=>", p)) {
    return true;
  }
  const ident = readIdent(code, p);
  if (ident && NON_ASI_CONTINUATION_KEYWORDS.has(ident.name)) {
    return true;
  }
  return false;
}

/**
 * 扫描并解析完整一条顶层 var/let/const 声明语句
 * @returns {{ end: number, names: string[] } | null}
 */
function scanVariableDeclaration(code, startPos, kwEnd) {
  const names = [];
  let pos = kwEnd;
  let brace = 0;
  let paren = 0;
  let bracket = 0;
  let expectInitValue = false;
  let lastTokenWasOperator = false;

  // 第一步解析至少一个绑定模式
  pos = parseBindingPattern(code, pos, names);
  if (names.length === 0) return null;

  while (pos < code.length) {
    const ch = code[pos];

    if (ch === "'" || ch === '"') {
      pos = skipString(code, pos, ch);
      expectInitValue = false;
      lastTokenWasOperator = false;
      continue;
    }
    if (ch === "`") {
      pos = skipTemplateLiteral(code, pos);
      expectInitValue = false;
      lastTokenWasOperator = false;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "/") {
      pos += 2;
      while (pos < code.length && code[pos] !== "\n") pos++;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "*") {
      pos += 2;
      while (pos < code.length && !(code[pos] === "*" && code[pos + 1] === "/")) {
        pos++;
      }
      if (pos < code.length) pos += 2;
      continue;
    }

    if (brace === 0 && paren === 0 && bracket === 0) {
      if (ch === ";") {
        return { end: pos + 1, names };
      }
      if (ch === ",") {
        pos = parseBindingPattern(code, pos + 1, names);
        expectInitValue = false;
        lastTokenWasOperator = true;
        continue;
      }
      if (ch === "\n") {
        if (
          !expectInitValue &&
          !lastTokenWasOperator &&
          !nextTokenContinuesExpression(code, pos + 1)
        ) {
          return { end: pos, names };
        }
        pos++;
        continue;
      }
      if (ch === "=" && code[pos + 1] !== "=" && code[pos + 1] !== ">") {
        expectInitValue = true;
        lastTokenWasOperator = true;
        pos++;
        continue;
      }
      if (ch === " " || ch === "\t" || ch === "\r") {
        pos++;
        continue;
      }
      // 检测末尾操作符（例如 +、&&、||、?、:、.）
      if ("+-*%&|^!~?:.".includes(ch)) {
        lastTokenWasOperator = true;
      } else {
        lastTokenWasOperator = false;
      }
      expectInitValue = false;
    }

    if (ch === "{") brace++;
    else if (ch === "}") brace--;
    else if (ch === "(") paren++;
    else if (ch === ")") paren--;
    else if (ch === "[") bracket++;
    else if (ch === "]") bracket--;

    pos++;
  }

  return { end: pos, names };
}

/**
 * 将用户代码中的顶层声明改写为自动同步到 globalThis 的持久化代码
 * @param {string} code
 * @returns {string}
 */
export function transformTopLevelReplCode(code) {
  let out = "";
  let pos = 0;
  let lastEmit = 0;
  let brace = 0;
  let paren = 0;
  let bracket = 0;
  let atStatementStart = true;
  let regexAllowed = true;

  const flushSync = (names) => {
    if (!names.length) return "";
    const assigns = names
      .map((n) => `if (typeof ${n} !== "undefined") globalThis.${n} = ${n};`)
      .join(" ");
    return `;__cua_repl_sync__.push(() => { ${assigns} });`;
  };

  while (pos < code.length) {
    const ch = code[pos];

    // 跳过空白与注释
    if (ch === " " || ch === "\t" || ch === "\r" || ch === "\v" || ch === "\f") {
      pos++;
      continue;
    }
    if (ch === "\n") {
      pos++;
      if (brace === 0 && paren === 0 && bracket === 0) {
        if (!nextTokenContinuesExpression(code, pos)) {
          atStatementStart = true;
          regexAllowed = true;
        }
      }
      continue;
    }
    if (ch === "/" && code[pos + 1] === "/") {
      pos += 2;
      while (pos < code.length && code[pos] !== "\n") pos++;
      continue;
    }
    if (ch === "/" && code[pos + 1] === "*") {
      pos += 2;
      while (pos < code.length && !(code[pos] === "*" && code[pos + 1] === "/")) {
        pos++;
      }
      if (pos < code.length) pos += 2;
      continue;
    }

    if (ch === "'" || ch === '"') {
      pos = skipString(code, pos, ch);
      atStatementStart = false;
      regexAllowed = false;
      continue;
    }
    if (ch === "`") {
      pos = skipTemplateLiteral(code, pos);
      atStatementStart = false;
      regexAllowed = false;
      continue;
    }
    if (ch === "/" && regexAllowed) {
      pos = skipRegex(code, pos);
      atStatementStart = false;
      regexAllowed = false;
      continue;
    }

    if (brace === 0 && paren === 0 && bracket === 0 && atStatementStart) {
      const ident = readIdent(code, pos);
      if (ident) {
        // 1. let / const / var
        if (ident.name === "let" || ident.name === "const" || ident.name === "var") {
          const afterKw = code[ident.end];
          if (
            afterKw &&
            (/\s/.test(afterKw) || afterKw === "{" || afterKw === "[")
          ) {
            const parsed = scanVariableDeclaration(code, pos, ident.end);
            if (parsed) {
              out += code.slice(lastEmit, parsed.end);
              out += flushSync(parsed.names);
              pos = parsed.end;
              lastEmit = pos;
              atStatementStart = true;
              regexAllowed = true;
              continue;
            }
          }
        }

        // 2. function / async function
        if (ident.name === "function" || ident.name === "async") {
          let cursor = ident.end;
          let isFuncDecl = ident.name === "function";
          if (ident.name === "async") {
            const wsEnd = skipWsAndComments(code, cursor, true);
            const nextIdent = readIdent(code, wsEnd);
            if (nextIdent && nextIdent.name === "function") {
              isFuncDecl = true;
              cursor = nextIdent.end;
            }
          }
          if (isFuncDecl) {
            cursor = skipWsAndComments(code, cursor);
            if (code[cursor] === "*") {
              cursor = skipWsAndComments(code, cursor + 1);
            }
            const fnName = readIdent(code, cursor);
            if (fnName) {
              cursor = skipWsAndComments(code, fnName.end);
              if (code[cursor] === "(") {
                cursor = skipBalanced(code, cursor, "(", ")");
                cursor = skipWsAndComments(code, cursor);
                if (code[cursor] === "{") {
                  const bodyEnd = skipBalanced(code, cursor, "{", "}");
                  out += code.slice(lastEmit, bodyEnd);
                  out += flushSync([fnName.name]);
                  pos = bodyEnd;
                  lastEmit = pos;
                  atStatementStart = true;
                  regexAllowed = true;
                  continue;
                }
              }
            }
          }
        }

        // 3. class Declaration
        if (ident.name === "class") {
          let cursor = skipWsAndComments(code, ident.end);
          const clsName = readIdent(code, cursor);
          if (clsName) {
            cursor = clsName.end;
            // 跳过可选 extends 表达式直到遇到类体 `{`
            let pDepth = 0;
            let bDepth = 0;
            while (cursor < code.length) {
              const c = code[cursor];
              if (c === "'" || c === '"') cursor = skipString(code, cursor, c);
              else if (c === "`") cursor = skipTemplateLiteral(code, cursor);
              else if (c === "(") {
                pDepth++;
                cursor++;
              } else if (c === ")") {
                pDepth--;
                cursor++;
              } else if (c === "[") {
                bDepth++;
                cursor++;
              } else if (c === "]") {
                bDepth--;
                cursor++;
              } else if (c === "{" && pDepth === 0 && bDepth === 0) {
                break;
              } else {
                cursor++;
              }
            }
            if (code[cursor] === "{") {
              const clsEnd = skipBalanced(code, cursor, "{", "}");
              out += code.slice(lastEmit, clsEnd);
              out += flushSync([clsName.name]);
              pos = clsEnd;
              lastEmit = pos;
              atStatementStart = true;
              regexAllowed = true;
              continue;
            }
          }
        }
      }
    }

    if (ch === "{") {
      brace++;
      atStatementStart = false;
      regexAllowed = true;
    } else if (ch === "}") {
      if (brace > 0) brace--;
      if (brace === 0 && paren === 0 && bracket === 0) {
        atStatementStart = true;
        regexAllowed = true;
      }
    } else if (ch === "(") {
      paren++;
      atStatementStart = false;
      regexAllowed = true;
    } else if (ch === ")") {
      if (paren > 0) paren--;
      atStatementStart = false;
      regexAllowed = false;
    } else if (ch === "[") {
      bracket++;
      atStatementStart = false;
      regexAllowed = true;
    } else if (ch === "]") {
      if (bracket > 0) bracket--;
      atStatementStart = false;
      regexAllowed = false;
    } else if (ch === ";") {
      if (brace === 0 && paren === 0 && bracket === 0) {
        atStatementStart = true;
      }
      regexAllowed = true;
    } else {
      const ident = readIdent(code, pos);
      if (ident) {
        pos = ident.end;
        atStatementStart = false;
        regexAllowed =
          ident.name === "return" ||
          ident.name === "throw" ||
          ident.name === "await" ||
          ident.name === "typeof" ||
          ident.name === "void" ||
          ident.name === "delete" ||
          ident.name === "case";
        continue;
      }
      atStatementStart = false;
      regexAllowed = "+-*%&|^!~?:,=<>".includes(ch);
    }

    pos++;
  }

  out += code.slice(lastEmit);
  return out;
}

// ============================================================================
// CUA / Sky / nodeRepl 持久化运行时
// ============================================================================

export class CuaRuntime {
  /**
   * @param {object} options
   * @param {import('./bridge-client.mjs').BridgeClient} options.bridgeClient
   * @param {string} [options.screenshotDir]
   */
  constructor({ bridgeClient, screenshotDir, platform } = {}) {
    if (!bridgeClient) {
      throw new Error("CuaRuntime 需要传入 bridgeClient");
    }
    this.bridgeClient = bridgeClient;
    this.targetPlatform =
      platform ||
      process.env.CUA_PLATFORM ||
      (process.platform === "win32" ? "windows" : "mac");
    this.screenshotDir =
      screenshotDir ||
      process.env.CUA_SCREENSHOT_DIR ||
      DEFAULT_SCREENSHOT_DIR;
    this._lastAXTreeByApp = new Map();
    this._lastMutationAt = 0;
    this._currentOutputs = null;
    this._context = this._createFreshContext();
  }

  _markMutation() {
    this._lastMutationAt = Date.now();
  }

  async _waitForActionStability() {
    if (!this._lastMutationAt) return;
    const elapsed = Date.now() - this._lastMutationAt;
    if (elapsed < ACTION_STABILIZE_MS) {
      await sleep(ACTION_STABILIZE_MS - elapsed);
    }
    this._lastMutationAt = 0;
  }

  _appendText(val) {
    if (!this._currentOutputs) return;
    let text;
    if (typeof val === "string") {
      text = val;
    } else if (val === undefined) {
      text = "undefined";
    } else if (typeof val === "object" && val !== null) {
      try {
        text = JSON.stringify(val, null, 2);
      } catch {
        text = util.inspect(val, { depth: 4, maxArrayLength: 100 });
      }
    } else {
      text = String(val);
    }
    this._currentOutputs.push({ type: "text", text });
  }

  _appendImage(input) {
    if (!this._currentOutputs) return;
    let bytes;
    let mimeType;

    if (typeof input === "string") {
      if (input.startsWith("data:")) {
        const match = /^data:([^;]+);base64,(.+)$/s.exec(input);
        if (!match) {
          throw new Error("nodeRepl.emitImage: 无效的 data URL 格式");
        }
        this._currentOutputs.push({
          type: "image",
          mimeType: match[1],
          data: match[2],
        });
        return;
      }
      const filePath = input.startsWith("file://")
        ? fileURLToPath(input)
        : input;
      bytes = fs.readFileSync(filePath);
      mimeType = mimeTypeFromExtension(filePath);
    } else if (input instanceof Uint8Array || Buffer.isBuffer(input)) {
      bytes = Buffer.from(input);
      mimeType = detectImageMimeType(bytes);
    } else if (input && typeof input === "object" && input.bytes) {
      bytes = Buffer.from(input.bytes);
      mimeType = input.mimeType || detectImageMimeType(bytes);
    } else {
      throw new Error(
        "nodeRepl.emitImage: 仅支持文件路径、file:// URL、data URL、Uint8Array/Buffer 或 { bytes, mimeType }"
      );
    }

    this._currentOutputs.push({
      type: "image",
      mimeType,
      data: bytes.toString("base64"),
    });
  }

  async _captureFullDesktopScreenshot() {
    try {
      const shot = await this.bridgeClient.call("capture_desktop", {
        screenshotDir: this.screenshotDir,
      });
      if (shot && shot.path && fs.existsSync(shot.path)) {
        const bytes = new Uint8Array(fs.readFileSync(shot.path));
        const data_url = `data:image/png;base64,${Buffer.from(bytes).toString("base64")}`;
        return [
          {
            ...(shot.id != null ? { id: shot.id } : {}),
            bytes,
            data_url,
            filepath: shot.path,
            ...(shot.originX != null ? { originX: shot.originX } : {}),
            ...(shot.originY != null ? { originY: shot.originY } : {}),
            ...(shot.width != null ? { width: shot.width } : {}),
            ...(shot.height != null ? { height: shot.height } : {}),
          },
        ];
      }
    } catch (err) {
      if (err.code !== "METHOD_NOT_FOUND" || process.platform !== "darwin") {
        throw err;
      }
    }

    // 兼容旧版 macOS 桥接器缺失 capture_desktop 时的回退分支
    const perms = await this.bridgeClient.call("check_permissions", {});
    if (!perms.screenRecording) {
      const err = new Error(
        "缺少屏幕录制权限（Screen Recording）。请前往 系统设置 -> 隐私与安全性 -> 屏幕录制 为当前宿主应用授权。"
      );
      err.code = "PERMISSION_DENIED_SCREEN_RECORDING";
      throw err;
    }

    fs.mkdirSync(this.screenshotDir, { recursive: true });
    const filename = `desktop-${Date.now()}-${crypto.randomUUID().slice(0, 8)}.png`;
    const filepath = path.join(this.screenshotDir, filename);

    await execFileAsync("/usr/sbin/screencapture", ["-x", "-o", filepath], {
      timeout: 10000,
    });

    const bytes = new Uint8Array(fs.readFileSync(filepath));
    const data_url = `data:image/png;base64,${Buffer.from(bytes).toString("base64")}`;
    return [{ bytes, data_url, filepath }];
  }

  _buildAppProxy(resolvedId, displayName, pid, windowId = null) {
    const runtime = this;
    const targetScope = {
      ...(resolvedId ? { app: resolvedId } : {}),
      ...(windowId != null ? { window_id: windowId } : {}),
    };
    const cacheKey = windowId != null ? `win:${windowId}` : resolvedId;
    const ensureImageBytes = (shot) => {
      if (!shot || !shot.path) return null;
      return new Uint8Array(fs.readFileSync(shot.path));
    };

    return {
      id: resolvedId,
      displayName,
      pid,
      ...(windowId != null ? { windowId } : {}),

      async getAXState(options = {}) {
        await runtime._waitForActionStability();
        const res = await runtime.bridgeClient.call("get_app_state", {
          ...targetScope,
          includeScreenshot: false,
          launchIfNeeded: true,
          ...(options.maxDepth != null ? { maxDepth: options.maxDepth } : {}),
          ...(options.maxElements != null
            ? { maxElements: options.maxElements }
            : {}),
        });
        const key = windowId != null ? cacheKey : res.app || cacheKey;
        const prev = runtime._lastAXTreeByApp.get(key);
        const diffed = computeAXDiff(prev, res.text, options);
        runtime._lastAXTreeByApp.set(key, res.text);

        if (options.emit !== false) {
          runtime._appendText(diffed.text);
        }
        return diffed.text;
      },

      async getScreenshot(options = {}) {
        await runtime._waitForActionStability();
        const res = await runtime.bridgeClient.call("get_app_state", {
          ...targetScope,
          includeScreenshot: true,
          launchIfNeeded: true,
          screenshotDir: runtime.screenshotDir,
        });
        if (!res.screenshot) {
          const err = new Error(
            res.screenshotError === "PERMISSION_DENIED_SCREEN_RECORDING"
              ? "缺少屏幕录制权限（Screen Recording）。请前往 系统设置 -> 隐私与安全性 -> 屏幕录制 授权。"
              : `获取应用截图失败: ${res.screenshotError || "未知错误"}`
          );
          err.code = res.screenshotError || "SCREENSHOT_FAILED";
          throw err;
        }
        const bytes = ensureImageBytes(res.screenshot);
        if (options.emit !== false) {
          runtime._appendImage({ bytes, mimeType: "image/png" });
        }
        return bytes;
      },

      async getAXStateAndScreenshot(options = {}) {
        await runtime._waitForActionStability();
        const res = await runtime.bridgeClient.call("get_app_state", {
          ...targetScope,
          includeScreenshot: true,
          launchIfNeeded: true,
          screenshotDir: runtime.screenshotDir,
          ...(options.maxDepth != null ? { maxDepth: options.maxDepth } : {}),
          ...(options.maxElements != null
            ? { maxElements: options.maxElements }
            : {}),
        });
        const key = windowId != null ? cacheKey : res.app || cacheKey;
        const prev = runtime._lastAXTreeByApp.get(key);
        const diffed = computeAXDiff(prev, res.text, options);
        runtime._lastAXTreeByApp.set(key, res.text);

        const bytes = ensureImageBytes(res.screenshot);
        if (options.emit !== false) {
          runtime._appendText(diffed.text);
          if (bytes) {
            runtime._appendImage({ bytes, mimeType: "image/png" });
          } else if (res.screenshotError) {
            runtime._appendText(
              `[提示] 截图未生成 (${res.screenshotError})，仅返回 AX 树。`
            );
          }
        }
        return {
          state: diffed.text,
          ...(bytes ? { screenshot: bytes } : {}),
          ...(res.screenshotError ? { screenshotError: res.screenshotError } : {}),
        };
      },

      async click(target, options = {}) {
        const screenshotId = options.screenshotId ?? options.screenshot_id;
        const params = {
          ...targetScope,
          ...(screenshotId != null ? { screenshot_id: String(screenshotId) } : {}),
          ...(options.mouseButton ?? options.mouse_button
            ? { mouse_button: options.mouseButton ?? options.mouse_button }
            : {}),
          ...(options.clickCount ?? options.click_count
            ? { click_count: options.clickCount ?? options.click_count }
            : {}),
          ...(options.key ? { key: options.key } : {}),
          ...(options.durationMs ?? options.duration_ms ?? options.duration
            ? {
                duration_ms:
                  options.durationMs ?? options.duration_ms ?? options.duration,
              }
            : {}),
        };
        if (typeof target === "number") {
          params.element_index = target;
        } else if (Array.isArray(target) && target.length >= 2) {
          params.x = Number(target[0]);
          params.y = Number(target[1]);
        } else if (target && typeof target === "object" && "x" in target && "y" in target) {
          params.x = Number(target.x);
          params.y = Number(target.y);
        } else {
          throw new Error("click(target): target 必须为 element_index 数字或 [x, y] 坐标");
        }
        await runtime.bridgeClient.call("click", params);
        runtime._markMutation();
      },

      async drag(from, to, options = {}) {
        const fx = Array.isArray(from) ? from[0] : from?.x;
        const fy = Array.isArray(from) ? from[1] : from?.y;
        const tx = Array.isArray(to) ? to[0] : to?.x;
        const ty = Array.isArray(to) ? to[1] : to?.y;
        if (fx == null || fy == null || tx == null || ty == null) {
          throw new Error("drag(from, to): 需要传入 [fromX, fromY] 和 [toX, toY]");
        }
        const screenshotId = options.screenshotId ?? options.screenshot_id;
        await runtime.bridgeClient.call("drag", {
          ...targetScope,
          from_x: Number(fx),
          from_y: Number(fy),
          to_x: Number(tx),
          to_y: Number(ty),
          ...(screenshotId != null ? { screenshot_id: String(screenshotId) } : {}),
          ...(options.steps != null ? { steps: options.steps } : {}),
        });
        runtime._markMutation();
      },

      async scroll(target, direction, distance = 1) {
        const params = {
          ...targetScope,
          direction: String(direction),
        };
        if (typeof target === "number") {
          params.element_index = target;
        } else if (Array.isArray(target) && target.length >= 2) {
          params.x = Number(target[0]);
          params.y = Number(target[1]);
        } else if (target && typeof target === "object" && "x" in target && "y" in target) {
          params.x = Number(target.x);
          params.y = Number(target.y);
        } else {
          throw new Error("scroll(target, direction, distance): target 必须为 element_index 或 [x, y]");
        }

        if (typeof distance === "number") {
          params.pages = distance;
        } else if (distance && typeof distance === "object") {
          const screenshotId = distance.screenshotId ?? distance.screenshot_id;
          if (screenshotId != null) {
            params.screenshot_id = String(screenshotId);
          }
          if (distance.pixels != null) {
            params.pixels = Number(distance.pixels);
          } else {
            params.pages = 1;
          }
        } else {
          params.pages = 1;
        }
        await runtime.bridgeClient.call("scroll", params);
        runtime._markMutation();
      },

      async setValue(elementIndex, value) {
        await runtime.bridgeClient.call("set_value", {
          ...targetScope,
          element_index: Number(elementIndex),
          value: String(value),
        });
        runtime._markMutation();
      },

      async typeText(text, elementIndex) {
        await runtime.bridgeClient.call("type_text", {
          ...targetScope,
          text: String(text),
          ...(elementIndex != null ? { element_index: Number(elementIndex) } : {}),
        });
        runtime._markMutation();
      },

      async paste(text, options = {}) {
        await runtime.bridgeClient.call("paste", {
          ...targetScope,
          text: String(text),
          format: options.format || "text",
        });
        runtime._markMutation();
      },

      async pressKey(key, options = {}) {
        await runtime.bridgeClient.call("press_key", {
          ...targetScope,
          key: String(key),
          ...(options.durationMs ?? options.duration_ms ?? options.duration
            ? {
                duration_ms:
                  options.durationMs ?? options.duration_ms ?? options.duration,
              }
            : {}),
        });
        runtime._markMutation();
      },

      async selectText(elementIndex, text, options = {}) {
        await runtime.bridgeClient.call("select_text", {
          ...targetScope,
          element_index: Number(elementIndex),
          text: String(text),
          ...(options.prefix != null ? { prefix: String(options.prefix) } : {}),
          ...(options.suffix != null ? { suffix: String(options.suffix) } : {}),
          ...(options.selectionType ?? options.selection_type
            ? { selection_type: options.selectionType ?? options.selection_type }
            : {}),
        });
        runtime._markMutation();
      },

      async performSecondaryAction(elementIndex, action) {
        await runtime.bridgeClient.call("perform_secondary_action", {
          ...targetScope,
          element_index: Number(elementIndex),
          action: String(action),
        });
        runtime._markMutation();
      },
    };
  }

  _createGlobals() {
    const runtime = this;

    const nodeRepl = {
      write(val) {
        runtime._appendText(val);
      },
      emitImage(input) {
        runtime._appendImage(input);
      },
    };

    const cua = {
      async checkPermissions() {
        return await runtime.bridgeClient.call("check_permissions", {});
      },

      async listApps(options = {}) {
        const apps = await runtime.bridgeClient.call("list_apps", {});
        if (options.emit !== false) {
          runtime._appendText(apps);
        }
        return apps;
      },

      async listWindows(options = {}) {
        const windows = await runtime.bridgeClient.call("list_windows", {});
        if (options.emit !== false) {
          runtime._appendText(windows);
        }
        return windows;
      },

      async getState(options = {}) {
        const errors = [];
        let apps = [];
        try {
          apps = await runtime.bridgeClient.call("list_apps", {});
        } catch (err) {
          errors.push(`Native apps: ${err.message}`);
        }
        const state = {
          apps,
          browsers: [],
          ...(errors.length > 0 ? { errors } : {}),
        };
        if (options.emit !== false) {
          runtime._appendText(state);
        }
        return state;
      },

      async initialize(options = {}) {
        return await cua.getState(options);
      },

      async getApp(target, options = {}) {
        let appTarget = target;
        let windowId = null;
        if (target && typeof target === "object") {
          windowId = target.windowId ?? target.window_id ?? null;
          appTarget = target.app || target.id || target.bundleId || "";
          if (!appTarget && windowId == null) {
            throw new Error(
              "cua.getApp(target): 请传入应用名称、Bundle ID、可执行文件名或 { windowId } 对象"
            );
          }
        } else if (!target || typeof target !== "string") {
          throw new Error(
            "cua.getApp(target): 请传入应用名称字符串或 { windowId } 对象"
          );
        }

        await runtime._waitForActionStability();
        const res = await runtime.bridgeClient.call("get_app_state", {
          ...(appTarget ? { app: String(appTarget) } : {}),
          ...(windowId != null ? { window_id: windowId } : {}),
          includeScreenshot: false,
          launchIfNeeded: true,
        });
        const resolvedWindowId = res.windowId ?? windowId;
        const resolvedAppId = res.app || (appTarget ? String(appTarget) : `window-${resolvedWindowId}`);
        const cacheKey = resolvedWindowId != null ? `win:${resolvedWindowId}` : resolvedAppId;
        const prev = runtime._lastAXTreeByApp.get(cacheKey);
        const diffed = computeAXDiff(prev, res.text, options);
        runtime._lastAXTreeByApp.set(cacheKey, res.text);

        if (options.emit !== false) {
          runtime._appendText(diffed.text);
        }
        return runtime._buildAppProxy(
          resolvedAppId,
          res.displayName || resolvedAppId,
          res.pid,
          resolvedWindowId
        );
      },

      computer: {
        target: runtime.targetPlatform,
        async launch_app(input) {
          const appName = typeof input === "string" ? input : input?.app;
          if (!appName) {
            throw new Error("cua.computer.launch_app({ app }): 缺少 app 参数");
          }
          await runtime.bridgeClient.call("get_app_state", {
            app: String(appName),
            includeScreenshot: false,
            launchIfNeeded: true,
          });
          runtime._markMutation();
        },
        async get_screenshot() {
          return await runtime._captureFullDesktopScreenshot();
        },
      },
    };

    const sky = {
      target: runtime.targetPlatform,

      async list_apps(options = {}) {
        const apps = await runtime.bridgeClient.call("list_apps", {});
        if (options.emit !== false) {
          runtime._appendText(apps);
        }
        return apps;
      },

      async get_app_state(args = {}) {
        if (!args || !args.app) {
          throw new Error("sky.get_app_state({ app }): 缺少 app 参数");
        }
        await runtime._waitForActionStability();
        const includeScreenshot = Boolean(
          args.includeScreenshot ?? args.include_screenshot ?? false
        );
        const res = await runtime.bridgeClient.call("get_app_state", {
          app: String(args.app),
          includeScreenshot,
          launchIfNeeded: args.launchIfNeeded !== false,
          ...(includeScreenshot ? { screenshotDir: runtime.screenshotDir } : {}),
        });
        const key = res.app || String(args.app);
        const prev = runtime._lastAXTreeByApp.get(key);
        const diffed = computeAXDiff(prev, res.text, {
          disableDiff: args.disableDiff,
          disableDiffing: args.disableDiffing,
        });
        runtime._lastAXTreeByApp.set(key, res.text);

        if (args.emit !== false) {
          runtime._appendText(diffed.text);
          if (res.screenshot?.path && fs.existsSync(res.screenshot.path)) {
            runtime._appendImage(res.screenshot.path);
          }
        }

        return {
          app: key,
          displayName: res.displayName,
          pid: res.pid,
          screenshot: res.screenshot || null,
          text: diffed.text,
          ...(res.screenshotError ? { screenshotError: res.screenshotError } : {}),
        };
      },

      async click(args = {}) {
        const screenshotId = args.screenshot_id ?? args.screenshotId;
        await runtime.bridgeClient.call("click", {
          app: String(args.app),
          ...(args.element_index != null ? { element_index: args.element_index } : {}),
          ...(args.x != null ? { x: args.x } : {}),
          ...(args.y != null ? { y: args.y } : {}),
          ...(screenshotId != null ? { screenshot_id: String(screenshotId) } : {}),
          ...(args.mouse_button ? { mouse_button: args.mouse_button } : {}),
          ...(args.click_count != null ? { click_count: args.click_count } : {}),
          ...(args.key ? { key: args.key } : {}),
          ...(args.duration_ms ?? args.duration
            ? { duration_ms: args.duration_ms ?? args.duration }
            : {}),
        });
        runtime._markMutation();
      },

      async drag(args = {}) {
        const screenshotId = args.screenshot_id ?? args.screenshotId;
        await runtime.bridgeClient.call("drag", {
          app: String(args.app),
          from_x: Number(args.from_x),
          from_y: Number(args.from_y),
          to_x: Number(args.to_x),
          to_y: Number(args.to_y),
          ...(screenshotId != null ? { screenshot_id: String(screenshotId) } : {}),
          ...(args.steps != null ? { steps: args.steps } : {}),
        });
        runtime._markMutation();
      },

      async scroll(args = {}) {
        const screenshotId = args.screenshot_id ?? args.screenshotId;
        await runtime.bridgeClient.call("scroll", {
          app: String(args.app),
          ...(args.element_index != null ? { element_index: args.element_index } : {}),
          ...(args.x != null ? { x: args.x } : {}),
          ...(args.y != null ? { y: args.y } : {}),
          ...(screenshotId != null ? { screenshot_id: String(screenshotId) } : {}),
          direction: String(args.direction),
          ...(args.pages != null ? { pages: args.pages } : {}),
          ...(args.pixels != null ? { pixels: args.pixels } : {}),
        });
        runtime._markMutation();
      },

      async set_value(args = {}) {
        await runtime.bridgeClient.call("set_value", {
          app: String(args.app),
          element_index: Number(args.element_index),
          value: String(args.value),
        });
        runtime._markMutation();
      },

      async type_text(args = {}) {
        await runtime.bridgeClient.call("type_text", {
          app: String(args.app),
          text: String(args.text),
          ...(args.element_index != null ? { element_index: args.element_index } : {}),
        });
        runtime._markMutation();
      },

      async paste(args = {}) {
        await runtime.bridgeClient.call("paste", {
          app: String(args.app),
          text: String(args.text),
          format: args.format || "text",
        });
        runtime._markMutation();
      },

      async press_key(args = {}) {
        await runtime.bridgeClient.call("press_key", {
          app: String(args.app),
          key: String(args.key),
          ...(args.duration_ms ?? args.duration
            ? { duration_ms: args.duration_ms ?? args.duration }
            : {}),
        });
        runtime._markMutation();
      },

      async select_text(args = {}) {
        await runtime.bridgeClient.call("select_text", {
          app: String(args.app),
          element_index: Number(args.element_index),
          text: String(args.text),
          ...(args.prefix != null ? { prefix: String(args.prefix) } : {}),
          ...(args.suffix != null ? { suffix: String(args.suffix) } : {}),
          ...(args.selection_type ? { selection_type: args.selection_type } : {}),
        });
        runtime._markMutation();
      },

      async perform_secondary_action(args = {}) {
        await runtime.bridgeClient.call("perform_secondary_action", {
          app: String(args.app),
          element_index: Number(args.element_index),
          action: String(args.action),
        });
        runtime._markMutation();
      },
    };

    const replConsole = {
      log: (...args) => nodeRepl.write(args.map((a) => (typeof a === "string" ? a : util.inspect(a))).join(" ")),
      info: (...args) => nodeRepl.write(args.map((a) => (typeof a === "string" ? a : util.inspect(a))).join(" ")),
      warn: (...args) => nodeRepl.write("[warn] " + args.map((a) => (typeof a === "string" ? a : util.inspect(a))).join(" ")),
      error: (...args) => nodeRepl.write("[error] " + args.map((a) => (typeof a === "string" ? a : util.inspect(a))).join(" ")),
    };

    return {
      cua,
      sky,
      nodeRepl,
      console: replConsole,
      setTimeout,
      clearTimeout,
      setInterval,
      clearInterval,
      URL,
      URLSearchParams,
      TextEncoder,
      TextDecoder,
      Buffer,
    };
  }

  _createFreshContext() {
    const globals = this._createGlobals();
    const ctx = vm.createContext(globals, {
      name: "computer-use-repl",
    });
    return ctx;
  }

  /**
   * 在持久化 REPL 上下文中执行 JS 代码
   * @param {string} code
   * @param {object} [options]
   * @param {string} [options.title]
   * @param {number} [options.timeoutMs]
   * @returns {Promise<{ outputs: Array<{ type: string, text?: string, data?: string, mimeType?: string }> }>}
   */
  async execute(code, options = {}) {
    if (typeof code !== "string") {
      throw new Error("code 参数必须是字符串");
    }
    const timeoutMs = options.timeoutMs ?? 60000;
    const transformed = transformTopLevelReplCode(code);
    const wrapped = `(async function __cua_repl_main__(__cua_repl_sync__) {\n  try {\n${transformed}\n  } finally {\n    for (const __fn of __cua_repl_sync__) {\n      try { __fn(); } catch {}\n    }\n  }\n})`;

    this._currentOutputs = [];
    const syncList = [];

    try {
      const script = new vm.Script(wrapped, {
        filename: options.title ? `repl:${options.title}` : "repl:cell.js",
      });
      const fn = script.runInContext(this._context, {
        timeout: Math.min(timeoutMs, 10000),
      });

      const execPromise = fn(syncList);
      let timer;
      const timeoutPromise = new Promise((_, reject) => {
        timer = setTimeout(() => {
          const err = new Error(`JS 执行超时 (${timeoutMs}ms)`);
          err.code = "REPL_TIMEOUT";
          reject(err);
        }, timeoutMs);
      });

      try {
        await Promise.race([execPromise, timeoutPromise]);
      } finally {
        clearTimeout(timer);
      }

      return { outputs: this._currentOutputs };
    } finally {
      this._currentOutputs = null;
    }
  }

  /**
   * 重置持久化 REPL 上下文并清空 AX 缓存
   */
  async reset() {
    this._lastAXTreeByApp.clear();
    this._lastMutationAt = 0;
    this._context = this._createFreshContext();
    try {
      await this.bridgeClient.call("reset", {});
    } catch (err) {
      // 若桥接器尚未启动或二进制暂不可用，不阻塞本地上下文重置
      process.stderr.write(`[cua-runtime] reset 桥接通知跳过: ${err.message}\n`);
    }
  }
}
