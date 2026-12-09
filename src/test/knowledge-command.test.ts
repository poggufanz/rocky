import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { computeFileAnchor } from "../core/anchor-status.js";
import { knowledgeCommand } from "../commands/knowledge.js";
import type { FailureRecord, FixRecord, RationaleRecord } from "../core/memory-read.js";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const cli = join(packageRoot, "dist", "index.js");

const tempDirs: string[] = [];

function makeTempDir(prefix: string): string {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  tempDirs.push(dir);
  return dir;
}

test.after(() => {
  for (const dir of tempDirs.splice(0)) {
    rmSync(dir, { recursive: true, force: true });
  }
});

function setupRepoAndMemory(): { home: string; repo: string; now: number } {
  const base = makeTempDir("rocky-knowledge-");
  const home = join(base, "home");
  const repo = join(base, "repo");
  mkdirSync(home, { recursive: true });
  mkdirSync(join(repo, ".git"), { recursive: true });
  mkdirSync(join(repo, ".rocky"), { recursive: true });
  mkdirSync(join(repo, "src"), { recursive: true });

  writeFileSync(join(repo, "src", "cache.ts"), "export const CACHE_MAX = 64;\n", "utf8");
  writeFileSync(
    join(repo, ".rocky", "invariants.md"),
    [
      "Id: inv-cache-limit",
      "Invariant: Keep cache entries bounded at 64.",
      "Guarded by: src/cache.ts",
      "Why: Prevents unbounded heap growth.",
      "Witness: CACHE_MAX",
      "",
    ].join("\n"),
    "utf8",
  );

  const anchor = computeFileAnchor(repo, "src/cache.ts");
  const now = 1_700_000_000_000;

  const proposal: RationaleRecord = {
    kind: "rationale",
    id: "rat-prop-1",
    ts: now - 10_000,
    v: 1,
    cwd: repo,
    agent: "claude-code",
    rationale_fidelity: "summary",
    source: "propose",
    excerpt: "Keep cache eviction aligned with CACHE_MAX.",
    files: ["src/cache.ts"],
    anchors: anchor ? [anchor] : undefined,
    claimSymbols: ["CACHE_MAX"],
    citations: [
      {
        path: "src/cache.ts",
        lineStart: 1,
        lineEnd: 1,
        snippetHash: anchor?.digest ?? "0".repeat(32),
        witnessTokens: ["CACHE_MAX"],
      },
    ],
  };

  const humanRule: RationaleRecord = {
    kind: "rationale",
    id: "rat-human-1",
    ts: now - 20_000,
    v: 1,
    cwd: repo,
    agent: "human",
    rationale_fidelity: "raw",
    source: "human",
    excerpt: "Always flush cache before closing.",
    files: ["src/cache.ts"],
    anchors: anchor ? [anchor] : undefined,
  };

  const retiredRule: RationaleRecord = {
    kind: "rationale",
    id: "rat-retired-1",
    ts: now - 30_000,
    v: 1,
    cwd: repo,
    agent: "human",
    rationale_fidelity: "raw",
    source: "human",
    excerpt: "Legacy cache rule that was retired.",
    files: ["src/cache.ts"],
  };

  const retireEvent: RationaleRecord = {
    kind: "rationale",
    id: "rat-retire-evt",
    ts: now - 5_000,
    v: 1,
    cwd: repo,
    agent: "human",
    rationale_fidelity: "none",
    source: "retire",
    excerpt: "Superseded.",
    target: "rat-retired-1",
  };

  const fail1: FailureRecord = {
    kind: "failure",
    id: "fail-1",
    ts: now - 40_000,
    cwd: repo,
    cmd: "npm test",
    exitCode: 1,
    fingerprint: "1111222233334444",
    signature: ["Error: cache overflow"],
    excerpt: "Error: cache overflow",
    resolvedBy: "fix-1",
  };

  const fix1: FixRecord = {
    kind: "fix",
    id: "fix-1",
    ts: now - 35_000,
    cwd: repo,
    cmd: "npm test",
    failureIds: ["fail-1"],
  };

  const fail2: FailureRecord = {
    kind: "failure",
    id: "fail-2",
    ts: now - 15_000,
    cwd: repo,
    cmd: "npm test",
    exitCode: 1,
    fingerprint: "1111222233334444",
    signature: ["Error: cache overflow"],
    excerpt: "Error: cache overflow",
  };

  writeFileSync(
    join(home, "memory.jsonl"),
    [proposal, humanRule, retiredRule, retireEvent, fail1, fix1, fail2]
      .map((r) => JSON.stringify(r))
      .join("\n") + "\n",
    "utf8",
  );

  return { home, repo, now };
}

