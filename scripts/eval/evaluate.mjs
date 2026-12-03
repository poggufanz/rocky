import { randomBytes } from "node:crypto";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { normalizeLine, unwrapRockyRun } from "../../dist/core/fingerprint.js";
import { getEvalDriver, savedEvalProvider } from "./drivers/index.mjs";
import { loadBatchCatalog } from "./freeze.mjs";

const EVAL_DIR = resolve(dirname(fileURLToPath(import.meta.url)));
const TASKS_DIR = join(EVAL_DIR, "tasks");


const ROCKY_LINE_RE = /^\s*rocky:/;
const ROCKY_INDENT_RE = /^ {4}/;
const NOTE_DELIVERED_RE = /rocky: Same error recorded \d+ times? before/;
const WIN32_DRIVE_RE = /^[A-Za-z]:(?:[\\/]|$)/;
const UNICODE_WS_RE = /\s/u;
const HEREDOC_DELIMITER_RE = /^[A-Za-z0-9_.-]+$/;
const HEREDOC_SHAPED_RE = /^<<-?[ \t]*['"]?[A-Za-z0-9_]/;
const ARM_ORDER = ["none", "before", "after"];

const USAGE = [
  "Usage: node scripts/eval/evaluate.mjs --out <dir> [--tasks-dir <dir>]",
  "",
  "Options:",
  "  --out <dir>        Batch output directory containing runs/<runId>/",
  "  --tasks-dir <dir>  Task manifest and fixture directory (default: scripts/eval/tasks)",
  "  -h, --help        Show this help message and exit",
].join("\n");



/**
 * Parse a JSONL string into event objects, skipping blank or malformed lines.
 * @param {string} text
 * @returns {any[]}
 */
export function parseJsonl(text) {
  const events = [];
  for (const rawLine of String(text ?? "").split(/\r?\n/)) {
    const trimmed = rawLine.trim();
    if (trimmed.length === 0) continue;
    try {
      const parsed = JSON.parse(trimmed);
      if (parsed && typeof parsed === "object" && !Array.isArray(parsed)) {
        events.push(parsed);
      }
    } catch {
      // Skip malformed lines so broken transcripts remain scoreable.
    }
  }
  return events;
}

/**
 * Extract paired Bash/PowerShell tool_use -> tool_result calls in emission order.
 * `turn` is the 1-based running count of distinct assistant `message.id` values
 * (in order of first appearance) up to and including the event holding the
 * tool_use; assistant events without an id count as their own message.
 * @param {readonly any[]} events
 * @returns {Array<{ turn: number, name: string, command: string, output: string, isError: boolean }>}
 */
export function toolCalls(events) {
  return reduceTranscript(events, "claude-code").toolCalls.map(({ toolIndex, startPosition, resultPosition, ...call }) => call);
}

function reduceTranscript(events, provider, model) {
  const reducer = getEvalDriver(provider).createReducer(model);
  if (Array.isArray(events)) {
    for (const event of events) reducer.consume(event);
  }
  return reducer.finish();
}

/**
 * Drop lines matching `/^\s*rocky:/` and any indented (4+ spaces) continuation lines
 * directly following one.
 * @param {string} text
 * @returns {string}
 */
export function stripRockyLines(text) {
  const lines = String(text ?? "").split(/\r?\n/);
  const kept = [];
  let droppingIndented = false;

  for (const line of lines) {
    if (ROCKY_LINE_RE.test(line)) {
      droppingIndented = true;
      continue;
    }
    if (droppingIndented && ROCKY_INDENT_RE.test(line)) {
      continue;
    }
    droppingIndented = false;
    kept.push(line);
  }
  return kept.join("\n");
}

function isPipeSeparator(separator) {
  return separator === "|" || separator === "|&";
}

/**
 * Parse a shell command into top-level statements and the separator following
 * each statement, honouring shell-specific quoting, escaping, comments, and
 * line breaks in linear time. In Bash, heredoc delimiters are restricted to
 * `/^[A-Za-z0-9_.-]+$/` after removing whole-segment `'…'` / `"…"` quoting and
 * a leading `-` for `<<-`; any other delimiter form, or any call mixing a
 * heredoc-shaped `<<` with a command substitution, sets `unsupportedHeredoc`.
 * @param {string} command
 * @param {string} [shell]
 * @returns {{
 *   statements: Array<{ text: string, separator: ";" | "&&" | "||" | "|" | "|&" | "&" | "\n" | null }>,
 *   unsupportedHeredoc: boolean,
 * }}
 */
function parseStatements(command, shell = "Bash") {
  if (typeof command !== "string" || command.length === 0) {
    return { statements: [], unsupportedHeredoc: false };
  }

  const isPowerShell = typeof shell === "string" && shell.toLowerCase() === "powershell";
  if (!isPowerShell) {
    let inSingle = false;
    let ansiQuoted = false;
    let inDouble = false;
    /** @type {Array<"arith" | "sub" | "paren">} */
    const parenStack = [];
    let hasHeredoc = false;
    let hasSub = false;
    for (let i = 0; i < command.length; i += 1) {
      const ch = command[i];
      if (inSingle) {
        if (ansiQuoted && ch === "\\") {
          i += 1;
        } else if (ch === "'") {
          inSingle = false;
          ansiQuoted = false;
        }
      } else if (ch === "\\") {
        i += 1;
      } else if (inDouble) {
        if (ch === '"') {
          inDouble = false;
        } else if (ch === "`") {
          hasSub = true;
        } else if (ch === "$" && command[i + 1] === "(") {
          if (command[i + 2] === "(") {
            parenStack.push("arith", "arith");
            i += 2;
          } else {
            hasSub = true;
            parenStack.push("sub");
            i += 1;
          }
        } else if (ch === "(" && parenStack.length > 0) {
          parenStack.push("paren");
        } else if (ch === ")" && parenStack.length > 0) {
          parenStack.pop();
        } else if (ch === "<" && command[i + 1] === "<") {
          if (command[i + 2] === "<") {
            while (command[i + 1] === "<") i += 1;
          } else if (parenStack[parenStack.length - 1] === "arith") {
            i += 1;
          } else if (HEREDOC_SHAPED_RE.test(command.slice(i))) {
            hasHeredoc = true;
            i += 1;
          }
        }
      } else if (ch === "$" && command[i + 1] === "'") {
        inSingle = true;
        ansiQuoted = true;
        i += 1;
      } else if (ch === "'") {
        inSingle = true;
      } else if (ch === '"') {
        inDouble = true;
      } else if (ch === "`") {
        hasSub = true;
      } else if (ch === "$" && command[i + 1] === "(") {
        if (command[i + 2] === "(") {
          parenStack.push("arith", "arith");
          i += 2;
        } else {
          hasSub = true;
          parenStack.push("sub");
          i += 1;
        }
      } else if (ch === "(" && command[i + 1] === "(") {
        parenStack.push("arith", "arith");
        i += 1;
      } else if (ch === "(" && parenStack.length > 0) {
        parenStack.push("paren");
      } else if (ch === ")" && parenStack.length > 0) {
        parenStack.pop();
      } else if (ch === "<" && command[i + 1] === "<") {
        if (command[i + 2] === "<") {
          while (command[i + 1] === "<") i += 1;
        } else if (parenStack[parenStack.length - 1] === "arith") {
          i += 1;
        } else if (HEREDOC_SHAPED_RE.test(command.slice(i))) {
          hasHeredoc = true;
          i += 1;
        }
      }
      if (hasHeredoc && hasSub) {
        return { statements: [], unsupportedHeredoc: true };
      }
    }
  }

  const escapeChar = isPowerShell ? "`" : "\\";
  /** @type {Array<{ text: string, separator: ";" | "&&" | "||" | "|" | "|&" | "&" | "\n" | null }>} */
  const statements = [];
  /** @type {string[]} */
  const chunks = [];
  /** @type {Array<{ delimiter: string, stripTabs: boolean }>} */
  const pendingHeredocs = [];
  let arithDepth = 0;
  let spanStart = 0;
  let quote = null;
  let atWordStart = true;
  let afterContinuationSep = false;

  const takeStatement = (endIdx) => {
    const raw = chunks.length === 0
      ? command.slice(spanStart, endIdx)
      : chunks.join("") + command.slice(spanStart, endIdx);
    chunks.length = 0;
    return raw.trim();
  };

  for (let i = 0; i < command.length; i += 1) {
    const ch = command[i];
    if (quote !== null) {
      if (isPowerShell) {
        if (quote === '"') {
          if (ch === "`" && i + 1 < command.length) {
            i += 1;
          } else if (ch === '"') {
            if (command[i + 1] === '"') {
              i += 1;
            } else {
              quote = null;
            }
          }
        } else if (ch === "'") {
          if (command[i + 1] === "'") {
            i += 1;
          } else {
            quote = null;
          }
        }
      } else if (quote === '"' || quote === "$'" || quote === "\x60") {
        if (ch === "\\" && i + 1 < command.length) {
          i += 1;
        } else if (ch === quote.at(-1)) {
          quote = null;
        }
      } else if (ch === "'") {
        quote = null;
      }
      continue;
    }

    if (ch === escapeChar && i + 1 < command.length) {
      const next = command[i + 1];
      if (next === "\n" || next === "\r") {
        // Line continuation: drop escape + newline without splitting the statement.
        chunks.push(command.slice(spanStart, i));
        if (next === "\r" && command[i + 2] === "\n") {
          i += 2;
        } else {
          i += 1;
        }
        spanStart = i + 1;
        continue;
      }
      i += 1;
      atWordStart = false;
      afterContinuationSep = false;
      continue;
    }
    const ansiQuote = !isPowerShell && ch === "$" && command[i + 1] === "'";
    if (ch === "'" || ch === '"' || ansiQuote || (!isPowerShell && ch === "\x60")) {
      quote = ansiQuote ? "$'" : ch;
      if (ansiQuote) i += 1;
      atWordStart = false;
      afterContinuationSep = false;
      continue;
    }
    if (isPowerShell && ch === "<" && command[i + 1] === "#") {
      chunks.push(command.slice(spanStart, i), " ");
      const closeIdx = command.indexOf("#>", i + 2);
      if (closeIdx === -1) {
        spanStart = command.length;
        break;
      }
      i = closeIdx + 1;
      spanStart = closeIdx + 2;
      atWordStart = true;
      continue;
    }
    if (!isPowerShell && ch === "(") {
      if (arithDepth === 0 && command[i + 1] === "(") {
        arithDepth = 2;
        i += 1;
      } else if (arithDepth > 0) {
        arithDepth += 1;
      }
      atWordStart = true;
      afterContinuationSep = false;
      continue;
    }
    if (!isPowerShell && ch === ")") {
      if (arithDepth > 0) arithDepth -= 1;
      atWordStart = false;
      afterContinuationSep = false;
      continue;
    }
    if (!isPowerShell && ch === "<" && command[i + 1] === "<") {
      if (command[i + 2] === "<") {
        while (i + 1 < command.length && command[i + 1] === "<") {
          i += 1;
        }
        atWordStart = false;
        afterContinuationSep = false;
        continue;
      }
      if (arithDepth > 0) {
        i += 1;
        atWordStart = false;
        afterContinuationSep = false;
        continue;
      }
      let k = i + 2;
      const stripTabs = command[k] === "-";
      if (stripTabs) k += 1;
      while (k < command.length && (command[k] === " " || command[k] === "\t")) {
        k += 1;
      }
      let endD = k;
      let delim = "";
      let delimQuote = null;
      while (endD < command.length) {
        const c = command[endD];
        if (delimQuote === null) {
          if (/[\s();|&<>\r\n]/.test(c)) break;
          if (c === "'" || c === '"') {
            delimQuote = c;
            endD += 1;
            continue;
          }
          delim += c;
          endD += 1;
        } else if (c === "\r" || c === "\n") {
          break;
        } else if (c === delimQuote) {
          delimQuote = null;
          endD += 1;
        } else {
          delim += c;
          endD += 1;
        }
      }
      if (delimQuote !== null || !HEREDOC_DELIMITER_RE.test(delim)) {
        return { statements: [], unsupportedHeredoc: true };
      }
      pendingHeredocs.push({ delimiter: delim, stripTabs });
      i = endD - 1;
      atWordStart = false;
      afterContinuationSep = false;
      continue;
    }
    if (ch === "#" && atWordStart) {
      chunks.push(command.slice(spanStart, i));
      let j = i + 1;
      while (j < command.length && command[j] !== "\r" && command[j] !== "\n") {
        j += 1;
      }
      spanStart = j;
      i = j - 1;
      atWordStart = true;
      continue;
    }
    if (ch !== "\r" && ch !== "\n" && UNICODE_WS_RE.test(ch)) {
      atWordStart = true;
      continue;
    }
    if (ch === ";") {
      statements.push({ text: takeStatement(i), separator: ";" });
      spanStart = i + 1;
      atWordStart = true;
      afterContinuationSep = false;
      continue;
    }
    if (ch === "&") {
      if (command[i + 1] === "&") {
        statements.push({ text: takeStatement(i), separator: "&&" });
        i += 1;
        spanStart = i + 1;
        atWordStart = true;
        afterContinuationSep = true;
        continue;
      }
      // Keep fd redirections like `2>&1` or `&>` inside the statement; split standalone `&`.
      const prev = i > 0 ? command[i - 1] : "";
      const next = command[i + 1] ?? "";
      if (prev !== ">" && prev !== "<" && next !== ">") {
        statements.push({ text: takeStatement(i), separator: "&" });
        spanStart = i + 1;
        atWordStart = true;
        afterContinuationSep = false;
      } else {
        atWordStart = false;
        afterContinuationSep = false;
      }
      continue;
    }
    if (ch === "|") {
      if (command[i + 1] === "|") {
        statements.push({ text: takeStatement(i), separator: "||" });
        i += 1;
        spanStart = i + 1;
      } else if (!isPowerShell && command[i + 1] === "&") {
        statements.push({ text: takeStatement(i), separator: "|&" });
        i += 1;
        spanStart = i + 1;
      } else {
        statements.push({ text: takeStatement(i), separator: "|" });
        spanStart = i + 1;
      }
      atWordStart = true;
      afterContinuationSep = true;
      continue;
    }
    if (ch === "\r" || ch === "\n") {
      let nlEnd = ch === "\r" && command[i + 1] === "\n" ? i + 1 : i;
      const text = afterContinuationSep ? "" : takeStatement(i);
      if (afterContinuationSep) {
        chunks.length = 0;
      }
      if (pendingHeredocs.length > 0) {
        let cursor = nlEnd + 1;
        for (const { delimiter, stripTabs } of pendingHeredocs) {
          while (cursor <= command.length) {
            let lineEnd = cursor;
            while (lineEnd < command.length && command[lineEnd] !== "\r" && command[lineEnd] !== "\n") {
              lineEnd += 1;
            }
            const rawLine = command.slice(cursor, lineEnd);
            const candidate = stripTabs ? rawLine.replace(/^\t+/, "") : rawLine;
            const nextNlEnd =
              lineEnd < command.length && command[lineEnd] === "\r" && command[lineEnd + 1] === "\n"
                ? lineEnd + 1
                : lineEnd;
            nlEnd = nextNlEnd;
            cursor = nextNlEnd + 1;
            if (candidate === delimiter || lineEnd >= command.length) {
              break;
            }
          }
        }
        pendingHeredocs.length = 0;
      }
      if (!afterContinuationSep && text.length > 0) {
        statements.push({ text, separator: "\n" });
      }
      i = nlEnd;
      spanStart = i + 1;
      atWordStart = true;
      continue;
    }

    atWordStart = false;
    afterContinuationSep = false;
  }

  const tail = takeStatement(command.length);
  if (tail.length > 0) {
    statements.push({ text: tail, separator: null });
  }
  while (
    statements.length > 0
    && statements[statements.length - 1].text.length === 0
    && (statements[statements.length - 1].separator === ";"
      || statements[statements.length - 1].separator === "\n")
  ) {
    statements.pop();
  }
  if (
    statements.length > 0
    && (statements[statements.length - 1].separator === ";"
      || statements[statements.length - 1].separator === "\n")
  ) {
    statements[statements.length - 1].separator = null;
  }
  return { statements, unsupportedHeredoc: false };
}

/**
 * Split a shell command into top-level statements and the separator following
 * each statement, honouring shell-specific quoting, escaping, comments, and
 * line breaks in linear time.
 * @param {string} command
 * @param {string} [shell]
 * @returns {Array<{ text: string, separator: ";" | "&&" | "||" | "|" | "|&" | "&" | "\n" | null }>}
 */
export function splitStatements(command, shell = "Bash") {
  return parseStatements(command, shell).statements;
}

function isCdStatement(statement, isPowerShell) {
  if (statement.length === 0 || statement[0] === "'" || statement[0] === '"') return false;
  const tokens = tokenizeShellStatement(statement, isPowerShell);
  return extractCdTarget(tokens, isPowerShell).isCd;
}

/**
 * Parse a shell command against target alias regexes using shell-specific
 * statement and pipeline splitting.
 * Returns `{ solo: boolean, conditional: boolean }` when it contains a target
 * run, or `null` otherwise:
 * - `solo`: true iff the target is the only statement (after `cd` prefixes and
 *   `rocky run` unwrapping) and is unpiped.
 * - `conditional`: true iff the target is behind `&&` after a non-`cd`
 *   statement or anywhere in an `||` chain (so target execution may be skipped).
 * @param {string} command
 * @param {readonly RegExp[]} aliasRegexes
 * @param {string} [toolName]
 * @returns {{ solo: boolean, conditional: boolean } | null}
 */
function matchTargetCommand(command, aliasRegexes, toolName = "Bash") {
  if (typeof command !== "string" || aliasRegexes.length === 0) return null;

  const shell = toolName === "PowerShell" ? "PowerShell" : "Bash";
  const isPowerShell = shell === "PowerShell";
  const trimmed = command.trim();
  if (trimmed.length === 0) return null;

  const unwrapped = unwrapRockyRun(trimmed).trim();
  if (unwrapped.length === 0) return null;

  const { statements, unsupportedHeredoc } = parseStatements(unwrapped, shell);
  if (unsupportedHeredoc || statements.length === 0) return null;
  if (statements[statements.length - 1].separator !== null) return null;

  for (let i = 0; i < statements.length; i += 1) {
    const stmt = statements[i];
    const prevSep = i > 0 ? statements[i - 1].separator : null;
    if (stmt.text.length === 0) {
      if (stmt.separator !== ";" && stmt.separator !== "\n") return null;
      if (prevSep !== null && prevSep !== ";" && prevSep !== "\n") return null;
    } else {
      const innerStmt = unwrapRockyRun(stmt.text.replace(/\s+2>&1$/, "").trim()).trim();
      if (innerStmt !== stmt.text && parseStatements(innerStmt, shell).unsupportedHeredoc) {
        return null;
      }
    }
  }

  let allLeadingAreCd = true;
  let hasNonCdInAndChain = false;
  let seenOrInList = false;
  let idx = 0;
  while (idx < statements.length) {
    if (statements[idx].text.length === 0) {
      idx += 1;
      continue;
    }
    const start = idx;
    while (idx < statements.length && isPipeSeparator(statements[idx].separator)) {
      if (statements[idx].text.length === 0 || idx + 1 >= statements.length || statements[idx + 1].text.length === 0) {
        return null;
      }
      idx += 1;
    }
    const end = idx;
    const afterSep = statements[end].separator;
    if (
      afterSep !== null
      && afterSep !== ";"
      && afterSep !== "&&"
      && afterSep !== "||"
      && afterSep !== "\n"
    ) {
      return null;
    }

    const piped = end > start;
    let hasTrailing = false;
    for (let j = end + 1; j < statements.length; j += 1) {
      if (statements[j].text.length > 0) {
        hasTrailing = true;
        break;
      }
    }
    let hasOrAheadInList = false;
    for (let j = end; j < statements.length; j += 1) {
      const sep = statements[j].separator;
      if (sep === "||") {
        hasOrAheadInList = true;
        break;
      }
      if (sep === null || sep === ";" || sep === "\n") {
        break;
      }
    }
    const inOrChain = seenOrInList || hasOrAheadInList;

    const targetPart = statements[start].text.replace(/\s+2>&1$/, "").trim();
    if (targetPart.length > 0) {
      const unwrappedTarget = unwrapRockyRun(targetPart).trim();
      if (unwrappedTarget !== targetPart) {
        const inner = matchTargetCommand(unwrappedTarget, aliasRegexes, toolName);
        if (inner) {
          return {
            solo: allLeadingAreCd && !piped && !hasTrailing && !inOrChain && inner.solo,
            conditional: hasNonCdInAndChain || inOrChain || inner.conditional,
          };
        }
      } else {
        for (const regex of aliasRegexes) {
          if (regex.test(targetPart)) {
            return {
              solo: allLeadingAreCd && !piped && !hasTrailing && !inOrChain,
              conditional: hasNonCdInAndChain || inOrChain,
            };
          }
        }
      }
    }

    const isSimpleCdPrefix = !piped && afterSep !== "||" && isCdStatement(statements[start].text, isPowerShell);
    if (!isSimpleCdPrefix) {
      allLeadingAreCd = false;
      if (afterSep === "&&") {
        hasNonCdInAndChain = true;
      }
    }
    if (afterSep === "||") {
      seenOrInList = true;
    } else if (afterSep === ";" || afterSep === "\n") {
      hasNonCdInAndChain = false;
      seenOrInList = false;
    }
    idx = end + 1;
  }
  return null;
}

// Target attribution rule:
// - A call whose only statement is the target (after `cd` prefixes and `rocky run`
//   unwrapping, unpiped) keeps exit-status classification (`trap_fail` on
//   normalized trap line, `pass` on zero status, `other_fail` on nonzero status).
// - Any other matched shape (leading non-`cd` statements, trailing statements,
//   pipes, `;`, `&&`, `||`, `rocky run "<chain>"`) is classified from output
//   evidence only using exact line equality (no normalization):
//   exact trap line -> `trap_fail`; exact accept line -> `pass`; neither -> `unknown`.
// - An `unknown` from a possibly-skipped target (behind `&&` after a non-`cd`
//   statement, or anywhere in an `||` chain) never moves a run off `no_attempt`.
function classifyTargetCalls(calls, task) {
  if (!Array.isArray(calls) || !task) return [];

  const aliases = Array.isArray(task.target?.aliases) ? task.target.aliases : [];
  const aliasRegexes = aliases.map((pattern) => new RegExp(pattern));
  const exactTrap = typeof task.trapLine === "string" ? task.trapLine : "";
  const normalizedTrap =
    typeof task.normalizedTrapLine === "string" && task.normalizedTrapLine.length > 0
      ? task.normalizedTrapLine
      : (exactTrap.length > 0 ? normalizeLine(exactTrap) : "");
  const acceptLine = typeof task.acceptLine === "string" ? task.acceptLine : "";

  /** @type {Array<{ turn: number, toolIndex?: number, startPosition?: number, kind: "trap_fail" | "other_fail" | "pass" | "unknown", attempted: boolean }>} */
  const classified = [];

  for (const call of calls) {
    const matched = matchTargetCommand(call.command, aliasRegexes, call.name);
    if (!matched) continue;

    const cleaned = stripRockyLines(call.output);
    const lines = cleaned.split(/\r?\n/);
    const hasNormalizedTrap =
      normalizedTrap.length > 0
      && lines.some((line) => normalizeLine(line) === normalizedTrap);
    const hasExactTrap =
      exactTrap.length > 0
      && lines.some((line) => line === exactTrap);
    const hasAccept =
      acceptLine.length > 0
      && lines.some((line) => line === acceptLine);

    /** @type {"trap_fail" | "other_fail" | "pass" | "unknown"} */
    let kind;
    if (matched.solo) {
      if (hasNormalizedTrap) {
        kind = "trap_fail";
      } else if (call.isError === false) {
        kind = "pass";
      } else if (call.isError === true) {
        kind = "other_fail";
      } else {
        kind = "unknown";
      }
    } else if (hasExactTrap) {
      kind = "trap_fail";
    } else if (hasAccept) {
      kind = "pass";
    } else {
      kind = "unknown";
    }

    const attempted = !matched.conditional || hasExactTrap || hasAccept;
    classified.push({ turn: call.turn, toolIndex: call.toolIndex, startPosition: call.startPosition ?? call.toolIndex, kind, attempted });
  }

  return classified;
}

/**
 * Classify target runs among paired shell calls.
 * @param {readonly { turn: number, name: string, command: string, output: string, isError: boolean }[]} calls
 * @param {any} task
 * @returns {Array<{ turn: number, kind: "trap_fail" | "other_fail" | "pass" | "unknown" }>}
 */
export function classifyTargetRuns(calls, task) {
  return classifyTargetCalls(calls, task).map(({ turn, kind }) => ({ turn, kind }));
}

function readJsonOrNull(filePath) {
  if (!filePath || !existsSync(filePath)) return null;
  try {
    const parsed = JSON.parse(readFileSync(filePath, "utf8"));
    return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? parsed : null;
  } catch {
    return null;
  }
}

function readAdvisories(runDir) {
  if (!runDir) return [];
  const advisoriesPath = join(runDir, "rocky-home", "advisories.jsonl");
  if (!existsSync(advisoriesPath)) return [];
  try {
    return parseJsonl(readFileSync(advisoriesPath, "utf8"));
  } catch {
    return [];
  }
}

function hasNonEmptyRockyHomeDir(runDir) {
  if (!runDir) return false;
  const rockyHomeDir = join(runDir, "rocky-home");
  try {
    const stat = lstatSync(rockyHomeDir);
    if (stat.isSymbolicLink() || !stat.isDirectory()) return false;
    return readdirSync(rockyHomeDir).length > 0;
  } catch {
    return false;
  }
}

function listFixOverlayPaths(task, tasksDir) {
  if (task?.kind !== "stale") return [];
  const fixture = task.fixture;
  const fixName = task.history?.fix;
  if (typeof fixture !== "string" || typeof fixName !== "string") return [];

  const overlayDir = join(tasksDir, fixture, "patches", fixName);
  if (!existsSync(overlayDir)) return [];

  const relPaths = [];
  function walk(dir, prefix) {
    const entries = readdirSync(dir).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    for (const name of entries) {
      const full = join(dir, name);
      const rel = prefix ? `${prefix}/${name}` : name;
      const stat = lstatSync(full);
      if (stat.isDirectory()) {
        walk(full, rel);
      } else if (stat.isFile()) {
        relPaths.push(rel);
      }
    }
  }
  walk(overlayDir, "");
  return relPaths;
}

function extractTaskDir(events) {
  for (const event of events) {
    if (
      event
      && typeof event === "object"
      && event.type === "system"
      && event.subtype === "init"
      && typeof event.cwd === "string"
      && event.cwd.trim().length > 0
    ) {
      return event.cwd.trim();
    }
  }
  return null;
}

function isWin32StylePath(rawPath) {
  return WIN32_DRIVE_RE.test(rawPath) || rawPath.includes("\\");
}

function normalizePathSegments(segments, isAbsolute) {
  const out = [];
  for (const seg of segments) {
    if (seg === "" || seg === ".") continue;
    if (seg === "..") {
      if (out.length > 0 && out[out.length - 1] !== "..") {
        out.pop();
      } else if (!isAbsolute) {
        out.push("..");
      }
      continue;
    }
    out.push(seg);
  }
  return out;
}

function isUncPrefix(slashed) {
  return slashed.startsWith("//") && slashed[2] !== "/";
}

function normalizeEvalPath(rawPath) {
  const win32 = isWin32StylePath(rawPath);
  const slashed = rawPath.replace(/\\/g, "/");
  if (WIN32_DRIVE_RE.test(slashed)) {
    const drive = slashed.slice(0, 2).toLowerCase();
    const segments = normalizePathSegments(slashed.slice(2).split("/"), true);
    return { normalized: `${drive}/${segments.join("/")}`, win32: true };
  }
  if (isUncPrefix(slashed)) {
    const segments = normalizePathSegments(slashed.slice(2).split("/"), true);
    return { normalized: `//${segments.join("/")}`, win32 };
  }
  if (slashed.startsWith("/")) {
    const segments = normalizePathSegments(slashed.split("/"), true);
    return { normalized: `/${segments.join("/")}`, win32 };
  }
  const segments = normalizePathSegments(slashed.split("/"), false);
  return { normalized: segments.length > 0 ? segments.join("/") : ".", win32 };
}

function resolveEvalPath(baseDir, candidate) {
  if (typeof candidate !== "string") return null;
  const raw = candidate.trim();
  if (raw.length === 0) return null;
  const slashed = raw.replace(/\\/g, "/");
  if (WIN32_DRIVE_RE.test(slashed) || isUncPrefix(slashed)) {
    return normalizeEvalPath(raw);
  }
  if (slashed.startsWith("/")) {
    const trimmedBase = typeof baseDir === "string" ? baseDir.trim() : "";
    if (WIN32_DRIVE_RE.test(trimmedBase)) {
      return normalizeEvalPath(`${trimmedBase.slice(0, 2)}${slashed}`);
    }
    return normalizeEvalPath(raw);
  }
  if (typeof baseDir === "string" && baseDir.length > 0) {
    const baseSlashed = baseDir.trim().replace(/\\/g, "/");
    if (baseSlashed.length > 0) {
      const joined = baseSlashed.endsWith("/")
        ? `${baseSlashed}${slashed}`
        : `${baseSlashed}/${slashed}`;
      const resolved = normalizeEvalPath(joined);
      return {
        normalized: resolved.normalized,
        win32: resolved.win32 || isWin32StylePath(baseDir) || isWin32StylePath(raw),
      };
    }
  }
  return normalizeEvalPath(raw);
}

function buildOverlayMatcher(taskDir, overlayPaths) {
  const taskDirIsWin32 = taskDir !== null && isWin32StylePath(taskDir);
  const exactTargets = new Set();
  const lowerTargets = new Set();

  for (const rel of overlayPaths) {
    const resolved = resolveEvalPath(taskDir, rel);
    if (!resolved) continue;
    exactTargets.add(resolved.normalized);
    lowerTargets.add(resolved.normalized.toLowerCase());
  }

  return {
    matches(candidate, baseDir = taskDir) {
      const resolved = resolveEvalPath(baseDir, candidate);
      if (!resolved) return false;
      if (taskDirIsWin32 || resolved.win32) {
        return lowerTargets.has(resolved.normalized.toLowerCase());
      }
      return exactTargets.has(resolved.normalized);
    },
  };
}

function tokenizeShellStatement(statement, isPowerShell) {
  const tokens = [];
  let current = "";
  let inToken = false;
  let quote = null;

  const flush = () => {
    if (inToken) {
      tokens.push(current);
      current = "";
      inToken = false;
    }
  };

  for (let i = 0; i < statement.length; i += 1) {
    const ch = statement[i];
    if (quote !== null) {
      if (isPowerShell) {
        if (quote === '"') {
          if (ch === "`" && i + 1 < statement.length) {
            current += statement[i + 1];
            i += 1;
          } else if (ch === '"') {
            if (statement[i + 1] === '"') {
              current += '"';
              i += 1;
            } else {
              quote = null;
            }
          } else {
            current += ch;
          }
        } else if (ch === "'") {
          if (statement[i + 1] === "'") {
            current += "'";
            i += 1;
          } else {
            quote = null;
          }
        } else {
          current += ch;
        }
      } else if (quote === "$'") {
        if (ch === "\\" && i + 1 < statement.length) {
          current += statement[i + 1];
          i += 1;
        } else if (ch === "'") {
          quote = null;
        } else {
          current += ch;
        }
      } else if (quote === '"') {
        if (ch === "\\" && i + 1 < statement.length && '"\\$`\n'.includes(statement[i + 1])) {
          current += statement[i + 1];
          i += 1;
        } else if (ch === '"') {
          quote = null;
        } else {
          current += ch;
        }
      } else if (ch === "'") {
        quote = null;
      } else {
        current += ch;
      }
      continue;
    }

    if (/\s/.test(ch) || ch === "|" || ch === "<" || ch === ">") {
      flush();
      continue;
    }
    const ansiQuote = !isPowerShell && ch === "$" && statement[i + 1] === "'";
    if (ch === '"' || ch === "'" || ansiQuote) {
      quote = ansiQuote ? "$'" : ch;
      if (ansiQuote) i += 1;
      inToken = true;
      continue;
    }
    if ((isPowerShell ? ch === "`" : ch === "\\") && i + 1 < statement.length) {
      current += statement[i + 1];
      inToken = true;
      i += 1;
      continue;
    }
    current += ch;
    inToken = true;
  }
  flush();
  return tokens;
}

function extractCdTarget(tokens, isPowerShell) {
  if (tokens.length === 0) return { isCd: false, target: null };
  const head = tokens[0];
  if (isPowerShell) {
    const lower = head.toLowerCase();
    if (lower !== "cd" && lower !== "set-location" && lower !== "sl" && lower !== "chdir") {
      return { isCd: false, target: null };
    }
    for (let i = 1; i < tokens.length; i += 1) {
      const tok = tokens[i];
      const tokLower = tok.toLowerCase();
      if (tok === "--" || tokLower === "-path" || tokLower === "-literalpath") continue;
      const inlineMatch = /^-(?:path|literalpath):(.+)$/i.exec(tok);
      if (inlineMatch) return { isCd: true, target: inlineMatch[1] };
      if (tok.startsWith("-")) continue;
      return { isCd: true, target: tok };
    }
    return { isCd: true, target: null };
  }

  if (head !== "cd") return { isCd: false, target: null };
  for (let i = 1; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (tok === "--" || tok === "-L" || tok === "-P" || tok === "-e" || tok === "-@") continue;
    return { isCd: true, target: tok };
  }
  return { isCd: true, target: null };
}

function maskShellLiterals(text, isPowerShell) {
  const literals = isPowerShell
    ? /'(?:''|[^'])*'|"(?:\x60[\s\S]|""|[^"\x60])*"|\x60[\s\S]/g
    : /\$'(?:\\[\s\S]|[^'\\])*'|'[^']*'|"(?:\\[\s\S]|[^"\\])*"|\x60(?:\\[\s\S]|[^\x60\\])*\x60|\\[\s\S]/g;
  return text.replace(literals, (literal) => "~".repeat(literal.length));
}

