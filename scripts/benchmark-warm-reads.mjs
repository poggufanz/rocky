import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import { dirname, join } from "node:path";
import { performance } from "node:perf_hooks";
import { disabledRecallWithAi } from "../dist/ai/port.js";
import { computeFileAnchor } from "../dist/core/anchor-status.js";
import { createMemoryQueries } from "../dist/core/memory-query.js";
import { loadMemoryChecked } from "../dist/core/memory-read.js";
import { createToolRegistry } from "../dist/mcp/tools.js";

const RECORD_COUNT = 500;
const DISTINCT_FILES = 10;
const WARMUPS = 5;
const RUNS = 25;
const WHY_FILE_P95_BUDGET_MS = 25;
const WARM_READ_P95_BUDGET_MS = 10;
const NOW = 1_700_000_000_000;

function parseArgs(argv) {
  let output;
  let assertBudget = true;
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--assert") {
      assertBudget = true;
    } else if (arg === "--no-assert") {
      assertBudget = false;
    } else if (arg === "--output") {
      output = argv[i + 1];
      if (!output) throw new Error("--output requires a file path");
      i += 1;
    } else {
      throw new Error(`unknown argument: ${arg}`);
    }
  }
  return { output, assertBudget };
}

function percentile(values, p) {
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[index];
}

function summarize(values) {
  const rounded = values.map((value) => Number(value.toFixed(3)));
  const sum = values.reduce((acc, value) => acc + value, 0);
  const p50 = Number(percentile(values, 50).toFixed(3));
  const p95 = Number(percentile(values, 95).toFixed(3));
  return {
    count: values.length,
    min: Number(Math.min(...values).toFixed(3)),
    median: p50,
    p50,
    p95,
    max: Number(Math.max(...values).toFixed(3)),
    mean: Number((sum / values.length).toFixed(3)),
    samples: rounded,
  };
}

function emptyCards() {
  return { cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } };
}

function buildSyntheticFixture(root) {
  const workspaceDir = join(root, "workspace");
  const rockyHome = join(root, "rocky-home");
  mkdirSync(join(workspaceDir, "src"), { recursive: true });
  mkdirSync(rockyHome, { recursive: true });

  const relFiles = [];
  const anchors = [];
  for (let i = 0; i < DISTINCT_FILES; i += 1) {
    const rel = `src/mod-${i}.ts`;
    const nextRel = `./mod-${(i + 1) % DISTINCT_FILES}.js`;
    const source = [
      `import { token_${(i + 1) % DISTINCT_FILES} } from "${nextRel}";`,
      `export const token_${i} = ${i};`,
      `export function compute_${i}(value: number): number { return value + token_${i} + token_${(i + 1) % DISTINCT_FILES}; }`,
      "",
    ].join("\n");
    writeFileSync(join(workspaceDir, rel), source, "utf8");
    const anchor = computeFileAnchor(workspaceDir, rel);
    if (anchor === undefined) throw new Error(`failed to compute anchor for ${rel}`);
    relFiles.push(rel);
    anchors.push(anchor);
  }

  const lines = [];
  for (let i = 0; i < RECORD_COUNT; i += 1) {
    const fileIdx = i % DISTINCT_FILES;
    const rel = relFiles[fileIdx];
    const ts = NOW - (RECORD_COUNT - i) * 1_000;
    if (i < 420) {
      lines.push(JSON.stringify({
        kind: "rationale",
        id: `rat-${String(i).padStart(4, "0")}`,
        ts,
        v: 1,
        cwd: workspaceDir,
        source: i % 3 === 0 ? "human" : "propose",
        agent: "codex",
        rationale_fidelity: "summary",
        excerpt: `Keep token_${fileIdx} deterministic to avoid drift #${i}`,
        files: [rel],
        anchors: [anchors[fileIdx]],
        citations: [{ path: rel, snippetHash: "0".repeat(32), witnessTokens: [`token_${fileIdx}`] }],
      }));
    } else if (i < 460) {
      lines.push(JSON.stringify({
        kind: "triple",
        id: `triple-${String(i).padStart(4, "0")}`,
        ts,
        cwd: workspaceDir,
        platform: process.platform,
        schemaV: 1,
        agent: "codex",
        origin: "agent-hook",
        intent: { text: `stabilize module ${fileIdx} warm reads` },
        rationale: { text: `token_${fileIdx} invariant keeps lookups bounded`, tags: ["perf"], source: "transcript" },
        mechanism: {
          files: [{ path: rel, plusMinus: [3, 1], props: [`token_${fileIdx}`], provenance: "tool-observed" }],
          truncatedFiles: 0,
          baseline: "captured",
          coverageStatus: "complete",
        },
      }));
    } else {
      lines.push(JSON.stringify({
        kind: "failure",
        id: `fail-${String(i).padStart(4, "0")}`,
        ts,
        cwd: workspaceDir,
        cmd: `npm test -- mod-${fileIdx}`,
        exitCode: 1,
        fingerprint: i.toString(16).padStart(16, "0"),
        fingerprintV: 2,
        signature: [`error: benchmark timeout in mod-${fileIdx} token_${fileIdx}`],
        excerpt: `Error: benchmark timeout in mod-${fileIdx} token_${fileIdx}`,
        origin: "run",
      }));
    }
  }

  writeFileSync(join(rockyHome, "memory.jsonl"), `${lines.join("\n")}\n`, "utf8");
  return {
    workspaceDir,
    rockyHome,
    targetFileAbs: join(workspaceDir, relFiles[0]),
  };
}

