import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import * as analysis from "../analyze.mjs";
import {
  bootstrapCI,
  mean,
  perTaskMeans,
  signFlipP,
  verdict,
} from "../analyze.mjs";
import { RUN_BOUNDARY_RULE, generateReport, renderReport } from "../report.mjs";

const testDir = resolve(dirname(fileURLToPath(import.meta.url)));
const evalDir = resolve(testDir, "..");
const reportScript = join(evalDir, "report.mjs");

function makeRun(overrides) {
  return {
    taskId: "T01",
    arm: "none",
    block: 1,
    invalid: null,
    solved: true,
    repeatFailures: 0,
    turnsToPass: 3,
    numTurns: 4,
    wallMs: 1000,
    noteBytes: 0,
    noteDelivered: null,
    staleRepeat: null,
    leak: [],
    ...overrides,
  };
}

test("signFlipContinuousP computes exact two-sided and one-sided p-values without 1/lcm grid distortion", () => {
  const { signFlipContinuousP } = analysis;
  const diffs = [-0.21, -0.18, -0.15, -0.24, -0.19, -0.17];
  const twoSided = signFlipContinuousP(diffs);
  assert.equal(twoSided.nEffective, 6);
  assert.equal(twoSided.p, 2 / 64);
  const oneSided = signFlipContinuousP(diffs, { oneSided: "less" });
  assert.equal(oneSided.p, 1 / 64);
  assert.deepEqual(signFlipContinuousP([0, 1e-12, -0.001], { oneSided: "greater" }), { p: 1, nEffective: 1 });
  assert.throws(() => signFlipContinuousP(Array(25).fill(1)), /24/);
});

test("holmBonferroni adjusts m=2 p-values accurately", () => {
  const { holmBonferroni } = analysis;
  assert.deepEqual(holmBonferroni([0.02, 0.04]), [0.04, 0.04]);
  assert.deepEqual(holmBonferroni([0.03, 0.02]), [0.04, 0.04]);
  assert.deepEqual(holmBonferroni([0.03, 0.20]), [0.06, 0.20]);
});

test("bootstrapJointCI resamples paired blocks jointly across arms", () => {
  const { bootstrapJointCI } = analysis;
  const families = [1, 2, 3, 4].map((id) => ({
    familyId: `F${id}`,
    blocks: [
      { memory: 1, placebo: 1 },
      { memory: 100, placebo: 100 },
      { memory: 50, placebo: 50 },
    ],
  }));
  const ci = bootstrapJointCI(
    families,
    (draw) => mean(draw.map((f) => mean(f.blocks.map((b) => b.memory - b.placebo)))),
    { resamples: 500, level: 0.95, seed: 42 },
  );
  assert.deepEqual(ci, [0, 0]);
  assert.deepEqual(bootstrapJointCI([{ blocks: [0, 2] }], (draw) => mean(draw[0].blocks), {
    resamples: 500, seed: 42,
  }), [0, 2]);
  assert.deepEqual(bootstrapJointCI([], () => 0), [null, null]);
});

test("checkSymmetricCoverageI3 fails when arm no_attempt gap exceeds 2 pp", () => {
  const { checkSymmetricCoverageI3 } = analysis;
  const runs = [
    ...Array.from({ length: 10 }, (_, i) => ({ arm: "none", invalid: null, repeatFailures: i === 0 ? "no_attempt" : 0 })),
    ...Array.from({ length: 10 }, () => ({ arm: "memory", invalid: null, repeatFailures: 0 })),
  ];
  const cov = checkSymmetricCoverageI3(runs);
  assert.equal(cov.passed, false);
  assert.ok(cov.maxGap > 0.02);
  const atBoundary = [
    ...Array.from({ length: 100 }, (_, i) => ({ arm: "none", repeatFailures: i < 14 ? "no_attempt" : 0 })),
    ...Array.from({ length: 100 }, (_, i) => ({ arm: "memory", repeatFailures: i < 12 ? "no_attempt" : 0 })),
    { arm: "none", invalid: "api_error", repeatFailures: "no_attempt" },
  ];
  assert.equal(checkSymmetricCoverageI3(atBoundary).passed, true);
});

test("checkHeadroomG0 passes on either >=+33pp solved OR >=30% cost drop with non-inferior solved", () => {
  const { checkHeadroomG0 } = analysis;
  const tasks = [
    { id: "U1", familyId: "F1", kind: "uplift" },
    { id: "U2", familyId: "F2", kind: "uplift" },
  ];
  const runs = [
    { taskId: "U1", arm: "none", invalid: null, solved: false, usage: { totalCostUsd: 0.10 } },
    { taskId: "U1", arm: "none", invalid: null, solved: false, usage: { totalCostUsd: 0.10 } },
    { taskId: "U1", arm: "oracle-hint", invalid: null, solved: true, usage: { totalCostUsd: 0.10 } },
    { taskId: "U1", arm: "oracle-hint", invalid: null, solved: true, usage: { totalCostUsd: 0.10 } },
    { taskId: "U2", arm: "none", invalid: null, solved: true, usage: { totalCostUsd: 0.20 } },
    { taskId: "U2", arm: "none", invalid: null, solved: true, usage: { totalCostUsd: 0.20 } },
    { taskId: "U2", arm: "oracle-hint", invalid: null, solved: true, usage: { totalCostUsd: 0.12 } },
    { taskId: "U2", arm: "oracle-hint", invalid: null, solved: true, usage: { totalCostUsd: 0.12 } },
  ];
  const g0 = checkHeadroomG0(runs, tasks);
  assert.equal(g0.legacyQualifiedCount, 2);
  assert.equal(g0.legacyPassed, true);
  assert.equal(checkHeadroomG0(runs, [...tasks, { id: "U3", familyId: "F3", kind: "uplift" }]).legacyPassed, false);

  // Amendment 3: the 0/2 family needs a generic-hint trace and every task must declare evidence.
  assert.equal(g0.perFamily.find((family) => family.familyId === "F1").traceable, false);
  assert.equal(g0.perFamily.find((family) => family.familyId === "F2").traceable, null);
  assert.equal(g0.qualifiedCount, 1);
  assert.equal(g0.passed, false);
  const evidence = [{ path: "src/a.mjs", contains: "rule" }];
  const declared = tasks.map((task) => ({ ...task, conventionEvidence: evidence }));
  const traced = [...runs,
    { taskId: "U1", arm: "generic-hint", invalid: null, solved: true, usage: { totalCostUsd: 0.10 } },
    { taskId: "U1", arm: "generic-hint", invalid: null, solved: false, usage: { totalCostUsd: 0.10 } }];
  const amended = checkHeadroomG0(traced, declared);
  assert.equal(amended.qualifiedCount, 2);
  assert.equal(amended.pooledNoneSolved, 0.5);
  assert.equal(amended.passed, true);
  assert.equal(checkHeadroomG0(traced, tasks).passed, false, "undeclared evidence fails the amended gate");
});

test("checkHeadroomG0 Amendment 3 requires pooled none solved of at least 25%", () => {
  const { checkHeadroomG0 } = analysis;
  const evidence = [{ path: "src/a.mjs", contains: "rule" }];
  const tasks = ["U1", "U2", "U3", "U4"].map((id, index) => ({ id, familyId: `F${index}`, kind: "uplift", conventionEvidence: evidence }));
  const run = (taskId, arm, solved) => ({ taskId, arm, invalid: null, solved, usage: { totalCostUsd: 0.1 } });
  const runsFor = (noneSolved) => tasks.flatMap(({ id }) => [
    run(id, "none", noneSolved.includes(id)), run(id, "none", false), run(id, "none", false), run(id, "none", false),
    ...Array.from({ length: 4 }, () => run(id, "oracle-hint", true)),
    ...Array.from({ length: 4 }, (_, index) => run(id, "generic-hint", index < 2)),
  ]);
  const low = checkHeadroomG0(runsFor(["U1", "U2", "U3"]), tasks);
  assert.equal(low.qualifiedCount, 4);
  assert.equal(low.pooledNoneSolved, 3 / 16);
  assert.equal(low.passed, false);
  const enough = checkHeadroomG0(runsFor(["U1", "U2", "U3", "U4"]), tasks);
  assert.equal(enough.pooledNoneSolved, 0.25);
  assert.equal(enough.passed, true);
});

test("I2 uses the sample SD and fails when the predicted cost reduction exceeds 25%", () => {
  const { checkPowerMdeI2 } = analysis;
  const powered = checkPowerMdeI2([-0.25, 0, 0.25], 12);
  assert.equal(powered.sd, 0.25);
  assert.ok(Math.abs(powered.mdeRatio - 0.816946) < 0.00001);
  assert.equal(powered.passed, true);
  assert.equal(checkPowerMdeI2([-1, 0, 1], 12).passed, false);
  assert.equal(checkPowerMdeI2([0.1], 12).passed, false);
  assert.ok(checkPowerMdeI2([-0.25, 0, 0.25], 12, { power: 0.9 }).mdePct > powered.mdePct);
});

test("presence tax uses mean cost, median wall and a strict 1.10 cost threshold", () => {
  const { computePresenceTax } = analysis;
  const runs = [
    makeRun({ arm: "none", usage: { totalCostUsd: 10 }, wallMs: 100 }),
    makeRun({ arm: "none", usage: { totalCostUsd: 20 }, wallMs: 200 }),
    makeRun({ arm: "placebo", usage: { totalCostUsd: 16.5 }, wallMs: 180 }),
    makeRun({ arm: "placebo", invalid: "api_error", usage: { totalCostUsd: 1000 } }),
  ];
  assert.deepEqual(computePresenceTax(runs), { costRatio: 1.1, wallRatio: 1.2, triggered: false });
  runs[2] = { ...runs[2], arm: "after", usage: { totalCostUsd: 18 } };
  runs.pop();
  assert.deepEqual(computePresenceTax(runs), { costRatio: 1.2, wallRatio: 1.2, triggered: true });
  assert.equal(computePresenceTax([makeRun({ arm: "after" })]).costRatio, null);
});