test("rocky knowledge list and detail support all 4 kinds, status filters, search, and pagination", async () => {
  const { home, repo, now } = setupRepoAndMemory();
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };

  const capture = async (argv: string[]) => {
    const lines: string[] = [];
    const code = await knowledgeCommand(argv, {
      env,
      cwd: repo,
      now,
      out: (line) => lines.push(line),
    });
    assert.equal(code, 0, `expected exit 0 for ${argv.join(" ")}`);
    return JSON.parse(lines.join("\n")) as Record<string, unknown>;
  };

  // 1. Rules (status filters + pagination)
  const allRules = await capture(["list", "--kind", "rules", "--repo", repo, "--limit", "2", "--json"]);
  const ruleItems = allRules.items as Array<{ id: string; status: string; tier: string }>;
  assert.equal(ruleItems.length, 2);
  assert.equal(allRules.totalEstimate, 3);
  assert.equal(allRules.nextCursor, "2");

  const page2 = await capture(["list", "--kind", "rules", "--repo", repo, "--cursor", "2", "--limit", "2", "--json"]);
  assert.equal((page2.items as unknown[]).length, 1);
  assert.equal(page2.nextCursor, null);

  const reviewRules = await capture(["list", "--kind", "rules", "--repo", repo, "--status", "needs_review", "--json"]);
  assert.deepEqual((reviewRules.items as Array<{ id: string }>).map((i) => i.id), ["rat-prop-1"]);

  const retiredRules = await capture(["list", "--kind", "rules", "--repo", repo, "--status", "retired", "--json"]);
  assert.deepEqual((retiredRules.items as Array<{ id: string }>).map((i) => i.id), ["rat-retired-1"]);

  // Rule detail with deterministic allowed_actions
  const propDetail = (await capture(["detail", "--kind", "rules", "--id", "rat-prop-1", "--repo", repo, "--json"])).detail as {
    id: string;
    allowed_actions: string[];
    symbols: string[];
    citations: Array<{ file: string; line: number | null; quote: string }>;
  };
  assert.equal(propDetail.id, "rat-prop-1");
  assert.deepEqual(propDetail.allowed_actions, ["accept", "promote", "retire", "not_useful"]);
  assert.deepEqual(propDetail.symbols, ["CACHE_MAX"]);
  assert.equal(propDetail.citations.length, 1);

  const retiredDetail = (await capture(["detail", "--kind", "rules", "--id", "rat-retired-1", "--repo", repo, "--json"])).detail as {
    allowed_actions: string[];
  };
  assert.deepEqual(retiredDetail.allowed_actions, []);

  // 2. Invariants
  const invList = await capture(["list", "--kind", "invariants", "--repo", repo, "--json"]);
  const invItems = invList.items as Array<{ id: string; status: string; tier: string }>;
  assert.equal(invItems.length, 1);
  assert.equal(invItems[0]!.id, "inv-cache-limit");
  assert.equal(invItems[0]!.status, "t0");
  assert.equal(invItems[0]!.tier, "T0");

  const invDetail = (await capture(["detail", "--kind", "invariants", "--id", "inv-cache-limit", "--repo", repo, "--json"])).detail as {
    allowed_actions: string[];
    body: string;
  };
  assert.deepEqual(invDetail.allowed_actions, []);
  assert.match(invDetail.body, /Keep cache entries bounded at 64/);

  // 3. Attempts
  const attList = await capture(["list", "--kind", "attempts", "--repo", repo, "--json"]);
  const attItems = attList.items as Array<{ id: string; kind: string; status: string }>;
  assert.equal(attItems.length, 2);
  assert.equal(attItems[0]!.kind, "attempts");
  assert.deepEqual(attItems.map((i) => i.status).sort(), ["failed", "passed"]);

  const attActive = await capture(["list", "--kind", "attempts", "--repo", repo, "--status", "active", "--json"]);
  assert.equal((attActive.items as Array<{ status: string }>).length, 1);
  assert.equal((attActive.items as Array<{ status: string }>)[0]!.status, "passed");

  const attDetail = (await capture(["detail", "--kind", "attempts", "--id", attItems[0]!.id, "--repo", repo, "--json"])).detail as {
    body: string;
    allowed_actions: string[];
  };
  assert.deepEqual(attDetail.allowed_actions, []);
  assert.match(attDetail.body, /npm test/);

  // 4. Memory + search
  const memList = await capture(["list", "--kind", "memory", "--repo", repo, "--search", "overflow", "--json"]);
  const memItems = memList.items as Array<{ id: string; kind: string }>;
  assert.equal(memItems.length, 2);
  assert.equal(memItems[0]!.kind, "memory");

  const memDetail = (await capture(["detail", "--kind", "memory", "--id", "fail-2", "--repo", repo, "--json"])).detail as {
    id: string;
    allowed_actions: string[];
  };
  assert.equal(memDetail.id, "fail-2");
  assert.deepEqual(memDetail.allowed_actions, []);
});

