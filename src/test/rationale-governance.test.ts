import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, symlinkSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import {
  isKnownRationaleSource,
  isLifecycleRationaleSource,
  loadMemoryChecked,
  parseMemoryRecord,
  RATIONALE_SOURCE_PATTERN,
  type RationaleRecord,
} from "../core/memory-read.js";
import { recordRationale } from "../core/memory.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { why } from "../commands/dictionary.js";
import { captureFileAnchors, computeFileAnchor, MAX_ANCHOR_HASH_BYTES } from "../core/anchor-status.js";
import { validateOutputLine } from "../ui/phrases.js";
import { skipIfSymlinkUnavailable } from "./symlink-capability.js";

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
