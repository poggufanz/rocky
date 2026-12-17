import test from "node:test";
import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import type { OllamaClient } from "../ai/ollama.js";
import type { RecallWithAiPort } from "../ai/port.js";
import { createRecallAiPort, formatModelExplanation } from "../ai/recall-ai.js";
import { parseRecallArgs, recall } from "../commands/recall.js";
import { recordFailure } from "../core/memory.js";
import type { FixLink } from "../core/memory-read.js";
import type { MemoryQueries, RecallHit } from "../core/memory-query.js";
import { MAX_FIELD_BYTES } from "../mcp/privacy.js";
import { phrase, phraseForAct, validateOutputLine } from "../ui/phrases.js";
import { elapsed, gapSpan } from "../ui/rocky.js";

function hit(id: string, command = `command-${id}`): RecallHit {
  return {
    failure: {
      kind: "failure",
      id,
      ts: 1_700_000_000_000 + Number(id.slice(1)),
      cwd: "/tmp/recall-command",
      cmd: command,
      exitCode: 1,
      fingerprint: `fp-${id}`,
      signature: [`error-${id}`],
      excerpt: `excerpt-${id}`,
    },
    score: 1,
  };
}

function hitWithFix(id: string, fixElapsedMs: number, links?: FixLink[]): RecallHit {
  const base = hit(id);
  return {
    ...base,
    fix: {
      kind: "fix",
      id: `fix-${id}`,
      ts: base.failure.ts + fixElapsedMs,
      cwd: base.failure.cwd,
      cmd: `fix-for-${id}`,
      failureIds: [base.failure.id],
      ...(links === undefined ? {} : { links }),
    },
  };
}

function maximumRawHit(index: number, marker: string): RecallHit {
  const field = String(index).repeat(MAX_FIELD_BYTES);
  return {
    failure: {
      kind: "failure", id: field, ts: index, cwd: field, cmd: `${marker} ${field}`, exitCode: 1,
      fingerprint: field, signature: [field], excerpt: field,
    },
    fix: {
      kind: "fix", id: field, ts: index, cwd: field, cmd: field, failureIds: [field],
    },
    score: 1,
  };
}

function enabledAiPort(output: Record<string, unknown>, prompts: string[]): RecallWithAiPort {
  const ollama: OllamaClient = {
    async listInstalledModels() { return []; },
    async probeModel() { return { supported: true }; },
    async generateStructured(_model, prompt) {
      prompts.push(prompt);
      return output;
    },
  };
  return createRecallAiPort({
    loadConfig: () => ({
      status: "valid",
      path: "/test/config.json",
      config: { version: 1, ai: { enabled: true, provider: "ollama", model: "test-model", exposure: "raw" } },
    }),
    ollama,
  });
}

function memoryReturning(
  hits: readonly RecallHit[],
  recent: readonly RecallHit[] = hits,
): { memory: MemoryQueries; inputs: Parameters<MemoryQueries["recall"]>[0][] } {
  const inputs: Parameters<MemoryQueries["recall"]>[0][] = [];
  return {
    inputs,
    memory: {
      recall(input) {
        inputs.push(input);
        return [...hits];
      },
      recentFailures() { return recent.map(({ failure, fix }) => ({ failure, ...(fix === undefined ? {} : { fix }) })); },
      stats() { return { failures: 0, fixEvents: 0, resolved: 0, unresolved: 0 }; },
      searchKnowledge() { return []; }, fetchRecord() { return undefined; }, whyFile() { return []; },
    },
  };
}

/** Every line rocky itself wrote (the `rocky: ` ones) must follow the output rules; detail lines are data. */
function assertRockyLinesArePlain(stderr: string): void {
  const lines = stderr.split(/\r?\n/).filter((line) => line.startsWith("rocky: "));
  assert.ok(lines.length > 0, `expected at least one rocky line in: ${stderr}`);
  for (const line of lines) assert.deepEqual(validateOutputLine(line.slice("rocky: ".length)), [], line);
}