test("rocky knowledge CLI process executes end-to-end", () => {
  const { home, repo } = setupRepoAndMemory();
  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  delete env.NODE_TEST_CONTEXT;

  const res = spawnSync(
    process.execPath,
    [cli, "knowledge", "list", "--kind", "invariants", "--repo", repo, "--json"],
    { cwd: packageRoot, env, encoding: "utf8", windowsHide: true },
  );
  assert.equal(res.status, 0, res.stderr);
  const parsed = JSON.parse(res.stdout) as { items: Array<{ id: string }> };
  assert.deepEqual(parsed.items.map((i) => i.id), ["inv-cache-limit"]);
});

test("knowledge attempts and memory preserve multiline body, redact secrets, and emit attemptMeta/attemptGroup", async () => {
  const base = makeTempDir("rocky-knowledge-attempts-");
  const home = join(base, "home");
  const repo = join(base, "repo");
  mkdirSync(home, { recursive: true });
  mkdirSync(join(repo, ".git"), { recursive: true });

  const now = 1_700_000_000_000;
  const secret = "sk-ant-abcdefghijklmnopqrst123";
  const records: Array<Record<string, unknown>> = [];

  // 30 failures sharing the same problem fingerprint so truncation (>25) is exercised,
  // with secrets, CRLF, and NUL controls embedded in cmd/signature/excerpt.
  for (let i = 0; i < 30; i += 1) {
    const isLast = i === 29;
    records.push({
      kind: "failure",
      id: `fail-batch-${i}`,
      ts: now - (30 - i) * 1_000,
      v: 1,
      cwd: repo,
      cmd: isLast
        ? `npm test --token ${secret}`
        : i === 28
          ? "npm test --watch=false"
          : `npm test --token ${secret}`,
      exitCode: 1,
      fingerprint: "a1b2c3d4e5f60718",
      fingerprintV: 2,
      signature: [
        `Error: auth failed for ${secret} \x00here`,
        "at runSuite (src/runner.ts:42:5)",
      ],
      excerpt: `Line 1: token=${secret} ok\r\nLine 2:\x00stack trace\nLine 3: end`,
    });
  }

  // Add an observed association with 7 files on the latest failure to verify 5-file cap + changeMore.
  records.push({
    kind: "association",
    id: "assoc-last",
    ts: now - 500,
    v: 1,
    cwd: repo,
    failureId: "fail-batch-29",
    cardId: "card-obs-1",
    files: [
      "src/f1.ts",
      "src/f2.ts",
      "src/f3.ts",
      "src/f4.ts",
      "src/f5.ts",
      "src/f6.ts",
      "src/f7.ts",
    ],
    more: 2,
    partial: false,
  });

  writeFileSync(
    join(home, "memory.jsonl"),
    `${records.map((r) => JSON.stringify(r)).join("\n")}\n`,
    "utf8",
  );

  const env: NodeJS.ProcessEnv = { ...process.env, ROCKY_HOME: home };
  const capture = async (argv: string[]): Promise<Record<string, unknown>> => {
    const lines: string[] = [];
    const code = await knowledgeCommand(argv, {
      env,
      cwd: repo,
      now,
      out: (line) => lines.push(line),
    });
    assert.equal(code, 0, `expected exit 0 for ${argv.join(" ")}`);
    return JSON.parse(lines.join("\n")) as Record<string, unknown>;
  };

  // 1. Attempts list emits attemptMeta with redacted primaryCmd
  const attList = await capture(["list", "--kind", "attempts", "--repo", repo, "--json"]);
  const attItems = attList.items as Array<{
    id: string;
    attemptMeta?: {
      attemptCount: number;
      latestOutcome: string;
      firstSeenMs: number;
      lastSeenMs: number;
      primaryCmd: string;
    };
  }>;
  assert.equal(attItems.length, 1);
  const item = attItems[0]!;
  assert.ok(item.attemptMeta, "attemptMeta must be present on attempts list item");
  assert.equal(item.attemptMeta.attemptCount, 30);
  assert.equal(item.attemptMeta.latestOutcome, "no_later_run");
  assert.ok(!item.attemptMeta.primaryCmd.includes(secret), "secret must be redacted in attemptMeta.primaryCmd");
  assert.ok(item.attemptMeta.primaryCmd.includes("[redacted anthropic key]"));

  // 2. Attempts detail emits structured attemptGroup (capped to 25 newest) AND multiline body fallback
  const attDetailRes = await capture(["detail", "--kind", "attempts", "--id", item.id, "--repo", repo, "--json"]);
  const attDetail = attDetailRes.detail as {
    body: string;
    attemptGroup?: {
      problemId: string;
      keyStrength: string;
      primaryCmd: string;
      signature: string[];
      firstSeenMs: number;
      lastSeenMs: number;
      totalAttempts: number;
      latestOutcome: string;
      truncatedAttempts: number;
      attempts: Array<{
        failureId: string;
        tsMs: number;
        cmd: string;
        sameAsPrimaryCmd: boolean;
        outcome: string;
        changeState: string;
        changeFiles: string[];
        changeMore: number;
        cardId?: string;
      }>;
    };
  };
  assert.ok(attDetail.body.includes("\n"), "cleanBlock must preserve newlines in attempt body fallback");
  assert.ok(!attDetail.body.includes(secret), "secret must be redacted in attempt body fallback");
  assert.ok(!attDetail.body.includes("\x00"), "NUL control must be flattened in attempt body fallback");

  const group = attDetail.attemptGroup;
  assert.ok(group, "attemptGroup must be present on attempts detail");
  assert.equal(group.problemId, item.id);
  assert.equal(group.totalAttempts, 30);
  assert.equal(group.truncatedAttempts, 5);
  assert.equal(group.attempts.length, 25);
  assert.equal(group.attempts[0]!.failureId, "fail-batch-5");
  assert.equal(group.attempts[24]!.failureId, "fail-batch-29");
  assert.equal(group.attempts[23]!.sameAsPrimaryCmd, false);
  assert.equal(group.attempts[24]!.sameAsPrimaryCmd, true);
  assert.ok(!group.primaryCmd.includes(secret));
  assert.ok(group.signature.every((line) => !line.includes(secret) && !line.includes("\x00")));

  // Verify observed changes cap at 5 files + changeMore includes overflow
  const lastRow = group.attempts[24]!;
  if (lastRow.changeState === "observed") {
    assert.equal(lastRow.changeFiles.length, 5);
    assert.equal(lastRow.changeMore, 4); // 2 from record.more + 2 overflow beyond 5
    assert.equal(lastRow.cardId, "card-obs-1");
  }

  // 3. Memory detail (recordToMemoryEntry) preserves newlines, normalizes CRLF, flattens NUL, redacts secrets
  const memDetailRes = await capture(["detail", "--kind", "memory", "--id", "fail-batch-29", "--repo", repo, "--json"]);
  const memDetail = memDetailRes.detail as { body: string };
  assert.ok(memDetail.body.includes("\n"), "recordToMemoryEntry must preserve newlines");
  assert.ok(!memDetail.body.includes("\r"), "CRLF must be normalized in recordToMemoryEntry");
  assert.ok(!memDetail.body.includes("\x00"), "NUL must be flattened in recordToMemoryEntry");
  assert.ok(!memDetail.body.includes(secret), "secret must be redacted in recordToMemoryEntry");
  assert.ok(memDetail.body.includes("[redacted"), "secret must be replaced with redaction marker");
  assert.ok(memDetail.body.includes("\nLine 2: stack trace\nLine 3: end"));
});