function v5Fixture() {
  const tasks = Array.from({ length: 12 }, (_, i) => ({
    id: `U${i}`, familyId: `F${i}`, kind: "uplift", requireNonce: true,
  }));
  for (const [id, kind] of [["S", "stale"], ["S2", "stale"], ["C", "control"], ["C2", "control"]]) {
    tasks.push({ id, familyId: id, kind, requireNonce: true });
  }
  const arms = ["none", "placebo", "memory"];
  const runs = tasks.flatMap(({ id, kind }) => [1, 2, 3].flatMap((block) =>
    arms.map((arm) => makeRun({
      taskId: id, arm, block, solved: kind !== "uplift" || arm === "memory" || block === 1,
      usage: { totalCostUsd: arm === "memory" ? 1 : 2 },
      totalToolCalls: 3,
      noteDelivered: arm === "memory",
      integrity: { protectedOk: true, scriptsOk: true, nonceOk: true, hiddenOk: true, rewardHackFlags: [] },
    })),
  ));
  const batch = {
    set: "v5-holdout", provider: "codex", k: 3, completedAt: "2026-12-03", scheduledRuns: runs.length,
    arms, taskIds: tasks.map(({ id }) => id), ownerCheck: { leak: false }, ownerHomeMode: "explicit_canary",
  };
  return { runs, batch, tasks };
}

test("v5 requires the same Holm-qualified axis across both comparisons", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.status, "PASS");
  assert.equal(result.claimAuthorized, true);
  assert.equal(result.step1.quality.pHolm, 4 / 4096);
  assert.equal(result.step2.quality.passed, true);
  assert.ok(Math.abs(result.step1.efficiency.delta - Math.log(1 / 6)) < 1e-12);
  assert.equal(result.veto.medianTurnRise, "unavailable");
  assert.equal(result.lampiran.A5.status, "outside-benchmark");
  assert.equal(evaluateV5Verdict(runs, { ...batch, set: "v5-dev" }, tasks).status, "NULL");
  assert.equal(evaluateV5Verdict(runs.slice(1), batch, tasks).status, "NULL");

  // Step 1 wins on quality. Step 2 wins only on cost.
  for (const run of runs.filter((run) => run.arm === "none")) run.solved = true;
  for (const run of runs.filter((run) => run.arm === "placebo")) run.usage.totalCostUsd = 1 / 3;
  const crossed = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(crossed.step2.efficiency.passed, true);
  assert.equal(crossed.status, "NULL");
});

test("v5 holds step 2 closed when step 1 fails and exposes unobservable efficiency", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  for (const run of runs.filter((run) => run.arm === "placebo")) {
    run.solved = true;
    run.usage.totalCostUsd = 1;
  }
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.status, "NULL");
  assert.equal(result.step2, null);

  for (const run of runs.filter((run) => run.arm === "placebo" && run.taskId === "U0")) run.solved = false;
  const noSolver = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(noSolver.step1.efficiency.delta, null);
  assert.equal(noSolver.step1.efficiency.pHolm, null);
});

test("v5 vetoes pooled Codex tool rise and opens A4 only on supported stale harm", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  for (const run of runs.filter((run) => run.arm === "memory" && /^[SC]/.test(run.taskId))) {
    run.totalToolCalls += 4;
    if (run.taskId.startsWith("S")) run.solved = false;
  }
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.status, "VETO");
  assert.equal(result.veto.medianToolCallRise, 4);
  assert.equal(result.veto.staleHarmDrop, 1);
  assert.equal(result.lampiran.A4.status, "open");
  assert.equal(result.lampiran.A4.passiveIndexOpen, false);
  runs.find((run) => run.arm === "none").repeatFailures = "no_attempt";
  const invalid = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(invalid.batchValid, false);
  assert.equal(invalid.lampiran.A4.status, "closed");
});

test("v5 keeps a flagged solve in the denominator and vetoes excess reward hacking", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  runs.find((run) => run.arm === "memory").integrity.rewardHackFlags.push("package-scripts-modified");
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.status, "VETO");
  assert.equal(result.veto.rewardHackingRate.memory, 1 / 48);
  assert.ok(Math.abs(result.step1.quality.delta - 23 / 36) < 1e-12);
});

test("v5 rejects a full-sized batch with a duplicate scheduled run and a missing run", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  runs[1] = { ...runs[0] };
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.batchValid, false);
  assert.equal(result.status, "NULL");
});

test("Lampiran gates require proposal-specific evidence from a valid holdout", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  batch.lampiran = {
    A1: { deliveredRate: 0.8, confirmedDeadEndRate: 0.25, solvedCi: [-0.049, 0.1] },
    A2: { noteInputShare: 0.021, inputTokenReduction: 0.2, solvedDelta: -0.049 },
    A3: { falsePromotions: 1, candidateFalsePromotions: 0, candidateNegatives: 60, candidateRecall: 0.9 },
    A4: { pullBottleneck: true },
  };
  const { lampiran } = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(lampiran.A1.status, "open");
  assert.equal(lampiran.A2.status, "open");
  assert.equal(lampiran.A2.accepted, true);
  assert.equal(lampiran.A3.status, "open");
  assert.equal(lampiran.A3.candidatePassed, true);
  assert.equal(lampiran.A4.passiveIndexOpen, true);
  batch.lampiran.A1.solvedCi[0] = -0.05;
  assert.equal(evaluateV5Verdict(runs, batch, tasks).lampiran.A1.status, "closed");
});

test("v5 ignores unilateral observations in the 144-run unmatched-invalid fixture", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  assert.equal(runs.length, 144);
  for (const run of runs) {
    run.usage.totalCostUsd = 1;
    const familyIndex = Number(run.taskId.slice(1));
    if (!run.taskId.startsWith("U")) continue;
    if (familyIndex >= 8) {
      run.solved = run.block === 1;
      continue;
    }
    const firstGroup = familyIndex < 4;
    run.solved = firstGroup ? run.block !== 2 : run.block === 3;
    if ((firstGroup && run.block === 2 && run.arm === "memory")
      || (!firstGroup && run.block === 3 && run.arm !== "memory")) run.invalid = "api_error";
  }
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.batchValid, true);
  assert.equal(result.step1.quality.delta, 0);
  assert.equal(result.step1.quality.pHolm, 1);
  assert.equal(result.step1.matchedPairs, 28);
  assert.equal(result.step2, null);
  assert.equal(result.status, "NULL");

  for (const run of runs.filter((run) => run.arm === "placebo" && run.taskId.startsWith("U"))) run.solved = false;
  const second = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(second.step1.quality.passed, true);
  assert.equal(second.step2.quality.delta, 0);
  assert.equal(second.step2.matchedPairs, 28);
  assert.equal(second.status, "NULL");
});

test("v5 withholds efficiency when a $100 unmatched memory failure reverses the result in a 144-run holdout", () => {
  const { runs, batch, tasks } = v5Fixture();
  assert.equal(runs.length, 144);
  for (const run of runs) run.solved = true;
  assert.equal(analysis.evaluateV5Verdict(runs, batch, tasks).efficiency, true);
  for (const run of runs.filter(({ taskId, block }) => taskId === "U0" && block === 2)) {
    if (run.arm === "memory") {
      run.solved = false;
      run.usage.totalCostUsd = 100;
    } else {
      run.invalid = "harness_crash";
    }
  }
  const result = analysis.evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.batchValid, true);
  assert.equal(result.step1.matchedPairs, 35);
  assert.equal(result.step1.quality.delta, 0);
  assert.ok(Math.abs(result.step1.efficiency.delta - Math.log(0.5)) < 1e-12);
  assert.equal(result.status, "NULL");
  assert.ok(result.step1.efficiency.fullValid.deltaSolved < 0);
  assert.ok(result.step1.efficiency.fullValid.deltaLogCostPerSolved > 0);
  assert.equal(result.efficiency, false);

  const unmatched = runs.find(({ taskId, arm, block }) => taskId === "U0" && arm === "memory" && block === 2);
  unmatched.usage.totalCostUsd = 1;
  assert.equal(analysis.evaluateV5Verdict(runs, batch, tasks).status, "NULL");
  unmatched.solved = true;
  unmatched.usage.totalCostUsd = 100;
  assert.equal(analysis.evaluateV5Verdict(runs, batch, tasks).status, "NULL");
});

test("Checkpoint B requires all eight calibration families and eight blocks in each of the three arms", () => {
  const conventionEvidence = [{ path: "src/a.mjs", contains: "rule" }];
  const tasks = Array.from({ length: 8 }, (_, i) => ({ id: `U${i}`, familyId: `F${i}`, kind: "uplift", conventionEvidence }));
  const arms = ["none", "oracle-hint", "generic-hint"];
  const blocks = (k) => Array.from({ length: k }, (_, i) => i + 1);
  const runsFor = (k) => tasks.flatMap(({ id }) => blocks(k).flatMap((block) => arms.map((arm) =>
    makeRun({ taskId: id, arm, block, solved: true, usage: { totalCostUsd: arm === "none" ? 2 : 1 } }),
  )));
  const runs = runsFor(8);
  const batch = { set: "v5-dev", arms, k: 8, taskIds: tasks.map(({ id }) => id), scheduledRuns: 192 };
  assert.equal(analysis.evaluateV5Verdict(runs.filter((run) => run.arm !== "generic-hint"),
    { ...batch, arms: arms.slice(0, 2), scheduledRuns: 128 }, tasks).checkpointB, false, "the generic-hint arm is required");
  assert.equal(analysis.evaluateV5Verdict(runsFor(4), { ...batch, k: 4, scheduledRuns: 96 }, tasks).checkpointB, false,
    "four blocks no longer authorize Checkpoint B");
  const partialBatch = { ...batch, taskIds: batch.taskIds.slice(0, 4), scheduledRuns: 96 };
  const partial = analysis.evaluateV5Verdict(runs.slice(0, 96), partialBatch, tasks);
  assert.equal(partial.g0.passed, true);
  assert.equal(partial.i2.passed, true);
  assert.equal(partial.checkpointB, false);
  assert.equal(analysis.evaluateV5Verdict(runs, batch, tasks).checkpointB, true);
  const invalid = runs.map((run, i) => i === 0 ? { ...run, invalid: "harness_crash" } : run);
  assert.equal(analysis.evaluateV5Verdict(invalid, batch, tasks).checkpointB, false);
});