async function captureStderr(run: () => Promise<number>): Promise<{ code: number; stderr: string; stdout: string }> {
  const originalStderr = process.stderr.write;
  const originalStdout = process.stdout.write;
  let stderr = "";
  let stdout = "";
  process.stderr.write = ((chunk: string | Uint8Array) => {
    stderr += String(chunk);
    return true;
  }) as typeof process.stderr.write;
  process.stdout.write = ((chunk: string | Uint8Array) => {
    stdout += String(chunk);
    return true;
  }) as typeof process.stdout.write;
  try {
    return { code: await run(), stderr, stdout };
  } finally {
    process.stderr.write = originalStderr;
    process.stdout.write = originalStdout;
  }
}

test("recall parser accepts only a leading ai option and preserves literal query tokens", () => {
  assert.deepEqual(parseRecallArgs(["--ai", "module", "missing"]), { useAi: true, query: "module missing" });
  assert.deepEqual(parseRecallArgs(["--", "--ai", "literal"]), { useAi: false, query: "--ai literal" });
  assert.deepEqual(parseRecallArgs(["error", "--ai"]), { useAi: false, query: "error --ai" });
  assert.throws(() => parseRecallArgs(["--unknown"]), /unknown option/);
});

test("elapsed returns the bare span with no suffix", () => {
  assert.equal(elapsed(0), "just now");
  assert.equal(elapsed(59_000), "just now");
  assert.equal(elapsed(60_000), "1 minute");
  assert.equal(elapsed(120_000), "2 minutes");
  assert.equal(elapsed(6 * 3600_000), "6 hours");
  assert.equal(elapsed(3 * 86_400_000), "3 days");
});

test("gapSpan names a gap under a minute and leaves longer gaps to elapsed", () => {
  assert.equal(gapSpan(0), "under 1 minute");
  assert.equal(gapSpan(59_000), "under 1 minute");
  assert.equal(gapSpan(59_999), "under 1 minute");
  assert.equal(gapSpan(60_000), "1 minute");
  assert.equal(gapSpan(120_000), "2 minutes");
  assert.equal(gapSpan(6 * 3600_000), "6 hours");
  assert.equal(gapSpan(3 * 86_400_000), "3 days");
});

test("recall speaks a strong link for a same-command fix", async () => {
  const source = memoryReturning([hitWithFix("c1", 2 * 60_000, [{ id: "c1", basis: "signature" }])]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /Resolved\. The command passed again: fix-for-c1/);
  assert.match(output.stderr, /Same command, 2 minutes later\. Strong link\./);
  assert.deepEqual(validateOutputLine("Same command, 2 minutes later. Strong link."), []);
  assertRockyLinesArePlain(output.stderr);
});