async function runBenchmark() {
  const { output, assertBudget } = parseArgs(process.argv.slice(2));
  const tempRoot = realpathSync.native(mkdtempSync(join(os.tmpdir(), "rocky-bench-warm-reads-")));
  const previousRockyHome = process.env.ROCKY_HOME;

  try {
    const { workspaceDir, rockyHome, targetFileAbs } = buildSyntheticFixture(tempRoot);
    process.env.ROCKY_HOME = rockyHome;

    const memoryPath = join(rockyHome, "memory.jsonl");
    const memory = createMemoryQueries();
    const registry = createToolRegistry({
      writeToolsEnabled: false,
      exposure: "sanitized",
      memory,
      recallWithAi: disabledRecallWithAi,
      cards: emptyCards,
    });
    const signal = new AbortController().signal;

    // Warmup both why_file and warm memory read paths outside timed loops.
    for (let i = 0; i < WARMUPS; i += 1) {
      await registry.call("why_file", { path: targetFileAbs, limit: 5 }, signal);
      loadMemoryChecked(memoryPath, NOW);
      memory.stats({ now: NOW });
      memory.recall({ query: "benchmark timeout token_0", limit: 3, now: NOW });
      memory.recentFailures({ limit: 5, now: NOW });
      memory.fetchRecord("fail-0460");
    }

    const whyFileSamples = [];
    let whyFileLastBytes = 0;
    let whyFileLastRationales = 0;
    for (let i = 0; i < RUNS; i += 1) {
      const started = performance.now();
      const result = await registry.call("why_file", { path: targetFileAbs, limit: 5 }, signal);
      const elapsed = performance.now() - started;
      const structured = result.structuredContent;
      if (!Array.isArray(structured.rationales) || structured.rationales.length === 0) {
        throw new Error(`why_file returned no rationales on iteration ${i}`);
      }
      whyFileLastBytes = Buffer.byteLength(result.content[0].text, "utf8");
      whyFileLastRationales = structured.rationales.length;
      whyFileSamples.push(elapsed);
    }

    const loadSamples = [];
    const statsSamples = [];
    const recallSamples = [];
    const recentSamples = [];
    const fetchSamples = [];
    for (let i = 0; i < RUNS; i += 1) {
      let started = performance.now();
      const loaded = loadMemoryChecked(memoryPath, NOW);
      loadSamples.push(performance.now() - started);
      if (loaded.records.length !== RECORD_COUNT) {
        throw new Error(`warm loadMemoryChecked returned ${loaded.records.length}, expected ${RECORD_COUNT}`);
      }

      started = performance.now();
      const statsResult = memory.stats({ now: NOW });
      statsSamples.push(performance.now() - started);
      if (statsResult.failures === 0) throw new Error("warm stats returned zero failures");

      started = performance.now();
      const recallResult = memory.recall({ query: "benchmark timeout token_0", limit: 3, now: NOW });
      recallSamples.push(performance.now() - started);
      if (recallResult.length === 0) throw new Error("warm recall returned zero hits");

      started = performance.now();
      const recentResult = memory.recentFailures({ limit: 5, now: NOW });
      recentSamples.push(performance.now() - started);
      if (recentResult.length === 0) throw new Error("warm recentFailures returned zero hits");

      started = performance.now();
      const fetched = memory.fetchRecord("fail-0460");
      fetchSamples.push(performance.now() - started);
      if (fetched === undefined) throw new Error("warm fetchRecord returned undefined");
    }

    const whyFileSummary = summarize(whyFileSamples);
    const loadSummary = summarize(loadSamples);
    const statsSummary = summarize(statsSamples);
    const recallSummary = summarize(recallSamples);
    const recentSummary = summarize(recentSamples);
    const fetchSummary = summarize(fetchSamples);
    const warmReadAllSummary = summarize([
      ...loadSamples,
      ...statsSamples,
      ...recallSamples,
      ...recentSamples,
      ...fetchSamples,
    ]);

    const whyFilePassed = whyFileSummary.p95 <= WHY_FILE_P95_BUDGET_MS;
    const warmReadsPassed = loadSummary.p95 <= WARM_READ_P95_BUDGET_MS
      && statsSummary.p95 <= WARM_READ_P95_BUDGET_MS
      && recallSummary.p95 <= WARM_READ_P95_BUDGET_MS
      && recentSummary.p95 <= WARM_READ_P95_BUDGET_MS
      && fetchSummary.p95 <= WARM_READ_P95_BUDGET_MS
      && warmReadAllSummary.p95 <= WARM_READ_P95_BUDGET_MS;
    const passed = whyFilePassed && warmReadsPassed;

    const report = {
      command: "npm run benchmark:warm-reads",
      measuredAt: new Date().toISOString(),
      environment: {
        node: process.version,
        platform: process.platform,
        arch: process.arch,
        cpus: os.cpus().length,
      },
      dataset: {
        records: RECORD_COUNT,
        distinctFiles: DISTINCT_FILES,
        workspaceDir: "<temp>",
      },
      warmups: WARMUPS,
      runs: RUNS,
      whyFile500Ms: {
        ...whyFileSummary,
        rationalesReturned: whyFileLastRationales,
        responseBytes: whyFileLastBytes,
      },
      warmMemoryReadMs: {
        overall: warmReadAllSummary,
        loadMemoryChecked: loadSummary,
        stats: statsSummary,
        recall: recallSummary,
        recentFailures: recentSummary,
        fetchRecord: fetchSummary,
      },
      gate: {
        whyFile500P95BudgetMs: WHY_FILE_P95_BUDGET_MS,
        warmReadP95BudgetMs: WARM_READ_P95_BUDGET_MS,
        whyFilePassed,
        warmReadsPassed,
        passed,
      },
    };

    const json = `${JSON.stringify(report, null, 2)}\n`;
    if (output !== undefined) {
      mkdirSync(dirname(output), { recursive: true });
      writeFileSync(output, json, "utf8");
    }
    process.stdout.write(json);
    if (assertBudget && !passed) {
      process.exitCode = 1;
    }
  } finally {
    if (previousRockyHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = previousRockyHome;
    rmSync(tempRoot, { recursive: true, force: true });
  }
}

await runBenchmark();
