import assert from "node:assert/strict";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, it } from "node:test";
import {
  isKnownRationaleSource,
  isLifecycleRationaleSource,
  loadMemoryChecked,
  parseMemoryRecord,
  RATIONALE_SOURCE_PATTERN,
} from "../core/memory-read.js";
import { recordRationale } from "../core/memory.js";
import { resolveRockyPaths } from "../core/state-paths.js";
import { why } from "../commands/dictionary.js";
import { captureFileAnchors, MAX_ANCHOR_HASH_BYTES } from "../core/anchor-status.js";
import { validateOutputLine } from "../ui/phrases.js";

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