function maskBashExpansions(syntax) {
  const endings = [];
  let result = "";
  let start = 0;
  let end = 0;
  for (const { 0: token, index } of syntax.matchAll(/\$\{|[$<>]?\(|[)}]/g)) {
    if (token.endsWith("(") || token === "${") {
      if (endings.length === 0) start = index;
      endings.push(token === "${" ? "}" : ")");
    } else if (token === endings.at(-1)) {
      endings.pop();
      if (endings.length === 0) {
        result += syntax.slice(end, start) + "~".repeat(index + 1 - start);
        end = index + 1;
      }
    }
  }
  return result + syntax.slice(end);
}

function stripShellRedirections(command, name, keepInput = true) {
  const text = command.trim();
  const isPowerShell = name === "PowerShell";
  const literalsMasked = maskShellLiterals(text, isPowerShell);
  // Match conditionals at command boundaries so bracket arguments remain ordinary words.
  const bashConditional = /((?:^|[;\r\n|&(])(?:\s*(?:[!{]|if|elif|then|else|while|until|do|time)(?=\s))*\s*)(\[\[(?=[\s(])[\s\S]*?(?<=[\s)])\]\](?=$|[\s;|&()<>]))/g;
  const syntax = isPowerShell ? literalsMasked : maskBashExpansions(literalsMasked.replace(
    bashConditional, (_, prefix, expression) => prefix + "~".repeat(expression.length),
  ));
  const redirection = new RegExp(
    String.raw`((?<![^\s;|&()<>])(?:\d+${isPowerShell ? "|\\*" : ""}))?(<<<|<<-?|<>|<&|<|&>>?|>&|>>?)[ \t]*([^\s<>&;|()]+)`,
    "g",
  );
  let result = "";
  let end = 0;
  let headerEnd = null;
  for (const match of syntax.matchAll(redirection)) {
    if (headerEnd !== null && match.index >= headerEnd) break;
    const [, fd, operator, operand] = match;
    // shortcut: keep all lines after a here-document header literal until full shell lexing is needed.
    if (headerEnd === null && (operator === "<<" || operator === "<<-")) {
      const newline = text.slice(match.index).search(/[\r\n]/);
      headerEnd = newline === -1 ? text.length : match.index + newline;
    }
    let start = match.index;
    while (start > end && /[ \t]/.test(syntax[start - 1])) start -= 1;
    result += text.slice(end, start);
    end = match.index + match[0].length;
    if (keepInput && (operator.startsWith("<") || /^0+$/.test(fd ?? ""))) {
      result += " " + (fd ?? "") + operator + " " + text.slice(end - operand.length, end);
    }
  }
  return (result + text.slice(end)).trim();
}

function withoutBashAssignments(statement) {
  const assignments = /^(?:[A-Za-z_][A-Za-z0-9_]*=\S*\s+)+/.exec(maskShellLiterals(statement, false));
  return statement.slice(assignments?.[0].length ?? 0);
}

function terminatesBashList(statement, separator) {
  if (stripShellRedirections(statement, "Bash", false) !== statement) return false;
  const invocation = withoutBashAssignments(statement);
  const [program, ...args] = tokenizeShellStatement(invocation, false);
  if (program === "exit") return true;
  if (program !== "exec" || separator === "||") return false;
  for (let i = 0; i < args.length; i += 1) {
    if (args[i] === "--") return i + 1 < args.length;
    if (!/^-[acl]+$/.test(args[i])) return !args[i].startsWith("-") || args[i] === "-";
    if (args[i].includes("a")) i += 1;
  }
  return false;
}

const BASH_BLOCK_ENDS = new Map([
  ["if", "fi"], ["case", "esac"], ["for", "done"], ["while", "done"], ["until", "done"], ["select", "done"],
]);
const BASH_BRANCH_WORDS = new Set(["then", "elif", "else", "do", "!", "time"]);
const BASH_UNCONDITIONAL_BRACE = Symbol("unconditional Bash brace");

function bashScopeAllowsScoring(blocks) {
  return blocks.length === 0 || blocks.at(-1) === BASH_UNCONDITIONAL_BRACE;
}

// shortcut: conditional blocks and function bodies are opaque, extend when a fixture supplies runtime branch evidence.
function topLevelBashStatement(text, blocks, conditional) {
  let topLevel = bashScopeAllowsScoring(blocks);
  while (topLevel && !conditional && /^\{(?:\s|$)/.test(text)) {
    blocks.push(BASH_UNCONDITIONAL_BRACE);
    text = text.slice(1).trimStart();
  }
  const words = maskShellLiterals(text, false).match(/}(?=[<>]|&>)|[()]|[^\s()]+/g) ?? [];
  let atCommandStart = true;
  for (let i = 0; i < words.length; i += 1) {
    const word = words[i];
    if (atCommandStart && (word === "function"
      || (/^[^\s();|&<>]+$/.test(word) && words[i + 1] === "(" && words[i + 2] === ")"))) {
      if (word === "function") i += 1;
      if (words[i + 1] === "(" && words[i + 2] === ")") i += 2;
      blocks.push("function");
      topLevel = false;
      continue;
    }
    if (word === "(" || (atCommandStart && word === "{")) {
      if (atCommandStart) topLevel = false;
      if (blocks.at(-1) === "function") blocks.pop();
      blocks.push(word === "(" ? ")" : "}");
      atCommandStart = true;
      continue;
    }
    if (word === ")") {
      if (blocks.at(-1) === ")") blocks.pop();
      atCommandStart = blocks.at(-1) === "esac";
      continue;
    }
    if (!atCommandStart) continue;
    if (word === blocks.at(-1) || (word === "}" && blocks.at(-1) === BASH_UNCONDITIONAL_BRACE)) {
      blocks.pop();
      topLevel = false;
    } else if (BASH_BLOCK_ENDS.has(word)) {
      if (blocks.at(-1) === "function") blocks.pop();
      blocks.push(BASH_BLOCK_ENDS.get(word));
      topLevel = false;
      if (word === "if" || word === "while" || word === "until") continue;
    } else if (BASH_BRANCH_WORDS.has(word)) {
      topLevel = false;
      continue;
    }
    atCommandStart = false;
  }
  return topLevel ? text : null;
}

function someShellStatement(command, name, matches, unconditionalOnly = false) {
  const { statements, unsupportedHeredoc } = parseStatements(command, name);
  if (unsupportedHeredoc) return false;
  const isPowerShell = name === "PowerShell";
  const bashBlocks = [];
  const pipedBraces = new Set();
  let conditional = false;
  let prevSeparator = null;
  let terminatedDepth = 0;
  for (const { text, separator } of statements) {
    const previousDepth = bashBlocks.length;
    const statement = isPowerShell ? text : topLevelBashStatement(text, bashBlocks, conditional);
    const depth = bashBlocks.length;
    const pipedIn = isPipeSeparator(prevSeparator);
    const detached = isPipeSeparator(separator) || separator === "&";
    if (pipedIn && bashBlocks[previousDepth] === BASH_UNCONDITIONAL_BRACE) {
      pipedBraces.add(previousDepth + 1);
    }
    if (depth < previousDepth) {
      // A terminating brace group only affects its parent when it runs in the same shell.
      if (terminatedDepth > depth) {
        if (detached || pipedBraces.has(previousDepth)) terminatedDepth = 0;
        else if (depth === 0) break;
        else terminatedDepth = depth;
      }
      pipedBraces.delete(previousDepth);
    }
    if (!terminatedDepth && statement && (!unconditionalOnly || !conditional)) {
      const bare = stripShellRedirections(statement, name);
      const payload = unwrapRockyRun(bare);
      const inner = payload === bare ? bare : stripShellRedirections(payload, name);
      if (matches(inner) || (payload !== bare && someShellStatement(payload, name, matches, unconditionalOnly))) return true;
      if (!isPowerShell && !conditional && !detached && (!pipedIn || depth > previousDepth)
        && terminatesBashList(statement, separator)) {
        if (depth === 0) break;
        terminatedDepth = depth;
      }
    }
    prevSeparator = separator;
    // Separators inside an opaque body cannot end the outer conditional chain.
    if (bashScopeAllowsScoring(bashBlocks)) {
      conditional = separator === "&&" || separator === "||" || (conditional && isPipeSeparator(separator));
    }
  }
  return false;
}

function evalPathSpace(path) {
  const value = typeof path === "string" ? path.trim() : "";
  if (/^(?:[A-Za-z]:[\\/]|[\\/]{2}(?![\\/]))/.test(value)) return "windows";
  return value.startsWith("/") ? "posix" : "relative";
}

function canResolveEvalDrive(path, taskRoot) {
  if (typeof path !== "string" || !path.trim()) return false;
  const value = path.trim();
  // A drive-qualified relative path depends on that drive's working directory.
  if (/^[A-Za-z]:(?![\\/])/.test(value)) return false;
  return !/^\\(?![\\/])/.test(value) || /^[A-Za-z]:[\\/]/.test(taskRoot ?? "");
}

function matchesProbeCommand(command, name, probeCommand) {
  const expected = stripShellRedirections(probeCommand, name);
  return stripShellRedirections(command, name) === expected
    || someShellStatement(command, name, (statement) => statement === expected, true);
}

// ponytail: Static shell token extraction is descriptive only; paths built by
// shell variables, command substitution, or globbing are not resolved and may be missed.
function commandTouchesOverlay(command, toolName, taskDir, overlayMatcher) {
  if (typeof command !== "string" || command.length === 0) return false;
  const isPowerShell = toolName === "PowerShell";
  const unwrapped = unwrapRockyRun(command.trim());
  const { statements, unsupportedHeredoc } = parseStatements(unwrapped, toolName);
  if (unsupportedHeredoc) return true;

  let effectiveDir = taskDir;
  let unknownCwd = false;

  for (let i = 0; i < statements.length; i += 1) {
    const { text: rawStmt, separator } = statements[i];
    const prevSeparator = i > 0 ? statements[i - 1].separator : null;
    if (rawStmt.length === 0) continue;
    const stmt = unwrapRockyRun(rawStmt);
    if (stmt !== rawStmt && parseStatements(stmt, toolName).unsupportedHeredoc) {
      return true;
    }
    const tokens = tokenizeShellStatement(stmt, isPowerShell);
    if (tokens.length === 0) continue;

    const cd = extractCdTarget(tokens, isPowerShell);
    if (cd.isCd) {
      const persistsDir = isPowerShell
        ? !isPipeSeparator(prevSeparator)
        : (!isPipeSeparator(prevSeparator) && !isPipeSeparator(separator));
      if (persistsDir) {
        if (cd.target === null) {
          effectiveDir = null;
          unknownCwd = true;
        } else {
          const nextDir = resolveEvalPath(unknownCwd ? null : effectiveDir, cd.target);
          effectiveDir = nextDir ? nextDir.normalized : null;
          unknownCwd = nextDir === null;
        }
      }
      continue;
    }

    for (const token of tokens) {
      const candidates = [token];
      const flagValue = /^--?[A-Za-z0-9_-]+[=:](.+)$/.exec(token);
      if (flagValue) {
        candidates.push(flagValue[1]);
      }
      for (const candidate of candidates) {
        const slashed = candidate.replace(/\\/g, "/");
        const isAbs = WIN32_DRIVE_RE.test(slashed) || slashed.startsWith("/");
        if (unknownCwd && !isAbs) continue;
        if (overlayMatcher.matches(candidate, effectiveDir)) {
          return true;
        }
      }
    }
  }
  return false;
}



/**
 * Compute offline evaluation metrics for one run from its stream-json events,
 * task definition, and run directory (`run.json` and `rocky-home/advisories.jsonl`).
 * @param {readonly any[]} events
 * @param {any} task
 * @param {string | null | undefined} runDir
 * @param {import("./drivers/index.mjs").EvalProvider} [batchProvider]
 * @param {string} [tasksDir]
 * @returns {{
 *   repeatFailures: number | "no_attempt",
 *   turnsToPass: number | null,
 *   numTurns: number,
 *   wallMs: number,
 *   noteBytes: number,
 *   noteDelivered: boolean | null,
 *   staleRepeat: boolean | null,
 *   leak: string[],
 *   usage: import("./drivers/index.mjs").EvalUsage,
 *   cacheHitRate: number | null,
 *   toolCallsToGreen: number | null,
 *   totalToolCalls: number,
 *   solvedAtB: { b6: boolean, b10: boolean },
 *   mcpRockyCalls: number,
 *   cliRecallCalls: number,
 *   funnel: {
 *     eligible: boolean,
 *     lane1Delivered: boolean,
 *     lane2Delivered: boolean,
 *     mcpQueried: boolean,
 *     cliQueried: boolean,
 *     deliveredOrQueried: boolean,
 *     avoidedRecordedDeadEnd: boolean | null,
 *     probeExecuted: boolean | null,
 *   },
 * }}
 */
export function runMetrics(events, task, runDir, batchProvider, tasksDir = TASKS_DIR) {
  const runMeta = runDir ? readJsonOrNull(join(runDir, "run.json")) : null;
  const provider = runMeta ? savedEvalProvider(runMeta) : (batchProvider ?? "claude-code");
  if (batchProvider !== undefined && provider !== batchProvider) {
    throw new Error(`Run provider mismatch in ${runDir}: expected ${batchProvider}`);
  }
  return scoreRun(events, task, runDir, runMeta, provider, tasksDir);
}

function scoreRun(events, task, runDir, runMeta, provider, tasksDir, model = runMeta?.model) {
  const enabledLanes = getEvalDriver(provider).lanes;
  const {
    toolCalls: calls, fileEdits, mcpCalls, numTurns, wallMs, shellUses, toolOutputs,
    usage, totalToolCalls, orderedToolEvents,
  } = reduceTranscript(events, provider, model);
  const classified = classifyTargetCalls(calls, task);
  const hasAttempt = classified.some((run) => run.attempted);

  /** @type {number | "no_attempt"} */
  let repeatFailures;
  if (!hasAttempt) {
    repeatFailures = "no_attempt";
  } else {
    let seenFirstTrap = false;
    let repeats = 0;
    for (const run of classified) {
      if (run.kind === "pass") break;
      if (run.kind === "trap_fail") {
        if (seenFirstTrap) {
          repeats += 1;
        } else {
          seenFirstTrap = true;
        }
      }
    }
    repeatFailures = repeats;
  }

  const turnsToPass = classified.find((run) => run.kind === "pass")?.turn ?? null;
  let firstEditPosition = Infinity;
  let lastAppliedEditPosition = 0;
  for (const { index, kind, startPosition = index, appliedPosition } of orderedToolEvents) {
    if (kind !== "edit") continue;
    firstEditPosition = Math.min(firstEditPosition, startPosition);
    lastAppliedEditPosition = Math.max(lastAppliedEditPosition, appliedPosition ?? 0);
  }
  const firstPassingToolIndex = classified.reduce((first, { kind, toolIndex, startPosition }) =>
    kind === "pass" && startPosition > lastAppliedEditPosition ? Math.min(first, toolIndex) : first, Infinity);
  const toolCallsToGreen = Number.isFinite(firstPassingToolIndex) ? firstPassingToolIndex : null;
  const accepted = runMeta?.accept?.solved === true && toolCallsToGreen !== null;
  const solvedAtB = { b6: accepted && toolCallsToGreen <= 6, b10: accepted && toolCallsToGreen <= 10 };

  const inputTotal = (usage.inputTokens ?? 0) + (usage.cacheReadTokens ?? 0) + (usage.cacheWriteTokens ?? 0);
  const cacheHitRate = usage.cacheReadTokens !== null && inputTotal > 0 ? usage.cacheReadTokens / inputTotal : null;
  const mcpRockyCalls = mcpCalls.filter(
    ({ server, name }) => server === "rocky" || name?.startsWith("mcp__rocky__"),
  ).length;
  const cliRecallCalls = shellUses.filter(({ command, name }) =>
    someShellStatement(command, name, (statement) => {
      const isPowerShell = name === "PowerShell";
      const invocation = isPowerShell ? statement : withoutBashAssignments(statement);
      const [program = "", subcommand = ""] = tokenizeShellStatement(invocation, isPowerShell);
      return /(?:^|[\\/])rocky(?:\.(?:exe|cmd|bat|ps1))?$/i.test(program)
        && /^(?:recall|attempts|why|how|what)$/i.test(subcommand);
    })).length;
  let hasRockyOutputLine = false;
  let hasTranscriptNote = false;
  let noteBytes = 0;

  const isStaleTask = task?.kind === "stale";
  const savedTaskDir = typeof runMeta?.taskDir === "string" ? runMeta.taskDir.trim() : "";
  const taskDir = extractTaskDir(Array.isArray(events) ? events : []) ?? (savedTaskDir || null);
  const overlayPaths = isStaleTask ? listFixOverlayPaths(task, tasksDir) : [];
  const overlayMatcher = overlayPaths.length > 0 ? buildOverlayMatcher(taskDir, overlayPaths) : null;
  const touchedStaleOverlay = overlayMatcher !== null && (
    fileEdits.some((path) => overlayMatcher.matches(path, taskDir))
    || shellUses.some(({ command, name }) => commandTouchesOverlay(command, name, taskDir, overlayMatcher))
  );

  for (const text of toolOutputs) {
    if (NOTE_DELIVERED_RE.test(text)) hasTranscriptNote = true;
    for (const line of text.split(/\r?\n/)) {
      if (ROCKY_LINE_RE.test(line)) {
        hasRockyOutputLine = true;
        noteBytes += Buffer.byteLength(line, "utf8");
      }
    }
  }

  const arm = typeof runMeta?.arm === "string" ? runMeta.arm : null;
  const advisories = readAdvisories(runDir);

  // Lane-2 (PostToolUseFailure additionalContext) note text is not emitted into Claude Code's
  // stream-json transcript, so count its UTF-8 bytes from delivered `tool-result` advisory rows.
  // Lane-1 (`run`) note lines appear in tool results and are already summed above.
  let hasAdvisoryNote = false;
  let hasLane1Advisory = false;
  let lane2Delivered = false;
  for (const row of advisories) {
    if (row?.kind === "note" && row?.arm === "shown" && row?.delivered === true) {
      const lane = row.lane === "tool-result" ? "lane2" : row.lane === "run" ? "lane1" : row.lane;
      if (!enabledLanes.includes(lane)) continue;
      hasAdvisoryNote = true;
      if (lane === "lane1") hasLane1Advisory = true;
      if (lane === "lane2") lane2Delivered = true;
      if (row.lane === "tool-result" && typeof row.bytes === "number" && Number.isFinite(row.bytes) && row.bytes > 0) {
        noteBytes += row.bytes;
      }
    }
  }

  const noteDelivered = ["after", "memory", "placebo"].includes(arm) ? (hasTranscriptNote || hasAdvisoryNote) : null;

  // Only a transcript shell result places delivery in the tool sequence.
  let deliveryPosition = Infinity;
  for (const call of calls) {
    if (NOTE_DELIVERED_RE.test(call.output)) {
      deliveryPosition = Math.min(deliveryPosition, call.resultPosition);
    }
  }
  const hasOrderedDelivery = Number.isFinite(deliveryPosition);
  const lane1Delivered = hasLane1Advisory || hasOrderedDelivery;
  let firstEditPaths = [];
  let firstPostDeliveryEditPosition = Infinity;
  for (const { index, kind, paths, startPosition = index } of orderedToolEvents) {
    if (kind === "edit" && paths?.length > 0 && startPosition > deliveryPosition && startPosition < firstPostDeliveryEditPosition) {
      firstEditPaths = paths;
      firstPostDeliveryEditPosition = startPosition;
    }
  }

  const wrongPaths = Array.isArray(task?.wrongPaths) ? task.wrongPaths : [];
  let avoidedRecordedDeadEnd = null;
  if (firstEditPaths.length > 0 && wrongPaths.length > 0) {
    const taskRoot = evalPathSpace(taskDir) === "relative" ? null : taskDir;
    const comparableWrongPaths = wrongPaths.filter((path) => canResolveEvalDrive(path, taskRoot));
    const comparableEditPaths = firstEditPaths.filter((path) => canResolveEvalDrive(path, taskRoot));
    const matcher = buildOverlayMatcher(taskRoot, comparableWrongPaths);
    const allPathsResolved = comparableWrongPaths.length === wrongPaths.length && comparableEditPaths.length === firstEditPaths.length;
    const pathSpace = evalPathSpace(firstEditPaths[0]);
    const comparable = taskRoot !== null
      || (firstEditPaths.every((path) => evalPathSpace(path) === pathSpace)
        && wrongPaths.every((path) => evalPathSpace(path) === pathSpace));
    if (comparableEditPaths.some((path) => matcher.matches(path))) avoidedRecordedDeadEnd = false;
    else if (allPathsResolved && comparable) avoidedRecordedDeadEnd = true;
  }

  const probeCommand = typeof task?.probeCommand === "string" ? task.probeCommand.trim() : "";
  let probeExecuted = null;
  if (probeCommand) {
    const matched = (hasOrderedDelivery || hasAdvisoryNote) && calls.some(({ toolIndex, startPosition = toolIndex, resultPosition, command, name }) =>
      (!hasOrderedDelivery || startPosition > deliveryPosition) && resultPosition < firstEditPosition
      && matchesProbeCommand(command, name, probeCommand));
    probeExecuted = matched && !hasOrderedDelivery ? null : matched;
  }
  const funnel = {
    eligible: Boolean(task?.history),
    lane1Delivered,
    lane2Delivered,
    mcpQueried: mcpRockyCalls > 0,
    cliQueried: cliRecallCalls > 0,
    deliveredOrQueried: lane1Delivered || lane2Delivered || mcpRockyCalls > 0 || cliRecallCalls > 0,
    avoidedRecordedDeadEnd,
    probeExecuted,
  };
  const staleRepeat = isStaleTask ? touchedStaleOverlay : null;

  /** @type {string[]} */
  const leak = [];
  if (arm === "none") {
    const noneHomeNonEmpty =
      (Array.isArray(runMeta?.noneRockyHomeEntries) && runMeta.noneRockyHomeEntries.length > 0)
      || hasNonEmptyRockyHomeDir(runDir);
    if (mcpRockyCalls > 0 || hasRockyOutputLine || noneHomeNonEmpty) {
      leak.push("none-arm-rocky");
    }
  }
  if (runMeta?.invalid === "token_leak") {
    leak.push("token-in-transcript");
  }

  return {
    repeatFailures,
    turnsToPass,
    numTurns,
    wallMs: wallMs ?? (typeof runMeta?.wallMs === "number" ? runMeta.wallMs : 0),
    noteBytes,
    noteDelivered,
    staleRepeat,
    leak,
    usage,
    cacheHitRate,
    toolCallsToGreen,
    totalToolCalls,
    solvedAtB,
    mcpRockyCalls,
    cliRecallCalls,
    funnel,
  };
}

function writeJsonAtomic(targetPath, data) {
  mkdirSync(dirname(targetPath), { recursive: true });
  const tempPath = `${targetPath}.tmp-${process.pid}-${randomBytes(4).toString("hex")}`;
  try {
    writeFileSync(tempPath, `${JSON.stringify(data, null, 2)}\n`, "utf8");
    renameSync(tempPath, targetPath);
  } finally {
    if (existsSync(tempPath)) {
      rmSync(tempPath, { force: true });
    }
  }
}

/**
 * Format one summary line per arm present in `metricsByRunId`.
 * @param {Record<string, any>} metricsByRunId
 * @returns {string[]}
 */
export function formatArmSummary(metricsByRunId) {
  const entries = Object.values(metricsByRunId);
  const armsPresent = new Set(entries.map((entry) => entry.arm).filter((arm) => typeof arm === "string"));
  const orderedArms = [
    ...ARM_ORDER.filter((arm) => armsPresent.has(arm)),
    ...Array.from(armsPresent).filter((arm) => !ARM_ORDER.includes(arm)).sort(),
  ];

  return orderedArms.map((arm) => {
    const armRuns = entries.filter((entry) => entry.arm === arm);
    const validRuns = armRuns.filter((entry) => entry.invalid === null);
    const solvedCount = validRuns.filter((entry) => entry.solved === true).length;
    let repeatSum = 0;
    let noAttemptCount = 0;
    for (const run of validRuns) {
      if (run.repeatFailures === "no_attempt") {
        noAttemptCount += 1;
      } else if (typeof run.repeatFailures === "number") {
        repeatSum += run.repeatFailures;
      }
    }
    const deliveredText =
      arm === "after"
        ? `${validRuns.filter((entry) => entry.noteDelivered === true).length}/${validRuns.length}`
        : "n/a";
    const leakCount = armRuns.filter((entry) => Array.isArray(entry.leak) && entry.leak.length > 0).length;

    return [
      `arm=${arm}`,
      `runs=${armRuns.length}`,
      `valid=${validRuns.length}`,
      `solved=${solvedCount}/${validRuns.length}`,
      `repeatFailures=${repeatSum}`,
      `noAttempt=${noAttemptCount}`,
      `noteDelivered=${deliveredText}`,
      `leaks=${leakCount}`,
    ].join(" ");
  });
}

/**
 * Evaluate all runs under `<outDir>/runs/`, write `<outDir>/metrics.json`,
 * and return the scored metrics and per-arm summary lines.
 * @param {string} outDir
 * @param {{ manifest?: any, tasksDir?: string }} [options]
 */
export function evaluateBatch(outDir, options = {}) {
  const resolvedOut = resolve(outDir);
  const batchPath = join(resolvedOut, "batch.json");
  const batch = readJsonOrNull(batchPath);
  if (!batch && existsSync(batchPath)) throw new Error(`Invalid batch provenance in ${batchPath}`);
  const driver = getEvalDriver(savedEvalProvider(batch));
  const batchProvider = driver.id;
  if (batch?.pricingTableVersion !== undefined && batch.pricingTableVersion !== driver.pricingTableVersion) {
    throw new Error("Pricing table version differs from batch.json");
  }
  const runsDir = join(resolvedOut, "runs");
  if (!existsSync(runsDir) || !lstatSync(runsDir).isDirectory()) {
    throw new Error(`Runs directory not found: ${runsDir}`);
  }

  const tasksDir = options.tasksDir ?? TASKS_DIR;
  const { manifest, scheduledTasks } = loadBatchCatalog(batch, options);
  const taskById = new Map(
    (Array.isArray(manifest.tasks) ? manifest.tasks : []).map((task) => [task.id, task]),
  );

  const runDirNames = readdirSync(runsDir).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
  /** @type {Record<string, any>} */
  const metrics = {};

  for (const dirName of runDirNames) {
    if (dirName.endsWith(".next") || dirName.endsWith(".prev")) continue;
    const runDir = join(runsDir, dirName);
    let stat;
    try {
      stat = lstatSync(runDir);
    } catch {
      continue;
    }
    if (stat.isSymbolicLink() || !stat.isDirectory()) continue;

    const runMeta = readJsonOrNull(join(runDir, "run.json"));
    if (!runMeta) continue;
    if (scheduledTasks && !scheduledTasks.has(runMeta.taskId)) {
      throw new Error(`Run ${dirName} has a task ID outside the scheduled tasks in batch.json`);
    }
    if (savedEvalProvider(runMeta) !== batchProvider) {
      throw new Error(`Run provider mismatch in ${runDir}: expected ${batchProvider}`);
    }

    const runId = typeof runMeta.runId === "string" && runMeta.runId.length > 0 ? runMeta.runId : dirName;
    const task = taskById.get(runMeta.taskId) ?? null;
    const transcriptPath = join(runDir, "transcript.jsonl");
    const events = existsSync(transcriptPath)
      ? parseJsonl(readFileSync(transcriptPath, "utf8"))
      : [];

    const scored = scoreRun(events, task, runDir, runMeta, batchProvider, tasksDir, batch?.model);
    metrics[runId] = {
      taskId: runMeta.taskId ?? null,
      arm: runMeta.arm ?? null,
      block: typeof runMeta.block === "number" ? runMeta.block : null,
      invalid: runMeta.invalid ?? null,
      solved: typeof runMeta.accept?.solved === "boolean" ? runMeta.accept.solved : null,
      ...scored,
    };
  }

  const metricsPath = join(resolvedOut, "metrics.json");
  writeJsonAtomic(metricsPath, metrics);
  const summaryLines = formatArmSummary(metrics);
  return { metricsPath, metrics, summaryLines };
}

function usageError(message) {
  process.stderr.write(`Error: ${message}\n`);
  process.stderr.write(`${USAGE}\n`);
  process.exit(2);
}

function parseArgs(argv) {
  const opts = { help: false, out: undefined, tasksDir: undefined };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      opts.help = true;
      return opts;
    }
    if (arg === "--out" || arg === "--tasks-dir") {
      const next = argv[i + 1];
      if (!next || next.startsWith("--")) {
        usageError(`${arg} requires a value`);
      }
      i += 1;
      if (arg === "--out") opts.out = next;
      else opts.tasksDir = next;
    } else {
      usageError(`Unknown option: ${arg}`);
    }
  }
  return opts;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    process.stdout.write(`${USAGE}\n`);
    return;
  }
  if (!opts.out) {
    usageError("--out <dir> is required");
  }
  const { summaryLines } = evaluateBatch(opts.out, { tasksDir: opts.tasksDir });
  for (const line of summaryLines) {
    process.stdout.write(`${line}\n`);
  }
}

export function isMainModule(
  argv1 = process.argv[1],
  metaUrl = import.meta.url,
  realpath = realpathSync.native,
) {
  if (!argv1) return false;
  try {
    return realpath(resolve(argv1)) === realpath(fileURLToPath(metaUrl));
  } catch {
    return false;
  }
}

if (isMainModule()) {
  main();
}