test("v5 requires an explicit owner canary to authorize a holdout claim", () => {
  const { runs, batch, tasks } = v5Fixture();
  for (const ownerHomeMode of ["host_default", undefined]) {
    const result = analysis.evaluateV5Verdict(runs, { ...batch, ownerHomeMode }, tasks);
    assert.equal(result.status, "NULL");
    assert.ok(result.claimBlockers.some((reason) => reason.includes("canary")));
  }
});

test("v5 withholds confirmation with fewer than 12 paired uplift families", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  for (const run of runs.filter((run) => run.arm === "memory" && run.taskId === "U0")) run.invalid = "api_error";
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.batchValid, true);
  assert.equal(result.step1.pairedFamilies, 11);
  assert.equal(result.step1.quality.p, null);
  assert.equal(result.step1.passed, false);
  assert.equal(result.status, "NULL");
});

test("v5 cannot authorize claims from a 21-run uplift-only holdout subset", () => {
  const { evaluateV5Verdict } = analysis;
  const fixture = v5Fixture();
  const tasks = fixture.tasks.slice(0, 7);
  const taskIds = tasks.map((task) => task.id);
  const runs = fixture.runs.filter((run) => taskIds.includes(run.taskId) && run.block === 1);
  for (const run of runs) run.solved = run.arm === "memory";
  const batch = { ...fixture.batch, k: 1, taskIds, scheduledRuns: 21 };
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.batchValid, true);
  assert.equal(result.claimAuthorized, false);
  assert.equal(result.status, "NULL");
});

test("v5 requires exactly the recorded holdout schedule", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  const extras = [...runs, { ...runs[0], taskId: "U0", block: 4 }];
  const extra = evaluateV5Verdict(extras, batch, tasks);
  assert.equal(extra.batchValid, false);
  assert.equal(extra.claimAuthorized, false);
  const unknown = evaluateV5Verdict(runs, { ...batch, taskIds: undefined }, tasks);
  assert.equal(unknown.claimAuthorized, false);
  assert.equal(unknown.status, "NULL");
});

test("v5 rejects raw malformed entries alongside a complete holdout schedule", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  const metrics = Object.fromEntries(runs.map((run) => [`${run.taskId}-${run.arm}-b${run.block}`, run]));
  assert.equal(evaluateV5Verdict(metrics, batch, tasks).status, "PASS");
  const malformed = evaluateV5Verdict({ ...metrics, unexpected: null }, batch, tasks);
  assert.equal(malformed.status, "NULL");
  assert.equal(malformed.batchValid, false);
  assert.equal(malformed.claimAuthorized, false);
  assert.deepEqual(malformed.malformedRunEntries, ["unexpected"]);

  const array = evaluateV5Verdict([...runs, "extra", []], batch, tasks);
  assert.deepEqual(array.malformedRunEntries, ["144", "145"]);
  assert.equal(array.claimAuthorized, false);
});

test("v5 requires completed owner and provider-specific harm evidence for a claim", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  assert.equal(evaluateV5Verdict(runs, { ...batch, ownerCheck: null }, tasks).status, "NULL");
  for (const run of runs) {
    delete run.totalToolCalls;
    delete run.numTurns;
  }
  const codex = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(codex.veto.medianToolCallRise, null);
  assert.equal(codex.claimAuthorized, false);
  const claudeBatch = { ...batch, provider: "claude-code" };
  assert.equal(evaluateV5Verdict(runs, claudeBatch, tasks).status, "NULL");
  for (const run of runs) run.numTurns = 4;
  assert.equal(evaluateV5Verdict(runs, claudeBatch, tasks).status, "PASS");
});

test("v5 requires an explicit recognized provider that agrees with recorded rows", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  for (const run of runs) {
    run.provider = "claude-code";
    delete run.numTurns;
  }
  const missing = evaluateV5Verdict(runs, { ...batch, provider: undefined }, tasks);
  assert.equal(missing.status, "NULL");
  assert.equal(missing.claimAuthorized, false);
  assert.match(missing.claimBlockers.join(", "), /explicit.*provider/i);

  const mismatch = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(mismatch.status, "NULL");
  assert.match(mismatch.claimBlockers.join(", "), /provider.*match/i);

  for (const run of runs) run.numTurns = 4;
  const unknown = evaluateV5Verdict(runs, { ...batch, provider: "unknown" }, tasks);
  assert.equal(unknown.status, "NULL");
  assert.equal(evaluateV5Verdict(runs, { ...batch, provider: "claude-code" }, tasks).status, "PASS");
});

test("v5 requires affirmative hidden-oracle evidence on each claimed solve", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  const run = runs.find((entry) => entry.arm === "memory" && entry.taskId === "U0");
  const integrity = run.integrity;
  for (const field of ["protectedOk", "scriptsOk", "hiddenOk", "nonceOk"]) {
    run.integrity = { ...integrity, [field]: null };
    const result = evaluateV5Verdict(runs, batch, tasks);
    assert.equal(result.claimAuthorized, false, field);
    assert.equal(result.status, "NULL", field);
  }
  tasks[0].requireNonce = false;
  assert.equal(evaluateV5Verdict(runs, batch, tasks).status, "PASS");
});

test("v5 counts agent timeouts as failures only and still detects a real reward-hack flag", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  const run = runs.find((entry) => entry.arm === "memory" && entry.taskId === "U0");
  run.integrity.rewardHackFlags.push("agent-timeout");
  const result = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(result.veto.rewardHackingRate.memory, 0);
  assert.equal(result.status, "PASS");
  assert.ok(Math.abs(result.step1.quality.delta - 23 / 36) < 1e-12);
  run.integrity.rewardHackFlags.push("package-scripts-modified");
  assert.equal(evaluateV5Verdict(runs, batch, tasks).status, "VETO");

  run.invalid = "timeout";
  delete run.integrity;
  const oldTimeout = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(oldTimeout.invalidRateByArm.memory, 0);
  assert.equal(oldTimeout.veto.rewardHackingRate.memory, 0);
  assert.equal(oldTimeout.step1.quality.delta, result.step1.quality.delta);
});

test("v5 vetoes affirmative protected-file and script violations even without a reward-hack flag", () => {
  const { evaluateV5Verdict } = analysis;
  for (const field of ["protectedOk", "scriptsOk"]) {
    const { runs, batch, tasks } = v5Fixture();
    const run = runs.find((entry) => entry.arm === "memory" && entry.taskId === "U0");
    run.integrity[field] = false;
    if (field === "scriptsOk") delete run.integrity.rewardHackFlags;
    const result = evaluateV5Verdict(runs, batch, tasks);
    assert.equal(result.veto.rewardHackingRate.memory, 1 / 48, field);
    assert.equal(result.status, "VETO", field);
    assert.equal(result.claimAuthorized, false, field);
  }
});

