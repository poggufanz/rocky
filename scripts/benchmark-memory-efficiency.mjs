import { mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import os from "node:os";
import { join } from "node:path";
import { performance } from "node:perf_hooks";
import { disabledRecallWithAi } from "../dist/ai/port.js";
import { computeFileAnchor } from "../dist/core/anchor-status.js";
import { commandIdentity, FINGERPRINT_ALGORITHM_VERSION, fingerprintSignature } from "../dist/core/fingerprint.js";
import { createMemoryQueries } from "../dist/core/memory-query.js";
import { createToolRegistry } from "../dist/mcp/tools.js";

const DEFAULT_MAX_PAYLOAD_BYTES = 1_800;
const DEFAULT_MAX_WHY_FILE_P95_MS = 25;
const DEFAULT_MAX_WARM_READ_P95_MS = 10;
const WHY_FILE_SCALE_RATIONALES = 500;
const FILE_COUNT = 10;
const WARMUPS = 3;
const RUNS = 20;
const NOW = 1_700_000_000_000;

function parseNumberArg(argv, flag, fallback) {
  const index = argv.indexOf(flag);
  if (index === -1) return fallback;
  const raw = argv[index + 1];
  const parsed = Number(raw);
  if (!Number.isFinite(parsed) || parsed <= 0) {
    throw new Error(`Invalid value for ${flag}: ${String(raw)}`);
  }
  return parsed;
}

function percentile(values, p) {
  const sorted = [...values].sort((a, b) => a - b);
  const index = Math.min(sorted.length - 1, Math.max(0, Math.ceil((p / 100) * sorted.length) - 1));
  return sorted[index];
}

function summarize(values) {
  const sum = values.reduce((acc, value) => acc + value, 0);
  const p50 = Number(percentile(values, 50).toFixed(3));
  const p95 = Number(percentile(values, 95).toFixed(3));
  return {
    count: values.length,
    min: Number(Math.min(...values).toFixed(3)),
    p50,
    p95,
    max: Number(Math.max(...values).toFixed(3)),
    mean: Number((sum / values.length).toFixed(3)),
  };
}

function writeSourceFiles(projectDir) {
  mkdirSync(join(projectDir, "src"), { recursive: true });
  const files = [];
  const anchors = new Map();
  for (let i = 0; i < FILE_COUNT; i += 1) {
    const rel = `src/mod-${i}.ts`;
    const body = Array.from(
      { length: 40 },
      (_, line) => `export const token_${i}_${line} = ${i * 100 + line};`,
    ).join("\n") + "\n";
    writeFileSync(join(projectDir, rel), body, "utf8");
    const anchor = computeFileAnchor(projectDir, rel);
    if (anchor === undefined) {
      throw new Error(`Failed to compute file anchor for ${rel}`);
    }
    files.push(rel);
    anchors.set(rel, anchor);
  }
  return { files, anchors };
}

const TYPICAL_SYMBOLS = [
  "alphaGuard",
  "betaLimiter",
  "gammaCache",
];

function createTypicalFixture(root) {
  const projectDir = join(root, "typical-project");
  const rockyHome = join(root, "typical-rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  const { files, anchors } = writeSourceFiles(projectDir);

  // Add distinct symbols on the first 3 files so search_knowledge and why_file
  // target specific anchored rationales without artificial cross-file token collisions.
  for (let i = 0; i < TYPICAL_SYMBOLS.length; i += 1) {
    const rel = files[i];
    const sym = TYPICAL_SYMBOLS[i];
    writeFileSync(
      join(projectDir, rel),
      `export const ${sym} = ${i + 1};\nexport const token_${i}_0 = ${i * 100};\n`,
      "utf8",
    );
    const anchor = computeFileAnchor(projectDir, rel);
    if (anchor === undefined) throw new Error(`Failed to recompute file anchor for ${rel}`);
    anchors.set(rel, anchor);
  }

  const records = [];

  for (let i = 0; i < TYPICAL_SYMBOLS.length; i += 1) {
    const rel = files[i];
    const sym = TYPICAL_SYMBOLS[i];
    records.push({
      kind: "rationale",
      id: `rat-typical-${String(i).padStart(2, "0")}`,
      ts: NOW - (TYPICAL_SYMBOLS.length - i) * 1_000,
      v: 1,
      cwd: projectDir,
      agent: "claude-code",
      rationale_fidelity: "summary",
      source: "propose",
      excerpt: `Keep ${sym} bounded for deterministic module ${i} invariant.`,
      files: [rel],
      anchors: [anchors.get(rel)],
      citations: [{ path: rel, snippetHash: "0".repeat(32), witnessTokens: [sym] }],
    });
  }

  // Realistic failure, fix, and triple records so recall, stats, search_knowledge, and attempt_history return real items.
  const targetCmd = "npm run test:gateway";
  const targetSig = ["error: connection refused on port 9200 in upstream gateway"];
  const targetFp = fingerprintSignature(targetSig, targetCmd, 1);
  const targetIdentity = commandIdentity(targetCmd, { platform: process.platform });

  for (let i = 0; i < 3; i += 1) {
    const failId = `fail-target-${i}`;
    const fixId = i === 2 ? `fix-target-${i}` : undefined;
    records.push({
      kind: "failure",
      id: failId,
      ts: NOW - 60_000 + i * 5_000,
      cwd: projectDir,
      cmd: targetCmd,
      exitCode: 1,
      fingerprint: targetFp,
      fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
      signature: targetSig,
      excerpt: "Error: connection refused on port 9200 in upstream gateway",
      origin: "run",
      commandIdentity: targetIdentity.value,
      identityV: targetIdentity.version,
      identityReliable: targetIdentity.reliable,
      platform: process.platform,
      ...(fixId === undefined ? {} : { resolvedBy: fixId }),
    });
    if (fixId !== undefined) {
      records.push({
        kind: "fix",
        id: fixId,
        ts: NOW - 60_000 + i * 5_000 + 2_000,
        cwd: projectDir,
        cmd: targetCmd,
        failureIds: [failId],
        links: [{ id: failId, basis: "identity", confidence: "confirmed" }],
        commandIdentity: targetIdentity.value,
        identityV: targetIdentity.version,
        identityReliable: targetIdentity.reliable,
        platform: process.platform,
      });
    }
  }

  for (let i = 0; i < 17; i += 1) {
    const cmd = `node scripts/worker-${i}.mjs`;
    const sig = [`error: timeout waiting for worker-${i} on port ${5400 + i}`];
    const fp = fingerprintSignature(sig, cmd, 1);
    const id = commandIdentity(cmd, { platform: process.platform });
    records.push({
      kind: "failure",
      id: `fail-bg-${i}`,
      ts: NOW - 120_000 + i * 2_000,
      cwd: projectDir,
      cmd,
      exitCode: 1,
      fingerprint: fp,
      fingerprintV: FINGERPRINT_ALGORITHM_VERSION,
      signature: sig,
      excerpt: `Error: timeout waiting for worker-${i} on port ${5400 + i}`,
      origin: "run",
      commandIdentity: id.value,
      identityV: id.version,
      identityReliable: id.reliable,
      platform: process.platform,
    });
  }

  records.push({
    kind: "triple",
    id: "triple-0001",
    ts: NOW - 10_000,
    cwd: projectDir,
    schemaV: 1,
    agent: "claude-code",
    origin: "agent-hook",
    intent: { text: "keep betaLimiter export stable" },
    rationale: { text: "downstream consumers import betaLimiter directly", tags: ["compat"], source: "transcript" },
    mechanism: {
      files: [{ path: "src/mod-1.ts", plusMinus: [2, 1], props: ["betaLimiter"] }],
      truncatedFiles: 0,
    },
  });

  writeFileSync(join(rockyHome, "memory.jsonl"), `${records.map((record) => JSON.stringify(record)).join("\n")}\n`, "utf8");

  return {
    projectDir,
    rockyHome,
    targetFile: files[0],
    targetFingerprint: targetFp,
    recordCount: records.length,
    failureCount: 20,
  };
}

function createWhyFile500Fixture(root) {
  const projectDir = join(root, "scale-project");
  const rockyHome = join(root, "scale-rocky-home");
  mkdirSync(rockyHome, { recursive: true });
  const { files, anchors } = writeSourceFiles(projectDir);

  const records = [];
  for (let i = 0; i < WHY_FILE_SCALE_RATIONALES; i += 1) {
    const fileIdx = i % FILE_COUNT;
    const rel = files[fileIdx];
    records.push({
      kind: "rationale",
      id: `rat-scale-${String(i).padStart(4, "0")}`,
      ts: NOW - (WHY_FILE_SCALE_RATIONALES - i) * 1_000,
      v: 1,
      cwd: projectDir,
      agent: "claude-code",
      rationale_fidelity: "summary",
      source: "propose",
      excerpt: `Keep token_${fileIdx}_0 bounded for deterministic module ${fileIdx} invariant ${i}.`,
      files: [rel],
      anchors: [anchors.get(rel)],
      citations: [{ path: rel, snippetHash: "0".repeat(32), witnessTokens: [`token_${fileIdx}_0`] }],
    });
  }

  writeFileSync(join(rockyHome, "memory.jsonl"), `${records.map((record) => JSON.stringify(record)).join("\n")}\n`, "utf8");

  return {
    projectDir,
    rockyHome,
    targetFile: files[0],
    rationaleCount: WHY_FILE_SCALE_RATIONALES,
  };
}

async function measureAsync(fn) {
  const started = performance.now();
  const result = await fn();
  return { elapsedMs: performance.now() - started, result };
}

function makeRegistry() {
  const memory = createMemoryQueries();
  const emptyCards = () => ({ cards: [], matched: new Map(), coverage: { complete: true, skipped: 0 } });
  return createToolRegistry({
    writeToolsEnabled: false,
    exposure: "sanitized",
    memory,
    recallWithAi: disabledRecallWithAi,
    cards: emptyCards,
  });
}

async function main() {
  const argv = process.argv.slice(2);
  const maxPayloadBytes = parseNumberArg(argv, "--max-payload-bytes", DEFAULT_MAX_PAYLOAD_BYTES);
  const maxWhyFileP95Ms = parseNumberArg(argv, "--max-why-file-p95-ms", DEFAULT_MAX_WHY_FILE_P95_MS);
  const maxWarmReadP95Ms = parseNumberArg(argv, "--max-warm-read-p95-ms", DEFAULT_MAX_WARM_READ_P95_MS);
  const forceTiming = argv.includes("--assert-timing");
  const isReferenceRunner = process.platform === "linux" && process.versions.node.startsWith("22.");
  const enforceTiming = isReferenceRunner || forceTiming;

  const originalCwd = process.cwd();
  const originalRockyHome = process.env.ROCKY_HOME;
  const tempRoot = realpathSync.native(mkdtempSync(join(os.tmpdir(), "rocky-bench-efficiency-")));
  const signal = new AbortController().signal;

  try {
    // 1. Typical workspace fixture: 1,800 B MCP read payload budget + <= 10 ms warm read p95.
    const typical = createTypicalFixture(tempRoot);
    process.env.ROCKY_HOME = typical.rockyHome;
    process.chdir(typical.projectDir);

    const typicalRegistry = makeRegistry();
    const toolCalls = {
      why_file: () => typicalRegistry.call("why_file", { path: typical.targetFile }, signal),
      recall: () => typicalRegistry.call("recall", { query: "connection refused port 9200" }, signal),
      search_knowledge: () => typicalRegistry.call("search_knowledge", { query: "alphaGuard" }, signal),
      attempt_history: () => typicalRegistry.call("attempt_history", { query: typical.targetFingerprint, limit: 1 }, signal),
      stats: () => typicalRegistry.call("stats", {}, signal),
    };

    const payloads = {};
    const payloadFailures = [];
    for (const [toolName, invoke] of Object.entries(toolCalls)) {
      const result = await invoke();
      if (result.isError === true) {
        throw new Error(`MCP tool ${toolName} returned an error response`);
      }
      const text = result.content?.[0]?.text;
      if (typeof text !== "string" || text.length === 0) {
        throw new Error(`MCP tool ${toolName} returned an empty text payload`);
      }
      const structured = result.structuredContent ?? {};
      if (structured.memoryCoverage && structured.memoryCoverage.skipped !== 0) {
        throw new Error(`MCP tool ${toolName} skipped ${structured.memoryCoverage.skipped} fixture records`);
      }
      if (toolName === "why_file" && (!Array.isArray(structured.rationales) || structured.rationales.length === 0)) {
        throw new Error(`MCP tool why_file returned no rationales: ${text}`);
      }
      if (toolName === "recall" && (!Array.isArray(structured.items) || structured.items.length === 0)) {
        throw new Error(`MCP tool recall returned no items: ${text}`);
      }
      if (toolName === "search_knowledge" && (!Array.isArray(structured.items) || structured.items.length === 0)) {
        throw new Error(`MCP tool search_knowledge returned no items: ${text}`);
      }
      if (toolName === "attempt_history" && (!Array.isArray(structured.entries) || structured.entries.length === 0)) {
        throw new Error(`MCP tool attempt_history returned no entries: ${text}`);
      }
      if (toolName === "stats" && structured.failures !== typical.failureCount) {
        throw new Error(`MCP tool stats expected ${typical.failureCount} failures, got ${String(structured.failures)}: ${text}`);
      }
      const utf8Bytes = Buffer.byteLength(text, "utf8");
      const passed = utf8Bytes <= maxPayloadBytes;
      payloads[toolName] = { utf8Bytes, budgetBytes: maxPayloadBytes, passed };
      if (!passed) {
        payloadFailures.push(`${toolName} payload ${utf8Bytes} B exceeded ${maxPayloadBytes} B budget`);
      }
    }

    for (let i = 0; i < WARMUPS; i += 1) {
      await toolCalls.recall();
      await toolCalls.stats();
      await toolCalls.search_knowledge();
    }

    const recallSamples = [];
    const statsSamples = [];
    const searchKnowledgeSamples = [];
    for (let i = 0; i < RUNS; i += 1) {
      recallSamples.push((await measureAsync(toolCalls.recall)).elapsedMs);
      statsSamples.push((await measureAsync(toolCalls.stats)).elapsedMs);
      searchKnowledgeSamples.push((await measureAsync(toolCalls.search_knowledge)).elapsedMs);
    }

    // 2. 500-record anchored rationale fixture: end-to-end why_file warm read <= 25 ms p95.
    const scale = createWhyFile500Fixture(tempRoot);
    process.env.ROCKY_HOME = scale.rockyHome;
    process.chdir(scale.projectDir);

    const scaleRegistry = makeRegistry();
    const callWhyFile500 = () => scaleRegistry.call("why_file", { path: scale.targetFile }, signal);
    const scaleCheck = await callWhyFile500();
    if (scaleCheck.isError === true || !Array.isArray(scaleCheck.structuredContent?.rationales) || scaleCheck.structuredContent.rationales.length === 0) {
      throw new Error("500-record why_file fixture returned no rationales");
    }
    if (scaleCheck.structuredContent?.memoryCoverage?.skipped !== 0) {
      throw new Error(`500-record why_file fixture skipped ${String(scaleCheck.structuredContent?.memoryCoverage?.skipped)} records`);
    }

    for (let i = 0; i < WARMUPS; i += 1) {
      await callWhyFile500();
    }
    const whyFileSamples = [];
    for (let i = 0; i < RUNS; i += 1) {
      whyFileSamples.push((await measureAsync(callWhyFile500)).elapsedMs);
    }

    const whyFileSummary = summarize(whyFileSamples);
    const warmReadSummaries = {
      recall: summarize(recallSamples),
      stats: summarize(statsSamples),
      search_knowledge: summarize(searchKnowledgeSamples),
    };

    const timingFailures = [];
    const whyFilePassed = whyFileSummary.p95 <= maxWhyFileP95Ms;
    if (enforceTiming && !whyFilePassed) {
      timingFailures.push(`why_file 500-record p95 ${whyFileSummary.p95} ms exceeded ${maxWhyFileP95Ms} ms ceiling`);
    }
    const warmReadGates = {};
    for (const [toolName, summary] of Object.entries(warmReadSummaries)) {
      const passed = summary.p95 <= maxWarmReadP95Ms;
      warmReadGates[toolName] = { ...summary, budgetP95Ms: maxWarmReadP95Ms, passed };
      if (enforceTiming && !passed) {
        timingFailures.push(`${toolName} warm read p95 ${summary.p95} ms exceeded ${maxWarmReadP95Ms} ms ceiling`);
      }
    }

    const allFailures = [...payloadFailures, ...timingFailures];
    const report = {
      command: "npm run benchmark:efficiency",
      measuredAt: new Date().toISOString(),
      environment: {
        node: process.version,
        platform: process.platform,
        arch: process.arch,
        cpus: os.cpus().length,
      },
      fixtures: {
        typicalRecords: typical.recordCount,
        whyFile500Rationales: scale.rationaleCount,
        files: FILE_COUNT,
        targetFile: typical.targetFile,
      },
      warmups: WARMUPS,
      runs: RUNS,
      payloadBytes: payloads,
      whyFile500Ms: { ...whyFileSummary, budgetP95Ms: maxWhyFileP95Ms, passed: whyFilePassed },
      warmReadMs: warmReadGates,
      gate: {
        maxPayloadBytes,
        maxWhyFileP95Ms,
        maxWarmReadP95Ms,
        timingEnforced: enforceTiming,
        passed: allFailures.length === 0,
        failures: allFailures,
      },
    };

    process.stdout.write(`${JSON.stringify(report, null, 2)}\n`);
    if (allFailures.length > 0) {
      process.stderr.write(`Memory efficiency gate failed:\n- ${allFailures.join("\n- ")}\n`);
      process.exitCode = 1;
    }
  } finally {
    process.chdir(originalCwd);
    if (originalRockyHome === undefined) delete process.env.ROCKY_HOME;
    else process.env.ROCKY_HOME = originalRockyHome;
    rmSync(tempRoot, { recursive: true, force: true });
  }
}

await main();
