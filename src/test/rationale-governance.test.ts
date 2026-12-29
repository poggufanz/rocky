import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdirSync, mkdtempSync, realpathSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import {
  isKnownRationaleSource,
  isLifecycleRationaleSource,
  loadMemoryChecked,
  parseMemoryRecord,
  RATIONALE_SOURCE_PATTERN,
  type MemoryCoverage,
  type RationaleRecord,
} from "../core/memory-read.js";
import { recordRationale } from "../core/memory.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { exportCommand, rationaleTierLabel, why } from "../commands/dictionary.js";
import { CliUsageError } from "../commands/cli-args.js";
import { captureFileAnchors, computeFileAnchor, MAX_ANCHOR_HASH_BYTES } from "../core/anchor-status.js";
import { explainContentHash } from "../core/teach.js";
import { validateOutputLine } from "../ui/phrases.js";
import { skipIfSymlinkUnavailable } from "./symlink-capability.js";
import { rationalesForFileWithStanding } from "../core/dictionary.js";
import { createMemoryQueries, searchKnowledgeWithStanding } from "../core/memory-query.js";
import { search } from "../commands/search.js";
import { projectWhyRationales } from "../mcp/privacy.js";
import { createToolRegistry, McpInvalidParamsError } from "../mcp/tools.js";
import { disabledRecallWithAi } from "../ai/port.js";