test("recall discloses cross-directory fix as possible and never strong", async () => {
  const source = memoryReturning([{
    ...hitWithFix("cross", 2 * 60_000, [{ id: "cross", basis: "identity" }]),
    fix: {
      ...hitWithFix("cross", 2 * 60_000, [{ id: "cross", basis: "identity" }]).fix!,
      cwd: "/tmp/other-project\u001b[31m",
    },
  }]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /place: \/tmp\/other-project/);
  assert.match(output.stderr, /But that fix comes from a different directory\./);
  assert.match(output.stderr, /Possible only\. Check before acting\./);
  assert.doesNotMatch(output.stderr, /Strong link/);
  assert.doesNotMatch(output.stderr, /\u001b\[31m/);
  assertRockyLinesArePlain(output.stderr);
});

test("recall speaks a weak link for a same-program fix", async () => {
  const source = memoryReturning([hitWithFix("c1", 6 * 3600_000, [{ id: "c1", basis: "program" }])]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /Same program, 6 hours later\. May not be the fix\. Check before acting\./);
  assert.deepEqual(validateOutputLine("Same program, 6 hours later. May not be the fix. Check before acting."), []);
  assertRockyLinesArePlain(output.stderr);
});

test("recall grades an unrecognized fix link basis as the weakest hedge, never as same program", async () => {
  const source = memoryReturning([hitWithFix("c1", 6 * 3600_000, [{ id: "c1", basis: "sequence" }])]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /Different program, 6 hours later\. May not be the fix\. Check before acting\./);
  assert.doesNotMatch(output.stderr, /Same program,/);
  assert.doesNotMatch(output.stderr, /Strong link/);
  assert.deepEqual(validateOutputLine("Different program, 6 hours later. May not be the fix. Check before acting."), []);
  assertRockyLinesArePlain(output.stderr);
});

test("recall says 'under 1 minute' on every link grade when the gap is shorter than a minute", async () => {
  const grades = [
    ["identity", /Same command, under 1 minute later\. Strong link\./],
    ["signature", /Same command, under 1 minute later\. Strong link\./],
    ["program", /Same program, under 1 minute later\. May not be the fix\. Check before acting\./],
    ["sequence", /Different program, under 1 minute later\. May not be the fix\. Check before acting\./],
  ] as const;
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  for (const [basis, expected] of grades) {
    const source = memoryReturning([hitWithFix("c1", 5_000, [{ id: "c1", basis }])]);
    const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

    assert.equal(output.code, 0, basis);
    assert.match(output.stderr, expected, basis);
    assert.doesNotMatch(output.stderr, /just now later/, basis);
  }
});

test("recall shows a separate weak possible-fix line below a hit with no confirmed fix", async () => {
  const base = hit("c1");
  const source = memoryReturning([{
    ...base,
    possible: { cmd: "npm run unrelated-beta", ts: base.failure.ts, cwd: base.failure.cwd, basis: "program", fromElsewhere: false },
  }]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /No confirmed fix\. After that error, you ran:/);
  assert.match(output.stderr, /npm run unrelated-beta/);
  assert.match(output.stderr, /It may or may not be a fix\. Check before acting\./);
  assert.doesNotMatch(output.stderr, /No fix recorded for this failure/);
  assertRockyLinesArePlain(output.stderr);
});

test("recall never shows a possible-fix line beside a hit that already has a confirmed fix", async () => {
  const source = memoryReturning([{
    ...hitWithFix("c1", 60_000, [{ id: "c1", basis: "identity" }]),
    possible: { cmd: "npm run should-not-appear", ts: 0, cwd: "/tmp/recall-command", basis: "program", fromElsewhere: false },
  }]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /Resolved\. The command passed again: fix-for-c1/);
  assert.doesNotMatch(output.stderr, /No confirmed fix\. After that error, you ran:/);
  assert.doesNotMatch(output.stderr, /should-not-appear/);
});

test("recall marks a cross-cwd possible fix with a place line and the weaker hedge for a non-program basis", async () => {
  const base = hit("c1");
  const source = memoryReturning([{
    ...base,
    possible: { cmd: "docker restart db", ts: base.failure.ts, cwd: "/tmp/other-project", basis: "sequence", fromElsewhere: true },
  }]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /But that command comes from a different directory\./);
  assert.match(output.stderr, /\/tmp\/other-project/);
  assert.match(output.stderr, /Different program\. It may or may not be a fix\. Check before acting\./);
  assertRockyLinesArePlain(output.stderr);
});

test("recall stays silent about link basis when links are missing or don't cover this failure", async () => {
  const source = memoryReturning([
    hitWithFix("c1", 60_000), // v0.2.1-era fix record: no links field at all
    hitWithFix("c2", 60_000, [{ id: "not-c2", basis: "signature" }]), // links present, none match this failure
  ]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: noAi }));

  assert.equal(output.code, 0);
  assert.doesNotMatch(output.stderr, /Same command,/);
  assert.doesNotMatch(output.stderr, /Same program,/);
  assert.doesNotMatch(output.stderr, /Different program,/);
  assert.doesNotMatch(output.stderr, /Strong link/);
});