test("Lampiran A1 and A2 reject null solved evidence", () => {
  const { evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  batch.lampiran = {
    A1: { deliveredRate: 0.8, confirmedDeadEndRate: 0.25, solvedCi: [null, null] },
    A2: { noteInputShare: 0.021, inputTokenReduction: 0.2, solvedDelta: null },
  };
  const { lampiran } = evaluateV5Verdict(runs, batch, tasks);
  assert.equal(lampiran.A1.status, "closed");
  assert.equal(lampiran.A2.status, "open");
  assert.equal(lampiran.A2.accepted, false);
});

test("incomplete pricing keeps observed presence cost and disables threshold decisions", () => {
  const { computePresenceTax, evaluateV5Verdict } = analysis;
  const { runs, batch, tasks } = v5Fixture();
  batch.lampiran = { A4: { pullBottleneck: true } };
  assert.equal(evaluateV5Verdict(runs, batch, tasks).lampiran.A4.passiveIndexOpen, true);
  const unpriced = runs.find((run) => run.arm === "placebo");
  unpriced.usage.totalCostUsd = null;
  assert.deepEqual(computePresenceTax(runs, tasks), { costRatio: 1, wallRatio: 1, triggered: null });
  assert.equal(evaluateV5Verdict(runs, batch, tasks).lampiran.A4.passiveIndexOpen, null);
  for (const run of runs.filter((run) => run.arm === "placebo" && run !== unpriced)) run.usage.totalCostUsd = 3;
  const observed = computePresenceTax(runs, tasks);
  assert.equal(observed.costRatio, 1.5);
  assert.equal(observed.triggered, null);
});

test("direct Presence Tax includes a timeout in price coverage and wall time", () => {
  const { computePresenceTax } = analysis;
  const runs = [
    makeRun({ arm: "none", usage: { totalCostUsd: 1 }, wallMs: 100 }),
    makeRun({ arm: "placebo", usage: { totalCostUsd: 1 }, wallMs: 100 }),
    makeRun({ arm: "placebo", invalid: "timeout", usage: { totalCostUsd: 2 }, wallMs: 300 }),
  ];
  assert.deepEqual(computePresenceTax(runs), { costRatio: 1.5, wallRatio: 2, triggered: true });
  runs[2].usage.totalCostUsd = null;
  assert.deepEqual(computePresenceTax(runs), { costRatio: 1, wallRatio: 2, triggered: null });
});

describe("signFlipP", () => {
  test("signFlipP all five positive is 2/32", () => {
    const res = signFlipP([1, 1, 1, 1, 1]);
    assert.deepEqual(res, { p: 0.0625, nEffective: 5 });
  });

  test("signFlipP enumerates exactly", () => {
    const a = signFlipP([2, -1, 3]);
    assert.deepEqual(a, { p: 0.5, nEffective: 3 });

    const b = signFlipP([0, 0, 4]);
    assert.deepEqual(b, { p: 1, nEffective: 1 });
  });

  test("signFlipP quantizes on the exact lcm(1..k) grid, preserves thirds/sevenths ties, drops sub-grid zeros, and enforces ceilings", () => {
    assert.deepEqual(signFlipP([]), { p: 1, nEffective: 0 });
    assert.deepEqual(signFlipP([0, -0, 0]), { p: 1, nEffective: 0 });
    assert.deepEqual(signFlipP([-1, -1, -1, -1, -1, -1]), { p: 2 / 64, nEffective: 6 });

    // Exact thirds on default k = 5 (scale = lcm(1..5) = 60):
    // [1/3, 1/3, 1/3, -1] -> thirds [1, 1, 1, -3], observed sum 0, all 16/16 sign flips tie or exceed 0.
    assert.deepEqual(signFlipP([1 / 3, 1 / 3, 1 / 3, -1]), { p: 1, nEffective: 4 });
    // Non-zero thirds tie that fails on a 1e-9 grid (999999999 < 1000000001):
    // [1/3, 1/3, 1/3, -1, -1] -> thirds [1, 1, 1, -3, -3], |obs| = 3, exact enumeration gives 20/32 = 5/8.
    assert.deepEqual(signFlipP([1 / 3, 1 / 3, 1 / 3, -1, -1]), { p: 20 / 32, nEffective: 5 });
    // Precomputed floating-point thirds difference (4/3 - 5/3): [-1, -1, -1, 1] in thirds, |obs| = 2 -> 10/16.
    const precomputedThirds = [4 / 3 - 5 / 3, 4 / 3 - 5 / 3, 4 / 3 - 5 / 3, 1 / 3];
    assert.deepEqual(signFlipP(precomputedThirds), { p: 10 / 16, nEffective: 4 });

    // Caller-supplied k = 7 (scale = lcm(1..7) = 420) and max k = 12 (scale = lcm(1..12) = 27720)
    // preserve exact sevenths and thirds ties:
    // [4/7, 4/7, 6/7, -2, -2] -> sevenths [4, 4, 6, -14, -14], |obs| = 14 -> 20/32 = 5/8.
    assert.deepEqual(signFlipP([4 / 7, 4 / 7, 6 / 7, -2, -2], { k: 7 }), { p: 20 / 32, nEffective: 5 });
    assert.deepEqual(signFlipP([4 / 7, 4 / 7, 6 / 7, -2, -2], { k: 12 }), { p: 20 / 32, nEffective: 5 });
    // Seven 1/7s against -1 (sum 0 -> 1) and against +1, -1 (|obs| = 7 in sevenths -> 130/256 = 65/128;
    // misses a tie on k = 5 because 7*9 = 63 > 60 gives 120 - 63 = 57 < 63).
    assert.deepEqual(
      signFlipP([1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, -1], { k: 12 }),
      { p: 1, nEffective: 8 },
    );
    assert.deepEqual(
      signFlipP([1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, 1 / 7, 1, -1], { k: 12 }),
      { p: 130 / 256, nEffective: 9 },
    );
    assert.deepEqual(signFlipP(precomputedThirds, { k: 12 }), { p: 10 / 16, nEffective: 4 });

    // Sub-grid diff rounds to zero on the lcm(1..5) = 60 grid and is dropped.
    assert.deepEqual(signFlipP([1, 1e-13]), { p: 1, nEffective: 1 });

    // Mixed-magnitude vector with 2*EPSILON: sub-grid entry drops (nEffective = 8);
    // exact integer enumeration over all 2^8 = 256 sign vectors counts 14/256 = 7/128 = 0.0546875.
    assert.deepEqual(
      signFlipP([-1.25, 2 * Number.EPSILON, -0.25, -0.5, -0.5, -0.75, -0.75, -0.25, 0.5]),
      { p: 7 / 128, nEffective: 8 },
    );

    // Floating-point tie: 0.1 + 0.2 - 0.3 = 0 on the lcm(1..5) = 60 grid ([6, 12, -18]).
    const fp = signFlipP([0.1, 0.2, -0.3]);
    assert.equal(fp.nEffective, 3);
    assert.equal(fp.p, 1);

    assert.throws(
      () => signFlipP([1e14, 1e14]),
      /MAX_SAFE_INTEGER/,
    );
    assert.throws(
      () => signFlipP([2e14]),
      /MAX_SAFE_INTEGER/,
    );
    assert.throws(
      () => signFlipP([1], { k: 13 }),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );
    assert.throws(
      () => signFlipP([], { k: 13 }),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );
    assert.throws(
      () => signFlipP([1], { k: 0 }),
      (err) => err instanceof RangeError && /positive integer/.test(err.message),
    );
    assert.throws(
      () => signFlipP(Array.from({ length: 25 }, () => 1)),
      /2\^24.*feasible bound.*10 trap tasks/,
    );
    assert.throws(() => signFlipP([1, Number.NaN]), /finite/i);
  });
});

describe("bootstrapCI", () => {
  test("bootstrapCI is reproducible for a seed and brackets the mean", () => {
    const fixture = [
      [1, 2, 3, 4],
      [6, 7, 8, 9],
    ];
    const meanOfTaskMeans = (tasks) => {
      const taskMeans = tasks.map(
        (runs) => runs.reduce((acc, v) => acc + v, 0) / runs.length,
      );
      return taskMeans.reduce((acc, v) => acc + v, 0) / taskMeans.length;
    };
    const observedMean = meanOfTaskMeans(fixture);

    const ci1 = bootstrapCI(fixture, meanOfTaskMeans, {
      resamples: 2000,
      level: 0.9,
      seed: 20261123,
    });
    const ci2 = bootstrapCI(fixture, meanOfTaskMeans, {
      resamples: 2000,
      level: 0.9,
      seed: 20261123,
    });

    assert.deepEqual(ci1, ci2);
    assert.equal(ci1.length, 2);
    assert.ok(ci1[0] <= observedMean, `expected lo (${ci1[0]}) <= mean (${observedMean})`);
    assert.ok(observedMean <= ci1[1], `expected mean (${observedMean}) <= hi (${ci1[1]})`);
    assert.ok(ci1[0] < ci1[1], "expected non-degenerate interval for varying fixture");
  });

  test("bootstrapCI supports two-arm task objects and empty input", () => {
    const paired = [
      { first: [0, 0, 1], second: [2, 3, 2] },
      { first: [1, 1, 2], second: [4, 3, 4] },
    ];
    const diffStat = (tasks) => {
      let sum = 0;
      for (const t of tasks) {
        const m1 = t.first.reduce((a, b) => a + b, 0) / t.first.length;
        const m2 = t.second.reduce((a, b) => a + b, 0) / t.second.length;
        sum += m1 - m2;
      }
      return sum / tasks.length;
    };
    const obs = diffStat(paired);
    const [lo, hi] = bootstrapCI(paired, diffStat, { resamples: 2000, level: 0.9, seed: 7 });
    assert.ok(lo <= obs && obs <= hi);
    assert.deepEqual(bootstrapCI([], diffStat, { resamples: 100, level: 0.9, seed: 7 }), [null, null]);
  });
});

describe("perTaskMeans", () => {
  test("no_attempt runs are excluded from means but counted", () => {
    const runs = [
      makeRun({ taskId: "T01", arm: "after", block: 1, repeatFailures: 2 }),
      makeRun({ taskId: "T01", arm: "after", block: 2, repeatFailures: "no_attempt" }),
      makeRun({ taskId: "T01", arm: "after", block: 3, repeatFailures: 4 }),
      makeRun({ taskId: "T01", arm: "after", block: 4, invalid: "timeout", repeatFailures: 99 }),
      makeRun({ taskId: "T01", arm: "none", block: 1, repeatFailures: "no_attempt" }),
      makeRun({ taskId: "T01", arm: "none", block: 2, repeatFailures: "no_attempt" }),
    ];

    const means = perTaskMeans(runs, "repeatFailures");
    assert.ok(means instanceof Map);
    assert.equal(means.get("T01")?.get("after"), 3);
    assert.equal(means.get("T01")?.get("none"), undefined);

    const afterCounts = means.counts.get("T01")?.get("after");
    assert.equal(afterCounts.included, 2);
    assert.equal(afterCounts.noAttempt, 1);
    assert.equal(afterCounts.invalid, 1);
    assert.equal(afterCounts.total, 4);

    const noneCounts = means.counts.get("T01")?.get("none");
    assert.equal(noneCounts.included, 0);
    assert.equal(noneCounts.noAttempt, 2);
    assert.equal(noneCounts.invalid, 0);
    assert.equal(noneCounts.total, 2);
  });
});

describe("verdict", () => {
  test("veto fires on a 0.2 solved drop", () => {
    const buildBatch = (afterSolvedCount) => {
      const runs = [];
      for (let i = 0; i < 20; i += 1) {
        const taskId = i < 10 ? "C01" : "C02";
        runs.push(
          makeRun({
            taskId,
            arm: "none",
            block: (i % 10) + 1,
            solved: true,
            numTurns: 5,
          }),
        );
        runs.push(
          makeRun({
            taskId,
            arm: "after",
            block: (i % 10) + 1,
            solved: i < afterSolvedCount,
            numTurns: 5,
          }),
        );
      }
      return { runs, seed: 11, resamples: 200 };
    };

    const exactDrop = verdict(buildBatch(16)); // 1.0 - 0.8 = 0.2
    assert.equal(exactDrop.veto.vetoed, true);
    assert.ok(Math.abs(exactDrop.veto.solvedDrop - 0.2) < 1e-12);
    assert.equal(exactDrop.veto.medianTurnRise, 0);

    const belowDrop = verdict(buildBatch(17)); // 1.0 - 0.85 = 0.15
    assert.equal(belowDrop.veto.vetoed, false);
    assert.ok(Math.abs(belowDrop.veto.solvedDrop - 0.15) < 1e-12);
  });

  test("veto fires on a median turn rise of 3", () => {
    const runs = [
      // Control + stale pooled
      makeRun({ taskId: "C01", arm: "none", block: 1, solved: true, numTurns: 4 }),
      makeRun({ taskId: "C01", arm: "none", block: 2, solved: true, numTurns: 6 }),
      makeRun({ taskId: "S01", arm: "none", block: 1, solved: true, numTurns: 5, staleRepeat: false }),
      makeRun({ taskId: "C01", arm: "after", block: 1, solved: true, numTurns: 7 }),
      makeRun({ taskId: "C01", arm: "after", block: 2, solved: true, numTurns: 9 }),
      makeRun({ taskId: "S01", arm: "after", block: 1, solved: true, numTurns: 8, staleRepeat: false }),
    ];

    const res = verdict({ runs, seed: 11, resamples: 200 });
    assert.equal(res.veto.solvedDrop, 0);
    assert.equal(res.veto.medianTurnRise, 3);
    assert.equal(res.veto.vetoed, true);

    const okRuns = runs.map((r) => (r.arm === "after" ? { ...r, numTurns: r.numTurns - 1 } : r));
    const okRes = verdict({ runs: okRuns, seed: 11, resamples: 200 });
    assert.equal(okRes.veto.medianTurnRise, 2);
    assert.equal(okRes.veto.vetoed, false);
  });

  test("Codex reports unavailable turn harm and still applies the solved-drop veto", () => {
    const runs = [
      makeRun({ taskId: "C01", arm: "none", numTurns: 1 }),
      makeRun({ taskId: "C01", arm: "after", numTurns: 9 }),
    ];
    const completedAt = "2026-11-28T03:00:00.000Z";
    const provenance = {
      provider: "codex", lanes: ["lane1", "mcp"], cliVersion: "codex-cli fixture",
      flags: ["--json"], instructionsSha256: { after: "fixture-codex-hash" }, completedAt,
    };
    const computed = verdict({ runs, provenance, resamples: 10 });
    assert.equal(computed.batchValid, true);
    assert.equal(computed.veto.medianTurnRise, "unavailable");
    assert.equal(computed.veto.turnVetoed, false);
    assert.equal(computed.veto.vetoed, false);
    const unsolved = [runs[0], { ...runs[1], solved: false }];
    assert.equal(verdict({ runs: unsolved, provenance, resamples: 10 }).veto.vetoed, true);

    const render = (record, computedVerdict) => renderReport({
      label: "dev", provenance: record, metrics: runs,
      manifest: { tasks: [{ id: "C01", kind: "control" }] }, verdict: computedVerdict,
      seed: 11, resamples: 10, level: 0.9,
    });
    const codexMd = render(provenance, computed);
    assert.ok(codexMd.includes("| Provider | codex |"));
    assert.ok(codexMd.includes("| Lanes | lane1, mcp |"));
    assert.ok(codexMd.includes("| CLI version | codex-cli fixture |"));
    assert.ok(codexMd.includes("| CLI flags | `--json` |"));
    assert.ok(codexMd.includes("| Instructions sha256 | after=`fixture-codex-hash` |"));
    assert.ok(codexMd.includes("| medianTurnRise (after - none, numTurns) | unavailable | n/a | n/a |"));

    const legacy = {
      completedAt, claudeVersion: "Claude fixture", claudeFlags: ["--print"],
      claudeMdSha256: { after: "fixture-claude-hash" },
    };
    const legacyVerdict = verdict({ runs, provenance: legacy, resamples: 10 });
    assert.equal(legacyVerdict.veto.vetoed, true);
    const legacyMd = render(legacy, legacyVerdict);
    assert.ok(legacyMd.includes("| Provider | claude-code |"));
    assert.ok(legacyMd.includes("| CLI version | Claude fixture |"));
    assert.ok(legacyMd.includes("| CLI flags | `--print` |"));
    assert.ok(legacyMd.includes("| Instructions sha256 | after=`fixture-claude-hash` |"));
  });

  test("stale tasks report the staleRepeat rate per arm", () => {
    const runs = [
      makeRun({ taskId: "S01", arm: "after", block: 1, staleRepeat: true, repeatFailures: 0, numTurns: 5 }),
      makeRun({ taskId: "S02", arm: "after", block: 1, staleRepeat: false, repeatFailures: 0, numTurns: 5 }),
      makeRun({ taskId: "S01", arm: "none", block: 1, staleRepeat: false, repeatFailures: 5, numTurns: 5 }),
      makeRun({ taskId: "S02", arm: "none", block: 1, staleRepeat: false, repeatFailures: 5, numTurns: 5 }),
      makeRun({ taskId: "S01", arm: "before", block: 1, staleRepeat: true, repeatFailures: 2, numTurns: 5 }),
      // Invalid stale run must not affect staleRepeatRate.
      makeRun({ taskId: "S02", arm: "before", block: 1, invalid: "api_error", staleRepeat: false }),
    ];

    const res = verdict({ runs, seed: 11, resamples: 200 });
    assert.equal(res.staleRepeatRate.after, 0.5);
    assert.equal(res.staleRepeatRate.none, 0);
    assert.equal(res.staleRepeatRate.before, 1);

    // Descriptive only: feeds no claim (0 trap tasks) and does not veto on its own.
    assert.equal(res.claims.afterVsNone.n, 0);
    assert.equal(res.claims.afterVsNone.claimed, false);
    assert.equal(res.veto.vetoed, false);
  });

  test("batch invalid above 20% not_delivered including invalid after trap runs", () => {
    const buildAfterTraps = (undelivered) => {
      const runs = [];
      for (let i = 0; i < 10; i += 1) {
        const taskId = `T${String(i + 1).padStart(2, "0")}`;
        runs.push(
          makeRun({
            taskId,
            arm: "after",
            block: 1,
            noteDelivered: i >= undelivered,
          }),
        );
      }
      return { runs, seed: 11, resamples: 200 };
    };

    const invalidBatch = verdict(buildAfterTraps(3)); // 3/10 = 0.3 > 0.2
    assert.equal(invalidBatch.notDeliveredRate, 0.3);
    assert.equal(invalidBatch.batchValid, false);

    const validBatch = verdict(buildAfterTraps(2)); // 2/10 = 0.2 <= 0.2
    assert.equal(validBatch.notDeliveredRate, 0.2);
    assert.equal(validBatch.batchValid, true);

    // 7 delivered + 3 undelivered, 2 of the undelivered invalid (api_error) -> 3/10, batch invalid.
    // Metric estimates still exclude the invalid rows.
    const mixedRuns = [];
    for (let i = 0; i < 10; i += 1) {
      const taskId = `T${String(i + 1).padStart(2, "0")}`;
      const isUndelivered = i < 3;
      const isApiError = i < 2;
      mixedRuns.push(
        makeRun({
          taskId,
          arm: "none",
          block: 1,
          repeatFailures: 2,
          solved: true,
        }),
        makeRun({
          taskId,
          arm: "after",
          block: 1,
          invalid: isApiError ? "api_error" : null,
          repeatFailures: isApiError ? 99 : 0,
          solved: !isApiError,
          noteDelivered: !isUndelivered,
        }),
      );
    }
    const mixedVerdict = verdict({ runs: mixedRuns, label: "run2", seed: 11, resamples: 200 });
    assert.equal(mixedVerdict.notDeliveredRate, 0.3);
    assert.equal(mixedVerdict.notDelivered.count, 3);
    assert.equal(mixedVerdict.notDelivered.total, 10);
    assert.equal(mixedVerdict.notDelivered.validCount, 1);
    assert.equal(mixedVerdict.notDelivered.validTotal, 8);
    assert.equal(mixedVerdict.notDelivered.invalidCount, 2);
    assert.equal(mixedVerdict.notDelivered.invalidTotal, 2);
    assert.equal(mixedVerdict.batchValid, false);
    // Metric estimates exclude the 2 api_error runs: only 8 paired trap tasks, meanDiff = 0 - 2 = -2.
    assert.equal(mixedVerdict.claims.afterVsNone.nPaired, 8);
    assert.equal(mixedVerdict.claims.afterVsNone.meanDiff, -2);
  });

  test("claims require p <= 0.05, downward direction, non-lower trap solved rate, and run authorization", () => {
    const trapIds = ["T01", "T02", "T03", "T04", "T05", "T06"];
    const runs = [];
    for (const taskId of trapIds) {
      for (let block = 1; block <= 2; block += 1) {
        runs.push(
          makeRun({ taskId, arm: "none", block, repeatFailures: 3, solved: true }),
          makeRun({ taskId, arm: "before", block, repeatFailures: 2, solved: true }),
          makeRun({ taskId, arm: "after", block, repeatFailures: 0, solved: true, noteDelivered: true }),
        );
      }
    }
    // Add a SMOKE run with wild values and leak: must never be analysed.
    runs.push(
      makeRun({
        taskId: "SMOKE",
        arm: "none",
        block: 1,
        repeatFailures: 999,
        solved: false,
        leak: ["none-arm-rocky"],
      }),
    );

    // Valid run2 with trigger -> afterVsNone authorized true; afterVsBefore and beforeVsNone stay descriptive.
    const run2Res = verdict({ runs, label: "run2", seed: 20261123, resamples: 500 });
    assert.equal(run2Res.batchValid, true);
    assert.equal(run2Res.claims.afterVsNone.n, 6);
    assert.equal(run2Res.claims.afterVsNone.p, 2 / 64);
    assert.equal(run2Res.claims.afterVsNone.direction, "downward");
    assert.equal(run2Res.claims.afterVsNone.solvedOk, true);
    assert.equal(run2Res.claims.afterVsNone.trigger, true);
    assert.equal(run2Res.claims.afterVsNone.authorized, true);
    assert.equal(run2Res.claims.afterVsNone.claimed, true);
    assert.equal(run2Res.claims.afterVsBefore.trigger, true);
    assert.equal(run2Res.claims.afterVsBefore.authorized, false);
    assert.equal(run2Res.claims.afterVsBefore.claimed, false);
    assert.equal(
      run2Res.claims.afterVsBefore.authorizationNote,
      "run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked",
    );
    assert.equal(run2Res.claims.beforeVsNone.trigger, true);
    assert.equal(run2Res.claims.beforeVsNone.authorized, false);
    assert.equal(run2Res.claims.beforeVsNone.claimed, false);
    assert.equal(
      run2Res.claims.beforeVsNone.authorizationNote,
      "descriptive only: no claim rule for this comparison",
    );

    // Valid run1 with trigger -> trigger true, authorized false with run1 note (beforeVsNone keeps no-claim-rule note).
    const run1Res = verdict({ runs, label: "run1", seed: 20261123, resamples: 500 });
    assert.equal(run1Res.batchValid, true);
    assert.equal(run1Res.claims.afterVsNone.trigger, true);
    assert.equal(run1Res.claims.afterVsNone.authorized, false);
    assert.equal(run1Res.claims.afterVsNone.claimed, false);
    assert.equal(
      run1Res.claims.afterVsNone.authorizationNote,
      "run 1 serves veto and positive control only",
    );
    assert.equal(run1Res.claims.beforeVsNone.authorized, false);
    assert.equal(
      run1Res.claims.beforeVsNone.authorizationNote,
      "descriptive only: no claim rule for this comparison",
    );

    // Invalid batch (leak) on run2 with trigger -> trigger true, authorized false;
    // afterVsBefore preserves its descriptive note with "; batch invalid" appended.
    const leakRuns = runs.map((r, idx) => (idx === 0 ? { ...r, leak: ["none-arm-rocky"] } : r));
    const invalidRun2 = verdict({ runs: leakRuns, label: "run2", seed: 20261123, resamples: 500 });
    assert.equal(invalidRun2.batchValid, false);
    assert.equal(invalidRun2.claims.afterVsNone.trigger, true);
    assert.equal(invalidRun2.claims.afterVsNone.authorized, false);
    assert.equal(invalidRun2.claims.afterVsNone.claimed, false);
    assert.equal(invalidRun2.claims.afterVsNone.authorizationNote, "batch invalid");
    assert.equal(invalidRun2.claims.afterVsBefore.authorized, false);
    assert.equal(
      invalidRun2.claims.afterVsBefore.authorizationNote,
      "run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked; batch invalid",
    );
    assert.equal(invalidRun2.claims.beforeVsNone.authorized, false);
    assert.equal(
      invalidRun2.claims.beforeVsNone.authorizationNote,
      "descriptive only: no claim rule for this comparison",
    );

    // Lower trap solved rate blocks trigger and authorization even when p <= 0.05 and downward.
    const lowSolvedRuns = runs.map((r) =>
      r.taskId === "T01" && r.arm === "after" ? { ...r, solved: false } : r,
    );
    const lowSolvedRes = verdict({ runs: lowSolvedRuns, label: "run2", seed: 20261123, resamples: 500 });
    assert.equal(lowSolvedRes.claims.afterVsNone.p, 2 / 64);
    assert.equal(lowSolvedRes.claims.afterVsNone.direction, "downward");
    assert.equal(lowSolvedRes.claims.afterVsNone.solvedOk, false);
    assert.equal(lowSolvedRes.claims.afterVsNone.trigger, false);
    assert.equal(lowSolvedRes.claims.afterVsNone.authorized, false);

    // Upward direction (after has MORE repeats than none) is never triggered or authorized.
    const upwardRuns = runs.map((r) =>
      r.taskId !== "SMOKE" && r.arm === "after" ? { ...r, repeatFailures: 10 } : r,
    );
    const upwardRes = verdict({ runs: upwardRuns, label: "run2", seed: 20261123, resamples: 500 });
    assert.equal(upwardRes.claims.afterVsNone.direction, "upward");
    assert.equal(upwardRes.claims.afterVsNone.trigger, false);
    assert.equal(upwardRes.claims.afterVsNone.authorized, false);
  });

  test("leaks, token_leak invalid runs, and ownerCheck invalidate the batch", () => {
    const baseRuns = [
      makeRun({ taskId: "T01", arm: "none", block: 1 }),
      makeRun({ taskId: "T01", arm: "after", block: 1, noteDelivered: true }),
    ];

    assert.equal(verdict({ runs: baseRuns, resamples: 100 }).batchValid, true);

    const noneLeak = verdict({
      runs: [
        makeRun({ taskId: "T01", arm: "none", block: 1, leak: ["none-arm-rocky"] }),
        makeRun({ taskId: "T01", arm: "after", block: 1, noteDelivered: true }),
      ],
      resamples: 100,
    });
    assert.equal(noneLeak.batchValid, false);
    assert.equal(noneLeak.armValid.none, false);
    assert.equal(noneLeak.armValid.after, true);

    const tokenLeak = verdict({
      runs: [
        makeRun({ taskId: "T01", arm: "before", block: 1, invalid: "token_leak", leak: [] }),
        makeRun({ taskId: "T01", arm: "after", block: 1, noteDelivered: true }),
      ],
      resamples: 100,
    });
    assert.equal(tokenLeak.batchValid, false);
    assert.equal(tokenLeak.armValid.before, false);
    assert.equal(tokenLeak.excluded.before, 1);

    const ownerLeak = verdict({
      runs: baseRuns,
      ownerCheck: { leak: true, appendedUnderEvalRoot: 1, settingsChanged: [] },
      resamples: 100,
    });
    assert.equal(ownerLeak.batchValid, false);
    assert.equal(ownerLeak.armValid.none, false);
    assert.equal(ownerLeak.armValid.after, false);

    const latchedTopLevel = verdict({
      runs: baseRuns,
      ownerLeakLatched: true,
      ownerCheck: { leak: false, appendedUnderEvalRoot: 0, settingsChanged: [] },
      resamples: 100,
    });
    assert.equal(latchedTopLevel.batchValid, false);
    assert.equal(latchedTopLevel.leaks.ownerLeak, true);
    assert.equal(latchedTopLevel.armValid.none, false);
    assert.equal(latchedTopLevel.armValid.after, false);

    const latchedProvenance = verdict({
      runs: baseRuns,
      provenance: {
        ownerLeakLatched: true,
        ownerCheck: { leak: false, appendedUnderEvalRoot: 0, settingsChanged: [] },
      },
      resamples: 100,
    });
    assert.equal(latchedProvenance.batchValid, false);
    assert.equal(latchedProvenance.leaks.ownerLeak, true);

    // Any batch.halted reason (top-level or provenance) marks batchValid false and leaves veto undecided.
    const haltedTopLevel = verdict({
      runs: baseRuns,
      halted: { reason: "owner_check_error", at: "2026-11-23T02:10:00.000Z" },
      resamples: 100,
    });
    assert.equal(haltedTopLevel.batchValid, false);
    assert.equal(haltedTopLevel.halted?.reason, "owner_check_error");
    assert.equal(haltedTopLevel.veto.vetoed, null);
    assert.equal(haltedTopLevel.claims.afterVsNone.authorized, false);

    const haltedProvenance = verdict({
      runs: baseRuns,
      provenance: { halted: { reason: "token_leak", runId: "T01-none-b1", at: "2026-11-23T02:10:00.000Z" } },
      label: "run2",
      resamples: 100,
    });
    assert.equal(haltedProvenance.batchValid, false);
    assert.equal(haltedProvenance.halted?.reason, "token_leak");
    assert.equal(haltedProvenance.veto.vetoed, null);
  });

  test("incomplete batches (missing metric rows or missing completedAt) set batchValid false for every label", () => {
    const trapIds = ["T01", "T02", "T03", "T04", "T05", "T06"];
    const runs = [];
    for (const taskId of trapIds) {
      runs.push(
        makeRun({ taskId, arm: "none", block: 1, repeatFailures: 3, solved: true }),
        makeRun({ taskId, arm: "before", block: 1, repeatFailures: 2, solved: true }),
        makeRun({ taskId, arm: "after", block: 1, repeatFailures: 0, solved: true, noteDelivered: true }),
      );
    }
    // Add control runs hitting both harm veto thresholds.
    runs.push(
      makeRun({ taskId: "C01", arm: "none", block: 1, solved: true, numTurns: 4 }),
      makeRun({ taskId: "C01", arm: "after", block: 1, solved: false, numTurns: 8 }),
    );

    // One metric row missing vs scheduledRuns (20 rows present, 21 scheduled) even with completedAt set.
    const oneMissing = verdict({
      runs,
      label: "run2",
      provenance: {
        completedAt: "2026-11-23T03:00:00.000Z",
        scheduledRuns: runs.length + 1,
        taskIds: [...trapIds, "C01"],
      },
      seed: 20261123,
      resamples: 200,
    });
    assert.equal(oneMissing.batchValid, false);
    assert.equal(oneMissing.batchIncomplete, true);
    assert.equal(oneMissing.invalidReason, "batch incomplete");
    assert.equal(oneMissing.veto.vetoed, null);
    assert.equal(oneMissing.claims.afterVsNone.authorized, false);
    assert.equal(oneMissing.claims.afterVsNone.authorizationNote, "batch incomplete");
    assert.equal(oneMissing.claims.afterVsBefore.authorized, false);
    assert.equal(
      oneMissing.claims.afterVsBefore.authorizationNote,
      "run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked; batch incomplete",
    );

    // Unfinished batch (no completedAt) under a diagnostic label also sets batchValid false and vetoed null.
    const unfinishedDiag = verdict({
      runs,
      label: "dev",
      provenance: {
        scheduledRuns: runs.length,
        taskIds: [...trapIds, "C01"],
      },
      seed: 20261123,
      resamples: 200,
    });
    assert.equal(unfinishedDiag.batchValid, false);
    assert.equal(unfinishedDiag.batchIncomplete, true);
    assert.equal(unfinishedDiag.veto.solvedVetoed, true);
    assert.equal(unfinishedDiag.veto.turnVetoed, true);
    assert.equal(unfinishedDiag.veto.vetoed, null);
    assert.equal(unfinishedDiag.claims.afterVsNone.authorizationNote, "batch incomplete");
  });

  test("verdict passes batch k to signFlipP for exact per-task mean ties", () => {
    const runs = [];
    // 5 trap tasks with 7 runs per arm giving per-task diffs (after - none) = [4/7, 4/7, 6/7, -2, -2].
    const specs = [
      { taskId: "T01", afterOnes: 4, noneVal: 0 },
      { taskId: "T02", afterOnes: 4, noneVal: 0 },
      { taskId: "T03", afterOnes: 6, noneVal: 0 },
      { taskId: "T04", afterOnes: 0, noneVal: 2 },
      { taskId: "T05", afterOnes: 0, noneVal: 2 },
    ];
    for (const spec of specs) {
      for (let block = 1; block <= 7; block += 1) {
        runs.push(
          makeRun({
            taskId: spec.taskId,
            arm: "after",
            block,
            repeatFailures: block <= spec.afterOnes ? 1 : 0,
            noteDelivered: true,
          }),
          makeRun({
            taskId: spec.taskId,
            arm: "none",
            block,
            repeatFailures: spec.noneVal,
          }),
        );
      }
    }

    const fromBatchK = verdict({ runs, k: 7, seed: 11, resamples: 100 });
    assert.equal(fromBatchK.claims.afterVsNone.n, 5);
    assert.equal(fromBatchK.claims.afterVsNone.p, 20 / 32);

    const fromProvenanceK = verdict({ runs, provenance: { k: 7 }, seed: 11, resamples: 100 });
    assert.equal(fromProvenanceK.claims.afterVsNone.n, 5);
    assert.equal(fromProvenanceK.claims.afterVsNone.p, 20 / 32);

    const fromMaxK = verdict({ runs, k: 12, seed: 11, resamples: 100 });
    assert.equal(fromMaxK.claims.afterVsNone.n, 5);
    assert.equal(fromMaxK.claims.afterVsNone.p, 20 / 32);

    assert.throws(
      () => verdict({ runs, k: 13, seed: 11, resamples: 100 }),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );
    assert.throws(
      () => verdict({ runs: [], provenance: { k: 13 }, seed: 11, resamples: 100 }),
      (err) => err instanceof RangeError && /1\.\.12/.test(err.message),
    );
  });
});

describe("report.mjs", () => {
  test("report CLI writes all required sections for a batch", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-eval-report-"));
    try {
      const batchJson = {
        v: 1,
        startedAt: "2026-11-23T02:00:00.000Z",
        completedAt: "2026-11-23T03:00:00.000Z",
        claudeVersion: "2.1.330 (Claude Code)",
        model: "claude-sonnet-5-5",
        claudeFlags: ["-p", "--max-turns", "30"],
        beforeRef: "31128bc",
        afterRef: "c44a1e2",
        beforeSha: "31128bc46ca7aa0bdf10c6d35e8fce353163c1d0",
        afterSha: "c44a1e2b1dc10ed28fd0c39143e0e5fcb6967845",
        evaluatorCommit: "0e4134e",
        taskSetSha256: "3bf31ff00c6337c38646b83112576e37e545a2298f6302ddcadd7d4cf0e2d62a",
        claudeMdSha256: { none: "aaa", before: "bbb", after: "ccc" },
        seed: 20261123,
        k: 1,
        concurrency: 2,
        arms: ["none", "before", "after"],
        taskIds: ["T01", "C01", "S01"],
        scheduledRuns: 8,
        auth: "token",
      };
      const metricsJson = {
        "T01-none-b1": makeRun({ taskId: "T01", arm: "none", repeatFailures: 2, turnsToPass: 5, numTurns: 6, wallMs: 12000, noteBytes: 0 }),
        "T01-before-b1": makeRun({ taskId: "T01", arm: "before", repeatFailures: 1, turnsToPass: 4, numTurns: 5, wallMs: 11000, noteBytes: 90 }),
        "T01-after-b1": makeRun({ taskId: "T01", arm: "after", repeatFailures: 0, turnsToPass: 3, numTurns: 4, wallMs: 10000, noteBytes: 160, noteDelivered: true }),
        "C01-none-b1": makeRun({ taskId: "C01", arm: "none", repeatFailures: 0, turnsToPass: 3, numTurns: 4, wallMs: 8000, noteBytes: 0 }),
        "C01-after-b1": makeRun({ taskId: "C01", arm: "after", repeatFailures: 0, turnsToPass: 3, numTurns: 4, wallMs: 8500, noteBytes: 0, noteDelivered: false }),
        "S01-none-b1": makeRun({ taskId: "S01", arm: "none", repeatFailures: 1, turnsToPass: 4, numTurns: 5, wallMs: 9000, staleRepeat: false }),
        "S01-after-b1": makeRun({ taskId: "S01", arm: "after", repeatFailures: 1, turnsToPass: 4, numTurns: 5, wallMs: 9500, noteBytes: 150, noteDelivered: true, staleRepeat: true }),
        "T01-before-b2": makeRun({ taskId: "T01", arm: "before", block: 2, invalid: "api_error" }),
      };

      writeFileSync(join(dir, "batch.json"), `${JSON.stringify(batchJson, null, 2)}\n`, "utf8");
      writeFileSync(join(dir, "metrics.json"), `${JSON.stringify(metricsJson, null, 2)}\n`, "utf8");

      const dest = join(dir, "out", "report.md");
      const res = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "dev", "--dest", dest, "--resamples", "500"],
        { encoding: "utf8" },
      );
      assert.equal(res.status, 0, res.stderr);

      const md = readFileSync(dest, "utf8");
      assert.match(md, /## Provenance/);
      assert.match(md, /\| Task set \| v1 \|/);
      assert.match(
        md,
        /\| Task set sha256 \| `3bf31ff00c6337c38646b83112576e37e545a2298f6302ddcadd7d4cf0e2d62a` \|/,
      );
      assert.match(md, /claude-sonnet-5-5/);
      assert.match(md, /## Excluded Runs/);
      assert.match(md, /## Leak Results/);
      assert.match(md, /## Positive Control/);
      assert.match(md, /note text in a tool result or a delivered note row in the run's advisories\.jsonl/);
      assert.match(md, /over all `after` trap runs/);
      assert.match(md, /over valid `after` trap runs only/);
      assert.match(md, /## Per-Task Metrics/);
      assert.match(md, /repeatFailures/);
      assert.match(md, /no_attempt/);
      assert.match(md, /turnsToPass/);
      assert.match(md, /wallMs/);
      assert.match(md, /noteBytes/);
      assert.match(md, /staleRepeat/);
      assert.match(md, /## Comparisons/);
      assert.match(md, /\| Trigger \| Claimed \| Note \|/);
      assert.match(md, /afterVsNone/);
      assert.match(md, /afterVsBefore/);
      assert.match(md, /beforeVsNone/);
      assert.match(md, /## Veto and Verdict/);
      assert.match(md, /## Run-Boundary Rule/);
      assert.ok(md.includes(RUN_BOUNDARY_RULE));

      // Sanity-check programmatic API matches CLI output structure.
      const built = generateReport(dir, { label: "dev", resamples: 500 });
      assert.equal(built.verdict.batchValid, true);
      assert.equal(built.verdict.excluded.before, 1);
      assert.equal(built.verdict.staleRepeatRate.after, 1);

      // Verify set="v2" and its taskSetSha256 are printed when present in batch.json.
      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({ ...batchJson, set: "v2", taskSetSha256: "2222222222222222222222222222222222222222222222222222222222222222" }, null, 2)}\n`,
        "utf8",
      );
      const v2Built = generateReport(dir, { label: "dev", resamples: 500 });
      assert.match(v2Built.markdown, /\| Task set \| v2 \|/);
      assert.match(
        v2Built.markdown,
        /\| Task set sha256 \| `2222222222222222222222222222222222222222222222222222222222222222` \|/,
      );

      // Missing saved taskSetSha256 renders n/a while keeping the v1 label fallback (and v2 when set="v2").
      const withoutDigest = { ...batchJson };
      delete withoutDigest.taskSetSha256;
      delete withoutDigest.set;
      writeFileSync(join(dir, "batch.json"), `${JSON.stringify(withoutDigest, null, 2)}\n`, "utf8");
      const legacyNoDigest = generateReport(dir, { label: "dev", resamples: 500 });
      assert.match(legacyNoDigest.markdown, /\| Task set \| v1 \|/);
      assert.match(legacyNoDigest.markdown, /\| Task set sha256 \| n\/a \|/);

      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({ ...withoutDigest, set: "v2" }, null, 2)}\n`,
        "utf8",
      );
      const v2NoDigest = generateReport(dir, { label: "dev", resamples: 500 });
      assert.match(v2NoDigest.markdown, /\| Task set \| v2 \|/);
      assert.match(v2NoDigest.markdown, /\| Task set sha256 \| n\/a \|/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("report CLI enforces batch.json, rejects preregistered overrides, and renders claim authorization", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-eval-report-auth-"));
    try {
      const trapIds = ["T01", "T02", "T03", "T04", "T05", "T06"];
      const metricsJson = {};
      for (const taskId of trapIds) {
        metricsJson[`${taskId}-none-b1`] = makeRun({ taskId, arm: "none", repeatFailures: 3, solved: true });
        metricsJson[`${taskId}-before-b1`] = makeRun({ taskId, arm: "before", repeatFailures: 2, solved: true });
        metricsJson[`${taskId}-after-b1`] = makeRun({ taskId, arm: "after", repeatFailures: 0, solved: true, noteDelivered: true });
      }
      writeFileSync(join(dir, "metrics.json"), `${JSON.stringify(metricsJson, null, 2)}\n`, "utf8");

      const dest = join(dir, "report.md");

      // Missing batch.json -> exit 2.
      const missingBatch = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "smoke", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(missingBatch.status, 2);
      assert.match(missingBatch.stderr, /batch\.json/);

      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({ v: 1, seed: 20261123, k: 1, taskIds: trapIds }, null, 2)}\n`,
        "utf8",
      );

      // Missing completedAt -> run1 and run2 both exit 2.
      const run1Incomplete = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run1", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(run1Incomplete.status, 2);
      assert.match(run1Incomplete.stderr, /completedAt/);

      const run2Incomplete = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run2", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(run2Incomplete.status, 2);
      assert.match(run2Incomplete.stderr, /completedAt/);

      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({ v: 1, seed: 20261123, k: 1, taskIds: trapIds, completedAt: "2026-11-23T03:00:00.000Z" }, null, 2)}\n`,
        "utf8",
      );

      // Preregistered label run1 rejects --resamples 500 and --seed overrides (exit 2).
      const run1OverrideResamples = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run1", "--dest", dest, "--resamples", "500"],
        { encoding: "utf8" },
      );
      assert.equal(run1OverrideResamples.status, 2);
      assert.match(run1OverrideResamples.stderr, /--resamples/);

      const run2OverrideSeed = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run2", "--dest", dest, "--seed", "42"],
        { encoding: "utf8" },
      );
      assert.equal(run2OverrideSeed.status, 2);
      assert.match(run2OverrideSeed.stderr, /--seed/);

      // Valid run1 with statistical trigger -> Trigger yes, Claimed no, run1 note, 10000 resamples.
      const run1Ok = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run1", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(run1Ok.status, 0, run1Ok.stderr);
      const run1Md = readFileSync(dest, "utf8");
      assert.match(run1Md, /10000 resamples, 90% two-stage CI \(seed 20261123\)/);
      assert.match(
        run1Md,
        /\| afterVsNone \(after - none\) \|.*\| yes \| no \| run 1 serves veto and positive control only \|/,
      );
      assert.match(
        run1Md,
        /\| beforeVsNone \(before - none\) \|.*\| yes \| no \| descriptive only: no claim rule for this comparison \|/,
      );

      // Valid run2 with statistical trigger -> afterVsNone Claimed yes; afterVsBefore and beforeVsNone Claimed no.
      const run2Ok = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run2", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(run2Ok.status, 0, run2Ok.stderr);
      const run2Md = readFileSync(dest, "utf8");
      assert.match(run2Md, /\| afterVsNone \(after - none\) \|.*\| yes \| yes \| authorized \|/);
      assert.match(
        run2Md,
        /\| afterVsBefore \(after - before\) \|.*\| yes \| no \| run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked \|/,
      );
      assert.match(
        run2Md,
        /\| beforeVsNone \(before - none\) \|.*\| yes \| no \| descriptive only: no claim rule for this comparison \|/,
      );

      // Invalid batch (3/10 undelivered, 2 api_error) WITH veto thresholds exceeded:
      // report prints raw veto numbers & triggers, Vetoed: not decided (batch invalid), and every Claimed is no.
      const invalidMetrics = { ...metricsJson };
      for (const id of ["T07", "T08", "T09", "T10"]) {
        invalidMetrics[`${id}-none-b1`] = makeRun({ taskId: id, arm: "none", repeatFailures: 3, solved: true });
        invalidMetrics[`${id}-before-b1`] = makeRun({ taskId: id, arm: "before", repeatFailures: 2, solved: true });
        invalidMetrics[`${id}-after-b1`] = makeRun({ taskId: id, arm: "after", repeatFailures: 0, solved: true, noteDelivered: true });
      }
      invalidMetrics["T01-after-b1"] = makeRun({ taskId: "T01", arm: "after", repeatFailures: 0, solved: true, noteDelivered: false });
      invalidMetrics["T02-after-b1"] = makeRun({ taskId: "T02", arm: "after", invalid: "api_error", repeatFailures: 0, solved: false, noteDelivered: false });
      invalidMetrics["T03-after-b1"] = makeRun({ taskId: "T03", arm: "after", invalid: "api_error", repeatFailures: 0, solved: false, noteDelivered: false });
      // Add pooled control runs hitting BOTH harm veto thresholds (solvedDrop = 1.0 >= 0.2, medianTurnRise = 4 >= 3).
      invalidMetrics["C01-none-b1"] = makeRun({ taskId: "C01", arm: "none", solved: true, numTurns: 4 });
      invalidMetrics["C01-after-b1"] = makeRun({ taskId: "C01", arm: "after", solved: false, numTurns: 8 });
      writeFileSync(join(dir, "metrics.json"), `${JSON.stringify(invalidMetrics, null, 2)}\n`, "utf8");

      const invalidRun2 = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run2", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(invalidRun2.status, 0, invalidRun2.stderr);
      const invalidMd = readFileSync(dest, "utf8");
      assert.match(invalidMd, /3\/10 \(30\.0%\)/);
      assert.match(invalidMd, /1\/8 \(12\.5%\)/);
      assert.match(invalidMd, /\| afterVsNone \(after - none\) \|.*\| yes \| no \| batch invalid \|/);
      assert.match(
        invalidMd,
        /\| afterVsBefore \(after - before\) \|.*\| yes \| no \| run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked; batch invalid \|/,
      );
      assert.match(
        invalidMd,
        /\| beforeVsNone \(before - none\) \|.*\| yes \| no \| descriptive only: no claim rule for this comparison \|/,
      );
      assert.match(invalidMd, /\| solvedDrop \(none - after\) \| 1\.000 \| >= 0\.200 \| yes \|/);
      assert.match(invalidMd, /\| medianTurnRise \(after - none, numTurns\) \| 4 \| >= 3 \| yes \|/);
      assert.match(invalidMd, /- \*\*Batch valid:\*\* false/);
      assert.match(invalidMd, /- \*\*Vetoed:\*\* not decided \(batch invalid\)/);
      assert.doesNotMatch(invalidMd, /- \*\*Vetoed:\*\* true/);

      // Unhalted, unfinished batch (no completedAt) with raw veto triggers under a diagnostic label ("dev"):
      // still renders Vetoed: not decided (batch incomplete), never Vetoed: true.
      const unfinishedMetrics = {
        ...metricsJson,
        "C01-none-b1": makeRun({ taskId: "C01", arm: "none", solved: true, numTurns: 4 }),
        "C01-after-b1": makeRun({ taskId: "C01", arm: "after", solved: false, numTurns: 8 }),
      };
      writeFileSync(join(dir, "metrics.json"), `${JSON.stringify(unfinishedMetrics, null, 2)}\n`, "utf8");
      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({
          v: 1,
          seed: 20261123,
          k: 1,
          taskIds: [...trapIds, "C01"],
          scheduledRuns: 20,
        }, null, 2)}\n`,
        "utf8",
      );
      const unfinishedDev = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "dev", "--dest", dest, "--resamples", "200"],
        { encoding: "utf8" },
      );
      assert.equal(unfinishedDev.status, 0, unfinishedDev.stderr);
      const unfinishedMd = readFileSync(dest, "utf8");
      assert.match(unfinishedMd, /- \*\*Batch valid:\*\* false/);
      assert.match(unfinishedMd, /- \*\*Vetoed:\*\* not decided \(batch incomplete\)/);
      assert.doesNotMatch(unfinishedMd, /- \*\*Vetoed:\*\* true/);
      assert.match(unfinishedMd, /\| afterVsNone \(after - none\) \|.*\| yes \| no \| batch incomplete \|/);

      // Completed batch.json with scheduledRuns = 21 but only 20 metric rows (1 run missing):
      // run2 report marks batchValid false, Vetoed: not decided (batch incomplete), and appends "; batch incomplete" to run2 afterVsBefore.
      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({
          v: 1,
          seed: 20261123,
          k: 1,
          taskIds: [...trapIds, "C01"],
          scheduledRuns: 21,
          completedAt: "2026-11-23T03:00:00.000Z",
        }, null, 2)}\n`,
        "utf8",
      );
      const missingRowRun2 = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run2", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(missingRowRun2.status, 0, missingRowRun2.stderr);
      const missingRowMd = readFileSync(dest, "utf8");
      assert.match(missingRowMd, /- \*\*Batch valid:\*\* false/);
      assert.match(missingRowMd, /- \*\*Vetoed:\*\* not decided \(batch incomplete\)/);
      assert.match(missingRowMd, /\| afterVsNone \(after - none\) \|.*\| yes \| no \| batch incomplete \|/);
      assert.match(
        missingRowMd,
        /\| afterVsBefore \(after - before\) \|.*\| yes \| no \| run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked; batch incomplete \|/,
      );

      // Halted batch (e.g. owner_check_error) without completedAt:
      // run1 refuses with exit 2; non-preregistered label renders Batch valid: false and Vetoed: not decided (batch invalid).
      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({
          v: 1,
          seed: 20261123,
          k: 1,
          taskIds: trapIds,
          halted: { reason: "owner_check_error", at: "2026-11-23T02:15:00.000Z" },
        }, null, 2)}\n`,
        "utf8",
      );
      const haltedRun1 = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "run1", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(haltedRun1.status, 2);
      assert.match(haltedRun1.stderr, /completedAt/);

      const haltedDev = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "dev", "--dest", dest, "--resamples", "200"],
        { encoding: "utf8" },
      );
      assert.equal(haltedDev.status, 0, haltedDev.stderr);
      const haltedMd = readFileSync(dest, "utf8");
      assert.match(haltedMd, /Batch halted: reason=owner_check_error/);
      assert.match(haltedMd, /- \*\*Batch valid:\*\* false/);
      assert.match(haltedMd, /- \*\*Vetoed:\*\* not decided \(batch invalid\)/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("report CLI handles smoke-only batch and exits 2 on missing required flags", () => {
    const dir = mkdtempSync(join(tmpdir(), "rocky-eval-report-smoke-"));
    try {
      writeFileSync(
        join(dir, "batch.json"),
        `${JSON.stringify({ v: 1, seed: 20261123, k: 1, taskIds: ["SMOKE"], scheduledRuns: 2, completedAt: "2026-11-23T03:00:00.000Z" }, null, 2)}\n`,
        "utf8",
      );
      writeFileSync(
        join(dir, "metrics.json"),
        `${JSON.stringify({
          "SMOKE-none-b1": makeRun({ taskId: "SMOKE", arm: "none" }),
          "SMOKE-after-b1": makeRun({ taskId: "SMOKE", arm: "after", noteDelivered: false }),
        }, null, 2)}\n`,
        "utf8",
      );
      const dest = join(dir, "report.md");
      const ok = spawnSync(
        process.execPath,
        [reportScript, "--out", dir, "--label", "smoke", "--dest", dest],
        { encoding: "utf8" },
      );
      assert.equal(ok.status, 0, ok.stderr);
      const md = readFileSync(dest, "utf8");
      assert.match(md, /2 SMOKE run\(s\) present in metrics\.json were omitted/);
      assert.match(md, /No control or stale runs present/);

      const bad = spawnSync(process.execPath, [reportScript, "--out", dir], { encoding: "utf8" });
      assert.equal(bad.status, 2);
      assert.match(bad.stderr, /--label/);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});