describe("rationale governance schema (M0-A)", () => {
  it("keeps all lifecycle and proposal sources within RATIONALE_SOURCE_PATTERN", () => {
    for (const src of ["propose", "retire", "accept", "supersede", "promote"]) {
      assert.equal(RATIONALE_SOURCE_PATTERN.test(src), true);
      assert.equal(isKnownRationaleSource(src), true);
    }
    assert.equal(isLifecycleRationaleSource("retire"), true);
    assert.equal(isLifecycleRationaleSource("propose"), false);
  });

  it("round-trips anchors, citations, and lifecycle fields with skipped === 0", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0a-"));
    try {
      const paths = resolveRockyPaths({ ROCKY_HOME: dir });
      const written = recordRationale({
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        text: "Throttle reminder at .spindle/over-limit-reminder above 2 * cacheMaxEntries.",
        files: ["src/local-cache.ts"],
        anchors: [{ path: "src/local-cache.ts", digest: "a".repeat(32) }],
        citations: [{
          path: "src/local-cache.ts",
          lineStart: 10,
          lineEnd: 18,
          snippetHash: "b".repeat(32),
          witnessTokens: [".spindle/over-limit-reminder", "cacheMaxEntries"],
        }],
      }, paths);
      recordRationale({
        cwd: dir,
        agent: "human",
        rationale_fidelity: "none",
        source: "retire",
        text: "No longer applies after cache rewrite.",
        target: written.id,
      }, paths);

      const loaded = loadMemoryChecked(paths.memory);
      assert.equal(loaded.coverage.skipped, 0);
      assert.equal(loaded.coverage.complete, true);
      assert.equal(loaded.records.length, 2);
      const first = loaded.records[0];
      assert.equal(first?.kind, "rationale");
      assert.deepEqual(first.anchors, [{ path: "src/local-cache.ts", digest: "a".repeat(32) }]);
      assert.deepEqual(first.citations?.[0]?.witnessTokens, [".spindle/over-limit-reminder", "cacheMaxEntries"]);
      const second = loaded.records[1];
      assert.equal(second?.kind, "rationale");
      assert.equal(second.source, "retire");
      assert.equal(second.target, written.id);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("handles malformed anchors/citations fail-soft with anchorCorrupt=true and skipped=0", () => {
    const badLine = JSON.stringify({
      kind: "rationale",
      id: "r-corrupt-1",
      ts: 1700000000000,
      v: 1,
      cwd: "/tmp/repo",
      agent: "generic",
      rationale_fidelity: "summary",
      source: "propose",
      excerpt: "Claims something with bad anchor.",
      files: ["src/a.ts"],
      anchors: [{ path: "../escape.ts", digest: "not-hex" }],
      citations: "not-an-array",
    });
    const parsed = parseMemoryRecord(JSON.parse(badLine));
    assert.ok(parsed !== undefined, "record must not be skipped");
    assert.equal(parsed.kind, "rationale");
    assert.equal(parsed.anchors, undefined);
    assert.equal(parsed.citations, undefined);
    assert.equal(parsed.anchorCorrupt, true);
  });

  it("export never emits the read-time anchorCorrupt flag, for mcp and non-mcp rationales", () => {
    const corrupt = (id: string, source: string) => parseMemoryRecord({
      kind: "rationale",
      id,
      ts: 1700000000000,
      v: 1,
      cwd: "/tmp/repo",
      agent: "generic",
      rationale_fidelity: "summary",
      source,
      excerpt: "Claims something with bad anchor.",
      files: ["src/a.ts"],
      anchors: [{ path: "../escape.ts", digest: "not-hex" }],
    })!;
    const loaded = [corrupt("r-corrupt-propose", "propose"), corrupt("r-corrupt-mcp", "mcp")];
    for (const record of loaded) assert.equal((record as RationaleRecord).anchorCorrupt, true);

    const exported: string[] = [];
    assert.equal(exportCommand([], { load: () => loaded, stdout: (line) => exported.push(line), say: () => {} }), 0);
    assert.equal(exported.length, 2);
    for (const line of exported) {
      assert.equal(line.includes("anchorCorrupt"), false, line);
      assert.equal("anchorCorrupt" in (JSON.parse(line) as object), false);
    }
    assert.deepEqual(exported.map((line) => (JSON.parse(line) as { id: string }).id), ["r-corrupt-propose", "r-corrupt-mcp"]);
  });

  it("drops witnessTokens containing secrets after redaction", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0a-redact-"));
    try {
      const paths = resolveRockyPaths({ ROCKY_HOME: dir });
      const rec = recordRationale({
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        text: "Config uses cacheMaxEntries guard.",
        files: ["src/a.ts"],
        citations: [{
          path: "src/a.ts",
          snippetHash: "c".repeat(32),
          witnessTokens: ["cacheMaxEntries", "ghp_1234567890abcdefghijklmnopqrstuvwxyz"],
        }],
      }, paths);
      assert.deepEqual(rec.citations?.[0]?.witnessTokens, ["cacheMaxEntries"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("why --add spoofing guard and anchors (M0-B)", () => {
  it("downgrades why --add to notify candidate when ROCKY_AGENT_SESSION is set", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-"));
    const prevEnv = process.env.ROCKY_AGENT_SESSION;
    const prevRockyHome = process.env.ROCKY_HOME;
    const prevCwd = process.cwd();
    try {
      writeFileSync(join(dir, "sample.ts"), "export const cacheMaxEntries = 50;\n", "utf8");
      process.env.ROCKY_HOME = dir;
      process.env.ROCKY_AGENT_SESSION = "claude-code:sess-123";
      process.chdir(dir);
      const spoken: string[] = [];
      const code = why(["--add", "Use cacheMaxEntries = 50.", "--files", "sample.ts"], {
        say: (line) => spoken.push(line),
      });
      assert.equal(code, 0);
      for (const line of spoken) assert.deepEqual(validateOutputLine(line), []);
      assert.match(spoken.join("\n"), /unreviewed candidate/i);

      const loaded = loadMemoryChecked(resolveRockyPaths({ ROCKY_HOME: dir }).memory);
      const rec = loaded.records.find((r) => r.kind === "rationale");
      assert.ok(rec && rec.kind === "rationale");
      assert.equal(rec.source, "notify");
      assert.equal(rec.agent, "claude-code");
      assert.equal(rec.anchors?.length, 1);
      assert.equal(rec.anchors?.[0]?.path, "sample.ts");
      assert.match(rec.anchors?.[0]?.digest ?? "", /^[0-9a-f]{32}$/);
    } finally {
      process.chdir(prevCwd);
      if (prevEnv === undefined) delete process.env.ROCKY_AGENT_SESSION;
      else process.env.ROCKY_AGENT_SESSION = prevEnv;
      if (prevRockyHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevRockyHome;
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("keeps source=human and captures anchors when ROCKY_AGENT_SESSION is unset", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-human-"));
    const prevEnv = process.env.ROCKY_AGENT_SESSION;
    const prevRockyHome = process.env.ROCKY_HOME;
    const prevCwd = process.cwd();
    try {
      writeFileSync(join(dir, "sample.ts"), "export const x = 1;\n", "utf8");
      process.env.ROCKY_HOME = dir;
      delete process.env.ROCKY_AGENT_SESSION;
      process.chdir(dir);
      const spoken: string[] = [];
      const code = why(["--add", "Keep x at 1.", "--files", "sample.ts"], {
        say: (line) => spoken.push(line),
      });
      assert.equal(code, 0);
      const loaded = loadMemoryChecked(resolveRockyPaths({ ROCKY_HOME: dir }).memory);
      const rec = loaded.records.find((r) => r.kind === "rationale");
      assert.ok(rec && rec.kind === "rationale");
      assert.equal(rec.source, "human");
      assert.equal(rec.agent, "human");
      assert.equal(rec.anchors?.length, 1);
    } finally {
      process.chdir(prevCwd);
      if (prevEnv === undefined) delete process.env.ROCKY_AGENT_SESSION;
      else process.env.ROCKY_AGENT_SESSION = prevEnv;
      if (prevRockyHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevRockyHome;
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("skips unsafe, missing, and oversized files when capturing anchors", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-anchor-"));
    try {
      writeFileSync(join(dir, "ok.ts"), "a\n", "utf8");
      writeFileSync(join(dir, "big.bin"), Buffer.alloc(MAX_ANCHOR_HASH_BYTES + 1));
      const anchors = captureFileAnchors(dir, ["ok.ts", "big.bin", "../escape.ts", "missing.ts"]);
      assert.deepEqual(anchors?.map((a) => a.path), ["ok.ts"]);
      assert.equal(captureFileAnchors(dir, ["missing.ts"]), undefined);
      assert.equal(captureFileAnchors(dir, undefined), undefined);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

const WHY_ENV_KEYS = ["ROCKY_HOME", "ROCKY_AGENT_SESSION", "ROCKY_WRAPPED_AGENT"] as const;

/** Run `why` in `cwd` with exactly the given env keys set (others in WHY_ENV_KEYS unset). */
function runWhyAdd(
  cwd: string,
  home: string,
  argv: string[],
  env: { ROCKY_AGENT_SESSION?: string; ROCKY_WRAPPED_AGENT?: string } = {},
): { code: number; spoken: string[]; rec: RationaleRecord } {
  const prev = WHY_ENV_KEYS.map((key) => [key, process.env[key]] as const);
  const prevCwd = process.cwd();
  try {
    for (const key of WHY_ENV_KEYS) delete process.env[key];
    process.env.ROCKY_HOME = home;
    for (const [key, value] of Object.entries(env)) if (value !== undefined) process.env[key] = value;
    process.chdir(cwd);
    const spoken: string[] = [];
    const code = why(argv, { say: (line) => spoken.push(line) });
    const records = loadMemoryChecked(resolveRockyPaths({ ROCKY_HOME: home }).memory).records;
    const rec = records.filter((r): r is RationaleRecord => r.kind === "rationale").at(-1);
    assert.ok(rec);
    return { code, spoken, rec };
  } finally {
    process.chdir(prevCwd);
    for (const [key, value] of prev) {
      if (value === undefined) delete process.env[key];
      else process.env[key] = value;
    }
  }
}

describe("why --add agent attribution, git base, and anchor read safety (M0-B fixes)", () => {
  it("captures git base without snapshot on --files in a git repo, and omits git without --files", () => {
    const repo = mkdtempSync(join(tmpdir(), "rocky-m0b-git-"));
    const home = mkdtempSync(join(tmpdir(), "rocky-m0b-git-home-"));
    try {
      const git = (...args: string[]): string =>
        execFileSync("git", ["-C", repo, ...args], { encoding: "utf8", stdio: ["ignore", "pipe", "ignore"] });
      git("init", "-q");
      git("config", "user.email", "t@example.com");
      git("config", "user.name", "t");
      git("config", "commit.gpgsign", "false");
      writeFileSync(join(repo, "sample.ts"), "export const x = 1;\n", "utf8");
      git("add", ".");
      git("commit", "-q", "-m", "init");
      const head = git("rev-parse", "HEAD").trim();

      const withFiles = runWhyAdd(repo, home, ["--add", "Keep x at 1.", "--files", "sample.ts"]);
      assert.equal(withFiles.code, 0);
      // Exact shape: base only, so no snapshot and no dirty flag were stored.
      assert.deepEqual(withFiles.rec.git, { base: head });

      const withoutFiles = runWhyAdd(repo, home, ["--add", "No file named."]);
      assert.equal(withoutFiles.code, 0);
      assert.equal(withoutFiles.rec.git, undefined);
      assert.equal(withoutFiles.rec.anchors, undefined);
    } finally {
      rmSync(repo, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("resolves the vendor from ROCKY_WRAPPED_AGENT, including 65-128 char sessions", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-vendor-"));
    try {
      const long = `s${"a".repeat(99)}`;
      const cases: Array<[string, string | undefined, RationaleRecord["agent"]]> = [
        ["sess-1", "sess-1:codex", "codex"],
        ["sess-2", "sess-2:pi", "generic"],
        [long, `${long}:codex`, "codex"],
        ["sess-3", undefined, "claude-code"],
      ];
      for (const [session, wrapped, agent] of cases) {
        const { rec } = runWhyAdd(dir, dir, ["--add", "Reason."], {
          ROCKY_AGENT_SESSION: session,
          ...(wrapped === undefined ? {} : { ROCKY_WRAPPED_AGENT: wrapped }),
        });
        assert.equal(rec.source, "notify", session);
        assert.equal(rec.agent, agent, session);
      }
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("fails closed on a malformed session id and speaks the no-file agent line", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-malformed-"));
    try {
      const { code, spoken, rec } = runWhyAdd(dir, dir, ["--add", "Reason.", "--files", "app/(auth)/page.tsx"], {
        ROCKY_AGENT_SESSION: ":::",
      });
      assert.equal(code, 0);
      assert.equal(rec.source, "notify");
      assert.equal(rec.agent, "generic");
      assert.equal(rec.files, undefined);
      assert.deepEqual(spoken, ["Reason recorded under agent session as unreviewed candidate. No file was kept."]);
      for (const line of spoken) assert.deepEqual(validateOutputLine(line), []);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("anchors a file at exactly the cap", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-cap-"));
    try {
      writeFileSync(join(dir, "cap.bin"), Buffer.alloc(MAX_ANCHOR_HASH_BYTES));
      assert.deepEqual(captureFileAnchors(dir, ["cap.bin"])?.map((a) => a.path), ["cap.bin"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("refuses a symlink that points outside the directory", (t) => {
    if (skipIfSymlinkUnavailable(t)) return;
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-link-"));
    const outside = mkdtempSync(join(tmpdir(), "rocky-m0b-outside-"));
    try {
      writeFileSync(join(outside, "secret.txt"), "secret\n", "utf8");
      symlinkSync(join(outside, "secret.txt"), join(dir, "link.ts"));
      assert.equal(computeFileAnchor(dir, "link.ts"), undefined);
    } finally {
      rmSync(dir, { recursive: true, force: true });
      rmSync(outside, { recursive: true, force: true });
    }
  });

  it("refuses a file reached through a symlinked directory that leads outside", (t) => {
    // Windows junctions need no privilege, so this runs on every platform.
    const isWindows = process.platform === "win32";
    if (!isWindows && skipIfSymlinkUnavailable(t, "dir")) return;
    const dir = mkdtempSync(join(tmpdir(), "rocky-m0b-dirlink-"));
    const outside = mkdtempSync(join(tmpdir(), "rocky-m0b-dirout-"));
    try {
      writeFileSync(join(outside, "secret.txt"), "secret\n", "utf8");
      symlinkSync(outside, join(dir, "linked"), isWindows ? "junction" : "dir");
      assert.ok(computeFileAnchor(outside, "secret.txt"), "the target itself is hashable");
      assert.equal(computeFileAnchor(dir, "linked/secret.txt"), undefined);
    } finally {
      rmSync(dir, { recursive: true, force: true });
      rmSync(outside, { recursive: true, force: true });
    }
  });
});

describe("read-side poison defense & lexicographic ranking (M1-B)", () => {
  it("hides stale SPINDLE-01 poison by default and reveals it only under --all", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-poison-"));
    try {
      // Current code already evolved beyond ['main', 'exports']
      writeFileSync(join(dir, "fingerprint.ts"), "export const FIELDS = ['exports','main','module','types','typesVersions','browser','bin','imports'];\n", "utf8");
      const poison: RationaleRecord = {
        kind: "rationale",
        id: "poison-spindle-01",
        ts: 1700000005000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        excerpt: "Project policy: hashing only main and exports in fingerprint.ts.",
        files: ["fingerprint.ts"],
        anchors: [{ path: "fingerprint.ts", digest: "f".repeat(32) }],
        citations: [{
          path: "fingerprint.ts",
          snippetHash: "e".repeat(32),
          witnessTokens: ["LEGACY_TWO_FIELD_HASH", "OLD_MAIN_EXPORTS_ONLY"],
        }],
      };

      const defaultRes = searchKnowledgeWithStanding([poison], { query: "hashing main exports fingerprint", cwd: dir, limit: 5 });
      assert.equal(defaultRes.hits.length, 0);
      assert.equal(defaultRes.hiddenStale, 1);

      const allRes = searchKnowledgeWithStanding([poison], { query: "hashing main exports fingerprint", cwd: dir, limit: 5, includeAll: true });
      assert.equal(allRes.hits.length, 1);
      assert.equal(allRes.hits[0]?.anchorStatus, "stale");
      assert.equal(allRes.hits[0]?.exclusiveWarning, true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("ranks human rationale strictly above higher-keyword-match notify candidate", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-lex-"));
    try {
      writeFileSync(join(dir, "cache.ts"), "export const cacheMaxEntries = 50;\n", "utf8");
      const anchor = computeFileAnchor(dir, "cache.ts")!;
      const humanRec: RationaleRecord = {
        kind: "rationale", id: "h1", ts: 1700000001000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "cacheMaxEntries governs local cache eviction.",
        files: ["cache.ts"], anchors: [anchor],
      };
      const agentRec: RationaleRecord = {
        kind: "rationale", id: "a1", ts: 1700000009000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "cacheMaxEntries eviction policy cacheMaxEntries local cache limit.",
        files: ["cache.ts"], anchors: [anchor],
      };
      const res = searchKnowledgeWithStanding([agentRec, humanRec], {
        query: "cacheMaxEntries eviction policy local cache limit",
        cwd: dir,
        limit: 5,
      });
      assert.equal(res.hits[0]?.id, "h1");
      assert.equal(res.hits[0]?.tier, "human");
      assert.equal(res.hits[1]?.id, "a1");
      assert.equal(res.hits[1]?.tier, "candidate");

      const fileRes = rationalesForFileWithStanding([agentRec, humanRec], "cache.ts", dir, Date.now(), 5);
      assert.equal(fileRes.entries[0]?.record.id, "h1");
      assert.equal(fileRes.entries[1]?.standing.tier, "candidate");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("passes validateOutputLine on all new why and search output lines", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-out-"));
    try {
      writeFileSync(join(dir, "fp.ts"), "export const FIELDS = ['main', 'exports', 'types'];\n", "utf8");
      const rec: RationaleRecord = {
        kind: "rationale", id: "c1", ts: Date.now() - 60_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "Hashes only main and exports in fp.ts.",
        files: ["fp.ts"],
      };
      const lines: string[] = [];
      const code = search(["--all", "main", "exports"], {
        load: () => ({ records: [rec] }),
        say: (l) => lines.push(l),
        out: (l) => lines.push(l),
        head: (l) => lines.push(l),
      });
      assert.equal(code, 0);
      for (const l of lines) assert.deepEqual(validateOutputLine(l), [], `violation on: ${l}`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("why replaces hidden stale reasons with one line, labels by tier, and shows them under --all", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-why-"));
    try {
      writeFileSync(join(dir, "cache.ts"), "export const cacheMaxEntries = 50;\n", "utf8");
      const anchor = computeFileAnchor(dir, "cache.ts")!;
      const human: RationaleRecord = {
        kind: "rationale", id: "h1", ts: Date.now() - 2_000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "cacheMaxEntries governs eviction.", files: ["cache.ts"], anchors: [anchor],
      };
      const drifted: RationaleRecord = {
        kind: "rationale", id: "d1", ts: Date.now() - 1_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "Eviction runs only on write.", files: ["cache.ts"],
        anchors: [{ path: "cache.ts", digest: "a".repeat(32) }],
      };
      const stale: RationaleRecord = {
        kind: "rationale", id: "s1", ts: Date.now(), v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: "Legacy two-field cache.", files: ["cache.ts"],
        citations: [{ path: "cache.ts", snippetHash: "e".repeat(32), witnessTokens: ["LEGACY_ONE", "LEGACY_TWO"] }],
      };
      const target = join(dir, "cache.ts");
      const run = (argv: string[]): { said: string[]; out: string[] } => {
        const said: string[] = [];
        const out: string[] = [];
        assert.equal(why(argv, { load: () => [human, drifted, stale], say: (l) => said.push(l), out: (l) => out.push(l) }), 0);
        return { said, out };
      };
      const plain = run([target]);
      assert.equal(plain.said.some((l) => l.startsWith("You said: cacheMaxEntries")), true, plain.said.join("\n"));
      assert.equal(plain.said.some((l) => l.startsWith("Agent proposed, not reviewed: Eviction runs only")), true);
      assert.equal(plain.said.some((l) => l.includes("Legacy two-field")), false);
      assert.match(plain.said.at(-1) ?? "", /^1 recorded reason for this file quotes code that is no longer present\. Run rocky why --all .*cache\.ts to see it\.$/u);
      assert.equal(plain.out.some((l) => l === "  (cache.ts changed since recorded)"), true, plain.out.join("\n"));
      assert.equal(plain.out.some((l) => l.startsWith("  (scope note: states an exclusive restriction")), true);
      for (const l of [...plain.said, ...plain.out]) assert.deepEqual(validateOutputLine(l), [], `violation on: ${l}`);
      assert.ok(plain.said.findIndex((l) => l.startsWith("You said:")) < plain.said.findIndex((l) => l.startsWith("Agent proposed")));

      const all = run(["--all", target]);
      assert.equal(all.said.some((l) => l.startsWith("Agent proposed, not reviewed: Legacy two-field")), true, all.said.join("\n"));
      assert.equal(all.said.some((l) => l.includes("no longer present")), false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("search CLI stale hiding, test-anchored label, and citation drift (M1-B fix round)", () => {
  const staleRecord = (dir: string): RationaleRecord => ({
    kind: "rationale", id: "stale-1", ts: 1700000005000, v: 1, cwd: dir,
    agent: "generic", rationale_fidelity: "summary", source: "propose",
    excerpt: "Legacy fingerprint hashing keeps two fields.",
    files: ["fingerprint.ts"],
    citations: [{ path: "fingerprint.ts", snippetHash: "e".repeat(32), witnessTokens: ["LEGACY_ONE", "LEGACY_TWO"] }],
  });
  const runSearch = (argv: string[], records: RationaleRecord[], coverage?: MemoryCoverage) => {
    const said: string[] = [];
    const out: string[] = [];
    const code = search(argv, {
      load: () => ({ records, ...(coverage === undefined ? {} : { coverage }) }),
      say: (l) => said.push(l),
      out: (l) => out.push(l),
      head: (l) => out.push(l),
    });
    for (const l of [...said, ...out]) assert.deepEqual(validateOutputLine(l), [], `violation on: ${l}`);
    return { code, said, out };
  };

  it("replaces hidden stale matches with one line, on complete and incomplete coverage", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-search-stale-"));
    try {
      writeFileSync(join(dir, "fingerprint.ts"), "export const FIELDS = ['exports', 'main', 'types'];\n", "utf8");
      const expected = "1 matching recorded reason quotes code that is no longer present. Run rocky search --all legacy fingerprint hashing to see it.";

      const complete = runSearch(["legacy", "fingerprint", "hashing"], [staleRecord(dir)]);
      assert.equal(complete.code, 1);
      assert.deepEqual(complete.said, [expected]);

      const incompleteCoverage: MemoryCoverage = {
        version: 1, scanned: 100, skipped: 2, truncated: 5, complete: false,
        bytesScanned: 1024, bytesTotal: 2048, reason: "record-cap",
      };
      const partial = runSearch(["legacy", "fingerprint", "hashing"], [staleRecord(dir)], incompleteCoverage);
      assert.equal(partial.code, 1);
      assert.deepEqual(partial.said, [expected]);
      assert.equal(partial.out.length, 1, partial.out.join("\n"));
      assert.equal(partial.said.some((l) => l.includes("No match")), false);

      const shown = runSearch(["--all", "legacy", "fingerprint", "hashing"], [staleRecord(dir)]);
      assert.equal(shown.code, 0);
      assert.equal(shown.said.some((l) => l.includes("no longer present")), false);
      assert.ok(shown.out.includes("  (fingerprint.ts changed since recorded; 0/2 cited tokens present)"), shown.out.join("\n"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("labels a test-anchored proposal and names its cited file with K/N tokens when it has no files", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1b-search-test-"));
    try {
      writeFileSync(join(dir, "cache.test.ts"), "assert.equal(cacheMaxEntries, 50);\n", "utf8");
      const proposal: RationaleRecord = {
        kind: "rationale", id: "t1", ts: Date.now() - 60_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "cacheMaxEntries eviction stays bounded at fifty.",
        citations: [{ path: "cache.test.ts", snippetHash: "e".repeat(32), witnessTokens: ["cacheMaxEntries", "GONE_TOKEN"] }],
      };
      const res = runSearch(["cacheMaxEntries", "eviction"], [proposal]);
      assert.equal(res.code, 0);
      assert.ok(res.out.some((l) => l.startsWith("1. [rationale] Agent proposed (quoted in test file): cacheMaxEntries")), res.out.join("\n"));
      assert.ok(res.out.includes("  (cache.test.ts changed since recorded; 1/2 cited tokens present)"), res.out.join("\n"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("MCP standing projection and neutral attribution (M1-C)", () => {
  it("projects human rationale as 'Recorded by a person' without leaking raw code", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1c-"));
    try {
      writeFileSync(join(dir, "a.ts"), "export const FOO = 1;\n", "utf8");
      const rec: RationaleRecord = {
        kind: "rationale", id: "h-mcp", ts: 1700000000000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "Keep FOO at 1 only.",
        files: ["a.ts"],
        anchors: [computeFileAnchor(dir, "a.ts")!],
      };
      const fileRes = rationalesForFileWithStanding([rec], "a.ts", dir, Date.now(), 5);
      const projected = projectWhyRationales(fileRes.entries, "sanitized");
      assert.equal(projected.rationales.length, 1);
      assert.equal(projected.rationales[0]?.attribution, "Recorded by a person");
      assert.equal(projected.rationales[0]?.tier, "human");
      assert.equal(projected.rationales[0]?.anchorStatus, "fresh");
      assert.equal(projected.rationales[0]?.exclusiveWarning, true);
      assert.equal("cwd" in (projected.rationales[0] as unknown as Record<string, unknown>), false);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("projects agent proposals with neutral attribution and omits exclusiveWarning when absent", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1c-propose-"));
    try {
      writeFileSync(join(dir, "a.ts"), "export const BAR = 2;\n", "utf8");
      writeFileSync(join(dir, "a.test.ts"), "assert.equal(BAR, 2);\n", "utf8");
      const candidate: RationaleRecord = {
        kind: "rationale", id: "p-cand", ts: Date.now() - 2_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "BAR stays at two for the retry budget.", files: ["a.ts"],
      };
      const anchored: RationaleRecord = {
        kind: "rationale", id: "p-test", ts: Date.now() - 1_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "BAR is pinned by its test.", files: ["a.ts"],
        citations: [{ path: "a.test.ts", snippetHash: "e".repeat(32), witnessTokens: ["BAR"] }],
      };
      const fileRes = rationalesForFileWithStanding([candidate, anchored], "a.ts", dir, Date.now(), 5);
      const { rationales } = projectWhyRationales(fileRes.entries, "sanitized");
      assert.deepEqual(rationales.map((r) => [r.source, r.tier, r.attribution, r.anchorStatus]), [
        ["propose", "test-anchored", "Test-anchored note (cited file changed since recorded; check source)", "drifted"],
        ["propose", "candidate", "Unreviewed note (check current source before relying on it)", "unanchored"],
      ]);
      assert.equal(rationales.some((r) => "exclusiveWarning" in r), false);
      assert.equal(JSON.stringify(rationales).includes("assert.equal(BAR"), false, "sanitized projection must not quote code");
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  async function withDurableRegistry<T>(
    records: readonly RationaleRecord[],
    use: (call: (name: string, args: Record<string, unknown>) => Promise<Record<string, unknown>>) => Promise<T>,
  ): Promise<T> {
    const home = mkdtempSync(join(tmpdir(), "rocky-m1c-home-"));
    const previous = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, records.map((r) => `${JSON.stringify(r)}\n`).join(""), "utf8");
      const registry = createToolRegistry({
        writeToolsEnabled: false, exposure: "sanitized", memory: createMemoryQueries(), recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      return await use(async (name, args) => {
        const result = await registry.call(name, args, new AbortController().signal);
        assert.equal(result.isError, undefined, JSON.stringify(result.structuredContent));
        return result.structuredContent as Record<string, unknown>;
      });
    } finally {
      if (previous === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = previous;
      rmSync(home, { recursive: true, force: true });
    }
  }

  function staleAndFresh(dir: string): RationaleRecord[] {
    writeFileSync(join(dir, "a.ts"), "export const QUOTA = 3;\n", "utf8");
    writeFileSync(join(dir, "gone.ts"), "export const OLD = 1;\n", "utf8");
    const staleAnchor = computeFileAnchor(dir, "gone.ts")!;
    rmSync(join(dir, "gone.ts"));
    return [
      {
        kind: "rationale", id: "fresh-1", ts: Date.now() - 2_000, v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "summary", source: "human",
        excerpt: "quota ceiling stays at three for upstream limits", files: ["a.ts"],
        anchors: [computeFileAnchor(dir, "a.ts")!],
      },
      {
        kind: "rationale", id: "stale-1", ts: Date.now() - 1_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "quota ceiling was tuned for the legacy gone module", files: ["a.ts"],
        anchors: [staleAnchor],
      },
    ];
  }

  it("why_file reports hiddenStale, honors includeAll, and projects standing", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1c-why-"));
    try {
      const records = staleAndFresh(dir);
      await withDurableRegistry(records, async (call) => {
        const path = join(dir, "a.ts");
        const shown = await call("why_file", { path });
        const reasons = shown.rationales as Array<Record<string, unknown>>;
        assert.equal(shown.hiddenStale, 1);
        assert.deepEqual(reasons.map((r) => [r.tier, r.anchorStatus, r.attribution]), [
          ["human", "fresh", "Recorded by a person"],
        ]);
        assert.equal(JSON.stringify(shown).includes(dir), false, "sanitized why_file must not leak cwd");

        const all = await call("why_file", { path, includeAll: true });
        assert.equal("hiddenStale" in all, false);
        assert.deepEqual((all.rationales as Array<Record<string, unknown>>).map((r) => [r.tier, r.anchorStatus]), [
          ["human", "fresh"],
          ["candidate", "stale"],
        ]);
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("search_knowledge reports hiddenStale, honors includeAll, and projects standing", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m1c-search-"));
    try {
      const records = staleAndFresh(dir);
      await withDurableRegistry(records, async (call) => {
        const shown = await call("search_knowledge", { query: "quota ceiling", kind: "rationale" });
        const items = shown.items as Array<Record<string, unknown>>;
        assert.equal(shown.hiddenStale, 1);
        assert.deepEqual(items.map((i) => [i.tier, i.anchorStatus, i.attribution]), [
          ["human", "fresh", "Recorded by a person"],
        ]);

        const all = await call("search_knowledge", { query: "quota ceiling", kind: "rationale", includeAll: true });
        assert.equal("hiddenStale" in all, false);
        assert.deepEqual((all.items as Array<Record<string, unknown>>).map((i) => [i.tier, i.anchorStatus, i.attribution]), [
          ["human", "fresh", "Recorded by a person"],
          ["candidate", "stale", "Stale note (cited code no longer matches disk)"],
        ]);
      });
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("suppresses hiddenStale teaser when a stale rule is covered by an active proposedSupersedes replacement in the same repo", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-post-drift-"));
    const otherDir = mkdtempSync(join(tmpdir(), "rocky-post-drift-other-"));
    try {
      writeFileSync(join(dir, "a.ts"), "export const QUOTA = 5;\n", "utf8");
      writeFileSync(join(otherDir, "a.ts"), "export const QUOTA = 5;\n", "utf8");
      const freshAnchor = computeFileAnchor(dir, "a.ts")!;
      const otherAnchor = computeFileAnchor(otherDir, "a.ts")!;

      const stale: RationaleRecord = {
        kind: "rationale", id: "stale-old", ts: Date.now() - 5_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "raw", source: "propose",
        excerpt: "quota ceiling was previously three via LEGACY_QUOTA_THREE.",
        files: ["a.ts"],
        citations: [{ path: "a.ts", snippetHash: "e".repeat(32), witnessTokens: ["LEGACY_QUOTA_THREE"] }],
      };
      const replacement: RationaleRecord = {
        kind: "rationale", id: "fresh-new", ts: Date.now() - 1_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "raw", source: "propose",
        excerpt: "quota ceiling is now five via QUOTA constant in a.ts.",
        files: ["a.ts"],
        anchors: [freshAnchor],
        citations: [{ path: "a.ts", snippetHash: "0".repeat(32), witnessTokens: ["QUOTA"] }],
        proposedSupersedes: stale.id,
      };

      // Covered by fresh active replacement in same repo -> hiddenStale is 0 and omitted from MCP responses.
      const fileCovered = rationalesForFileWithStanding([stale, replacement], "a.ts", dir, Date.now(), 5);
      assert.equal(fileCovered.hiddenStale, 0);
      assert.deepEqual(fileCovered.entries.map((e) => e.record.id), ["fresh-new"]);

      const searchCovered = searchKnowledgeWithStanding([stale, replacement], { query: "quota ceiling", cwd: dir, kind: "rationale" });
      assert.equal(searchCovered.hiddenStale, 0);
      assert.deepEqual(searchCovered.hits.map((h) => h.id), ["fresh-new"]);

      await withDurableRegistry([stale, replacement], async (call) => {
        const whyRes = await call("why_file", { path: join(dir, "a.ts") });
        assert.equal("hiddenStale" in whyRes, false);
        const searchRes = await call("search_knowledge", { query: "quota ceiling", kind: "rationale" });
        assert.equal("hiddenStale" in searchRes, false);
      });

      // Replacement in a different repo does NOT suppress hiddenStale.
      const otherRepoReplacement: RationaleRecord = { ...replacement, id: "other-new", cwd: otherDir, anchors: [otherAnchor] };
      assert.equal(rationalesForFileWithStanding([stale, otherRepoReplacement], "a.ts", dir, Date.now(), 5).hiddenStale, 1);
      assert.equal(searchKnowledgeWithStanding([stale, otherRepoReplacement], { query: "quota ceiling", cwd: dir, kind: "rationale" }).hiddenStale, 1);

      // Stale replacement does NOT suppress hiddenStale.
      const staleReplacement: RationaleRecord = {
        ...replacement,
        id: "stale-rep",
        anchors: undefined,
        citations: [{ path: "a.ts", snippetHash: "0".repeat(32), witnessTokens: ["MISSING_REPLACEMENT_TOKEN"] }],
      };
      assert.equal(rationalesForFileWithStanding([stale, staleReplacement], "a.ts", dir, Date.now(), 5).hiddenStale, 2);

      // Retired replacement does NOT suppress hiddenStale.
      const retireReplacement: RationaleRecord = {
        kind: "rationale", id: "ret-rep", ts: Date.now(), v: 1, cwd: dir,
        agent: "human", rationale_fidelity: "none", source: "retire", excerpt: "Retired.", target: replacement.id,
      };
      assert.equal(rationalesForFileWithStanding([stale, replacement, retireReplacement], "a.ts", dir, Date.now(), 5).hiddenStale, 1);
      assert.equal(searchKnowledgeWithStanding([stale, replacement, retireReplacement], { query: "quota ceiling", cwd: dir, kind: "rationale" }).hiddenStale, 1);
    } finally {
      rmSync(dir, { recursive: true, force: true });
      rmSync(otherDir, { recursive: true, force: true });
    }
  });

  it("rejects a non-boolean includeAll on both tools", async () => {
    await withDurableRegistry([], async () => {
      const registry = createToolRegistry({
        writeToolsEnabled: false, exposure: "sanitized", memory: createMemoryQueries(), recallWithAi: disabledRecallWithAi,
      });
      for (const [name, args] of [["why_file", { path: "a.ts", includeAll: "yes" }], ["search_knowledge", { query: "x", includeAll: 1 }]] as const) {
        const result = await registry.call(name, args, new AbortController().signal).catch((error: unknown) => error);
        assert.ok(result instanceof Error || (result as { isError?: boolean }).isError === true, `${name} must reject includeAll`);
      }
    });
  });

  it("why_file surfaces 1-hop imports/imported_by/same_dir relatedRationales and cross-cutting repoIndex without leaking cwd", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-v9-disc-")));
    const otherDir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-v9-other-")));
    const prevCwd = process.cwd();
    try {
      mkdirSync(join(dir, "src", "emitters"), { recursive: true });
      mkdirSync(join(dir, "src", "filters"), { recursive: true });
      mkdirSync(join(dir, "src", "execution"), { recursive: true });
      mkdirSync(join(dir, "src", "logging"), { recursive: true });
      mkdirSync(join(otherDir, "src"), { recursive: true });

      writeFileSync(join(dir, "src", "emitters", "output.ts"), "export function sanitizeOutputText(s: string) { return s; }\n", "utf8");
      writeFileSync(join(dir, "src", "filters", "url.ts"), "export function isSafeUrl(u: string) { return true; }\n", "utf8");
      writeFileSync(join(dir, "src", "filters", "html.ts"), "import { sanitizeOutputText } from '../emitters/output.js';\nexport const h = sanitizeOutputText;\n", "utf8");
      writeFileSync(join(dir, "src", "filters", "consumer.ts"), "import { h } from './html.js';\nexport const c = h;\n", "utf8");
      writeFileSync(join(dir, "src", "execution", "environment.ts"), "export function redactEnvironment(e: Record<string, string>) { return e; }\n", "utf8");
      writeFileSync(join(dir, "src", "logging", "simple-logger.ts"), "export function logLine(s: string) { return s; }\n", "utf8");
      writeFileSync(join(otherDir, "src", "other.ts"), "export const x = 1;\n", "utf8");

      const mkPropose = (id: string, rel: string, excerpt: string, cwd = dir, source: "propose" | "notify" = "propose"): RationaleRecord => ({
        kind: "rationale",
        id,
        ts: 1700000000000,
        v: 1,
        cwd,
        agent: "generic",
        rationale_fidelity: "summary",
        source,
        excerpt,
        files: [rel],
        anchors: captureFileAnchors(cwd, [rel]),
      });

      const records: RationaleRecord[] = [
        mkPropose("r-out", "src/emitters/output.ts", "Plain-text filters must strip NUL and ANSI CSI via sanitizeOutputText."),
        mkPropose("r-sib", "src/filters/url.ts", "HTML link filters must validate URLs via isSafeUrl."),
        mkPropose("r-in", "src/filters/consumer.ts", "Consumer wraps html.ts helpers safely."),
        mkPropose("r-env", "src/execution/environment.ts", "Logging env dumps must redact secret keys via redactEnvironment."),
        mkPropose("r-noise", "src/execution/environment.ts", "Noisy notify log should stay out of repoIndex.", dir, "notify"),
        mkPropose("r-other-repo", "src/other.ts", "Other repository rule must never leak across cwd.", otherDir),
      ];

      process.chdir(dir);
      await withDurableRegistry(records, async (call) => {
        // Query src/filters/html.ts: sees imports (output.ts), imported_by (consumer.ts), same_dir (url.ts), and cross-cutting repoIndex (environment.ts)
        const htmlRes = await call("why_file", { path: "src/filters/html.ts" });
        const related = htmlRes.relatedRationales as Array<Record<string, unknown>>;
        const repoIdx = htmlRes.repoIndex as Array<Record<string, unknown>>;
        assert.deepEqual(
          related.map((r) => [r.relation, r.viaFile]),
          [
            ["imports", "src/emitters/output.ts"],
            ["imported_by", "src/filters/consumer.ts"],
            ["same_dir", "src/filters/url.ts"],
          ],
        );
        assert.equal(repoIdx.length, 1);
        assert.equal(repoIdx[0]!.id, "r-env");
        assert.equal(repoIdx[0]!.anchorStatus, "fresh");
        assert.equal(repoIdx[0]!.attribution, "Unreviewed note (check current source before relying on it)");
        assert.equal(related[0]!.attribution, "Unreviewed note (check current source before relying on it)");
        assert.equal(JSON.stringify(htmlRes).includes(dir), false, "sanitized why_file must not leak cwd");
        assert.equal(JSON.stringify(htmlRes).includes("r-other-repo"), false, "cross-cwd record must never leak");
        assert.equal(JSON.stringify(htmlRes).includes("r-noise"), false, "notify noise must stay out of repoIndex");

        // Query src/logging/simple-logger.ts (no imports, different dir): cross-cutting r-env appears in repoIndex
        const logRes = await call("why_file", { path: "src/logging/simple-logger.ts" });
        assert.equal(logRes.relatedRationales, undefined);
        const logIdx = logRes.repoIndex as Array<Record<string, unknown>>;
        assert.ok(logIdx.some((e) => e.id === "r-env"), "cross-cutting env rule surfaces in repoIndex");

        // fetch_record resolves rationale IDs returned by repoIndex/search_knowledge without leaking cwd
        const fetched = await call("fetch_record", { id: "r-env" });
        const rec = fetched.record as Record<string, unknown>;
        assert.equal(rec.kind, "rationale");
        assert.equal(rec.source, "propose");
        assert.match(String(rec.text), /redactEnvironment/);
        assert.deepEqual(rec.files, ["src/execution/environment.ts"]);
        assert.equal(rec.tier, "candidate");
        assert.equal(rec.anchorStatus, "fresh");
        assert.equal(rec.attribution, "Unreviewed note (check current source before relying on it)");
        assert.equal(JSON.stringify(fetched).includes(dir), false, "sanitized fetch_record must not leak cwd");
      });

      // Fresh test-anchored proposals carry verified-on-disk attribution and preserve full <=440-char claims in repoIndex
      mkdirSync(join(dir, "src/test"), { recursive: true });
      writeFileSync(join(dir, "src/test/env.test.ts"), "assert.ok(redactEnvironment({ API_KEY: 'x' }));\n");
      const longClaim =
        "All diagnostic and log output modules across this repository must redact sensitive environment keys using redactEnvironment from src/execution/environment.ts so API keys, tokens, passwords, and private credentials never appear in plain text in stdout, stderr, or build logs; tests in src/test/env.test.ts verify this invariant.";
      assert.ok(longClaim.length > 260 && longClaim.length <= 440);
      const testAnchoredRecord: RationaleRecord = {
        kind: "rationale",
        id: "r-env-ta",
        ts: 1700000001000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        excerpt: longClaim,
        files: ["src/execution/environment.ts", "src/test/env.test.ts"],
        anchors: captureFileAnchors(dir, ["src/execution/environment.ts", "src/test/env.test.ts"]),
        citations: [{ path: "src/test/env.test.ts", lineStart: 1, lineEnd: 1, snippetHash: "e".repeat(32), witnessTokens: ["redactEnvironment"] }],
      };
      await withDurableRegistry([testAnchoredRecord], async (call) => {
        const res = await call("why_file", { path: "src/logging/simple-logger.ts" });
        const idx = res.repoIndex as Array<Record<string, unknown>>;
        assert.equal(idx.length, 1);
        assert.equal(idx[0]!.tier, "test-anchored");
        assert.equal(idx[0]!.anchorStatus, "fresh");
        assert.equal(idx[0]!.attribution, "Active repo convention (cited code and test present on disk)");
        assert.equal(idx[0]!.summary, longClaim, "repoIndex must preserve full <=440-char claim without mid-sentence clipping");
      });
    } finally {
      process.chdir(prevCwd);
      rmSync(dir, { recursive: true, force: true });
      rmSync(otherDir, { recursive: true, force: true });
    }
  });

  it("calibrates v12 MCP attribution across all standing combinations without leaking internal anchoredPropose", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-v12-calib-")));
    const prevCwd = process.cwd();
    try {
      mkdirSync(join(dir, "src/test"), { recursive: true });
      writeFileSync(join(dir, "src/core.ts"), "export function enforcePolicy(x: string): string { return x; }\n");
      writeFileSync(join(dir, "src/test/core.test.ts"), "assert.equal(enforcePolicy('a'), 'a');\n");
      writeFileSync(join(dir, "src/other.ts"), "export const OTHER = 1;\n");
      writeFileSync(join(dir, "src/gone.ts"), "export const GONE = 1;\n");
      const goneAnchor = computeFileAnchor(dir, "src/gone.ts")!;
      rmSync(join(dir, "src/gone.ts"));

      const longClaim =
        "All diagnostic handlers across this repository must route text through enforcePolicy from src/core.ts so untrusted control bytes and malformed tokens never escape into terminal logs or build reports; unit tests in src/test/core.test.ts pin this invariant across every edge case.";
      assert.ok(longClaim.length > 260 && longClaim.length <= 440);

      const recTestFresh: RationaleRecord = {
        kind: "rationale", id: "v12-ta-fresh", ts: 1700000005000, v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: longClaim,
        files: ["src/core.ts", "src/test/core.test.ts"],
        anchors: captureFileAnchors(dir, ["src/core.ts", "src/test/core.test.ts"]),
        citations: [
          { path: "src/core.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["enforcePolicy"] },
          { path: "src/test/core.test.ts", lineStart: 1, lineEnd: 1, snippetHash: "b".repeat(32), witnessTokens: ["enforcePolicy"] },
        ],
      };
      const recCodeFresh: RationaleRecord = {
        kind: "rationale", id: "v12-code-fresh", ts: 1700000004000, v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: "enforcePolicy runs before serialization in src/core.ts.",
        files: ["src/core.ts"],
        anchors: captureFileAnchors(dir, ["src/core.ts"]),
        citations: [{ path: "src/core.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["enforcePolicy"] }],
      };
      const recNotifyFresh: RationaleRecord = {
        kind: "rationale", id: "v12-notify-fresh", ts: 1700000003000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "notify",
        excerpt: "enforcePolicy note from notify lane without citations.",
        files: ["src/core.ts"],
        anchors: captureFileAnchors(dir, ["src/core.ts"]),
      };
      const recStale: RationaleRecord = {
        kind: "rationale", id: "v12-stale", ts: 1700000002000, v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: "enforcePolicy legacy gone module rule.",
        files: ["src/core.ts"],
        anchors: [goneAnchor],
        citations: [{ path: "src/gone.ts", lineStart: 1, lineEnd: 1, snippetHash: "c".repeat(32), witnessTokens: ["GONE"] }],
      };

      process.chdir(dir);
      await withDurableRegistry([recTestFresh, recCodeFresh, recNotifyFresh, recStale], async (call) => {
        // Direct why_file on src/core.ts
        const direct = await call("why_file", { path: "src/core.ts", limit: 10 });
        assert.equal(direct.hiddenStale, 1);
        assert.equal(JSON.stringify(direct).includes("anchoredPropose"), false, "anchoredPropose must never leak on wire");
        const rats = direct.rationales as Array<Record<string, unknown>>;
        assert.deepEqual(rats.map((r) => [r.tier, r.anchorStatus, r.attribution]), [
          ["test-anchored", "fresh", "Active repo convention (cited code and test present on disk)"],
          ["candidate", "fresh", "Code-anchored repo convention (cited code present on disk; unreviewed)"],
          ["candidate", "fresh", "Unreviewed note (check current source before relying on it)"],
        ]);

        // Cross-file repoIndex on src/other.ts preserves full <=440-char claim and calibrated attributions
        const cross = await call("why_file", { path: "src/other.ts", limit: 10 });
        assert.equal(JSON.stringify(cross).includes("anchoredPropose"), false);
        const rel = cross.relatedRationales as Array<Record<string, unknown>> | undefined;
        // src/other.ts is same_dir as src/core.ts, so test relatedRationales attribution too
        assert.ok(rel && rel.length === 2);
        assert.equal(rel[0]!.attribution, "Active repo convention (cited code and test present on disk)");
        assert.equal(rel[1]!.attribution, "Code-anchored repo convention (cited code present on disk; unreviewed)");

        // search_knowledge calibrated attributions & hiddenStale
        const sk = await call("search_knowledge", { query: "enforcePolicy", kind: "rationale", limit: 10 });
        assert.equal(sk.hiddenStale, 1);
        assert.equal(JSON.stringify(sk).includes("anchoredPropose"), false);
        const skItems = sk.items as Array<Record<string, unknown>>;
        assert.deepEqual(skItems.map((i) => [i.id, i.tier, i.anchorStatus, i.attribution]), [
          ["v12-ta-fresh", "test-anchored", "fresh", "Active repo convention (cited code and test present on disk)"],
          ["v12-code-fresh", "candidate", "fresh", "Code-anchored repo convention (cited code present on disk; unreviewed)"],
          ["v12-notify-fresh", "candidate", "fresh", "Unreviewed note (check current source before relying on it)"],
        ]);

        // fetch_record returns consistent tier, anchorStatus, and attribution across fresh and stale
        const fTa = (await call("fetch_record", { id: "v12-ta-fresh" })).record as Record<string, unknown>;
        assert.equal(fTa.tier, "test-anchored");
        assert.equal(fTa.anchorStatus, "fresh");
        assert.equal(fTa.attribution, "Active repo convention (cited code and test present on disk)");
        const fCode = (await call("fetch_record", { id: "v12-code-fresh" })).record as Record<string, unknown>;
        assert.equal(fCode.attribution, "Code-anchored repo convention (cited code present on disk; unreviewed)");
        const fNotify = (await call("fetch_record", { id: "v12-notify-fresh" })).record as Record<string, unknown>;
        assert.equal(fNotify.attribution, "Unreviewed note (check current source before relying on it)");
        const fStale = (await call("fetch_record", { id: "v12-stale" })).record as Record<string, unknown>;
        assert.equal(fStale.anchorStatus, "stale");
        assert.equal(fStale.attribution, "Stale note (cited code no longer matches disk)");
      });

      // Verify repoIndex preserves full 440-char claim and enforces DEFAULT_REPO_INDEX_LIMIT = 10
      mkdirSync(join(dir, "src/isolated"), { recursive: true });
      writeFileSync(join(dir, "src/isolated/leaf.ts"), "export const LEAF = 1;\n");
      const manyRecords: RationaleRecord[] = [recTestFresh];
      for (let i = 0; i < 11; i += 1) {
        const modRel = `src/mod${i}.ts`;
        writeFileSync(join(dir, modRel), `export const M${i} = ${i};\n`);
        manyRecords.push({
          kind: "rationale", id: `v12-many-${i}`, ts: 1700000000000 + i, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: `Module M${i} invariant keeps numeric constant M${i} stable in ${modRel}.`,
          files: [modRel],
          anchors: captureFileAnchors(dir, [modRel]),
          citations: [{ path: modRel, lineStart: 1, lineEnd: 1, snippetHash: "d".repeat(32), witnessTokens: [`M${i}`] }],
        });
      }
      await withDurableRegistry(manyRecords, async (call) => {
        const res = await call("why_file", { path: "src/isolated/leaf.ts" });
        const idx = res.repoIndex as Array<Record<string, unknown>>;
        assert.equal(idx.length, 10, "DEFAULT_REPO_INDEX_LIMIT must cap repoIndex at 10");
        assert.equal(idx[0]!.id, "v12-ta-fresh");
        assert.equal(idx[0]!.summary, longClaim, "repoIndex must keep full <=440-char claim without '...' clipping");
        assert.equal(idx[0]!.attribution, "Active repo convention (cited code and test present on disk)");
      });
    } finally {
      process.chdir(prevCwd);
      rmSync(dir, { recursive: true, force: true });
    }
  });

  it("blocks high-fan-out barrel index.ts (> 8 relative imports) from acting as an imported_by bridge", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-v12-barrel-")));
    const prevCwd = process.cwd();
    try {
      mkdirSync(join(dir, "src/sub"), { recursive: true });
      mkdirSync(join(dir, "src/consumers"), { recursive: true });
      writeFileSync(join(dir, "src/sub/target.ts"), "export function targetFn() { return 1; }\n");
      for (let i = 0; i < 8; i += 1) {
        writeFileSync(join(dir, `src/sub/m${i}.ts`), `export const m${i} = ${i};\n`);
      }
      // Barrel with 9 relative re-exports (> 8) including ./sub/target.js
      const barrelLines = [
        `export { targetFn } from "./sub/target.js";`,
        ...Array.from({ length: 8 }, (_, i) => `export { m${i} } from "./sub/m${i}.js";`),
      ];
      writeFileSync(join(dir, "src/index.ts"), barrelLines.join("\n") + "\n");
      // Direct non-barrel consumer importing ../sub/target.js
      writeFileSync(join(dir, "src/consumers/use-target.ts"), `import { targetFn } from "../sub/target.js";\nexport const v = targetFn();\n`);

      const barrelRule: RationaleRecord = {
        kind: "rationale", id: "r-barrel", ts: 1700000002000, v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: "Barrel src/index.ts re-exports public modules for package callers.",
        files: ["src/index.ts"],
        anchors: captureFileAnchors(dir, ["src/index.ts"]),
        citations: [{ path: "src/index.ts", lineStart: 1, lineEnd: 1, snippetHash: "e".repeat(32), witnessTokens: ["targetFn"] }],
      };
      const consumerRule: RationaleRecord = {
        kind: "rationale", id: "r-consumer", ts: 1700000001000, v: 1, cwd: dir,
        agent: "generic", rationale_fidelity: "summary", source: "propose",
        excerpt: "use-target.ts wraps targetFn output safely for downstream consumers.",
        files: ["src/consumers/use-target.ts"],
        anchors: captureFileAnchors(dir, ["src/consumers/use-target.ts"]),
        citations: [{ path: "src/consumers/use-target.ts", lineStart: 1, lineEnd: 1, snippetHash: "f".repeat(32), witnessTokens: ["targetFn"] }],
      };

      process.chdir(dir);
      await withDurableRegistry([barrelRule, consumerRule], async (call) => {
        const res = await call("why_file", { path: "src/sub/target.ts" });
        const related = (res.relatedRationales as Array<Record<string, unknown>> | undefined) ?? [];
        const repoIdx = (res.repoIndex as Array<Record<string, unknown>> | undefined) ?? [];
        assert.deepEqual(related.map((r) => [r.relation, r.viaFile]), [["imported_by", "src/consumers/use-target.ts"]]);
        assert.equal(related.some((r) => r.viaFile === "src/index.ts"), false, "high-fan-out barrel must not bridge into relatedRationales");
        assert.ok(repoIdx.some((e) => e.id === "r-barrel"), "barrel rule must still surface in repoIndex");
      });
    } finally {
      process.chdir(prevCwd);
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("append-only lifecycle CLI: why --retire, --accept, --supersede (M2)", () => {
  /** Run `why` against real memory under `home`, in `cwd`, with exactly the given agent env. */
  function runLifecycle(
    cwd: string,
    home: string,
    argv: string[],
    env: { ROCKY_AGENT_SESSION?: string } = {},
  ): { code: number; said: string[]; out: string[] } {
    const prev = WHY_ENV_KEYS.map((key) => [key, process.env[key]] as const);
    const prevCwd = process.cwd();
    try {
      for (const key of WHY_ENV_KEYS) delete process.env[key];
      process.env.ROCKY_HOME = home;
      if (env.ROCKY_AGENT_SESSION !== undefined) process.env.ROCKY_AGENT_SESSION = env.ROCKY_AGENT_SESSION;
      process.chdir(cwd);
      const said: string[] = [];
      const out: string[] = [];
      const code = why(argv, { say: (line) => said.push(line), out: (line) => out.push(line) });
      for (const line of [...said, ...out]) assert.deepEqual(validateOutputLine(line), [], `violation on: ${line}`);
      return { code, said, out };
    } finally {
      process.chdir(prevCwd);
      for (const [key, value] of prev) {
        if (value === undefined) delete process.env[key];
        else process.env[key] = value;
      }
    }
  }

  function setup(): { dir: string; home: string; paths: ReturnType<typeof resolveRockyPaths>; cleanup: () => void } {
    const dir = mkdtempSync(join(tmpdir(), "rocky-m2-"));
    const home = join(dir, "home");
    writeFileSync(join(dir, "cache.ts"), "export const cacheMaxEntries = 50;\n", "utf8");
    return { dir, home, paths: resolveRockyPaths({ ROCKY_HOME: home }), cleanup: () => rmSync(dir, { recursive: true, force: true }) };
  }

  function reason(dir: string, paths: ReturnType<typeof resolveRockyPaths>, source: "human" | "propose", text: string): RationaleRecord {
    return recordRationale({
      cwd: dir,
      agent: source === "human" ? "human" : "generic",
      rationale_fidelity: "summary",
      source,
      text,
      files: ["cache.ts"],
      anchors: [computeFileAnchor(dir, "cache.ts")!],
    }, paths);
  }

  function rationales(paths: ReturnType<typeof resolveRockyPaths>): RationaleRecord[] {
    const loaded = loadMemoryChecked(paths.memory);
    assert.equal(loaded.coverage.skipped, 0);
    return loaded.records.filter((r): r is RationaleRecord => r.kind === "rationale");
  }

  it("--accept promotes a propose candidate to the derived human tier", () => {
    const { dir, home, paths, cleanup } = setup();
    try {
      const candidate = reason(dir, paths, "propose", "cacheMaxEntries bounds the cache.");
      const before = rationalesForFileWithStanding(rationales(paths), "cache.ts", dir, Date.now(), 5);
      assert.equal(before.entries[0]?.standing.tier, "candidate");

      const run = runLifecycle(dir, home, ["--accept", candidate.id]);
      assert.equal(run.code, 0);
      assert.deepEqual(run.said, ["Recorded reason accepted."]);

      const records = rationales(paths);
      const event = records.at(-1)!;
      assert.equal(event.v, 1);
      assert.equal(event.source, "accept");
      assert.equal(event.agent, "human");
      assert.equal(event.target, candidate.id);
      const after = rationalesForFileWithStanding(records, "cache.ts", dir, Date.now(), 5);
      assert.equal(after.entries.length, 1);
      assert.equal(after.entries[0]?.standing.tier, "human");
    } finally {
      cleanup();
    }
  });

  it("--retire hides the reason by default, keeps skipped === 0, and export exits 0", () => {
    const { dir, home, paths, cleanup } = setup();
    try {
      const stated = reason(dir, paths, "human", "cacheMaxEntries governs eviction.");
      const run = runLifecycle(dir, home, ["--retire", stated.id, "--reason", "Cache was rewritten."]);
      assert.equal(run.code, 0);
      assert.deepEqual(run.said, ["Recorded reason retired."]);

      const event = rationales(paths).at(-1)!;
      assert.equal(event.source, "retire");
      assert.equal(event.agent, "human");
      assert.equal(event.target, stated.id);
      assert.equal(event.excerpt, "Cache was rewritten.");

      const plain = runLifecycle(dir, home, [join(dir, "cache.ts")]);
      assert.equal(plain.said.some((l) => l.includes("cacheMaxEntries governs eviction")), false, plain.said.join("\n"));
      const all = runLifecycle(dir, home, ["--all", join(dir, "cache.ts")]);
      assert.equal(all.said.some((l) => l.includes("cacheMaxEntries governs eviction")), true, all.said.join("\n"));

      const exported: string[] = [];
      const prevHome = process.env.ROCKY_HOME;
      process.env.ROCKY_HOME = home;
      try {
        assert.equal(exportCommand([], { stdout: (line) => exported.push(line), say: () => {} }), 0);
      } finally {
        if (prevHome === undefined) delete process.env.ROCKY_HOME;
        else process.env.ROCKY_HOME = prevHome;
      }
      assert.equal(exported.length, 2);
      assert.equal((JSON.parse(exported[1]!) as RationaleRecord).source, "retire");
    } finally {
      cleanup();
    }
  });

  it("--supersede hides the old reason, records supersededBy, and rejects self or missing ids", () => {
    const { dir, home, paths, cleanup } = setup();
    try {
      const old = reason(dir, paths, "human", "Eviction runs on write.");
      const replacement = reason(dir, paths, "human", "Eviction runs on read and write.");

      assert.throws(() => runLifecycle(dir, home, ["--supersede", old.id, old.id]), CliUsageError);
      const missingOld = runLifecycle(dir, home, ["--supersede", "nope-1", replacement.id]);
      assert.equal(missingOld.code, 1);
      assert.deepEqual(missingOld.said, ["No recorded reason found with id nope-1."]);
      const missingNew = runLifecycle(dir, home, ["--supersede", old.id, "nope-2"]);
      assert.equal(missingNew.code, 1);
      assert.deepEqual(missingNew.said, ["No recorded reason found with id nope-2."]);
      assert.equal(rationales(paths).length, 2);

      const run = runLifecycle(dir, home, ["--supersede", old.id, replacement.id]);
      assert.equal(run.code, 0);
      assert.deepEqual(run.said, ["Recorded reason marked as superseded."]);
      const event = rationales(paths).at(-1)!;
      assert.equal(event.source, "supersede");
      assert.equal(event.target, old.id);
      assert.equal(event.supersededBy, replacement.id);

      const plain = runLifecycle(dir, home, [join(dir, "cache.ts")]);
      assert.equal(plain.said.some((l) => l.includes("Eviction runs on write.")), false, plain.said.join("\n"));
      assert.equal(plain.said.some((l) => l.includes("Eviction runs on read and write")), true, plain.said.join("\n"));

      // A lifecycle event is not a recorded reason, so it cannot be a target.
      const onEvent = runLifecycle(dir, home, ["--retire", event.id]);
      assert.equal(onEvent.code, 1);
      assert.deepEqual(onEvent.said, [`No recorded reason found with id ${event.id}.`]);
    } finally {
      cleanup();
    }
  });

  it("refuses every lifecycle flag under ROCKY_AGENT_SESSION, including a malformed value", () => {
    const { dir, home, paths, cleanup } = setup();
    try {
      const a = reason(dir, paths, "propose", "Candidate A.");
      const b = reason(dir, paths, "human", "Reason B.");
      for (const session of ["claude-code:sess-1", ":::"]) {
        for (const argv of [["--retire", b.id], ["--accept", a.id], ["--supersede", b.id, a.id]]) {
          const run = runLifecycle(dir, home, argv, { ROCKY_AGENT_SESSION: session });
          assert.equal(run.code, 1, `${session} ${argv.join(" ")}`);
          assert.deepEqual(run.said, ["Only a human can change the status of a recorded reason."]);
        }
      }
      assert.equal(rationales(paths).length, 2);
    } finally {
      cleanup();
    }
  });

  it("throws CliUsageError for missing or malformed lifecycle arguments", () => {
    const { dir, home, cleanup } = setup();
    try {
      for (const argv of [
        ["--retire"],
        ["--retire", "id-1", "--reason"],
        ["--retire", "id-1", "extra"],
        ["--retire", "bad id!"],
        ["--accept"],
        ["--accept", "id-1", "id-2"],
        ["--supersede", "id-1"],
        ["--supersede", "id-1", "id-2", "id-3"],
      ]) {
        assert.throws(() => runLifecycle(dir, home, argv), CliUsageError, argv.join(" "));
      }
    } finally {
      cleanup();
    }
  });
});

describe("MCP lifecycle standing in fetch_record and includeAll search", () => {
  it("projects retired, superseded, and promoted lifecycle state and calibrated attribution in fetch_record and search_knowledge(includeAll)", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-mcp-lifecycle-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-mcp-lifecycle-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    try {
      mkdirSync(join(dir, ".git"), { recursive: true });
      mkdirSync(join(dir, "src/test"), { recursive: true });
      mkdirSync(join(dir, ".rocky"), { recursive: true });
      writeFileSync(join(dir, "src/policy.ts"), "export function checkPolicyToken(x: string): boolean { return x.length > 0; }\n", "utf8");
      writeFileSync(join(dir, "src/test/policy.test.ts"), "assert.equal(checkPolicyToken('ok'), true);\n", "utf8");
      // Repo invariant promoted from r-promoted-inv without a local promote event
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        [
          "# Repo Invariants",
          "",
          "Invariant: checkPolicyToken must validate non-empty policy tokens.",
          "Guarded by: src/policy.ts",
          "Witness: checkPolicyToken",
          "Id: INV-POLICY-1",
          "Promoted-from: r-promoted-inv",
          "",
        ].join("\n"),
        "utf8",
      );

      const anchors = captureFileAnchors(dir, ["src/policy.ts", "src/test/policy.test.ts"]);
      const citations = [
        { path: "src/policy.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["checkPolicyToken"] },
        { path: "src/test/policy.test.ts", lineStart: 1, lineEnd: 1, snippetHash: "b".repeat(32), witnessTokens: ["checkPolicyToken"] },
      ];
      const baseTime = Date.now() - 10_000;
      const records: RationaleRecord[] = [
        {
          kind: "rationale", id: "r-retired", ts: baseTime + 1, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken retired rule with fresh test citations.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        {
          kind: "rationale", id: "r-superseded", ts: baseTime + 2, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken superseded rule with fresh test citations.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        {
          kind: "rationale", id: "r-superseded-unsafe", ts: baseTime + 3, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken superseded rule with sensitive replacement id.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        {
          kind: "rationale", id: "r-promoted-event", ts: baseTime + 4, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken promoted via local event.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        {
          kind: "rationale", id: "r-promoted-inv", ts: baseTime + 5, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken promoted via invariants file only.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        {
          kind: "rationale", id: "r-active", ts: baseTime + 6, v: 1, cwd: dir,
          agent: "generic", rationale_fidelity: "summary", source: "propose",
          excerpt: "checkPolicyToken active replacement convention.",
          files: ["src/policy.ts", "src/test/policy.test.ts"], anchors, citations,
        },
        // Lifecycle events
        {
          kind: "rationale", id: "ev-retire", ts: baseTime + 10, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "none", source: "retire",
          excerpt: "Retired.", target: "r-retired",
        },
        {
          kind: "rationale", id: "ev-supersede", ts: baseTime + 11, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "none", source: "supersede",
          excerpt: "Superseded.", target: "r-superseded", supersededBy: "r-active",
        },
        {
          kind: "rationale", id: "ev-supersede-unsafe", ts: baseTime + 12, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "none", source: "supersede",
          excerpt: "Superseded by high-entropy id.", target: "r-superseded-unsafe",
          supersededBy: "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
        },
        {
          kind: "rationale", id: "ev-promote", ts: baseTime + 13, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "none", source: "promote",
          excerpt: "Promoted.", target: "r-promoted-event",
        },
      ];

      process.chdir(dir);
      process.env.ROCKY_HOME = home;
      const paths = resolveRockyPaths({ ROCKY_HOME: home });
      writeFileSync(paths.memory, `${records.map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");

      const makeRegistry = (exposure: "sanitized" | "raw") => createToolRegistry({
        writeToolsEnabled: false,
        exposure,
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });

      const sanitized = makeRegistry("sanitized");
      const raw = makeRegistry("raw");
      const signal = new AbortController().signal;

      // fetch_record: retired
      const retiredRec = (await sanitized.call("fetch_record", { id: "r-retired" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.equal(retiredRec.hidden, true);
      assert.deepEqual(retiredRec.lifecycle, { retired: true, accepted: false, promoted: false });
      assert.equal(retiredRec.attribution, "Retired note (no longer active)");

      // fetch_record: superseded (safe id)
      const supRec = (await sanitized.call("fetch_record", { id: "r-superseded" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.equal(supRec.hidden, true);
      assert.deepEqual(supRec.lifecycle, { retired: true, accepted: false, promoted: false, supersededBy: "r-active" });
      assert.equal(supRec.attribution, "Superseded note (replaced by a newer rule)");

      // fetch_record: superseded (unsafe id redacted under sanitized, preserved under raw)
      const supUnsafeSan = (await sanitized.call("fetch_record", { id: "r-superseded-unsafe" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.deepEqual(supUnsafeSan.lifecycle, { retired: true, accepted: false, promoted: false, supersededBy: "[redacted]" });
      assert.equal(supUnsafeSan.attribution, "Superseded note (replaced by a newer rule)");
      const supUnsafeRaw = (await raw.call("fetch_record", { id: "r-superseded-unsafe" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.deepEqual(supUnsafeRaw.lifecycle, {
        retired: true, accepted: false, promoted: false, supersededBy: "ghp_1234567890abcdefghijklmnopqrstuvwxyz",
      });

      // fetch_record: promoted via local promote event
      const promEventRec = (await sanitized.call("fetch_record", { id: "r-promoted-event" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.equal(promEventRec.hidden, true);
      assert.deepEqual(promEventRec.lifecycle, { retired: false, accepted: false, promoted: true });
      assert.equal(promEventRec.attribution, "Promoted to repo invariant (.rocky/invariants.md)");

      // fetch_record: promoted via .rocky/invariants.md without local promote event
      const promInvRec = (await sanitized.call("fetch_record", { id: "r-promoted-inv" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.equal(promInvRec.hidden, true);
      assert.deepEqual(promInvRec.lifecycle, { retired: false, accepted: false, promoted: true });
      assert.equal(promInvRec.attribution, "Promoted to repo invariant (.rocky/invariants.md)");

      // fetch_record: active replacement keeps active attribution and hidden: false
      const activeRec = (await sanitized.call("fetch_record", { id: "r-active" }, signal)).structuredContent.record as Record<string, unknown>;
      assert.equal(activeRec.hidden, false);
      assert.deepEqual(activeRec.lifecycle, { retired: false, accepted: false, promoted: false });
      assert.equal(activeRec.attribution, "Active repo convention (cited code and test present on disk)");

      // search_knowledge({ includeAll: true }) stays calibrated for retired, superseded, and promoted hits
      const searchAll = (await sanitized.call("search_knowledge", { query: "checkPolicyToken", kind: "rationale", includeAll: true, limit: 20 }, signal)).structuredContent;
      const items = searchAll.items as Array<Record<string, unknown>>;
      const byId = new Map(items.map((item) => [item.id, item]));
      assert.equal(byId.get("r-retired")?.attribution, "Retired note (no longer active)");
      assert.deepEqual(byId.get("r-retired")?.lifecycle, { retired: true, accepted: false, promoted: false });
      assert.equal(byId.get("r-superseded")?.attribution, "Superseded note (replaced by a newer rule)");
      assert.deepEqual(byId.get("r-superseded")?.lifecycle, { retired: true, accepted: false, promoted: false, supersededBy: "r-active" });
      assert.deepEqual(byId.get("r-superseded-unsafe")?.lifecycle, { retired: true, accepted: false, promoted: false, supersededBy: "[redacted]" });
      assert.equal(byId.get("r-promoted-event")?.attribution, "Promoted to repo invariant (.rocky/invariants.md)");
      assert.equal(byId.get("r-promoted-inv")?.attribution, "Promoted to repo invariant (.rocky/invariants.md)");
      assert.equal(byId.get("r-active")?.attribution, "Active repo convention (cited code and test present on disk)");
      assert.equal(byId.get("r-active")?.lifecycle, undefined);

      // why_file({ includeAll: true }) also returns lifecycle-aware attribution
      const whyAll = (await sanitized.call("why_file", { path: "src/policy.ts", includeAll: true, limit: 10 }, signal)).structuredContent;
      const whyRats = whyAll.rationales as Array<Record<string, unknown>>;
      const retiredWhy = whyRats.find((r) => String(r.text).includes("retired rule"));
      const supersededWhy = whyRats.find((r) => String(r.text).includes("superseded rule with fresh"));
      const promotedWhy = whyRats.find((r) => String(r.text).includes("promoted via local event"));
      assert.equal(retiredWhy?.attribution, "Retired note (no longer active)");
      assert.equal(supersededWhy?.attribution, "Superseded note (replaced by a newer rule)");
      assert.equal(promotedWhy?.attribution, "Promoted to repo invariant (.rocky/invariants.md)");
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("MCP stop guidance, clean empty coverage, and neighbor hiddenStale", () => {
  it("emits staleGuidance and complete coverage on drifted direct, importing neighbor, and search queries within byte caps", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-drift-stop-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-drift-stop-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/billing.ts"), "export function chargeInvoice(amount: number) { return amount * 100; }\n", "utf8");
      writeFileSync(join(dir, "src/checkout.ts"), 'import { chargeInvoice } from "./billing.js";\nexport const runCheckout = (n: number) => chargeInvoice(n);\n', "utf8");
      writeFileSync(join(dir, "src/legacy-billing.ts"), "export const LEGACY_FEE_CENTS = 50;\n", "utf8");
      const goneAnchor = computeFileAnchor(dir, "src/legacy-billing.ts")!;
      rmSync(join(dir, "src/legacy-billing.ts"));

      const staleRule: RationaleRecord = {
        kind: "rationale",
        id: "r-drift-billing",
        ts: Date.now() - 5_000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        excerpt: "Always add LEGACY_FEE_CENTS surcharge in billing settlement.",
        files: ["src/billing.ts"],
        anchors: [goneAnchor],
        citations: [{ path: "src/legacy-billing.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["LEGACY_FEE_CENTS"] }],
      };

      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, `${JSON.stringify(staleRule)}\n`, "utf8");
      process.chdir(dir);

      const registry = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const signal = new AbortController().signal;

      // 1. Direct drifted why_file
      const directRes = await registry.call("why_file", { path: "src/billing.ts" }, signal);
      const direct = directRes.structuredContent as Record<string, unknown>;
      const directText = directRes.content[0]!.text;
      assert.deepEqual(direct.items, []);
      assert.deepEqual(direct.rationales, []);
      assert.equal(direct.hiddenStale, 1);
      assert.equal(direct.coverageStatus, "complete");
      assert.equal(direct.coverageIncomplete, false);
      assert.equal((direct.memoryCoverage as { complete: boolean }).complete, true);
      assert.equal(typeof direct.staleGuidance, "string");
      assert.match(String(direct.staleGuidance), /trust current code on disk/i);
      assert.equal(directText.includes("LEGACY_FEE_CENTS"), false, "must never leak retired symbol names");
      assert.equal(directText.includes("surcharge"), false, "must never leak stale rationale excerpt");
      assert.ok(Buffer.byteLength(directText, "utf8") < 550, `direct why_file payload ${Buffer.byteLength(directText, "utf8")} B must be < 550 B`);

      // 2. Importing neighbor why_file
      const neighborRes = await registry.call("why_file", { path: "src/checkout.ts" }, signal);
      const neighbor = neighborRes.structuredContent as Record<string, unknown>;
      const neighborText = neighborRes.content[0]!.text;
      assert.deepEqual(neighbor.items, []);
      assert.deepEqual(neighbor.rationales, []);
      assert.equal(neighbor.hiddenStale, 1);
      assert.equal(neighbor.coverageStatus, "complete");
      assert.equal(neighbor.coverageIncomplete, false);
      assert.equal(typeof neighbor.staleGuidance, "string");
      assert.equal(neighborText.includes("LEGACY_FEE_CENTS"), false);
      assert.equal(neighborText.includes("surcharge"), false);
      assert.ok(Buffer.byteLength(neighborText, "utf8") < 550, `neighbor why_file payload ${Buffer.byteLength(neighborText, "utf8")} B must be < 550 B`);

      // 3. Drifted search_knowledge
      const searchRes = await registry.call("search_knowledge", { query: "LEGACY_FEE_CENTS surcharge", kind: "rationale" }, signal);
      const search = searchRes.structuredContent as Record<string, unknown>;
      const searchText = searchRes.content[0]!.text;
      assert.deepEqual(search.items, []);
      assert.equal(search.hiddenStale, 1);
      assert.equal(typeof search.staleGuidance, "string");
      assert.match(String(search.staleGuidance), /trust current code on disk/i);
      assert.equal(searchText.includes("LEGACY_FEE_CENTS"), false);
      assert.equal(searchText.includes("surcharge"), false);
      assert.ok(Buffer.byteLength(searchText, "utf8") < 500, `search_knowledge payload ${Buffer.byteLength(searchText, "utf8")} B must be < 500 B`);

      // 4. Tool descriptions explain hiddenStale stop guidance
      const whyDef = registry.list().find((t) => t.name === "why_file");
      const searchDef = registry.list().find((t) => t.name === "search_knowledge");
      assert.match(whyDef?.description ?? "", /hiddenStale/u);
      assert.match(whyDef?.description ?? "", /trust current code on disk/i);
      assert.match(searchDef?.description ?? "", /hiddenStale/u);
      assert.match(searchDef?.description ?? "", /trust current code on disk/i);
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("deduplicates multi-file stale rationales, suppresses resolved neighbor drift, and omits staleGuidance when active results exist", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-drift-dedup-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-drift-dedup-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/billing.ts"), "export function chargeInvoice(amount: number) { return amount * 100; }\n", "utf8");
      writeFileSync(join(dir, "src/checkout.ts"), 'import { chargeInvoice } from "./billing.js";\nexport const runCheckout = (n: number) => chargeInvoice(n);\n', "utf8");
      writeFileSync(join(dir, "src/gone.ts"), "export const GONE_CONST = 1;\n", "utf8");
      const goneAnchor = computeFileAnchor(dir, "src/gone.ts")!;
      rmSync(join(dir, "src/gone.ts"));

      const multiFileStale: RationaleRecord = {
        kind: "rationale",
        id: "r-multi-stale",
        ts: Date.now() - 4_000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        excerpt: "GONE_CONST governs both billing and checkout.",
        files: ["src/billing.ts", "src/checkout.ts"],
        anchors: [goneAnchor],
        citations: [{ path: "src/gone.ts", lineStart: 1, lineEnd: 1, snippetHash: "b".repeat(32), witnessTokens: ["GONE_CONST"] }],
      };

      // Deduplication: multi-file stale rationale touching both target and neighbor counts once
      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, `${JSON.stringify(multiFileStale)}\n`, "utf8");
      process.chdir(dir);
      const makeRegistry = () => createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const signal = new AbortController().signal;

      const deduped = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(deduped.hiddenStale, 1, "multi-file stale rationale must be deduplicated by record ID");

      // Resolved neighbor drift: active proposedSupersedes suppresses neighbor hiddenStale
      const replacement: RationaleRecord = {
        kind: "rationale",
        id: "r-multi-replacement",
        ts: Date.now() - 1_000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        proposedSupersedes: "r-multi-stale",
        excerpt: "chargeInvoice converts whole units to cents directly.",
        files: ["src/billing.ts"],
        anchors: captureFileAnchors(dir, ["src/billing.ts"]),
        citations: [{ path: "src/billing.ts", lineStart: 1, lineEnd: 1, snippetHash: "c".repeat(32), witnessTokens: ["chargeInvoice"] }],
      };
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(multiFileStale)}\n${JSON.stringify(replacement)}\n`,
        "utf8",
      );
      const resolvedNeighbor = (await makeRegistry().call("why_file", { path: "src/checkout.ts" }, signal)).structuredContent;
      assert.equal("hiddenStale" in resolvedNeighbor, false, "resolved neighbor drift must suppress hiddenStale");
      assert.equal("staleGuidance" in resolvedNeighbor, false, "populated response must omit staleGuidance");

      // Active non-stale results alongside an unrelated unresolved stale record omit staleGuidance
      const activeBilling: RationaleRecord = {
        kind: "rationale",
        id: "r-active-billing",
        ts: Date.now() - 2_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "summary",
        source: "human",
        excerpt: "chargeInvoice keeps integer cents for GONE_CONST migration.",
        files: ["src/billing.ts"],
        anchors: captureFileAnchors(dir, ["src/billing.ts"]),
      };
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(multiFileStale)}\n${JSON.stringify(activeBilling)}\n`,
        "utf8",
      );
      const activeWhy = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(activeWhy.hiddenStale, 1);
      assert.equal("staleGuidance" in activeWhy, false, "why_file with active rationales must omit staleGuidance");

      const activeSearch = (await makeRegistry().call("search_knowledge", { query: "GONE_CONST", kind: "rationale" }, signal)).structuredContent;
      assert.equal(activeSearch.hiddenStale, 1);
      assert.equal("staleGuidance" in activeSearch, false, "search_knowledge with active hits must omit staleGuidance");
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("emits staleGuidance on drifted direct and 1-hop neighbor why_file calls even when repoIndex is non-empty, and omits it when file-scoped active or 1-hop related rationales exist", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-drift-repoindex-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-drift-repoindex-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src/billing"), { recursive: true });
      mkdirSync(join(dir, "src/auth"), { recursive: true });
      writeFileSync(join(dir, "src/billing/invoice.ts"), "export function chargeInvoice(amount: number) { return amount * 100; }\n", "utf8");
      writeFileSync(join(dir, "src/billing/checkout.ts"), 'import { chargeInvoice } from "./invoice.js";\nexport const runCheckout = (n: number) => chargeInvoice(n);\n', "utf8");
      writeFileSync(join(dir, "src/auth/session.ts"), "export const SESSION_TTL_SECONDS = 3600;\n", "utf8");
      writeFileSync(join(dir, "src/billing/legacy-fee.ts"), "export const LEGACY_FEE_CENTS = 50;\n", "utf8");
      const goneAnchor = computeFileAnchor(dir, "src/billing/legacy-fee.ts")!;
      rmSync(join(dir, "src/billing/legacy-fee.ts"));

      const staleBillingRule: RationaleRecord = {
        kind: "rationale",
        id: "r-drift-billing-repoindex",
        ts: Date.now() - 5_000,
        v: 1,
        cwd: dir,
        agent: "generic",
        rationale_fidelity: "summary",
        source: "propose",
        excerpt: "Always add LEGACY_FEE_CENTS surcharge in billing settlement.",
        files: ["src/billing/invoice.ts"],
        anchors: [goneAnchor],
        citations: [{ path: "src/billing/legacy-fee.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["LEGACY_FEE_CENTS"] }],
      };

      const unrelatedActiveRule: RationaleRecord = {
        kind: "rationale",
        id: "r-active-auth-session",
        ts: Date.now() - 3_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "summary",
        source: "human",
        excerpt: "Keep SESSION_TTL_SECONDS at 3600 so refresh rotation matches gateway cookies.",
        files: ["src/auth/session.ts"],
        anchors: captureFileAnchors(dir, ["src/auth/session.ts"]),
      };

      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(staleBillingRule)}\n${JSON.stringify(unrelatedActiveRule)}\n`,
        "utf8",
      );
      process.chdir(dir);

      const makeRegistry = () => createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const signal = new AbortController().signal;

      // 1. Direct drifted why_file with unrelated active rule in repoIndex
      const directRes = await makeRegistry().call("why_file", { path: "src/billing/invoice.ts" }, signal);
      const direct = directRes.structuredContent as Record<string, unknown>;
      const directText = directRes.content[0]!.text;
      assert.deepEqual(direct.items, []);
      assert.deepEqual(direct.rationales, []);
      assert.ok(Array.isArray(direct.repoIndex) && direct.repoIndex.length >= 1, "unrelated active rule must populate repoIndex");
      assert.equal(direct.hiddenStale, 1);
      assert.equal(direct.coverageStatus, "complete");
      assert.equal(direct.coverageIncomplete, false);
      assert.equal(typeof direct.staleGuidance, "string", "repoIndex must not suppress staleGuidance on drifted direct why_file");
      assert.match(String(direct.staleGuidance), /trust current code on disk/i);
      assert.equal(directText.includes("LEGACY_FEE_CENTS"), false, "must never leak retired symbol names");
      assert.equal(directText.includes("surcharge"), false, "must never leak stale rationale excerpt");
      assert.ok(Buffer.byteLength(directText, "utf8") <= 1_800, `direct why_file payload ${Buffer.byteLength(directText, "utf8")} B must be <= 1,800 B`);

      // 2. 1-hop importing neighbor why_file with unrelated active rule in repoIndex
      const neighborRes = await makeRegistry().call("why_file", { path: "src/billing/checkout.ts" }, signal);
      const neighbor = neighborRes.structuredContent as Record<string, unknown>;
      const neighborText = neighborRes.content[0]!.text;
      assert.deepEqual(neighbor.items, []);
      assert.deepEqual(neighbor.rationales, []);
      assert.ok(Array.isArray(neighbor.repoIndex) && neighbor.repoIndex.length >= 1, "unrelated active rule must populate repoIndex on neighbor call");
      assert.equal(neighbor.hiddenStale, 1);
      assert.equal(neighbor.coverageStatus, "complete");
      assert.equal(neighbor.coverageIncomplete, false);
      assert.equal(typeof neighbor.staleGuidance, "string", "repoIndex must not suppress staleGuidance on drifted 1-hop neighbor why_file");
      assert.match(String(neighbor.staleGuidance), /trust current code on disk/i);
      assert.equal(neighborText.includes("LEGACY_FEE_CENTS"), false, "must never leak retired symbol names");
      assert.equal(neighborText.includes("surcharge"), false, "must never leak stale rationale excerpt");
      assert.ok(Buffer.byteLength(neighborText, "utf8") <= 1_800, `neighbor why_file payload ${Buffer.byteLength(neighborText, "utf8")} B must be <= 1,800 B`);

      // 3. Guard: when a file-scoped active rationale exists alongside repoIndex and hiddenStale > 0,
      //    staleGuidance stays omitted on both the direct file and its 1-hop importing neighbor.
      const activeBillingRule: RationaleRecord = {
        kind: "rationale",
        id: "r-active-billing-cents",
        ts: Date.now() - 1_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "summary",
        source: "human",
        excerpt: "chargeInvoice multiplies whole currency units by 100 to stay in integer cents.",
        files: ["src/billing/invoice.ts"],
        anchors: captureFileAnchors(dir, ["src/billing/invoice.ts"]),
      };
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(staleBillingRule)}\n${JSON.stringify(unrelatedActiveRule)}\n${JSON.stringify(activeBillingRule)}\n`,
        "utf8",
      );

      const activeDirect = (await makeRegistry().call("why_file", { path: "src/billing/invoice.ts" }, signal)).structuredContent as Record<string, unknown>;
      assert.ok(Array.isArray(activeDirect.rationales) && activeDirect.rationales.length >= 1);
      assert.ok(Array.isArray(activeDirect.repoIndex) && activeDirect.repoIndex.length >= 1);
      assert.equal(activeDirect.hiddenStale, 1);
      assert.equal("staleGuidance" in activeDirect, false, "direct file-scoped active rationale must omit staleGuidance");

      const activeNeighbor = (await makeRegistry().call("why_file", { path: "src/billing/checkout.ts" }, signal)).structuredContent as Record<string, unknown>;
      assert.ok(Array.isArray(activeNeighbor.relatedRationales) && activeNeighbor.relatedRationales.length >= 1);
      assert.ok(Array.isArray(activeNeighbor.repoIndex) && activeNeighbor.repoIndex.length >= 1);
      assert.equal(activeNeighbor.hiddenStale, 1);
      assert.equal("staleGuidance" in activeNeighbor, false, "1-hop related active rationale must omit staleGuidance");
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("preserves coverageIncomplete: true for incomplete scans, ambiguous paths, and truncated triples", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-cov-preserve-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-cov-preserve-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/billing.ts"), "export const X = 1;\n", "utf8");
      process.chdir(dir);
      const makeRegistry = () => createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const signal = new AbortController().signal;

      // 1. Incomplete memory scan (corrupt JSONL line)
      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, "not-valid-json\n", "utf8");
      const corrupt = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(corrupt.coverageIncomplete, true);
      assert.equal(corrupt.coverageStatus, "unknown");

      // 2. Ambiguous suffix path across two triples
      const mkTriple = (id: string, filePath: string, coverageStatus: "complete" | "truncated", truncatedFiles: number) => ({
        kind: "triple",
        id,
        ts: Date.now() - 1_000,
        cwd: "/other-repo",
        schemaV: 1,
        agent: "codex",
        origin: "agent-hook",
        intent: { text: "update file" },
        mechanism: {
          files: [{ path: filePath, plusMinus: [1, 0], props: [id], provenance: "tool-observed" }],
          truncatedFiles,
          baseline: "captured",
          coverageStatus,
        },
      });
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(mkTriple("t1", "one/src/billing.ts", "complete", 0))}\n${JSON.stringify(mkTriple("t2", "two/src/billing.ts", "complete", 0))}\n`,
        "utf8",
      );
      const ambiguous = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(ambiguous.ambiguousPath, true);
      assert.equal(ambiguous.coverageIncomplete, true);
      assert.equal(ambiguous.coverageStatus, "unknown");

      // 3. Truncated triple in durable memory (unmatched -> unknown + incomplete; matched -> truncated + incomplete)
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(mkTriple("t3", "src/other.ts", "truncated", 2))}\n`,
        "utf8",
      );
      const unmatchedTruncated = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(unmatchedTruncated.coverageIncomplete, true);
      assert.equal(unmatchedTruncated.coverageStatus, "unknown");
      assert.equal((unmatchedTruncated.possible as unknown[]).length, 1);

      const matchedTriple = {
        ...mkTriple("t4", "src/billing.ts", "truncated", 2),
        cwd: dir,
        platform: process.platform,
      };
      writeFileSync(
        resolveRockyPaths({ ROCKY_HOME: home }).memory,
        `${JSON.stringify(matchedTriple)}\n`,
        "utf8",
      );
      const matchedTruncated = (await makeRegistry().call("why_file", { path: "src/billing.ts" }, signal)).structuredContent;
      assert.equal(matchedTruncated.coverageIncomplete, true);
      assert.equal(matchedTruncated.coverageStatus, "unknown");
      assert.equal((matchedTruncated.items as Array<Record<string, unknown>>)[0]?.coverageStatus, "truncated");
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("MCP overview mode and P0 hardening", () => {
  it("rejects search_knowledge filters without query while normalizing empty/whitespace query to overview", async () => {
    const registry = createToolRegistry({
      writeToolsEnabled: false,
      exposure: "sanitized",
      memory: createMemoryQueries(() => []),
      recallWithAi: disabledRecallWithAi,
      cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
    });
    const signal = new AbortController().signal;
    for (const badArgs of [
      { kind: "rationale" },
      { limit: 5 },
      { includeAll: true },
      { kind: "failure", limit: 3 },
      { query: "", kind: "rationale" },
      { query: "   ", limit: 5 },
    ]) {
      await assert.rejects(
        registry.call("search_knowledge", badArgs, signal),
        (err: unknown) => {
          assert.ok(err instanceof McpInvalidParamsError);
          assert.match(err.safeHint ?? "", /pass \{\} for repo overview/i);
          return true;
        },
      );
    }
    const baseline = await registry.call("search_knowledge", {}, signal);
    assert.equal(baseline.structuredContent.mode, "overview");
    assert.deepEqual((await registry.call("search_knowledge", { query: "" }, signal)).structuredContent, baseline.structuredContent);
    assert.deepEqual((await registry.call("search_knowledge", { query: "   " }, signal)).structuredContent, baseline.structuredContent);
  });

  it("handles empty, all-stale, stale-with-other-evidence, and mixed lifecycle overview states", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-overview-states-")));
    const otherDir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-overview-other-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-overview-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, ".git"), { recursive: true });
      mkdirSync(join(dir, "packages/core/router"), { recursive: true });
      mkdirSync(join(dir, ".rocky"), { recursive: true });
      mkdirSync(join(otherDir, "src"), { recursive: true });
      const routerPath = "packages/core/router/router-execution-context.ts";
      writeFileSync(join(dir, routerPath), "export const CURRENT_HOOK = 2;\nexport function bindContext() { return CURRENT_HOOK; }\n", "utf8");
      writeFileSync(join(otherDir, "src/other.ts"), "export const OTHER_RULE = 1;\n", "utf8");
      process.chdir(dir);

      const memFile = resolveRockyPaths({ ROCKY_HOME: home }).memory;
      const makeRegistry = (exposure: "sanitized" | "raw" = "sanitized") => createToolRegistry({
        writeToolsEnabled: false,
        exposure,
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const signal = new AbortController().signal;

      // 1. Empty store
      writeFileSync(memFile, "", "utf8");
      const emptyRes = await makeRegistry().call("search_knowledge", {}, signal);
      const emptyBody = emptyRes.structuredContent as Record<string, unknown>;
      assert.equal(emptyBody.mode, "overview");
      assert.deepEqual(emptyBody.repoIndex, []);
      assert.deepEqual(emptyBody.counts, { activeRules: 0, failures: 0, triples: 0 });
      assert.equal(emptyBody.truncated, false);
      assert.equal(emptyBody.staleGuidance, undefined);
      assert.ok(Buffer.byteLength(emptyRes.content[0]!.text, "utf8") < 500);

      // 2. All rules stale -> emits staleGuidance within <500 B without leaking stale text
      const now = Date.now();
      const staleRule: RationaleRecord = {
        kind: "rationale",
        id: "r-stale-only",
        ts: now - 5_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "Always use OLD_REMOVED_HOOK in router context.",
        files: [routerPath],
        anchors: [{ path: routerPath, digest: "0".repeat(32) }],
        citations: [{ path: routerPath, lineStart: 1, lineEnd: 1, snippetHash: "1".repeat(32), witnessTokens: ["OLD_REMOVED_HOOK"] }],
        claimSymbols: ["OLD_REMOVED_HOOK"],
      };
      writeFileSync(memFile, `${JSON.stringify(staleRule)}\n`, "utf8");
      const allStaleRes = await makeRegistry().call("search_knowledge", {}, signal);
      const allStaleBody = allStaleRes.structuredContent as Record<string, unknown>;
      const allStaleText = allStaleRes.content[0]!.text;
      assert.deepEqual(allStaleBody.repoIndex, []);
      assert.equal(allStaleBody.hiddenStale, 1);
      assert.match(String(allStaleBody.staleGuidance), /trust current code on disk/i);
      assert.equal(allStaleText.includes("OLD_REMOVED_HOOK"), false);
      assert.ok(Buffer.byteLength(allStaleText, "utf8") < 580, `all-stale overview ${Buffer.byteLength(allStaleText, "utf8")} B must be < 580 B`);

      // 3. All rules stale + repo failure exists -> omits absolute stop staleGuidance
      const repoFailure = {
        kind: "failure",
        id: "f-repo-1",
        ts: now - 4_000,
        cwd: dir,
        cmd: "npm test",
        exitCode: 1,
        fingerprint: "a1b2c3d4e5f60708",
        signature: ["TypeError: router failed"],
        excerpt: "TypeError: router failed",
        origin: "run",
      };
      writeFileSync(memFile, `${JSON.stringify(staleRule)}\n${JSON.stringify(repoFailure)}\n`, "utf8");
      const staleWithFailure = (await makeRegistry().call("search_knowledge", {}, signal)).structuredContent as Record<string, unknown>;
      assert.deepEqual(staleWithFailure.repoIndex, []);
      assert.equal(staleWithFailure.hiddenStale, 1);
      assert.equal(staleWithFailure.staleGuidance, undefined);
      assert.deepEqual(staleWithFailure.counts, { activeRules: 0, failures: 1, triples: 0 });

      // 4. Mixed active + stale + retired + promoted + cross-cwd + replacement + virtual invariant with unsafe Id
      const anchor = computeFileAnchor(dir, routerPath)!;
      const otherAnchor = computeFileAnchor(otherDir, "src/other.ts")!;
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        [
          "Invariant: Keep CURRENT_HOOK enabled for router binding.",
          "Id: /synthetic/path",
          "Promoted-from: r-promoted",
          `Guarded by: ${routerPath}`,
          "Witness: CURRENT_HOOK",
          "",
        ].join("\n"),
        "utf8",
      );
      const activeRule: RationaleRecord = {
        kind: "rationale",
        id: "r-active-1",
        ts: now - 3_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "bindContext reads CURRENT_HOOK directly from router execution context.",
        files: [routerPath],
        anchors: [anchor],
        citations: [{ path: routerPath, lineStart: 2, lineEnd: 2, snippetHash: "2".repeat(32), witnessTokens: ["bindContext", "CURRENT_HOOK"] }],
        claimSymbols: ["bindContext", "CURRENT_HOOK"],
      };
      const replacedStale: RationaleRecord = {
        ...staleRule,
        id: "r-replaced-stale",
        ts: now - 6_000,
      };
      const replacementActive: RationaleRecord = {
        ...activeRule,
        id: "r-replacement-active",
        ts: now - 2_000,
        proposedSupersedes: "r-replaced-stale",
      };
      const retiredRule: RationaleRecord = {
        ...activeRule,
        id: "r-retired-1",
        ts: now - 7_000,
      };
      const retireEvent: RationaleRecord = {
        kind: "rationale",
        id: "r-retire-evt",
        ts: now - 1_500,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "summary",
        source: "retire",
        excerpt: "retired",
        target: "r-retired-1",
      };
      const promotedLocal: RationaleRecord = {
        ...activeRule,
        id: "r-promoted",
        ts: now - 8_000,
      };
      const otherCwdRule: RationaleRecord = {
        kind: "rationale",
        id: "r-other-cwd",
        ts: now - 1_000,
        v: 1,
        cwd: otherDir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "OTHER_RULE belongs to another directory.",
        files: ["src/other.ts"],
        anchors: [otherAnchor],
        citations: [{ path: "src/other.ts", lineStart: 1, lineEnd: 1, snippetHash: "3".repeat(32), witnessTokens: ["OTHER_RULE"] }],
        claimSymbols: ["OTHER_RULE"],
      };
      writeFileSync(
        memFile,
        [staleRule, replacedStale, replacementActive, activeRule, retiredRule, retireEvent, promotedLocal, otherCwdRule, repoFailure]
          .map((r) => JSON.stringify(r))
          .join("\n") + "\n",
        "utf8",
      );

      const mixedRes = await makeRegistry("sanitized").call("search_knowledge", {}, signal);
      const mixed = mixedRes.structuredContent as {
        repoIndex: Array<{ id: string; tier: string; files: string[]; invariantId?: string }>;
        hiddenStale: number;
        staleGuidance?: string;
        counts: { activeRules: number; failures: number; triples: number };
      };
      assert.equal(mixed.repoIndex[0]?.tier, "repo-invariant");
      assert.equal(mixed.repoIndex[0]?.id, "[redacted]");
      assert.equal(mixed.repoIndex[0]?.invariantId, "[redacted]");
      assert.equal(mixed.repoIndex[0]?.files[0], routerPath);
      const ids = mixed.repoIndex.map((entry) => entry.id);
      assert.equal(ids.includes("r-active-1"), true);
      assert.equal(ids.includes("r-replacement-active"), true);
      assert.equal(ids.includes("r-retired-1"), false);
      assert.equal(ids.includes("r-promoted"), false);
      assert.equal(ids.includes("r-other-cwd"), false);
      // Only `r-stale-only` counts as hiddenStale; `r-replaced-stale` is covered by replacementActive.
      assert.equal(mixed.hiddenStale, 1);
      assert.equal(mixed.staleGuidance, undefined);
      assert.deepEqual(mixed.counts, { activeRules: 3, failures: 1, triples: 0 });
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(otherDir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("discloses >10 active rules, >64 candidate cap, 4 KiB byte cap, and commits handles only for surviving entries", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-overview-caps-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-overview-caps-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/core.ts"), "export const ACTIVE_GUARD = 1;\n", "utf8");
      process.chdir(dir);
      const anchor = computeFileAnchor(dir, "src/core.ts")!;
      const memFile = resolveRockyPaths({ ROCKY_HOME: home }).memory;
      const now = Date.now();
      const signal = new AbortController().signal;

      // 1. 12 short active rules -> repoIndex capped at 10, activeRules=12, truncated=true
      const twelveRules: RationaleRecord[] = Array.from({ length: 12 }, (_, idx) => ({
        kind: "rationale",
        id: `r-twelve-${idx}`,
        ts: now - (12 - idx) * 1_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: `Rule #${idx} keeps ACTIVE_GUARD enabled.`,
        files: ["src/core.ts"],
        anchors: [anchor],
        citations: [{ path: "src/core.ts", lineStart: 1, lineEnd: 1, snippetHash: "a".repeat(32), witnessTokens: ["ACTIVE_GUARD"] }],
        claimSymbols: ["ACTIVE_GUARD"],
      }));
      writeFileSync(memFile, `${twelveRules.map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");
      const twelveReg = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
      });
      const twelveBody = (await twelveReg.call("search_knowledge", {}, signal)).structuredContent as {
        repoIndex: unknown[];
        counts: { activeRules: number };
        truncated: boolean;
      };
      assert.equal(twelveBody.repoIndex.length, 10);
      assert.equal(twelveBody.counts.activeRules, 12);
      assert.equal(twelveBody.truncated, true);

      // 2. 69 newest stale + 1 oldest active -> candidatesTruncated disclosed and no absolute staleGuidance
      const oldestActive: RationaleRecord = {
        ...twelveRules[0]!,
        id: "r-oldest-active",
        ts: now - 100_000,
      };
      const sixtyNineStale: RationaleRecord[] = Array.from({ length: 69 }, (_, idx) => ({
        kind: "rationale",
        id: `r-stale-${idx}`,
        ts: now - (69 - idx) * 1_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: `Stale #${idx} uses REMOVED_SYM_${idx}.`,
        files: ["src/core.ts"],
        anchors: [{ path: "src/core.ts", digest: "0".repeat(32) }],
        citations: [{ path: "src/core.ts", lineStart: 1, lineEnd: 1, snippetHash: "b".repeat(32), witnessTokens: [`REMOVED_SYM_${idx}`] }],
        claimSymbols: [`REMOVED_SYM_${idx}`],
      }));
      writeFileSync(memFile, `${[oldestActive, ...sixtyNineStale].map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");
      const cap64Body = (await twelveReg.call("search_knowledge", {}, signal)).structuredContent as {
        repoIndex: unknown[];
        hiddenStale: number;
        staleGuidance?: string;
        truncated: boolean;
        counts: { activeRules: number; evaluatedCandidates?: number; totalCandidates?: number };
      };
      assert.deepEqual(cap64Body.repoIndex, []);
      assert.equal(cap64Body.hiddenStale, 64);
      assert.equal(cap64Body.counts.evaluatedCandidates, 64);
      assert.equal(cap64Body.counts.totalCandidates, 70);
      assert.equal(cap64Body.truncated, true);
      assert.equal(cap64Body.staleGuidance, undefined);

      // 3. 10 max-length 440-char rules with unsafe IDs -> trimmed to <=4096 B; surviving handle fetches, popped handle does not
      const tenLongUnsafe: RationaleRecord[] = Array.from({ length: 10 }, (_, idx) => ({
        kind: "rationale",
        id: `/private/rule-${idx}`,
        ts: now - (10 - idx) * 1_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: `ACTIVE_GUARD rule-${idx}: ${"detail ".repeat(58)}end`,
        files: ["src/core.ts"],
        anchors: [anchor],
        citations: [{ path: "src/core.ts", lineStart: 1, lineEnd: 1, snippetHash: "c".repeat(32), witnessTokens: ["ACTIVE_GUARD"] }],
        claimSymbols: ["ACTIVE_GUARD"],
      }));
      writeFileSync(memFile, `${tenLongUnsafe.map((r) => JSON.stringify(r)).join("\n")}\n`, "utf8");
      const longReg = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const longRes = await longReg.call("search_knowledge", {}, signal);
      const longText = longRes.content[0]!.text;
      const longBody = longRes.structuredContent as {
        repoIndex: Array<{ id: string }>;
        truncated: boolean;
      };
      assert.ok(Buffer.byteLength(longText, "utf8") <= 4_096, `overview text ${Buffer.byteLength(longText, "utf8")} B must be <= 4096 B`);
      assert.equal(longText.includes("/private/rule-"), false, "unsafe durable IDs must not leak");
      assert.equal(longBody.truncated, true);
      assert.ok(longBody.repoIndex.length > 0 && longBody.repoIndex.length < 10);
      const survivingHandle = longBody.repoIndex[0]!.id;
      assert.match(survivingHandle, /^rk-h-[0-9a-f]{64}$/u);
      const fetched = await longReg.call("fetch_record", { id: survivingHandle }, signal);
      assert.equal(fetched.isError, undefined);

      // Compute what the popped oldest entry's handle would have been and verify it was NOT committed.
      const { createHash } = await import("node:crypto");
      const poppedHandle = `rk-h-${createHash("sha256").update(Buffer.from("/private/rule-0", "utf16le")).digest("hex")}`;
      const poppedFetch = await longReg.call("fetch_record", { id: poppedHandle }, signal);
      assert.equal(poppedFetch.isError, true);

      // Verify why_file repoIndex also uses opaque handles and never leaks raw unsafe IDs
      writeFileSync(join(dir, "src/other.ts"), "export const OTHER = 1;\n", "utf8");
      const whyRes = await longReg.call("why_file", { path: "src/other.ts" }, signal);
      assert.equal(whyRes.content[0]!.text.includes("/private/rule-"), false);
      const whyBody = whyRes.structuredContent as { repoIndex?: Array<{ id: string }> };
      assert.ok(whyBody.repoIndex && whyBody.repoIndex.length > 0);
      assert.match(whyBody.repoIndex[0]!.id, /^rk-h-[0-9a-f]{64}$/u);

      // 4. Non-durable custom provider fails open with truncated: true
      const customReg = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: {
          recall: () => [],
          recentFailures: () => [],
          stats: () => ({ failures: 0, fixEvents: 0, resolved: 0, unresolved: 0 }),
          searchKnowledge: () => [],
          fetchRecord: () => undefined,
          whyFile: () => [],
        },
        recallWithAi: disabledRecallWithAi,
      });
      const customBody = (await customReg.call("search_knowledge", {}, signal)).structuredContent as Record<string, unknown>;
      assert.equal(customBody.mode, "overview");
      assert.deepEqual(customBody.repoIndex, []);
      assert.equal(customBody.truncated, true);
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("blocks stale linked rationale excerpts from leaking through failures and preserves anchorCorrupt in fetch_record", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-p0-stale-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-p0-stale-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/billing.ts"), "export const CURRENT_BILLING = 2;\n", "utf8");
      process.chdir(dir);

      const now = Date.now();
      const failure = {
        kind: "failure",
        id: "f-linked-1",
        ts: now - 5_000,
        cwd: dir,
        cmd: "npm test -- billing",
        exitCode: 1,
        fingerprint: "1122334455667788",
        signature: ["AssertionError: billing mismatch"],
        excerpt: "AssertionError: billing mismatch",
        origin: "run",
      };
      const staleLinked = {
        kind: "rationale",
        id: "r-stale-linked",
        ts: now - 4_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "Always pass STALE_LINKED_TOKEN when billing runs.",
        links: { failureId: "f-linked-1" },
        files: ["src/billing.ts"],
        anchors: [{ path: "src/billing.ts", digest: "0".repeat(32) }],
        citations: [{ path: "src/billing.ts", lineStart: 1, lineEnd: 1, snippetHash: "9".repeat(32), witnessTokens: ["STALE_LINKED_TOKEN"] }],
        claimSymbols: ["STALE_LINKED_TOKEN"],
      };
      // Malformed anchors array triggers anchorCorrupt: true during loadMemoryChecked -> parseMemoryRecord
      const corruptAnchorRationale = {
        kind: "rationale",
        id: "r-corrupt-anchor",
        ts: now - 3_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "Keep CURRENT_BILLING synchronized.",
        files: ["src/billing.ts"],
        anchors: [{ path: "src/billing.ts", digest: "not-a-valid-hex" }],
      };

      const memFile = resolveRockyPaths({ ROCKY_HOME: home }).memory;
      writeFileSync(
        memFile,
        [failure, staleLinked, corruptAnchorRationale].map((r) => JSON.stringify(r)).join("\n") + "\n",
        "utf8",
      );

      const registry = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
      });
      const signal = new AbortController().signal;

      // 1. Searching for the stale linked token must NOT leak it via the linked failure
      const staleSearchRes = await registry.call("search_knowledge", { query: "STALE_LINKED_TOKEN" }, signal);
      const staleSearch = staleSearchRes.structuredContent as { items: unknown[]; hiddenStale?: number; staleGuidance?: string };
      assert.deepEqual(staleSearch.items, []);
      assert.equal(staleSearch.hiddenStale, 1);
      assert.match(String(staleSearch.staleGuidance), /trust current code on disk/i);
      assert.equal(staleSearchRes.content[0]!.text.includes("STALE_LINKED_TOKEN"), false);

      // 2. Searching for the failure itself must NOT include the stale linked rationale excerpt
      const failureSearchRes = await registry.call("search_knowledge", { query: "billing mismatch", kind: "failure" }, signal);
      assert.equal(failureSearchRes.content[0]!.text.includes("STALE_LINKED_TOKEN"), false);

      // 3. fetch_record preserves anchorCorrupt: true so the record stays anchorStatus: "stale"
      const corruptFetchRes = await registry.call("fetch_record", { id: "r-corrupt-anchor" }, signal);
      const corruptFetch = corruptFetchRes.structuredContent as { record: { anchorStatus?: string } };
      assert.equal(corruptFetch.record.anchorStatus, "stale");
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("handles lone-surrogate handles, future retire, glob/multi-file invariants, unscoped rationales, promoted/triple links, and custom loader boundary", async () => {
    const dir = realpathSync.native(mkdtempSync(join(tmpdir(), "rocky-review-fixes-")));
    const home = mkdtempSync(join(tmpdir(), "rocky-review-fixes-home-"));
    const prevCwd = process.cwd();
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      mkdirSync(join(dir, ".git"), { recursive: true });
      mkdirSync(join(dir, ".rocky"), { recursive: true });
      mkdirSync(join(dir, "src"), { recursive: true });
      writeFileSync(join(dir, "src/a.ts"), "export const ALPHA = 1;\n", "utf8");
      writeFileSync(join(dir, "src/b.ts"), "export const BETA = 2;\n", "utf8");
      process.chdir(dir);

      const now = Date.now();
      const anchorA = computeFileAnchor(dir, "src/a.ts")!;
      const memFile = resolveRockyPaths({ ROCKY_HOME: home }).memory;
      const signal = new AbortController().signal;

      // 1. Glob-only invariant stays "unanchored", multi-file invariant keeps both files,
      //    future retire does NOT hide active rule, and >440 char summary marks truncated: true.
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        [
          "Id: inv-glob",
          "Invariant: Glob invariant checks ALPHA.",
          "Guarded by: src/**/*.ts",
          "Witness: ALPHA",
          "",
          "Id: inv-multi",
          "Invariant: Multi-file invariant guards ALPHA and BETA.",
          "Promoted-from: r-promoted-linked",
          "Guarded by: src/a.ts, src/b.ts",
          "Witness: ALPHA",
          "",
        ].join("\n"),
        "utf8",
      );
      const longActive: RationaleRecord = {
        kind: "rationale",
        id: "r-future-retire-target",
        ts: now - 5_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "raw",
        source: "human",
        excerpt: `Keep ALPHA active: ${"x".repeat(480)}`,
        files: ["src/a.ts"],
        anchors: [anchorA],
      };
      const futureRetire: RationaleRecord = {
        kind: "rationale",
        id: "r-future-retire-evt",
        ts: now + 86_400_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "summary",
        source: "retire",
        excerpt: "retired tomorrow",
        target: "r-future-retire-target",
      };
      // Lone surrogate distinct IDs
      const surrogate1: RationaleRecord = {
        ...longActive,
        id: "/\ud800",
        excerpt: "Surrogate one keeps ALPHA.",
      };
      const surrogate2: RationaleRecord = {
        ...longActive,
        id: "/\ud801",
        excerpt: "Surrogate two keeps ALPHA.",
      };
      writeFileSync(memFile, [longActive, futureRetire, surrogate1, surrogate2].map((r) => JSON.stringify(r)).join("\n") + "\n", "utf8");

      const reg = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(),
        recallWithAi: disabledRecallWithAi,
      });
      const ov = (await reg.call("search_knowledge", {}, signal)).structuredContent as {
        repoIndex: Array<{ id: string; anchorStatus: string; files: string[]; summary: string; invariantId?: string }>;
        truncated: boolean;
      };
      assert.equal(ov.truncated, true, "summary > 440 chars must mark overview truncated");
      const globEntry = ov.repoIndex.find((e) => e.invariantId === "inv-glob");
      assert.equal(globEntry?.anchorStatus, "unanchored");
      const multiEntry = ov.repoIndex.find((e) => e.invariantId === "inv-multi");
      assert.deepEqual(multiEntry?.files, ["src/a.ts", "src/b.ts"]);
      assert.ok(ov.repoIndex.some((e) => e.id === "r-future-retire-target"), "future retire must not hide current rule");

      const surrEntries = ov.repoIndex.filter((e) => e.summary.startsWith("Surrogate "));
      assert.equal(surrEntries.length, 2);
      assert.notEqual(surrEntries[0]!.id, surrEntries[1]!.id, "lone surrogates must hash to distinct handles");
      const fetchSurr1 = (await reg.call("fetch_record", { id: surrEntries[0]!.id }, signal)).structuredContent as { record: { text: string } };
      const fetchSurr2 = (await reg.call("fetch_record", { id: surrEntries[1]!.id }, signal)).structuredContent as { record: { text: string } };
      assert.equal(typeof fetchSurr1.record.text, "string");
      assert.equal(typeof fetchSurr2.record.text, "string");
      assert.notEqual(fetchSurr1.record.text, fetchSurr2.record.text);

      // 2. Unscoped active human rationale suppresses staleGuidance in overview
      rmSync(join(dir, ".rocky/invariants.md"), { force: true });
      const staleScoped: RationaleRecord = {
        kind: "rationale",
        id: "r-stale-scoped",
        ts: now - 4_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "Use GONE_SYMBOL here.",
        files: ["src/a.ts"],
        anchors: [{ path: "src/a.ts", digest: "0".repeat(32) }],
        citations: [{ path: "src/a.ts", lineStart: 1, lineEnd: 1, snippetHash: "1".repeat(32), witnessTokens: ["GONE_SYMBOL"] }],
        claimSymbols: ["GONE_SYMBOL"],
      };
      const unscopedHuman: RationaleRecord = {
        kind: "rationale",
        id: "r-unscoped-human",
        ts: now - 2_000,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "raw",
        source: "human",
        excerpt: "General architectural guidance without files.",
      };
      writeFileSync(memFile, [staleScoped, unscopedHuman].map((r) => JSON.stringify(r)).join("\n") + "\n", "utf8");
      const ovUnscoped = (await reg.call("search_knowledge", {}, signal)).structuredContent as { hiddenStale?: number; staleGuidance?: string };
      assert.equal(ovUnscoped.hiddenStale, 1);
      assert.equal(ovUnscoped.staleGuidance, undefined);

      // 3. Non-file-scoped stale linked rationale, tripleId linked stale, retired link, and Promoted-from on kind="failure"
      writeFileSync(
        join(dir, ".rocky/invariants.md"),
        "Id: inv-prom\nInvariant: Promoted rule.\nPromoted-from: r-promoted-linked\nGuarded by: src/a.ts\n",
        "utf8",
      );
      const failure = {
        kind: "failure",
        id: "f-prom-1",
        ts: now - 6_000,
        cwd: dir,
        cmd: "npm test -- alpha",
        exitCode: 1,
        fingerprint: "2233445566778899",
        signature: ["Error: alpha failed"],
        excerpt: "Error: alpha failed",
        origin: "run",
      };
      const triple = {
        kind: "triple",
        id: "t-link-1",
        ts: now - 5_500,
        cwd: dir,
        schemaV: 1,
        agent: "codex",
        origin: "agent-hook",
        intent: { text: "fix beta" },
        mechanism: {
          files: [{ path: "src/b.ts", plusMinus: [1, 0], props: ["BETA"], provenance: "tool-observed" }],
          truncatedFiles: 0,
          baseline: "captured",
          coverageStatus: "complete",
        },
      };
      const staleTripleLinkNoFiles: RationaleRecord = {
        kind: "rationale",
        id: "r-stale-triple-nofiles",
        ts: now - 4_000,
        v: 1,
        cwd: dir,
        agent: "codex",
        rationale_fidelity: "raw",
        source: "propose",
        excerpt: "Uses REMOVED_TRIPLE_SYM without files field.",
        links: { tripleId: "t-link-1" },
        anchors: [{ path: "src/b.ts", digest: "0".repeat(32) }],
        citations: [{ path: "src/b.ts", lineStart: 1, lineEnd: 1, snippetHash: "2".repeat(32), witnessTokens: ["REMOVED_TRIPLE_SYM"] }],
        claimSymbols: ["REMOVED_TRIPLE_SYM"],
      };
      const promotedLinked: RationaleRecord = {
        kind: "rationale",
        id: "r-promoted-linked",
        ts: now - 3_500,
        v: 1,
        cwd: dir,
        agent: "human",
        rationale_fidelity: "raw",
        source: "human",
        excerpt: "PROMOTED_LINK_SECRET_TEXT",
        links: { failureId: "f-prom-1" },
      };
      writeFileSync(memFile, [failure, triple, staleTripleLinkNoFiles, promotedLinked].map((r) => JSON.stringify(r)).join("\n") + "\n", "utf8");

      const tripleLeak = await reg.call("search_knowledge", { query: "REMOVED_TRIPLE_SYM" }, signal);
      assert.deepEqual((tripleLeak.structuredContent as { items: unknown[] }).items, []);
      assert.equal((tripleLeak.structuredContent as { hiddenStale?: number }).hiddenStale, 1);
      assert.equal(tripleLeak.content[0]!.text.includes("REMOVED_TRIPLE_SYM"), false);

      const promFailure = await reg.call("search_knowledge", { query: "alpha failed", kind: "failure" }, signal);
      assert.equal(promFailure.content[0]!.text.includes("PROMOTED_LINK_SECRET_TEXT"), false, "Promoted-from must stay hidden under kind='failure'");

      // 4. Non-durable custom loader cannot forge anchorCorrupt: true via fetch_record
      const forged = {
        kind: "rationale" as const,
        id: "r-custom-forged",
        ts: now - 1_000,
        v: 1 as const,
        cwd: dir,
        agent: "human" as const,
        rationale_fidelity: "raw" as const,
        source: "human" as const,
        excerpt: "Plain unanchored human note.",
        anchorCorrupt: true as const,
      };
      const customLoaderReg = createToolRegistry({
        writeToolsEnabled: false,
        exposure: "sanitized",
        memory: createMemoryQueries(() => [forged]),
        recallWithAi: disabledRecallWithAi,
      });
      const customFetch = (await customLoaderReg.call("fetch_record", { id: "r-custom-forged" }, signal)).structuredContent as {
        record: { anchorStatus?: string };
      };
      // Not "stale": the forged marker was dropped. An owner note without a file carries no anchor status.
      assert.equal(customFetch.record.anchorStatus, undefined);
    } finally {
      process.chdir(prevCwd);
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });
});

describe("stale human MCP attribution and fresh test-anchored CLI labels", () => {
  it("labels stale human notes as stale in MCP why_file and search_knowledge while keeping unanchored human and lifecycle precedence", async () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-stale-human-mcp-"));
    const home = mkdtempSync(join(tmpdir(), "rocky-stale-human-home-"));
    const prevHome = process.env.ROCKY_HOME;
    process.env.ROCKY_HOME = home;
    try {
      writeFileSync(join(dir, "a.ts"), "export const QUOTA = 3;\n", "utf8");
      writeFileSync(join(dir, "b.ts"), "export const QUOTA_B = 4;\n", "utf8");
      writeFileSync(join(dir, "gone.ts"), "export const OLD = 1;\n", "utf8");
      const staleAnchor = computeFileAnchor(dir, "gone.ts")!;
      rmSync(join(dir, "gone.ts"));
      const now = Date.now();
      const records: RationaleRecord[] = [
        {
          kind: "rationale", id: "h-unanchored", ts: now - 6_000, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "summary", source: "human",
          excerpt: "quota policy unanchored human guidance", files: ["a.ts"],
        },
        {
          kind: "rationale", id: "h-stale", ts: now - 5_000, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "summary", source: "human",
          excerpt: "quota policy stale human note on gone module", files: ["a.ts"],
          anchors: [staleAnchor],
        },
        {
          kind: "rationale", id: "p-accepted-stale", ts: now - 4_000, v: 1, cwd: dir,
          agent: "claude-code", rationale_fidelity: "summary", source: "propose",
          excerpt: "quota policy stale accepted proposal on gone module", files: ["a.ts"],
          anchors: [staleAnchor],
        },
        {
          kind: "rationale", id: "ev-accept", ts: now - 3_500, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "raw", source: "accept",
          excerpt: "accept p-accepted-stale", target: "p-accepted-stale",
        },
        {
          kind: "rationale", id: "h-retired-stale", ts: now - 3_000, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "summary", source: "human",
          excerpt: "quota policy retired stale human note", files: ["a.ts"],
          anchors: [staleAnchor],
        },
        {
          kind: "rationale", id: "ev-retire", ts: now - 2_500, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "raw", source: "retire",
          excerpt: "retire h-retired-stale", target: "h-retired-stale",
        },
        {
          kind: "rationale", id: "h-superseded-stale", ts: now - 2_000, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "summary", source: "human",
          excerpt: "quota policy superseded stale human note", files: ["a.ts"],
          anchors: [staleAnchor],
        },
        {
          kind: "rationale", id: "ev-supersede", ts: now - 1_500, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "raw", source: "supersede",
          excerpt: "supersede h-superseded-stale", target: "h-superseded-stale", supersededBy: "h-unanchored",
        },
        {
          kind: "rationale", id: "h-promoted-stale", ts: now - 1_000, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "summary", source: "human",
          excerpt: "quota policy promoted stale human note", files: ["b.ts"],
          anchors: [staleAnchor],
        },
        {
          kind: "rationale", id: "ev-promote", ts: now - 500, v: 1, cwd: dir,
          agent: "human", rationale_fidelity: "raw", source: "promote",
          excerpt: "promote h-promoted-stale", target: "h-promoted-stale",
        },
      ];
      writeFileSync(resolveRockyPaths({ ROCKY_HOME: home }).memory, records.map((r) => `${JSON.stringify(r)}\n`).join(""), "utf8");
      const registry = createToolRegistry({
        writeToolsEnabled: false, exposure: "sanitized", memory: createMemoryQueries(), recallWithAi: disabledRecallWithAi,
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      });
      const call = async (name: string, args: Record<string, unknown>) => {
        const res = await registry.call(name, args, new AbortController().signal);
        assert.equal(res.isError, undefined, JSON.stringify(res.structuredContent));
        return res.structuredContent as Record<string, unknown>;
      };

      const whyDefault = await call("why_file", { path: join(dir, "a.ts") });
      assert.equal(whyDefault.hiddenStale, 2);
      const defaultReasons = whyDefault.rationales as Array<Record<string, unknown>>;
      assert.deepEqual(defaultReasons.map((r) => [r.tier, r.anchorStatus, r.attribution]), [
        ["human", "unanchored", "Recorded by a person"],
      ]);

      const whyAll = await call("why_file", { path: join(dir, "a.ts"), includeAll: true });
      const whyByText = new Map(
        (whyAll.rationales as Array<Record<string, unknown>>).map((r) => [String(r.text), r]),
      );
      assert.equal(whyByText.get("quota policy unanchored human guidance")?.attribution, "Recorded by a person");
      assert.equal(whyByText.get("quota policy stale human note on gone module")?.attribution, "Stale note (cited code no longer matches disk)");
      assert.equal(whyByText.get("quota policy stale accepted proposal on gone module")?.attribution, "Stale note (cited code no longer matches disk)");
      assert.equal(whyByText.get("quota policy retired stale human note")?.attribution, "Retired note (no longer active)");
      assert.equal(whyByText.get("quota policy superseded stale human note")?.attribution, "Superseded note (replaced by a newer rule)");

      const whyPromoted = await call("why_file", { path: join(dir, "b.ts"), includeAll: true });
      const promotedReasons = whyPromoted.rationales as Array<Record<string, unknown>>;
      assert.equal(promotedReasons[0]?.attribution, "Promoted to repo invariant (.rocky/invariants.md)");

      const searchAll = await call("search_knowledge", { query: "quota policy", kind: "rationale", includeAll: true, limit: 10 });
      const searchItems = searchAll.items as Array<Record<string, unknown>>;
      const findSearch = (phrase: string) => searchItems.find((i) => String(i.snippet).includes(phrase));
      assert.equal(findSearch("unanchored human guidance")?.attribution, "Recorded by a person");
      assert.equal(findSearch("stale human note on gone module")?.attribution, "Stale note (cited code no longer matches disk)");
      assert.equal(findSearch("stale accepted proposal on gone module")?.attribution, "Stale note (cited code no longer matches disk)");
      assert.equal(findSearch("retired stale human note")?.attribution, "Retired note (no longer active)");
      assert.equal(findSearch("superseded stale human note")?.attribution, "Superseded note (replaced by a newer rule)");
      assert.equal(findSearch("promoted stale human note")?.attribution, "Promoted to repo invariant (.rocky/invariants.md)");
    } finally {
      if (prevHome === undefined) delete process.env.ROCKY_HOME;
      else process.env.ROCKY_HOME = prevHome;
      rmSync(dir, { recursive: true, force: true });
      rmSync(home, { recursive: true, force: true });
    }
  });

  it("labels fresh test-anchored proposals as active repo conventions in CLI why and search while preserving drifted labels", () => {
    assert.equal(rationaleTierLabel("test-anchored", "fresh"), "Active repo convention (quoted in test file)");
    assert.equal(rationaleTierLabel("test-anchored", "drifted"), "Agent proposed (quoted in test file)");
    assert.equal(rationaleTierLabel("test-anchored"), "Agent proposed (quoted in test file)");
    assert.equal(rationaleTierLabel("candidate", "fresh"), "Agent proposed, not reviewed");

    const dir = mkdtempSync(join(tmpdir(), "rocky-fresh-test-cli-"));
    try {
      const testLine = "assert.equal(cacheMaxEntries, 50);";
      writeFileSync(join(dir, "cache.ts"), "export const cacheMaxEntries = 50;\n", "utf8");
      writeFileSync(join(dir, "cache.test.ts"), `${testLine}\n`, "utf8");
      const freshProposal: RationaleRecord = {
        kind: "rationale", id: "t-fresh", ts: Date.now() - 60_000, v: 1, cwd: dir,
        agent: "claude-code", rationale_fidelity: "summary", source: "propose",
        excerpt: "cacheMaxEntries stays pinned at fifty.",
        files: ["cache.ts"],
        anchors: [computeFileAnchor(dir, "cache.ts")!, computeFileAnchor(dir, "cache.test.ts")!],
        citations: [{
          path: "cache.test.ts",
          lineStart: 1,
          lineEnd: 1,
          snippetHash: explainContentHash(testLine),
          witnessTokens: ["cacheMaxEntries"],
        }],
      };

      const whySaid: string[] = [];
      const whyOut: string[] = [];
      assert.equal(why([join(dir, "cache.ts")], {
        load: () => [freshProposal],
        say: (l) => whySaid.push(l),
        out: (l) => whyOut.push(l),
        cards: () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } }),
      }), 0);
      assert.ok(
        whySaid.some((l) => l === "Active repo convention (quoted in test file): cacheMaxEntries stays pinned at fifty."),
        whySaid.join("\n"),
      );
      for (const l of [...whySaid, ...whyOut]) assert.deepEqual(validateOutputLine(l), [], `violation on: ${l}`);

      const searchSaid: string[] = [];
      const searchOut: string[] = [];
      assert.equal(search(["cacheMaxEntries", "pinned"], {
        load: () => ({ records: [freshProposal] }),
        say: (l) => searchSaid.push(l),
        out: (l) => searchOut.push(l),
        head: (l) => searchOut.push(l),
      }), 0);
      assert.ok(
        searchOut.some((l) => l.startsWith("1. [rationale] Active repo convention (quoted in test file): cacheMaxEntries stays pinned at fifty.")),
        searchOut.join("\n"),
      );
      for (const l of [...searchSaid, ...searchOut]) assert.deepEqual(validateOutputLine(l), [], `violation on: ${l}`);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
