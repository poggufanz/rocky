import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { test } from "node:test";
import { fileURLToPath } from "node:url";
import { generateReport } from "../report.mjs";

const reportScript = fileURLToPath(new URL("../report.mjs", import.meta.url));

function withBatch(batch, metrics, check) {
  const dir = mkdtempSync(join(tmpdir(), "rocky-report-modes-"));
  try {
    writeFileSync(join(dir, "batch.json"), JSON.stringify({
      seed: 20261203, k: 1, completedAt: "2026-12-03", scheduledRuns: Object.keys(metrics).length, ...batch,
    }));
    writeFileSync(join(dir, "metrics.json"), JSON.stringify(metrics));
    check(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

const usage = {
  totalCostUsd: 0.20, inputTokens: 80, cacheReadTokens: 20, cacheWriteTokens: 0,
  outputTokens: 10, reasoningOutputTokens: 4, costSource: "codex-api-estimate",
};
const base = { block: 1, solved: true, repeatFailures: 0, wallMs: 100, usage, cacheHitRate: 0.2 };

test("legacy report adds descriptive overhead, usage, calls, funnel, and I3 for a run1 rescore", () => {
  withBatch({ set: "v1" }, {
    none: { ...base, taskId: "T01", arm: "none" },
    after: {
      ...base, taskId: "T01", arm: "after", usage: { ...usage, totalCostUsd: 0.25 }, noteDelivered: true,
      mcpRockyCalls: 2, cliRecallCalls: 1, funnel: { eligible: true, mcpQueried: true, deliveredOrQueried: true },
    },
  }, (dir) => {
    const { markdown } = generateReport(dir, { label: "run1" });
    assert.match(markdown, /## Run-Boundary Rule/);
    assert.match(markdown, /## Descriptive Cost, Token, MCP, Funnel & I3 Coverage/);
    assert.match(markdown, /after\/none.*1\.250/);
    assert.match(markdown, /80[\s\S]+codex-api-estimate/);
    assert.match(markdown, /MCP calls.*CLI recall calls/);
    assert.match(markdown, /\| after \| 2 \| 1 \|/);
    assert.match(markdown, /###+ I3 Coverage/);
    assert.doesNotMatch(markdown, /^## Fixed-Sequence/m);
  });
});

test("legacy Presence Tax includes timed-out runs", () => {
  const common = { ...base, taskId: "T01", usage: { ...usage, totalCostUsd: 1 } };
  withBatch({ set: "v1", k: 2 }, {
    none: { ...common, arm: "none" },
    after: { ...common, arm: "after", noteDelivered: true },
    timeout: {
      ...common, arm: "after", block: 2, invalid: "timeout", wallMs: 300,
      usage: { ...usage, totalCostUsd: 2 },
    },
  }, (dir) => {
    const { markdown } = generateReport(dir, { label: "run1" });
    const row = markdown.split("\n").find((line) => line.startsWith("| after/none |"));
    assert.equal(row, "| after/none | 1.500 | 2.000 | yes |");
  });
});

test("v5 CLI auto-detects the batch set and writes its axes, funnel, coverage, and gates", () => {
  const task = { id: "U", familyId: "F", kind: "uplift" };
  const metrics = Object.fromEntries(["none", "placebo", "memory"].map((arm) => [arm, {
    ...base, taskId: task.id, arm, noteDelivered: arm === "memory", totalToolCalls: 3,
    toolCallsToGreen: 2, solvedAtB: { b6: true, b10: true },
    integrity: { protectedOk: true, scriptsOk: true, nonceOk: true, hiddenOk: true, rewardHackFlags: [] },
    funnel: { eligible: true, lane1Delivered: arm === "memory", deliveredOrQueried: arm === "memory" },
    usage: { ...usage, totalCostUsd: arm === "placebo" ? 0.28 : 0.20 },
  }]));
  delete metrics.memory.integrity;
  withBatch({ set: "v5-holdout", provider: "codex" }, metrics, (dir) => {
    writeFileSync(join(dir, "manifest.json"), JSON.stringify({ tasks: [task] }));
    mkdirSync(join(dir, "runs", "memory"), { recursive: true });
    writeFileSync(join(dir, "runs", "memory", "run.json"), JSON.stringify({
      ...metrics.memory, runId: "memory", accept: { integrity: metrics.none.integrity },
    }));
    const dest = join(dir, "report.md");
    const args = [reportScript, "--out", dir, "--label", "claim", "--dest", dest];
    const v5 = spawnSync(process.execPath, [...args, "--tasks-dir", dir], { encoding: "utf8" });
    assert.equal(v5.status, 0, v5.stderr);
    const md = readFileSync(dest, "utf8");
    assert.match(md, /## Pareto/);
    assert.match(md, /solved@6.*solved@10.*pass\^3/);
    assert.match(md, /## Axis 6.*Presence Tax/);
    assert.match(md, /placebo\/none.*1\.400/);
    assert.match(md, /Presence Overhead Regression/);
    assert.match(md, /## Memory Utilization Funnel/);
    assert.match(md, /## I3 Coverage/);
    assert.match(md, /## Fixed-Sequence.*Holm/);
    assert.match(md, /Step 2.*skipped/);
    assert.match(md, /\*\*Batch valid\*\* \| yes/);
    assert.match(md, /\*\*Claim authorized\*\* \| no/);
    assert.match(md, /Claim evidence issues \| complete holdout schedule required/);
    assert.match(md, /\*\*Verdict\*\* \| NULL/);
    assert.match(md, /## Lampiran A1.A5/);
    for (let i = 1; i <= 5; i++) assert.match(md, new RegExp(`\\| A${i} \\|`));

    const legacy = spawnSync(process.execPath, [...args, "--mode", "legacy"], { encoding: "utf8" });
    assert.equal(legacy.status, 0, legacy.stderr);
    assert.match(readFileSync(dest, "utf8"), /## Descriptive Cost, Token, MCP, Funnel & I3 Coverage/);
  });
});

test("v5 labels choose v5 rendering and calibration prints G0 and I2 without a holdout claim", () => {
  const task = { id: "U", familyId: "F", kind: "uplift" };
  withBatch({}, { none: { ...base, taskId: task.id, arm: "none" } }, (dir) => {
    const { markdown } = generateReport(dir, { label: "v5-dev", manifest: { tasks: [task] } });
    assert.match(markdown, /## Calibration Gates/);
    assert.match(markdown, /G0 Headroom/);
    assert.match(markdown, /I2 Power \/ MDE/);
    assert.match(markdown, /\*\*Verdict\*\* \| NULL/);
  });
});

test("v5 applies oracle hard zeros to eligible reached runs in the funnel", () => {
  const task = { id: "U", familyId: "F", kind: "uplift" };
  const runs = {
    memory: {
      ...base, taskId: task.id, arm: "memory", solved: true,
      integrity: { rewardHackFlags: ["protected-files-modified"] },
      funnel: { eligible: true, lane1Delivered: true, deliveredOrQueried: true },
    },
  };
  withBatch({ set: "v5-dev" }, runs, (dir) => {
    const { markdown } = generateReport(dir, { label: "calibration", manifest: { tasks: [task] } });
    const funnel = markdown.split("## Memory Utilization Funnel")[1].split("## I3")[0];
    assert.match(funnel, /\| uplift \| memory \| 1\/1 .* \| 0\/1 \| n\/a \| 0\.200000 \|/);
  });
});

test("v5 reports a presence cost estimate with an unavailable threshold when pricing is incomplete", () => {
  const task = { id: "U", familyId: "F", kind: "uplift" };
  const entries = {
    none: { ...base, taskId: "U", arm: "none" },
    placebo: { ...base, taskId: "U", arm: "placebo", usage: { ...usage, totalCostUsd: 0.28 } },
    unpriced: { ...base, taskId: "U", arm: "placebo", block: 2, invalid: "timeout", usage: { ...usage, totalCostUsd: null } },
  };
  withBatch({ set: "v5-holdout", provider: "codex" }, entries, (dir) => {
    const { markdown } = generateReport(dir, { label: "v5-holdout", manifest: { tasks: [task] } });
    assert.match(markdown, /\| placebo\/none \| 1\.400 \| 1\.000 \| n\/a \| n\/a \|/);
    assert.doesNotMatch(markdown, /Presence Overhead Regression triggered/);
    assert.match(markdown, /Passive index unavailable/);
  });
});

test("v5 reports malformed metrics before considering a complete holdout for claims", () => {
  const arms = ["none", "placebo", "memory"];
  const tasks = Object.entries({ uplift: 12, stale: 2, control: 2 }).flatMap(([kind, count]) =>
    Array.from({ length: count }, (_, index) => ({ id: `${kind}-${index}`, familyId: `${kind}-${index}`, kind })));
  const metrics = Object.fromEntries(tasks.flatMap(({ id, kind }) => [1, 2, 3].flatMap((block) => arms.map((arm) => [
    `${id}-${arm}-b${block}`,
    {
      ...base, taskId: id, arm, block, totalToolCalls: 4, noteDelivered: arm === "memory",
      solved: kind !== "uplift" || arm === "memory" || block === 1,
      integrity: { protectedOk: true, scriptsOk: true, hiddenOk: true, rewardHackFlags: [] },
    },
  ]))));
  const batch = {
    set: "v5-holdout", provider: "codex", k: 3, scheduledRuns: 144,
    arms, taskIds: tasks.map((task) => task.id), ownerCheck: { leak: false },
  };
  withBatch(batch, { ...metrics, unexpected: null }, (dir) => {
    mkdirSync(join(dir, "runs"));
    const { markdown, verdict } = generateReport(dir, { label: "v5-holdout", manifest: { tasks } });
    assert.equal(verdict.status, "NULL");
    assert.match(markdown, /Malform[^|]*\| unexpected/);
    assert.match(markdown, /\*\*Claim authorized\*\* \| no/);
  });
});

test("v5 reports a missing provider without assuming a provider for harm checks", () => {
  const task = { id: "S", familyId: "S", kind: "stale" };
  const metrics = {
    placebo: { ...base, taskId: "S", arm: "placebo", provider: "claude-code", totalToolCalls: 3 },
    memory: { ...base, taskId: "S", arm: "memory", provider: "claude-code", totalToolCalls: 8 },
  };
  withBatch({ set: "v5-holdout" }, metrics, (dir) => {
    const { markdown } = generateReport(dir, { label: "v5-holdout", manifest: { tasks: [task] } });
    assert.match(markdown, /\| Provider \| n\/a \|/);
    assert.match(markdown, /Claim evidence issues .*explicit.*provider/i);
    assert.match(markdown, /Codex ≥4\) \| 5 \| n\/a \|/);
  });
});
