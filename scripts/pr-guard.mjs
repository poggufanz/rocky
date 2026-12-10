#!/usr/bin/env node
import { spawnSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const OVERRIDE_LABEL = "allow-guard-override";

export const PROTECTED_EVAL_FILES = Object.freeze([
  "src/test/mcp-structural-gates.test.ts",
  "scripts/benchmark-warm-reads.mjs",
]);

export const TEST_WEAKENING_EXCLUDED_FILES = Object.freeze([
  "scripts/pr-guard.mjs",
  "src/test/pr-guard.test.ts",
]);

const CONVENTIONAL_TITLE_RE =
  /^(feat|fix|perf|refactor|ci|docs|test|chore|build)(\([a-z0-9-]+\))?!?: \S.+/u;

const INTERNAL_LABEL_RE =
  /\b(?:P[0-3]|M[4-7]|(?:[Tt][Aa][Ss][Kk]|[Ss][Ll][Ii][Cc][Ee])\s+\d+)\b/u;

const SQLITE_DEP_RE =
  /(?:^|[^a-z0-9_])(rusqlite|libsqlite[a-z0-9_-]*|sqlite[a-z0-9_-]*)(?:$|[^a-z0-9_])/iu;

const INLINE_ALLOW_RE = /\bpr-guard:\s*allow\b/iu;

const JS_TEST_WEAKENING_PATTERNS = [
  { label: ".skip(", regex: /\.skip\s*\(/u },
  { label: "xit(", regex: /\bxit\s*\(/u },
];

const RUST_TEST_WEAKENING_PATTERNS = [
  { label: "#[ignore]", regex: /#\[\s*ignore\b/u },
  { label: "#[allow(", regex: /#\[!?\s*allow\s*\(/u },
];

function normalizePath(rawPath) {
  return rawPath.replaceAll("\\", "/").replace(/^\.\//u, "");
}

function unquoteGitPath(raw) {
  const trimmed = raw.trim();
  if (!trimmed.startsWith('"') || !trimmed.endsWith('"')) {
    return normalizePath(trimmed);
  }
  const inner = trimmed.slice(1, -1);
  const bytes = [];
  for (let i = 0; i < inner.length; i += 1) {
    const ch = inner[i];
    if (ch !== "\\" || i + 1 >= inner.length) {
      bytes.push(...Buffer.from(ch, "utf8"));
      continue;
    }
    const next = inner[i + 1];
    if (next >= "0" && next <= "7" && i + 3 < inner.length) {
      const oct = inner.slice(i + 1, i + 4);
      if (/^[0-7]{3}$/u.test(oct)) {
        bytes.push(Number.parseInt(oct, 8));
        i += 3;
        continue;
      }
    }
    const escapes = {
      n: 0x0a,
      r: 0x0d,
      t: 0x09,
      "\\": 0x5c,
      '"': 0x22,
    };
    if (next in escapes) {
      bytes.push(escapes[next]);
      i += 1;
    } else {
      bytes.push(...Buffer.from(next, "utf8"));
      i += 1;
    }
  }
  return normalizePath(Buffer.from(bytes).toString("utf8"));
}

function parseDiffGitHeader(line) {
  // Format: diff --git a/<old> b/<new>  (paths may be C-quoted by git)
  const rest = line.slice("diff --git ".length);
  const tokens = [];
  let index = 0;
  while (index < rest.length && tokens.length < 2) {
    while (index < rest.length && rest[index] === " ") index += 1;
    if (index >= rest.length) break;
    if (rest[index] === '"') {
      let end = index + 1;
      while (end < rest.length) {
        if (rest[end] === "\\") {
          end += 2;
          continue;
        }
        if (rest[end] === '"') {
          end += 1;
          break;
        }
        end += 1;
      }
      tokens.push(unquoteGitPath(rest.slice(index, end)));
      index = end;
    } else {
      let end = index;
      while (end < rest.length && rest[end] !== " ") end += 1;
      tokens.push(normalizePath(rest.slice(index, end)));
      index = end;
    }
  }
  const stripPrefix = (p, prefix) => (p.startsWith(prefix) ? p.slice(prefix.length) : p);
  const oldPath = tokens[0] ? stripPrefix(tokens[0], "a/") : "";
  const newPath = tokens[1] ? stripPrefix(tokens[1], "b/") : oldPath;
  return { oldPath, newPath };
}

/**
 * Parse a unified git diff (`git diff --unified=0`) into structured file entries.
 *
 * @param {string} diffText
 * @returns {Array<{
 *   path: string,
 *   oldPath: string | null,
 *   status: "A" | "M" | "D" | "R",
 *   addedLines: Array<{ lineNumber: number, content: string }>,
 *   removedLines: Array<{ lineNumber: number, content: string }>,
 * }>}
 */
export function parseUnifiedDiff(diffText) {
  const files = [];
  let current = null;
  let inHunk = false;
  let oldLine = 0;
  let newLine = 0;

  const lines = diffText.split(/\r?\n/u);
  for (const line of lines) {
    if (line.startsWith("diff --git ")) {
      const { oldPath, newPath } = parseDiffGitHeader(line);
      current = {
        path: newPath,
        oldPath,
        status: "M",
        addedLines: [],
        removedLines: [],
      };
      files.push(current);
      inHunk = false;
      continue;
    }

    if (!current) continue;

    if (!inHunk) {
      if (line.startsWith("new file mode ")) {
        current.status = "A";
        current.oldPath = null;
        continue;
      }
      if (line.startsWith("deleted file mode ")) {
        current.status = "D";
        current.path = current.oldPath ?? current.path;
        continue;
      }
      if (line.startsWith("rename from ")) {
        current.status = "R";
        current.oldPath = unquoteGitPath(line.slice("rename from ".length));
        continue;
      }
      if (line.startsWith("rename to ")) {
        current.status = "R";
        current.path = unquoteGitPath(line.slice("rename to ".length));
        continue;
      }
      if (line === "--- /dev/null") {
        current.status = "A";
        current.oldPath = null;
        continue;
      }
      if (line === "+++ /dev/null") {
        current.status = "D";
        continue;
      }
    }

    if (line.startsWith("@@ ")) {
      const match = /^@@ -(\d+)(?:,\d+)? \+(\d+)(?:,\d+)? @@/u.exec(line);
      if (match) {
        oldLine = Number.parseInt(match[1], 10);
        newLine = Number.parseInt(match[2], 10);
        inHunk = true;
      }
      continue;
    }

    if (!inHunk) continue;

    if (line.startsWith("+")) {
      current.addedLines.push({
        lineNumber: newLine,
        content: line.slice(1),
      });
      newLine += 1;
    } else if (line.startsWith("-")) {
      current.removedLines.push({
        lineNumber: oldLine,
        content: line.slice(1),
      });
      oldLine += 1;
    } else if (line.startsWith(" ")) {
      oldLine += 1;
      newLine += 1;
    }
  }

  return files;
}

/**
 * Parse PR labels from an array, JSON array string, or comma/newline-separated string.
 *
 * @param {string | string[] | undefined | null} input
 * @returns {string[]}
 */
export function parsePrLabels(input) {
  if (!input) return [];
  if (Array.isArray(input)) {
    return input.map((item) => String(item).trim()).filter(Boolean);
  }
  const trimmed = String(input).trim();
  if (!trimmed) return [];
  if (trimmed.startsWith("[")) {
    try {
      const parsed = JSON.parse(trimmed);
      if (Array.isArray(parsed)) {
        return parsed.map((item) => String(item).trim()).filter(Boolean);
      }
    } catch {
      // Fall through to delimiter splitting.
    }
  }
  return trimmed
    .split(/[,\r\n]+/u)
    .map((item) => item.trim())
    .filter(Boolean);
}

/**
 * Strip `//` and inline `/* ... *\/` comments from a JS/TS/Rust code line while preserving
 * string literals, and return an empty string for full-line comment / docstring lines.
 */
function stripLineComments(rawLine, isRust = false) {
  const trimmed = rawLine.trim();
  if (trimmed.startsWith("//") || trimmed.startsWith("*")) {
    return "";
  }

  let out = "";
  let inSingle = false;
  let inDouble = false;
  let inTemplate = false;
  let inBlockComment = false;
  let escaped = false;

  for (let i = 0; i < rawLine.length; i += 1) {
    const ch = rawLine[i];
    const next = rawLine[i + 1];

    if (inBlockComment) {
      if (ch === "*" && next === "/") {
        inBlockComment = false;
        i += 1;
      }
      continue;
    }

    if (escaped) {
      out += ch;
      escaped = false;
      continue;
    }

    if ((inSingle || inDouble || inTemplate) && ch === "\\") {
      out += ch;
      escaped = true;
      continue;
    }

    if (!isRust && !inDouble && !inTemplate && ch === "'") {
      inSingle = !inSingle;
      out += ch;
      continue;
    }
    if (!inSingle && !inTemplate && ch === '"') {
      inDouble = !inDouble;
      out += ch;
      continue;
    }
    if (!isRust && !inSingle && !inDouble && ch === "`") {
      inTemplate = !inTemplate;
      out += ch;
      continue;
    }

    if (!inSingle && !inDouble && !inTemplate) {
      if (ch === "/" && next === "/") {
        break;
      }
      if (ch === "/" && next === "*") {
        inBlockComment = true;
        i += 1;
        continue;
      }
    }

    out += ch;
  }

  return out;
}

/**
 * Strip `#` TOML comments outside quoted strings.
 */
function stripTomlComment(rawLine) {
  let inSingle = false;
  let inDouble = false;
  let escaped = false;

  for (let i = 0; i < rawLine.length; i += 1) {
    const ch = rawLine[i];
    if (escaped) {
      escaped = false;
      continue;
    }
    if (inDouble && ch === "\\") {
      escaped = true;
      continue;
    }
    if (!inDouble && ch === "'") {
      inSingle = !inSingle;
      continue;
    }
    if (!inSingle && ch === '"') {
      inDouble = !inDouble;
      continue;
    }
    if (!inSingle && !inDouble && ch === "#") {
      return rawLine.slice(0, i);
    }
  }

  return rawLine;
}

/**
 * Evaluate Rule 1: Freeze & Deprecation Zones.
 */
export function checkFreezeZones(files) {
  const violations = [];

  for (const file of files) {
    const path = normalizePath(file.path);
    const oldPath = file.oldPath ? normalizePath(file.oldPath) : null;

    // 1a. Block adding ANY new file under src/gui/ (allow editing src/gui/settings.ts or deleting files in src/gui/).
    if (path.startsWith("src/gui/")) {
      const isNewFile = file.status === "A";
      const isRenameIntoGui = file.status === "R" && path !== "src/gui/settings.ts";
      if (isNewFile || isRenameIntoGui) {
        violations.push({
          ruleId: "RULE-1-GUI-FREEZE",
          ruleGroup: 1,
          file: path,
          line: file.addedLines[0]?.lineNumber ?? 1,
          summary: `Adding new file "${path}" under frozen legacy directory src/gui/ is blocked.`,
          why: "src/gui/ is a frozen legacy web UI surface; new desktop UI belongs in the native desktop crate rather than expanding src/gui/ (only edits to src/gui/settings.ts and deletions under src/gui/ are permitted).",
          remediation:
            `Remove the newly added file "${path}". Place new UI logic in the native desktop workspace or shared core modules instead, or add the "${OVERRIDE_LABEL}" PR label only if an intentional exception has been approved.`,
        });
      }
    }

    // 1b. Block adding new code/edits to src/commands/dash.ts unless deleted or deletion-only cleanup.
    if (path === "src/commands/dash.ts" && file.status !== "D") {
      if (file.addedLines.length > 0 || file.status === "A" || file.status === "R") {
        violations.push({
          ruleId: "RULE-1-DASH-FREEZE",
          ruleGroup: 1,
          file: path,
          line: file.addedLines[0]?.lineNumber ?? 1,
          summary: `Adding or editing lines in deprecated command "${path}" is blocked (${file.addedLines.length} added line(s)).`,
          why: "src/commands/dash.ts is deprecated and frozen against new functionality; only deleting the file or deletion-only cleanup is allowed.",
          remediation:
            `Revert the added lines in "${path}" so the file is either unchanged, deletion-only, or fully deleted. If an approved emergency change is required, apply the "${OVERRIDE_LABEL}" PR label.`,
        });
      }
    }

    // 1c. Block modifying src/agent/logs/capture.ts (held frozen as shadow baseline).
    if (path === "src/agent/logs/capture.ts" || oldPath === "src/agent/logs/capture.ts") {
      violations.push({
        ruleId: "RULE-1-CAPTURE-FREEZE",
        ruleGroup: 1,
        file: "src/agent/logs/capture.ts",
        line: file.addedLines[0]?.lineNumber ?? file.removedLines[0]?.lineNumber ?? 1,
        summary: 'Modifying "src/agent/logs/capture.ts" is blocked because it is held frozen as the shadow baseline.',
        why: "src/agent/logs/capture.ts is preserved unmodified as the reference shadow baseline for agent log capture comparisons.",
        remediation:
          `Revert all changes to "src/agent/logs/capture.ts" (e.g. git checkout origin/main -- src/agent/logs/capture.ts). If an intentional baseline update is approved, add the "${OVERRIDE_LABEL}" PR label.`,
      });
    }

    // 1d. Block adding SQLite dependencies to crates/rockyd/Cargo.toml.
    if (path === "crates/rockyd/Cargo.toml" && file.status !== "D") {
      for (const added of file.addedLines) {
        const codePart = stripTomlComment(added.content);
        const match = SQLITE_DEP_RE.exec(codePart);
        if (match) {
          violations.push({
            ruleId: "RULE-1-NO-SQLITE-ROCKYD",
            ruleGroup: 1,
            file: path,
            line: added.lineNumber,
            summary: `Adding SQLite dependency token "${match[1]}" to "${path}" is blocked.`,
            why: "rockyd is intentionally SQLite-free to avoid C-library build/linking complexity and keep the daemon storage architecture minimal.",
            remediation:
              `Remove the SQLite dependency ("${match[1]}") from "${path}" line ${added.lineNumber} and use the existing pure-Rust/JSONL storage primitives. If an approved architectural change is intended, add the "${OVERRIDE_LABEL}" PR label.`,
          });
        }
      }
    }
  }

  return violations;
}

/**
 * Evaluate Rule 2: Anti-Test-Weakening & Protected Eval Fixtures.
 */
export function checkTestIntegrity(files) {
  const violations = [];

  for (const file of files) {
    const path = normalizePath(file.path);
    const oldPath = file.oldPath ? normalizePath(file.oldPath) : null;

    // 2a. Protected structural/eval gate files.
    const protectedTarget = PROTECTED_EVAL_FILES.find((p) => p === path || p === oldPath);
    if (protectedTarget) {
      violations.push({
        ruleId: "RULE-2-PROTECTED-EVAL-FIXTURE",
        ruleGroup: 2,
        file: protectedTarget,
        line: file.addedLines[0]?.lineNumber ?? file.removedLines[0]?.lineNumber ?? 1,
        summary: `Modifying protected structural/eval gate file "${protectedTarget}" requires explicit override approval.`,
        why: "Structural and benchmark gate files enforce core invariants and prevent reward hacking; they must not be weakened silently alongside feature or fix PRs.",
        remediation:
          `Revert changes to "${protectedTarget}" if you can satisfy the existing gate without editing it. If updating the gate itself is intentional and reviewed, add the "${OVERRIDE_LABEL}" PR label.`,
      });
    }

    // 2b. Anti-test-weakening on added lines in src/** and crates/**.
    if (file.status === "D") continue;
    if (TEST_WEAKENING_EXCLUDED_FILES.includes(path)) continue;
    if (!path.startsWith("src/") && !path.startsWith("crates/")) continue;

    const isJsTs = /\.(?:[cm]?[jt]sx?)$/iu.test(path);
    const isRust = /\.rs$/iu.test(path);
    const patterns = isJsTs
      ? JS_TEST_WEAKENING_PATTERNS
      : isRust
        ? RUST_TEST_WEAKENING_PATTERNS
        : [];
    if (patterns.length === 0) continue;

    for (const added of file.addedLines) {
      if (INLINE_ALLOW_RE.test(added.content)) continue;
      const codePart = stripLineComments(added.content, isRust);
      if (!codePart.trim()) continue;

      for (const pattern of patterns) {
        if (pattern.regex.test(codePart)) {
          violations.push({
            ruleId: "RULE-2-NO-TEST-WEAKENING",
            ruleGroup: 2,
            file: path,
            line: added.lineNumber,
            summary: `Added line introduces "${pattern.label}" in "${path}" without explicit justification.`,
            why: "Newly introduced test skips, ignored Rust tests, and lint suppressions can mask regressions or weaken verification gates.",
            remediation:
              `Fix the underlying test or warning at "${path}:${added.lineNumber}" instead of using "${pattern.label}". If genuinely unavoidable, append an inline justification comment containing "pr-guard: allow" on that exact line (or add the "${OVERRIDE_LABEL}" PR label).`,
          });
          break;
        }
      }
    }
  }

  return violations;
}

/**
 * Evaluate Rule 3: PR Title Conventions.
 */
export function checkPrTitle(prTitle) {
  if (prTitle === undefined || prTitle === null) {
    return [];
  }

  const title = String(prTitle).trim();
  const violations = [];

  if (!CONVENTIONAL_TITLE_RE.test(title)) {
    violations.push({
      ruleId: "RULE-3-PR-TITLE-CONVENTIONAL",
      ruleGroup: 3,
      file: "<pr-title>",
      line: null,
      summary: `PR title "${title}" does not follow Conventional Commits format.`,
      why: "Consistent Conventional Commits PR titles keep git history, release notes, and automated changelog tooling clean and parseable.",
      remediation:
        'Rename the PR title to match "^(feat|fix|perf|refactor|ci|docs|test|chore|build)(\\([a-z0-9-]+\\))?!?: \\S.+" (for example: "fix(mcp): handle empty diff payloads cleanly"). Note: Rule 3 cannot be bypassed with allow-guard-override.',
    });
  }

  const forbiddenMatch = INTERNAL_LABEL_RE.exec(title);
  if (forbiddenMatch) {
    violations.push({
      ruleId: "RULE-3-PR-TITLE-NO-INTERNAL-LABELS",
      ruleGroup: 3,
      file: "<pr-title>",
      line: null,
      summary: `PR title "${title}" contains forbidden internal tracking label "${forbiddenMatch[0]}".`,
      why: "Public PR titles and commit history must use neutral, user-facing descriptions without internal priority or milestone tracking codes (P0-P3, M4-M7, Task N, Slice N).",
      remediation:
        `Remove "${forbiddenMatch[0]}" from the PR title and describe the change directly in plain Conventional Commits form. Note: Rule 3 cannot be bypassed with allow-guard-override.`,
    });
  }

  return violations;
}

/**
 * Run all Mechanical PR Guard rules on a unified diff (or pre-parsed files) plus PR metadata.
 *
 * @param {{
 *   diff?: string,
 *   files?: ReturnType<typeof parseUnifiedDiff>,
 *   prTitle?: string,
 *   prLabels?: string | string[],
 * }} options
 */
export function evaluatePrGuard({ diff = "", files, prTitle, prLabels } = {}) {
  const parsedFiles = files ?? parseUnifiedDiff(diff);
  const labels = parsePrLabels(prLabels);
  const hasOverrideLabel = labels.includes(OVERRIDE_LABEL);

  const rule1 = checkFreezeZones(parsedFiles);
  const rule2 = checkTestIntegrity(parsedFiles);
  const rule3 = checkPrTitle(prTitle);

  const overriddenViolations = hasOverrideLabel ? [...rule1, ...rule2] : [];
  const violations = hasOverrideLabel ? [...rule3] : [...rule1, ...rule2, ...rule3];

  return {
    ok: violations.length === 0,
    hasOverrideLabel,
    filesChecked: parsedFiles.length,
    violations,
    overriddenViolations,
  };
}

/**
 * Format an actionable, agent-friendly report for terminal/CI output.
 */
export function formatGuardReport(result) {
  const lines = [];

  if (result.hasOverrideLabel && result.overriddenViolations.length > 0) {
    lines.push(
      `[AUDIT NOTICE] PR label "${OVERRIDE_LABEL}" is active: ${result.overriddenViolations.length} Rule 1/2 finding(s) overridden (Rule 3 remains enforced):`,
    );
    for (const v of result.overriddenViolations) {
      const loc = v.line !== null ? `${v.file}:${v.line}` : v.file;
      lines.push(`  - [${v.ruleId}] ${loc}: ${v.summary}`);
    }
    lines.push("");
  }

  if (result.ok) {
    lines.push(`PR Guard PASSED (${result.filesChecked} file(s) inspected, 0 blocking violations).`);
    return lines.join("\n");
  }

  lines.push(`PR Guard FAILED (${result.violations.length} blocking violation(s)):`);
  lines.push("");

  for (const v of result.violations) {
    const loc = v.line !== null ? `${v.file}:${v.line}` : v.file;
    lines.push(`[${v.ruleId}] ${loc}`);
    lines.push(`  Violation:  ${v.summary}`);
    lines.push(`  Why:        ${v.why}`);
    lines.push(`  How to fix: ${v.remediation}`);
    lines.push("");
  }

  return lines.join("\n").trimEnd();
}

function parseCliArgs(argv) {
  const args = {
    base: process.env.PR_GUARD_BASE || "origin/main",
    head: process.env.PR_GUARD_HEAD || "HEAD",
    prTitle: process.env.PR_TITLE,
    prLabels: process.env.PR_LABELS,
    diffFile: undefined,
  };

  for (let i = 0; i < argv.length; i += 1) {
    const token = argv[i];
    if (token === "--base" && i + 1 < argv.length) {
      args.base = argv[++i];
    } else if (token === "--head" && i + 1 < argv.length) {
      args.head = argv[++i];
    } else if (token === "--pr-title" && i + 1 < argv.length) {
      args.prTitle = argv[++i];
    } else if (token === "--pr-labels" && i + 1 < argv.length) {
      args.prLabels = argv[++i];
    } else if (token === "--diff-file" && i + 1 < argv.length) {
      args.diffFile = argv[++i];
    } else if (token === "--help" || token === "-h") {
      args.help = true;
    } else {
      throw new Error(`Unknown or incomplete argument: ${token}`);
    }
  }

  return args;
}

function readGitDiff(base, head) {
  const range = `${base}...${head}`;
  const result = spawnSync(
    "git",
    ["diff", "--unified=0", "--no-color", "--no-ext-diff", range],
    {
      encoding: "utf8",
      maxBuffer: 50 * 1024 * 1024,
    },
  );
  if (result.error) {
    throw new Error(`Failed to execute git diff: ${result.error.message}`);
  }
  if (result.status !== 0) {
    const detail = (result.stderr || "").trim();
    throw new Error(`git diff ${range} failed (exit ${result.status}): ${detail}`);
  }
  return result.stdout || "";
}

function main() {
  const args = parseCliArgs(process.argv.slice(2));
  if (args.help) {
    console.log(
      [
        "Usage: node scripts/pr-guard.mjs [options]",
        "",
        "Options:",
        "  --base <ref>          Base git ref/SHA (default: PR_GUARD_BASE or origin/main)",
        "  --head <ref>          Head git ref/SHA (default: PR_GUARD_HEAD or HEAD)",
        "  --pr-title <title>    PR title to validate (default: PR_TITLE env)",
        "  --pr-labels <labels>  Comma-separated or JSON array of PR labels (default: PR_LABELS env)",
        "  --diff-file <path>    Read unified diff from file instead of invoking git diff",
      ].join("\n"),
    );
    return;
  }

  const diff = args.diffFile
    ? readFileSync(args.diffFile, "utf8")
    : readGitDiff(args.base, args.head);

  const result = evaluatePrGuard({
    diff,
    prTitle: args.prTitle,
    prLabels: args.prLabels,
  });

  const report = formatGuardReport(result);
  if (result.ok) {
    console.log(report);
  } else {
    console.error(report);
    process.exitCode = 1;
  }
}

const isDirectExecution =
  typeof process.argv[1] === "string"
  && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url));

if (isDirectExecution) {
  try {
    main();
  } catch (error) {
    console.error(`[PR-GUARD-ERROR] ${error instanceof Error ? error.message : String(error)}`);
    process.exitCode = 1;
  }
}