test("ordinary recall preserves deterministic output and does not invoke the AI port", async () => {
  const source = memoryReturning([hit("c1", "npm test")]);
  const ai: RecallWithAiPort = {
    async run() { throw new Error("AI must not run without --ai"); },
  };
  const output = await captureStderr(() => recall(["npm", "test"], { memory: source.memory, recallWithAi: ai }));

  assert.equal(output.code, 0);
  assert.deepEqual(source.inputs, [{ query: "npm test" }]);
  assert.match(output.stderr, /Found 1 match in memory\./);
  assert.match(output.stderr, /1\. npm test/);
  assert.equal(output.stdout, "");
  assertRockyLinesArePlain(output.stderr);
});

test("ai recall caps evidence at five, uses raw caller exposure, and renders only validated ranked hits", async () => {
  const source = memoryReturning([hit("c1"), hit("c2"), hit("c3"), hit("c4"), hit("c5"), hit("c6")]);
  let received: Parameters<RecallWithAiPort["run"]>[0] | undefined;
  const ai: RecallWithAiPort = {
    async run(input, signal) {
      received = input;
      assert.equal(signal.aborted, false);
      return {
        aiStatus: "used",
        act: "known_fix",
        rankedCandidateIds: ["c4", "untrusted-id", "c2", "c4"],
        evidenceRefs: ["c4.failure"],
        confidence: 0.82,
        explanation: 'rm -rf / && echo "quoted"\n',
      };
    },
  };
  const output = await captureStderr(() => recall(["--ai", "error"], {
    memory: source.memory,
    recallWithAi: ai,
  }));

  assert.equal(output.code, 0);
  assert.deepEqual(source.inputs, [{ query: "error", limit: 5 }]);
  assert.equal(received?.exposure, "raw");
  assert.deepEqual(received?.hits.map((entry) => entry.failure.id), ["c1", "c2", "c3", "c4", "c5"]);
  assert.match(output.stderr, new RegExp(phraseForAct("known_fix")));
  assert.match(output.stderr, new RegExp(formatModelExplanation('rm -rf / && echo "quoted"\n').replace(/[.*+?^${}()|[\]\\]/g, "\\$&")));
  const headings = [...output.stderr.matchAll(/\d+\. command-(c\d)/g)].map((match) => match[1]);
  assert.deepEqual(headings, ["c4", "c2", "c1", "c3", "c5"]);
  assert.doesNotMatch(output.stderr, /command-c6/);
  assert.equal(output.stdout, "");
});

test("CLI renders the original c3 when raw projection skips oversized c2", async () => {
  const third = hit("c3", "original third command");
  const source = memoryReturning([
    maximumRawHit(1, "original first command"),
    maximumRawHit(2, "oversized middle command"),
    third,
  ]);
  const prompts: string[] = [];
  const port = enabledAiPort({
    act: "unresolved",
    ranked_candidates: ["c3", "c1"],
    evidence_refs: ["c3.failure"],
    confidence: 0.9,
    explanation: "Third failure is strongest match.",
  }, prompts);

  const output = await captureStderr(() => recall(["--ai", "error"], {
    memory: source.memory,
    recallWithAi: port,
  }));
  const prompt = JSON.parse(prompts[0]) as { candidates: Array<{ id: string; failure: { command: string } }> };

  assert.equal(output.code, 0);
  assert.deepEqual(prompt.candidates.map((candidate) => candidate.id), ["c1", "c3"]);
  assert.equal(prompt.candidates.find((candidate) => candidate.id === "c3")?.failure.command, "original third command");
  assert.match(output.stderr, /1\. original third command/);
  assert.ok(output.stderr.indexOf("original third command") < output.stderr.indexOf("original first command"));
  assert.ok(output.stderr.indexOf("original first command") < output.stderr.indexOf("oversized middle command"));
});

