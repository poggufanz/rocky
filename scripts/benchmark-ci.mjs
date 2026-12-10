import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, rmSync } from "node:fs";
import os from "node:os";
import { dirname, join } from "node:path";
import { performance } from "node:perf_hooks";
import { fileURLToPath } from "node:url";

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..");
const throwFetch = join(packageRoot, "test", "fixtures", "throw-fetch.cjs");

function runBenchmark(name, scriptName, extraArgs = []) {
  const scriptPath = join(packageRoot, "scripts", scriptName);
  const started = performance.now();
  const result = spawnSync(
    process.execPath,
    ["--require", throwFetch, scriptPath, ...extraArgs],
    {
      cwd: packageRoot,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "pipe"],
      windowsHide: true,
    },
  );
  const elapsedMs = Number((performance.now() - started).toFixed(1));
  if (result.error) {
    throw new Error(`${name} failed to spawn: ${result.error.message}`);
  }
  if (result.status !== 0) {
    const detail = (result.stderr || result.stdout || "").trim();
    throw new Error(`${name} failed with exit code ${result.status}${detail ? `:\n${detail}` : ""}`);
  }
  return { name, elapsedMs, stdout: result.stdout.trim() };
}

function main() {
  const mcpTempDir = mkdtempSync(join(os.tmpdir(), "rocky-benchmark-ci-mcp-"));
  const mcpOutputPath = join(mcpTempDir, "mcp-benchmark.json");
  const results = [];

  try {
    const steps = [
      { name: "benchmark:efficiency", script: "benchmark-memory-efficiency.mjs", args: [] },
      { name: "benchmark:attempts", script: "benchmark-attempts.mjs", args: ["--assert"] },
      { name: "benchmark:mcp", script: "benchmark-mcp.mjs", args: ["--output", mcpOutputPath] },
      { name: "benchmark:memory-query", script: "benchmark-memory-query.mjs", args: [] },
      { name: "benchmark:memory-budget", script: "benchmark-memory-budget.mjs", args: ["--assert"] },
    ];

    for (const step of steps) {
      const outcome = runBenchmark(step.name, step.script, step.args);
      let summary = { name: step.name, elapsedMs: outcome.elapsedMs, passed: true };
      if (step.name === "benchmark:mcp") {
        const mcpReport = JSON.parse(readFileSync(mcpOutputPath, "utf8"));
        summary = {
          ...summary,
          gates: mcpReport.gates,
          emptyColdStartMedianMs: mcpReport.emptyColdStartMs?.median ?? null,
          steadyStateRssMedianBytes: mcpReport.steadyStateRssBytes?.median ?? null,
        };
      } else if (outcome.stdout.startsWith("{")) {
        const parsed = JSON.parse(outcome.stdout);
        summary = {
          ...summary,
          ...(parsed.gate !== undefined ? { gate: parsed.gate } : {}),
          ...(parsed.referenceTargetsEnforced !== undefined ? { referenceTargetsEnforced: parsed.referenceTargetsEnforced } : {}),
        };
      }
      results.push(summary);
    }

    process.stdout.write(`${JSON.stringify({
      command: "npm run benchmark:ci",
      measuredAt: new Date().toISOString(),
      environment: {
        node: process.version,
        platform: process.platform,
        arch: process.arch,
        cpus: os.cpus().length,
      },
      offlinePreload: "test/fixtures/throw-fetch.cjs",
      passed: true,
      suites: results,
    }, null, 2)}\n`);
  } finally {
    rmSync(mcpTempDir, { recursive: true, force: true });
  }
}

try {
  main();
} catch (error) {
  process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
  process.exitCode = 1;
}