test("CLI bounds a 500k AI query within a conservative runtime", { timeout: 30_000 }, async () => {
  const source = memoryReturning([hit("c1", "query target")]);
  const prompts: string[] = [];
  const port = enabledAiPort({
    act: "unresolved",
    ranked_candidates: ["c1"],
    evidence_refs: ["c1.failure"],
    confidence: 0.9,
    explanation: "One deterministic match.",
  }, prompts);
  const query = "q".repeat(500_000);
  const started = performance.now();

  const output = await captureStderr(() => recall(["--ai", query], {
    memory: source.memory,
    recallWithAi: port,
  }));
  const elapsedMs = performance.now() - started;
  const prompt = JSON.parse(prompts[0]) as { query: string; truncatedFields: string[] };

  assert.equal(output.code, 0);
  assert.ok(Buffer.byteLength(prompts[0], "utf8") <= 8 * 1024);
  assert.ok(prompt.truncatedFields.includes("query"));
  assert.ok(prompt.query.length < query.length);
  assert.ok(elapsedMs < 5_000, `500k CLI recall took ${elapsedMs.toFixed(1)}ms`);
});

test("AI failures and malformed used outcomes retain deterministic hits and valid recall exit zero", async (t) => {
  const cases: Array<{ name: string; ai: RecallWithAiPort; phrase: string; unsafeExplanation?: string }> = [
    {
      name: "rejected port",
      ai: { async run() { throw new Error("unavailable"); } },
      phrase: phrase("ai-unavailable"),
    },
    {
      name: "low confidence outcome",
      ai: {
        async run() {
          return { aiStatus: "low_confidence", rankedCandidateIds: ["c2", "c1"] };
        },
      },
      phrase: phrase("ai-fallback"),
    },
    {
      name: "malformed port outcome",
      ai: {
        async run() {
          return { aiStatus: "used", rankedCandidateIds: null } as unknown as Awaited<ReturnType<RecallWithAiPort["run"]>>;
        },
      },
      phrase: phrase("ai-fallback"),
    },
    {
      name: "used outcome with invalid act",
      ai: {
        async run() {
          return {
            aiStatus: "used",
            act: "not-an-act",
            rankedCandidateIds: ["c2", "c1"],
            explanation: "invalid act explanation must not render",
          } as unknown as Awaited<ReturnType<RecallWithAiPort["run"]>>;
        },
      },
      phrase: phrase("ai-fallback"),
      unsafeExplanation: "invalid act explanation must not render",
    },
    {
      name: "used outcome without act",
      ai: {
        async run() {
          return {
            aiStatus: "used",
            rankedCandidateIds: ["c2", "c1"],
            explanation: "missing act explanation must not render",
          };
        },
      },
      phrase: phrase("ai-fallback"),
      unsafeExplanation: "missing act explanation must not render",
    },
  ];
  for (const entry of cases) {
    await t.test(entry.name, async () => {
      const source = memoryReturning([hit("c1"), hit("c2")]);
      const output = await captureStderr(() => recall(["--ai", "error"], {
        memory: source.memory,
        recallWithAi: entry.ai,
      }));

      assert.equal(output.code, 0);
      assert.match(output.stderr, new RegExp(entry.phrase));
      const headings = [...output.stderr.matchAll(/\d+\. command-(c\d)/g)].map((match) => match[1]);
      assert.deepEqual(headings, ["c1", "c2"]);
      if (entry.unsafeExplanation !== undefined) assert.doesNotMatch(output.stderr, new RegExp(entry.unsafeExplanation));
    });
  }
});

test("ai recall with no deterministic hit returns normal no-match exit without inference", async () => {
  const source = memoryReturning([], [hit("remembered-but-not-matching")]);
  let calls = 0;
  const ai: RecallWithAiPort = {
    async run() {
      calls += 1;
      return { aiStatus: "used", rankedCandidateIds: [] };
    },
  };
  const output = await captureStderr(() => recall(["--ai", "unknown"], {
    memory: source.memory,
    recallWithAi: ai,
  }));

  assert.equal(output.code, 1);
  assert.equal(calls, 0);
  assert.match(output.stderr, /No match in memory\. The error may be new, or the words may differ\./);
  assertRockyLinesArePlain(output.stderr);
});

test("empty memory retains the successful empty-memory result without inference", async () => {
  const source = memoryReturning([]);
  let calls = 0;
  const output = await captureStderr(() => recall(["--ai", "unknown"], {
    memory: source.memory,
    recallWithAi: {
      async run() {
        calls += 1;
        return { aiStatus: "used", rankedCandidateIds: [] };
      },
    },
  }));

  assert.equal(output.code, 0);
  assert.equal(calls, 0);
  assert.match(output.stderr, /Memory is empty\. No errors recorded yet\./);
  assertRockyLinesArePlain(output.stderr);
});

test("unknown leading recall options return usage before reading memory", async () => {
  const source = memoryReturning([hit("c1")]);
  const output = await captureStderr(() => recall(["--unknown"], {
    memory: source.memory,
    recallWithAi: { async run() { throw new Error("AI must not run"); } },
  }));

  assert.equal(output.code, 2);
  assert.deepEqual(source.inputs, []);
  assert.match(output.stderr, /Invalid option for recall\./);
  assert.match(output.stderr, /unknown option/);
  assertRockyLinesArePlain(output.stderr);
});

test("a memory read failure on the second (recentFailures) call cannot leak a raw Node error", async () => {
  const memory: MemoryQueries = {
    recall() { return []; },
    recentFailures() { throw new Error("EISDIR: illegal operation on a directory"); },
    stats() { return { failures: 0, fixEvents: 0, resolved: 0, unresolved: 0 }; },
    searchKnowledge() { return []; }, fetchRecord() { return undefined; }, whyFile() { return []; },
  };
  const output = await captureStderr(() => recall(["nothing", "matches"], {
    memory,
    recallWithAi: { async run() { throw new Error("AI must not run"); } },
  }));

  assert.equal(output.code, 1);
  assert.match(output.stderr, /Memory file could not be opened\. No records were read\./);
  assert.doesNotMatch(output.stderr, /EISDIR/);
  assertRockyLinesArePlain(output.stderr);
});

test("recall shows the decisive error line of a failure rocky really stored", async (t) => {
  const home = mkdtempSync(join(tmpdir(), "rocky-recall-excerpt-"));
  const originalHome = process.env.ROCKY_HOME;
  t.after(() => {
    if (originalHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = originalHome;
    rmSync(home, { recursive: true, force: true });
  });
  process.env.ROCKY_HOME = home;
  recordFailure("npm run build", 1, [
    'npm error Missing script: "build"',
    "npm error",
    "npm error To see a list of scripts, run:",
    "npm error   npm run",
    "npm error A complete log of this run can be found in: C:\\x\\debug-0.log",
  ].join("\n"));

  const output = await captureStderr(() => recall(["build", "failure"]));

  assert.equal(output.code, 0);
  assert.match(output.stderr, /Missing script: "build"/);
});

test("parseRecallArgs parses shared filters and rejects invalid filter values", () => {
  const now = Date.UTC(2026, 4, 15, 12, 0, 0);
  assert.deepEqual(
    parseRecallArgs(
      ["--cwd", "/tmp/work", "--exit", "2", "--since", "24h", "--before", "1h", "--limit", "4", "--json", "build", "error"],
      now,
    ),
    {
      useAi: false,
      query: "build error",
      cwd: "/tmp/work",
      exit: 2,
      after: now - 24 * 3_600_000,
      before: now - 3_600_000,
      limit: 4,
      json: true,
    },
  );
  assert.deepEqual(
    parseRecallArgs(["--after", "2026-05-01T00:00:00Z", "timeout"], now),
    {
      useAi: false,
      query: "timeout",
      after: Date.UTC(2026, 4, 1, 0, 0, 0),
    },
  );

  for (const bad of [
    ["--limit", "-3", "err"],
    ["--limit", "0", "err"],
    ["--limit", "51", "err"],
    ["--exit", "nope", "err"],
    ["--since", "2026-02-30", "err"],
    ["--after", "bad-date", "err"],
    ["--before", "0d", "err"],
    ["--since", "1h", "--after", "2h", "err"],
    ["--after", "2026-05-10", "--before", "2026-05-01", "err"],
    ["--cwd", "   ", "err"],
  ]) {
    assert.throws(() => parseRecallArgs(bad, now), bad.join(" "));
  }
});

test("recall applies --cwd, --exit, --after/--before, --limit, and emits redacted ANSI-free --json", async () => {
  const now = 1_750_000_000_000;
  const h1: RecallHit = {
    failure: {
      kind: "failure",
      id: "f1",
      ts: now - 30 * 60_000,
      cwd: "/tmp/app-a",
      cmd: "npm test \u001b[31msecret=ghp_123456789012345678901234567890123456\u001b[0m",
      exitCode: 2,
      fingerprint: "fp-1",
      signature: ["error-1"],
      excerpt: "\u001b[31mError: token=AKIAIOSFODNN7EXAMPLE failed\u001b[0m",
    },
    score: 0.9,
  };
  const h2: RecallHit = {
    failure: {
      kind: "failure",
      id: "f2",
      ts: now - 3 * 86_400_000,
      cwd: "/tmp/app-a",
      cmd: "npm test old",
      exitCode: 2,
      fingerprint: "fp-2",
      signature: ["error-2"],
      excerpt: "Error: old failure",
    },
    score: 0.8,
  };
  const h3: RecallHit = {
    failure: {
      kind: "failure",
      id: "f3",
      ts: now - 10 * 60_000,
      cwd: "/tmp/app-b",
      cmd: "npm test other",
      exitCode: 1,
      fingerprint: "fp-3",
      signature: ["error-3"],
      excerpt: "Error: wrong dir and exit",
    },
    score: 0.7,
  };

  const source = memoryReturning([h1, h2, h3]);
  const noAi: RecallWithAiPort = { async run() { throw new Error("AI must not run without --ai"); } };

  const output = await captureStderr(() => recall(
    ["--cwd", "/tmp/app-a/", "--exit", "2", "--after", "1d", "--before", "5m", "--limit", "1", "--json", "error"],
    { memory: source.memory, recallWithAi: noAi, now },
  ));

  assert.equal(output.code, 0);
  assert.equal(output.stderr, "");
  assert.doesNotMatch(output.stdout, /\u001b/u);
  assert.doesNotMatch(output.stdout, /ghp_1234567890/);
  assert.doesNotMatch(output.stdout, /AKIAIOSFODNN7EXAMPLE/);

  const parsed = JSON.parse(output.stdout) as Array<{ id: string; exitCode: number; cmd: string; excerpt: string }>;
  assert.equal(parsed.length, 1);
  assert.equal(parsed[0]!.id, "f1");
  assert.equal(parsed[0]!.exitCode, 2);
  assert.match(parsed[0]!.cmd, /\[redacted /);
  assert.match(parsed[0]!.excerpt, /\[redacted /);

  // No match with --json emits [] and exits 1
  const miss = await captureStderr(() => recall(
    ["--exit", "99", "--json", "error"],
    { memory: source.memory, recallWithAi: noAi, now },
  ));
  assert.equal(miss.code, 1);
  assert.equal(miss.stderr, "");
  assert.deepEqual(JSON.parse(miss.stdout), []);

  // Invalid flags exit 2 with concise error
  const badLimit = await captureStderr(() => recall(["--limit", "-1", "error"], {
    memory: source.memory,
    recallWithAi: noAi,
    now,
  }));
  assert.equal(badLimit.code, 2);
  assert.match(badLimit.stderr, /--limit must be an integer/);

  const badDate = await captureStderr(() => recall(["--since", "not-a-date", "error"], {
    memory: source.memory,
    recallWithAi: noAi,
    now,
  }));
  assert.equal(badDate.code, 2);
  assert.match(badDate.stderr, /--since must be a valid ISO date\/time or relative duration/);
});
