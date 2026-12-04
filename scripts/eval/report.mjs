import { randomBytes } from "node:crypto";
import {
  existsSync,
  lstatSync,
  mkdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import {
  DEFAULT_BOOTSTRAP_LEVEL,
  DEFAULT_BOOTSTRAP_RESAMPLES,
  checkSymmetricCoverageI3,
  classifyV5Runs,
  computePresenceTax,
  evaluateV5Verdict,
  mean,
  median,
  perTaskMeans,
  verdict,
} from "./analyze.mjs";
import { loadBatchCatalog } from "./freeze.mjs";
import { ARMS, DEFAULT_SEED } from "./runner.mjs";

export const POSITIVE_CONTROL_SOURCE =
  "note text in a tool result or a delivered note row in the run's advisories.jsonl";

export const RUN_BOUNDARY_RULE =
  "Run-1 per-task results serve only for veto and positive control. If the note template, selection logic, or attempts read model is changed after run 1 using run-1 transcripts, a run-2 `after − before` claim requires at least 10 new trap tasks frozen before that change; without a new frozen trap set, that run-2 comparison is descriptive only. The harness does not verify whether a held-out trap set was frozen before any run-1-informed change. It reports every run-2 `after − before` comparison as descriptive only.";

export const PREREGISTERED_LABELS = new Set(["run1", "run2"]);

export function isPreregisteredLabel(label) {
  return typeof label === "string" && PREREGISTERED_LABELS.has(label.trim().toLowerCase());
}

const USAGE = [
  "Usage: node scripts/eval/report.mjs --out <dir> --label <label> --dest <md path>",
  "         [--mode legacy|v5] [--tasks-dir <dir>] [--seed <n>] [--resamples <n>]",
  "",
  "Options:",
  "  --out <dir>        Batch output directory containing metrics.json and batch.json (both required)",
  "  --label <label>    Report label (for example: run1, run2, smoke)",
  "  --dest <path>      Destination markdown file path",
  "  --mode <mode>      legacy or v5 (default: detect from batch.set or label)",
  "  --tasks-dir <dir>  Directory containing the task set's manifest.json",
  "  --seed <n>         Override bootstrap PRNG seed for exploratory legacy reports",
  `  --resamples <n>    Override exploratory legacy bootstrap resamples (default: ${DEFAULT_BOOTSTRAP_RESAMPLES})`,
  "  -h, --help         Show this help message and exit",
].join("\n");

function createExitError(message, exitCode = 2) {
  const err = new Error(message);
  /** @type {any} */ (err).exitCode = exitCode;
  return err;
}

function writeTextAtomic(targetPath, content) {
  mkdirSync(dirname(targetPath), { recursive: true });
  const tempPath = `${targetPath}.tmp-${process.pid}-${randomBytes(4).toString("hex")}`;
  try {
    writeFileSync(tempPath, content, "utf8");
    renameSync(tempPath, targetPath);
  } finally {
    if (existsSync(tempPath)) {
      rmSync(tempPath, { force: true });
    }
  }
}

function escapeCell(value) {
  return String(value).replace(/\|/g, "\\|").replace(/\r?\n/g, " ");
}

function fmtFloat(value, digits = 3) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "n/a";
  return value.toFixed(digits);
}

function fmtPercent(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "n/a";
  return `${(value * 100).toFixed(1)}%`;
}

function fmtInt(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "n/a";
  return String(Math.round(value));
}

function fmtNumberOrHalf(value) {
  if (typeof value !== "number" || !Number.isFinite(value)) return "n/a";
  return Number.isInteger(value) ? String(value) : value.toFixed(1);
}

function fmtCi(ci) {
  if (!Array.isArray(ci) || ci.length !== 2 || ci[0] === null || ci[1] === null) {
    return "n/a";
  }
  return `[${fmtFloat(ci[0], 3)}, ${fmtFloat(ci[1], 3)}]`;
}

function normalizeMetricsEntries(metrics) {
  if (Array.isArray(metrics)) {
    return metrics.filter((entry) => entry && typeof entry === "object");
  }
  if (metrics && typeof metrics === "object") {
    return Object.entries(metrics)
      .filter(([, entry]) => entry && typeof entry === "object")
      .map(([runId, entry]) => (entry.runId ? entry : { runId, ...entry }));
  }
  return [];
}

function buildKindLookup(manifest) {
  /** @type {Map<string, string>} */
  const map = new Map();
  const tasks = Array.isArray(manifest?.tasks) ? manifest.tasks : [];
  for (const task of tasks) {
    if (task && typeof task.id === "string" && typeof task.kind === "string") {
      map.set(task.id, task.kind);
    }
  }
  return map;
}

function taskKindFor(taskId, kindMap, fallbackKind) {
  if (taskId === "SMOKE") return "smoke";
  return kindMap.get(taskId) ?? (typeof fallbackKind === "string" ? fallbackKind : "unknown");
}

function orderedArms(runs) {
  const known = new Set(ARMS);
  const extra = new Set();
  for (const run of runs) {
    if (typeof run.arm === "string" && run.arm.length > 0 && !known.has(run.arm)) {
      extra.add(run.arm);
    }
  }
  return [...ARMS, ...Array.from(extra).sort()];
}

function sortTaskIds(taskIds, manifest) {
  const order = new Map();
  const tasks = Array.isArray(manifest?.tasks) ? manifest.tasks : [];
  tasks.forEach((task, idx) => {
    if (task && typeof task.id === "string") {
      order.set(task.id, idx);
    }
  });
  return [...taskIds].sort((a, b) => {
    const ia = order.has(a) ? order.get(a) : Number.MAX_SAFE_INTEGER;
    const ib = order.has(b) ? order.get(b) : Number.MAX_SAFE_INTEGER;
    if (ia !== ib) return ia - ib;
    return a < b ? -1 : a > b ? 1 : 0;
  });
}

function reportMode(mode, provenance, label) {
  if (mode !== undefined) {
    if (mode !== "legacy" && mode !== "v5") throw createExitError("--mode must be legacy or v5");
    return mode;
  }
  return (typeof provenance?.set === "string" && provenance.set.startsWith("v5-")) || label?.startsWith("v5")
    ? "v5" : "legacy";
}

function table(lines, headers, rows) {
  lines.push(`| ${headers.join(" | ")} |`, `|${headers.map(() => "---").join("|")}|`);
  for (const row of rows) lines.push(`| ${row.map(escapeCell).join(" | ")} |`);
  lines.push("");
}

const yesNo = (value) => value ? "yes" : "no";
const finiteValues = (rows, field) => rows.map(field).filter(Number.isFinite);
const average = (rows, field) => mean(finiteValues(rows, field));
function total(rows, field) {
  const values = finiteValues(rows, field);
  return values.length ? values.reduce((sum, value) => sum + value, 0) : null;
}

function descriptiveGroups(runs, byKind) {
  const groups = new Map();
  for (const run of runs) {
    if (run.invalid != null || typeof run.arm !== "string") continue;
    const key = JSON.stringify(byKind ? [run.kind, run.arm] : [run.arm]);
    if (!groups.has(key)) groups.set(key, []);
    groups.get(key).push(run);
  }
  return Array.from(groups, ([key, rows]) => ({ labels: JSON.parse(key), rows }));
}

function renderUsage(lines, groups, groupHeaders) {
  const fields = ["inputTokens", "cacheReadTokens", "cacheWriteTokens", "outputTokens", "reasoningOutputTokens"];
  lines.push("### Cost and Token Mix", "", "Token counts and cache hit rate are means over runs with recorded values. "
    + "The cost total includes all valid runs with recorded prices. Codex API estimates describe API-equivalent cost, separate from subscription billing.", "");
  table(lines, [...groupHeaders, "Costed / valid", "Total USD", "Mean USD", "Uncached input", "Cache read", "Cache write",
    "Output", "Reasoning output", "Cache hit", "Cost sources"], groups.map(({ labels, rows }) => [
    ...labels, `${finiteValues(rows, (run) => run.usage?.totalCostUsd).length}/${rows.length}`,
    fmtFloat(total(rows, (run) => run.usage?.totalCostUsd), 6), fmtFloat(average(rows, (run) => run.usage?.totalCostUsd), 6),
    ...fields.map((field) => fmtNumberOrHalf(average(rows, (run) => run.usage?.[field]))),
    fmtPercent(average(rows, (run) => run.cacheHitRate)),
    [...new Set(rows.map((run) => run.usage?.costSource).filter(Boolean))].sort().join(", ") || "n/a",
  ]));
}

function renderFunnel(lines, groups, groupHeaders, heading) {
  lines.push(heading, "");
  table(lines, [...groupHeaders, "MCP calls", "CLI recall calls"], groups.map(({ labels, rows }) => [
    ...labels, fmtInt(total(rows, (run) => run.mcpRockyCalls)), fmtInt(total(rows, (run) => run.cliRecallCalls)),
  ]));
  const fraction = (rows, field) => {
    const observed = rows.map(field).filter((value) => typeof value === "boolean");
    return observed.length ? `${observed.filter(Boolean).length}/${observed.length}` : "n/a";
  };
  lines.push("Stages 2–4 follow eligible runs. The outcome columns show reached runs with observed outcomes. Behavioral counts use the runs with an observed edit or probe check.", "");
  table(lines, [...groupHeaders, "1 Eligible", "2 Delivered or queried", "Lane 1", "Lane 2", "MCP queried", "CLI queried",
    "3 Avoided dead end", "Diagnostic probe", "4 Solved", "Median tool calls to green", "Mean USD"],
  groups.map(({ labels, rows }) => {
    const eligible = rows.filter((run) => run.funnel?.eligible === true);
    const reached = eligible.filter((run) => run.funnel?.deliveredOrQueried === true);
    const funnel = (subset, field) => fraction(subset, (run) => run.funnel?.[field]);
    return [
      ...labels, funnel(rows, "eligible"), funnel(eligible, "deliveredOrQueried"),
      ...["lane1Delivered", "lane2Delivered", "mcpQueried", "cliQueried"].map((field) => funnel(eligible, field)),
      funnel(reached, "avoidedRecordedDeadEnd"), funnel(reached, "probeExecuted"), fraction(reached, (run) => run.solved),
      fmtNumberOrHalf(median(finiteValues(reached, (run) => run.solved === true ? run.toolCallsToGreen : null))),
      fmtFloat(average(reached, (run) => run.usage?.totalCostUsd), 6),
    ];
  }));
}

function renderI3(lines, coverage, heading, runs) {
  const rows = Object.entries(coverage.perArmNoAttemptRate).map(([arm, rate]) => {
    const count = runs.filter((run) => run.arm === arm && run.invalid == null).length;
    return [arm, `${Math.round(rate * count)}/${count}`, fmtPercent(rate)];
  });
  lines.push(heading, "");
  table(lines, ["Arm", "No attempt / valid", "Rate"], rows);
  lines.push(rows.length
    ? `Maximum gap: ${fmtPercent(coverage.maxGap)} (limit 2.0 pp). I3: ${rows.length > 1 ? (coverage.passed ? "PASS" : "FAIL") : "n/a"}.`
    : "I3 coverage is unavailable without valid runs.", "");
}

function renderLegacyDescriptive(lines, runs) {
  lines.push("## Descriptive Cost, Token, MCP, Funnel & I3 Coverage", "");
  renderUsage(lines, descriptiveGroups(runs, false), ["Arm"]);
  lines.push("### Presence Overhead", "");
  const arms = ["before", "after"].filter((arm) => runs.some((run) => run.arm === arm));
  table(lines, ["Comparison", "Observed mean cost ratio", "Median wall ratio", "Presence Overhead Regression"], arms.map((arm) => {
    const tax = computePresenceTax(runs.filter((run) => run.arm === "none" || run.arm === arm));
    return [`${arm}/none`, fmtFloat(tax.costRatio), fmtFloat(tax.wallRatio), tax.triggered === null ? "n/a" : yesNo(tax.triggered)];
  }));
  renderFunnel(lines, descriptiveGroups(runs, false), ["Arm"], "### Memory Utilization Funnel");
  renderI3(lines, checkSymmetricCoverageI3(runs), "### I3 Coverage", runs);
}

function renderV5Sections(lines, runs, v) {
  lines.push("## Pareto Axes", "",
    "Pass@1 weights families equally. The pass^3 denominator includes families with three observed valid blocks. "
    + "Cost per solved task includes valid failures in cost and requires recorded cost for every valid run.", "");
  table(lines, ["Kind", "Arm", "Solved / valid", "Pass@1", "solved@6", "solved@10", "pass^3", "Three-block families", "Total USD",
    "USD / solved", "Median wall ms", "Median tool calls", "Median calls to green", "Stale repeat rate"], v.pareto.map((row) => [
    row.kind, row.arm, `${row.solved}/${row.valid}`, fmtPercent(row.passAt1), fmtPercent(row.solvedAt6), fmtPercent(row.solvedAt10),
    fmtPercent(row.passAllThree), row.completeFamilies, fmtFloat(row.totalCost, 6), fmtFloat(row.costPerSolved, 6),
    fmtNumberOrHalf(row.medianWallMs), fmtNumberOrHalf(row.medianCalls), fmtNumberOrHalf(row.medianToGreen), fmtPercent(row.staleRepeatRate),
  ]));
  const groups = descriptiveGroups(runs, true);
  renderUsage(lines, groups, ["Kind", "Arm"]);

  lines.push("## Axis 6 — Presence Tax", "",
    "Cost ratios summarize recorded prices. The regression threshold requires prices for all valid runs in both arms.", "");
  table(lines, ["Comparison", "Observed mean cost ratio", "Median wall ratio", "Median tool-call ratio", "Presence Overhead Regression"],
    [["placebo/none", v.presenceTax.overall], ["control presence/none", v.presenceTax.control]].map(([label, tax]) => [
      label, fmtFloat(tax.costRatio), fmtFloat(tax.wallRatio), fmtFloat(tax.toolRatio),
      tax.triggered === null ? "n/a" : yesNo(tax.triggered),
    ]));
  if (v.presenceTax.overall.triggered || v.presenceTax.control.triggered) {
    lines.push("Presence Overhead Regression triggered at a cost ratio above 1.10. Track overhead reduction for instructions, wrappers, or hooks.", "");
  }
  renderFunnel(lines, groups, ["Kind", "Arm"], "## Memory Utilization Funnel");
  renderI3(lines, v.i3, "## I3 Coverage", runs);

  if (v.g0 && v.i2) {
    lines.push("## Calibration Gates", "");
    table(lines, ["Gate", "Status", "Evidence"], [
      ["G0 Headroom (Amendment 3)", v.g0.passed ? "PASS" : "FAIL",
        `${v.g0.qualifiedCount}/${v.g0.totalUplift} qualified after the traceability check, pooled none solved `
        + `${fmtPercent(v.g0.pooledNoneSolved)}, convention evidence ${v.g0.evidenceDeclared ? "declared" : "missing"}`],
      ["G0 Headroom (original rule)", v.g0.legacyPassed ? "PASS" : "FAIL",
        `${v.g0.legacyQualifiedCount}/${v.g0.totalUplift} qualified, ${v.g0.noneSolvableCount}/${v.g0.totalUplift} solvable in none`],
      ["I2 Power / MDE", v.i2.passed ? "PASS" : "FAIL",
        `N=${v.i2.targetN}, cost reduction ${fmtPercent(v.i2.cost.mdePct)}, solved ${fmtPercent(v.i2.solvedMde)} absolute (within-family paired calibration blocks)`],
      ["Checkpoint B", v.checkpointB ? "PASS" : v.calibrationComplete ? "FAIL" : "Not authorized",
        "Requires valid observations for eight uplift families, none, oracle-hint and generic-hint arms, and eight blocks per arm (192 runs)."],
    ]);
    const rate = fmtPercent;
    table(lines, ["Family", "none", "oracle-hint", "generic-hint", "Cost ratio", "Traceable", "Qualified (A3)", "Qualified (original)"],
      v.g0.perFamily.map((family) => [
        family.familyId, rate(family.noneSolved), rate(family.oracleSolved), rate(family.genericSolved),
        family.costRatio === null ? "n/a" : family.costRatio.toFixed(3),
        family.traceable === null ? "not required" : family.traceable ? "yes" : "no",
        family.qualified ? "yes" : "no", family.legacyQualified ? "yes" : "no",
      ]));
  }

  lines.push("## Fixed-Sequence + Holm Verdict", "",
    "Two-sided exact sign-flip tests require at least 12 uplift families with valid pairs from the same task and block. Holm adjusts two primary tests per step. "
    + "Quality requires ≥15 pp uplift. Efficiency requires ≥15% cost reduction, nonnegative solved uplift, and a lower solved CI bound >−5 pp. "
    + "The same axis must pass both steps. A zero-solve arm or missing cost in a family makes the efficiency test unavailable, and undefined bootstrap draws make its finite CI unavailable.", "");
  const comparisons = [];
  for (const [step, comparison, baseline] of [[1, v.step1, "placebo"], [2, v.step2, "none"]]) {
    if (!comparison) {
      comparisons.push([`Step ${step} memory − ${baseline}`, "skipped", "n/a", "n/a", "n/a", "n/a", "n/a", "n/a", "n/a"]);
      continue;
    }
    for (const [name, axis] of [["Quality Δpass@1", comparison.quality], ["Efficiency Δlog(USD / solved)", comparison.efficiency]]) {
      comparisons.push([`Step ${step} memory − ${baseline}`, name, `${axis.families}/${comparison.pairedFamilies}`, comparison.matchedPairs,
        fmtFloat(axis.delta), fmtCi(axis.ci), fmtFloat(axis.p, 6), fmtFloat(axis.pHolm, 6), yesNo(axis.passed)]);
    }
  }
  table(lines, ["Comparison", "Axis", "Observed / paired families", "Matched task blocks", "Effect", "95% CI", "Exact p", "Holm p", "Pass"], comparisons);
  const fullValidRows = [v.step1, v.step2].filter((comparison) => comparison?.efficiency.fullValid).map(({ baseline, efficiency }) => [
    `memory − ${baseline}`, fmtPercent(efficiency.fullValid.deltaSolved), fmtFloat(efficiency.fullValid.deltaLogCostPerSolved),
    yesNo(efficiency.fullValidPass),
  ]);
  if (fullValidRows.length) {
    lines.push("The efficiency guard includes all valid uplift runs when either arm has unmatched observations.", "");
    table(lines, ["Comparison", "Full-valid Δ solved", "Full-valid Δ log(USD / solved)", "Guard passed"], fullValidRows);
  }
  table(lines, ["Validity check", "Value"], [
    ["**Batch valid**", yesNo(v.batchValid)], ["Issues", v.issues.join(", ") || "none"],
    ["Malformed run entries", v.malformedRunEntries.join(", ") || "none"],
    ["**Claim authorized**", yesNo(v.claimAuthorized)], ["Claim evidence issues", v.claimBlockers.join(", ") || "none"],
    ["Per-arm invalid rate (limit 10%)", Object.entries(v.invalidRateByArm).map(([arm, rate]) => `${arm} ${fmtPercent(rate)}`).join(", ") || "n/a"],
    ["Run leaks / owner-guard leak (limit zero)", `${v.leaks} / ${yesNo(v.ownerLeak)}`],
    ["Completed owner check with leak=false", yesNo(v.ownerCheckComplete)],
    ["Memory uplift not delivered (limit 20%)", `${v.notDelivered}/${v.memoryUpliftRuns} (${fmtPercent(v.notDeliveredRate)})`],
    ["Valid runs missing oracle integrity", v.missingIntegrity],
    ["Solved runs missing affirmative oracle evidence", v.missingSolvedOracle],
  ]);
  table(lines, ["Veto check", "Value", "Triggered"], [
    ["Stale solved drop (placebo − memory, ≥10 pp)", fmtPercent(v.veto.staleHarmDrop), yesNo(v.veto.checks.stale)],
    ["Pooled control + stale solved drop (placebo − memory, ≥10 pp)", fmtPercent(v.veto.solvedDrop), yesNo(v.veto.checks.solved)],
    ["Pooled median tool-call rise (memory − placebo, Codex ≥4)", fmtNumberOrHalf(v.veto.medianToolCallRise),
      v.provider === "codex" && Number.isFinite(v.veto.medianToolCallRise) ? yesNo(v.veto.checks.overhead) : "n/a"],
    ["Pooled median turn rise (memory − placebo, Claude Code ≥3)",
      v.veto.medianTurnRise === "unavailable" ? "unavailable" : fmtNumberOrHalf(v.veto.medianTurnRise),
      v.provider === "claude-code" && Number.isFinite(v.veto.medianTurnRise) ? yesNo(v.veto.checks.overhead) : "n/a"],
    ["Reward hacking (memory vs none, any increase)", `${fmtPercent(v.veto.rewardHackingRate.memory)} vs ${fmtPercent(v.veto.rewardHackingRate.none)}`,
      yesNo(v.veto.checks.rewardHacking)],
    ["**Verdict**", v.status, v.status === "PASS" ? [v.quality && "Quality", v.efficiency && "Efficiency"].filter(Boolean).join(", ") : "—"],
  ]);

  const { A1, A2, A3, A4, A5 } = v.lampiran;
  const passiveIndex = A4.passiveIndexOpen === null ? "unavailable" : A4.passiveIndexOpen ? "open" : "closed";
  lines.push("## Lampiran A1–A5", "");
  table(lines, ["Gate", "Proposal", "Status", "Evidence"], [
    ["A1", "Negative memory schema expansion", A1.status,
      `Ablation delivered ${fmtPercent(A1.deliveredRate)} (≥80%), confirmed dead ends ${fmtPercent(A1.confirmedDeadEndRate)} (≥25%) or reduction ${fmtPercent(A1.deadEndReduction)} (≥10 pp), solved CI ${fmtCi(A1.solvedCi)} (lower >−5 pp), stale drop ${fmtPercent(v.veto.staleHarmDrop)} (≤0)`],
    ["A2", "Presentation renderer experiment", A2.status,
      `Control cost rise ${fmtPercent(A2.controlCostRise)} (≥15% with payload attribution), note token share ${fmtPercent(A2.noteInputShare)} (>2%), cache drop ${fmtPercent(A2.cacheDrop)} (≥5 pp). Candidate input reduction ${fmtPercent(A2.inputTokenReduction)} (≥20%), solved Δ ${fmtPercent(A2.solvedDelta)} (>−5 pp), accepted ${yesNo(A2.accepted)}`],
    ["A3", "Product-side promotion spike", A3.status,
      `Organic harm ${fmtPercent(A3.organicHarmRate)} (≥15%) or false promotions ${fmtInt(A3.falsePromotions)} (≥1). Candidate ${fmtInt(A3.candidateFalsePromotions)} false promotions (0) across ${fmtInt(A3.candidateNegatives)} negatives (≥60), recall ${fmtPercent(A3.candidateRecall)} (≥90%), accepted ${yesNo(A3.candidatePassed)}`],
    ["A4", "TypeScript stale-quarantine spike", A4.status,
      `Stale solved drop ${fmtPercent(v.veto.staleHarmDrop)} (≥10 pp), 95% CI ${fmtCi(A4.staleHarmCi)} (lower >0), or stale cost ratio ${fmtFloat(A4.staleCostRatio)}, 90% CI ${fmtCi(A4.staleCostCi)} (lower >1.10). Passive index ${passiveIndex} (cost ratio <1.10 and demonstrated pull bottleneck)`],
    ["A5", "Split rockyd main.rs", A5.status, "Code-health proposal requires ≥2 independent Rust changes blocked by the same boundary."],
  ]);
}

/**
 * Render the markdown evaluation report from scored metrics, provenance, and verdict.
 * @param {{
 *   label: string,
 *   provenance?: any,
 *   metrics: Record<string, any> | readonly any[],
 *   manifest: any,
 *   verdict: ReturnType<typeof verdict> | ReturnType<typeof evaluateV5Verdict>,
 *   mode?: "legacy" | "v5",
 *   seed: number,
 *   resamples: number,
 *   level: number,
 *   ownerCheck?: any,
 * }} data
 * @returns {string}
 */
export function renderReport({
  label,
  provenance,
  metrics,
  manifest,
  verdict: v,
  mode = reportMode(undefined, provenance, label),
  seed,
  resamples,
  level,
  ownerCheck,
}) {
  const allRuns = normalizeMetricsEntries(metrics);
  const kindMap = buildKindLookup(manifest);
  const smokeRuns = allRuns.filter((run) => taskKindFor(run.taskId, kindMap, run.kind) === "smoke");
  const analysedRuns = allRuns.filter((run) => taskKindFor(run.taskId, kindMap, run.kind) !== "smoke");
  const arms = orderedArms(analysedRuns);

  const lines = [];
  lines.push(`# Attempt Memory Eval Report — ${label}`);
  lines.push("");

  // 1. Provenance
  lines.push("## Provenance");
  lines.push("");
  const prov = provenance && typeof provenance === "object" ? provenance : {};
  const taskSet = typeof prov.set === "string" && prov.set.length > 0 ? prov.set : "v1";
  const provider = prov.provider ?? (mode === "v5" ? "n/a" : "claude-code");
  const legacyClaude = provider === "claude-code" ? prov : {};
  const flags = prov.flags ?? legacyClaude.claudeFlags;
  const hashes = prov.instructionsSha256 ?? legacyClaude.claudeMdSha256;
  const instructionHashes = hashes && typeof hashes === "object"
    ? Object.entries(hashes)
      .map(([arm, hash]) => `${arm}=\`${hash}\``)
      .join(", ")
    : "n/a";
  const provenanceRows = [
    ["Label", label],
    ["Started at", prov.startedAt ?? "n/a"],
    ["Completed at", prov.completedAt ?? "n/a"],
    ["Provider", provider],
    ["Lanes", Array.isArray(prov.lanes) ? prov.lanes.join(", ") : "n/a"],
    ["Model", prov.model ?? "n/a"],
    ["CLI version", prov.cliVersion ?? legacyClaude.claudeVersion ?? "n/a"],
    ["CLI flags", Array.isArray(flags) ? `\`${flags.join(" ")}\`` : "n/a"],
    ["Before commit", prov.beforeSha ? `\`${prov.beforeSha}\` (${prov.beforeRef ?? "n/a"})` : "n/a"],
    ["After commit", prov.afterSha ? `\`${prov.afterSha}\` (${prov.afterRef ?? "n/a"})` : "n/a"],
    ["Evaluator commit", prov.evaluatorCommit ? `\`${prov.evaluatorCommit}\`` : "n/a"],
    ["Task set", taskSet],
    ["Task set sha256", prov.taskSetSha256 ? `\`${prov.taskSetSha256}\`` : "n/a"],
    ["Instructions sha256", instructionHashes],
    ["Seed", prov.seed !== undefined ? String(prov.seed) : "n/a"],
    ["Blocks (k)", prov.k !== undefined ? String(prov.k) : "n/a"],
    ["Concurrency", prov.concurrency !== undefined ? String(prov.concurrency) : "n/a"],
    ["Auth mode", prov.auth ?? "n/a"],
    ["Tasks scheduled", Array.isArray(prov.taskIds) ? prov.taskIds.join(", ") : "n/a"],
    ["Scheduled runs", prov.scheduledRuns !== undefined ? String(prov.scheduledRuns) : "n/a"],
    ["Bootstrap", `${resamples} resamples, ${(level * 100).toFixed(0)}% two-stage CI (seed ${seed})`],
  ];
  if (mode === "v5") {
    for (const [field, value] of [
      ["Rocky commit", prov.rockyCommit ?? prov.afterSha], ["Holdout sha256", prov.holdoutSha256 ?? prov.expectedHoldoutSha256],
      ["Manifest sha256", prov.manifestSha256], ["Owner home mode", prov.ownerHomeMode],
      ["Pricing table version", prov.pricingTableVersion], ["Disposable environment digest", prov.disposableEnvDigest],
    ]) provenanceRows.push([field, value ?? "n/a"]);
  }
  lines.push("| Field | Value |");
  lines.push("|---|---|");
  for (const [field, value] of provenanceRows) {
    lines.push(`| ${escapeCell(field)} | ${escapeCell(value)} |`);
  }
  lines.push("");

  if (mode === "v5") {
    if (smokeRuns.length > 0) lines.push(`${smokeRuns.length} SMOKE run(s) omitted.`, "");
    lines.push("Placebo matches store record count and neutral-donor `noteBytes` (±15%) with zero target-error notes. The memory − placebo comparison includes target-error lane-1 note delivery overhead.", "");
    renderV5Sections(lines, classifyV5Runs(analysedRuns, manifest?.tasks), v);
    return lines.join("\n");
  }

  // 2. Excluded runs per arm
  lines.push("## Excluded Runs");
  lines.push("");
  if (smokeRuns.length > 0) {
    lines.push(
      `Note: ${smokeRuns.length} SMOKE run(s) present in metrics.json were omitted because SMOKE is never analysed.`,
    );
    lines.push("");
  }
  lines.push("| Arm | Total runs | Valid runs | Excluded runs | Reasons |");
  lines.push("|---|---:|---:|---:|---|");
  for (const arm of arms) {
    const armRuns = analysedRuns.filter((run) => run.arm === arm);
    const invalidRuns = armRuns.filter((run) => run.invalid !== null && run.invalid !== undefined);
    const reasonCounts = new Map();
    for (const run of invalidRuns) {
      const key = String(run.invalid);
      reasonCounts.set(key, (reasonCounts.get(key) ?? 0) + 1);
    }
    const reasonText = reasonCounts.size > 0
      ? Array.from(reasonCounts.entries())
        .sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0))
        .map(([reason, count]) => `${reason}=${count}`)
        .join(", ")
      : "none";
    lines.push(
      `| ${escapeCell(arm)} | ${armRuns.length} | ${armRuns.length - invalidRuns.length} | ${invalidRuns.length} | ${escapeCell(reasonText)} |`,
    );
  }
  lines.push("");

  // 3. Leak results
  lines.push("## Leak Results");
  lines.push("");
  lines.push("| Arm | Leaking runs | Arm valid |");
  lines.push("|---|---:|---|");
  for (const arm of arms) {
    const count = v.leaks.byArm[arm] ?? 0;
    const valid = v.armValid[arm] ? "valid" : "invalid";
    lines.push(`| ${escapeCell(arm)} | ${count} | ${valid} |`);
  }
  lines.push("");
  if (v.leaks.runs.length > 0) {
    lines.push("Leaking runs:");
    for (const item of v.leaks.runs) {
      lines.push(`- \`${item.runId ?? "unknown"}\` (${item.taskId ?? "unknown"} / ${item.arm ?? "unknown"}): ${item.reasons.join(", ")}`);
    }
    lines.push("");
  }
  if (ownerCheck && typeof ownerCheck === "object") {
    lines.push(
      `- Owner check: leak=${ownerCheck.leak === true ? "true" : "false"}, appendedUnderEvalRoot=${ownerCheck.appendedUnderEvalRoot ?? 0}, settingsChanged=${Array.isArray(ownerCheck.settingsChanged) ? ownerCheck.settingsChanged.length : 0}.`,
    );
  } else {
    lines.push("- Owner check: not attached to batch (default: no owner leak).");
  }
  if (v.halted) {
    const haltRunSuffix = v.halted.runId ? ` (runId=${v.halted.runId})` : "";
    lines.push(`- Batch halted: reason=${v.halted.reason ?? "halted"}${haltRunSuffix}.`);
  }
  if (v.batchIncomplete) {
    const parts = [];
    if (!v.completeness?.completedAt) {
      parts.push("missing completedAt");
    }
    if (
      typeof v.completeness?.scheduledRuns === "number"
      && v.completeness.recordedRuns < v.completeness.scheduledRuns
    ) {
      parts.push(`${v.completeness.recordedRuns}/${v.completeness.scheduledRuns} metric rows`);
    }
    if (v.completeness?.incomplete) {
      const inc = v.completeness.incomplete;
      parts.push(
        `malformed=${inc.malformed ?? 0}, publishFailed=${inc.publishFailed ?? 0}, missing=${inc.missing ?? 0}`,
      );
    }
    const detail = parts.length > 0 ? ` (${parts.join("; ")})` : "";
    lines.push(`- Batch incomplete${detail}.`);
  }
  lines.push(`- Overall batch validity: **${v.batchValid ? "valid" : "invalid"}**.`);
  lines.push("");

  // 4. Positive control (not_delivered)
  lines.push("## Positive Control");
  lines.push("");
  lines.push(`Positive-control source: ${POSITIVE_CONTROL_SOURCE}.`);
  lines.push("");
  const nd = v.notDelivered;
  const ndRateText = nd.rate === null
    ? "n/a (0 after trap runs)"
    : `${nd.count}/${nd.total} (${fmtPercent(nd.rate)})`;
  const ndValidText = nd.validTotal > 0
    ? `${nd.validCount}/${nd.validTotal} (${fmtPercent(nd.validRate)})`
    : "n/a (0 valid after trap runs)";
  const ndPassText = nd.rate === null
    ? "n/a"
    : (nd.count * 5 > nd.total ? "FAIL (> 20% threshold; batch invalid)" : "PASS (<= 20% threshold)");
  lines.push(
    `- \`not_delivered\` over all \`after\` trap runs (governs batch validity; includes ${nd.invalidTotal} invalid run(s), ${nd.invalidCount} undelivered): ${ndRateText}`,
  );
  lines.push(
    `- \`not_delivered\` over valid \`after\` trap runs only (metric-eligible subset): ${ndValidText}`,
  );
  lines.push(`- Positive-control status: ${ndPassText}`);
  lines.push("");

  // 5. Per-task x arm table
  lines.push("## Per-Task Metrics");
  lines.push("");
  const taskIds = sortTaskIds(
    Array.from(new Set(analysedRuns.map((run) => run.taskId).filter((id) => typeof id === "string"))),
    manifest,
  );
  if (taskIds.length === 0) {
    lines.push("No non-smoke tasks present in this batch.");
    lines.push("");
  } else {
    const repeatMeans = perTaskMeans(analysedRuns, "repeatFailures");
    const solvedMeans = perTaskMeans(analysedRuns, "solved");
    const noteBytesMeans = perTaskMeans(analysedRuns, "noteBytes");

    lines.push(
      "| Task | Kind | Arm | Mean repeatFailures | no_attempt | Mean solved | Median turnsToPass | Median wallMs | Mean noteBytes |",
    );
    lines.push("|---|---|---|---:|---:|---:|---:|---:|---:|");

    for (const taskId of taskIds) {
      const taskRuns = analysedRuns.filter((run) => run.taskId === taskId);
      const kind = taskKindFor(taskId, kindMap, taskRuns[0]?.kind);
      for (const arm of arms) {
        const cellRuns = taskRuns.filter((run) => run.arm === arm);
        if (cellRuns.length === 0) continue;
        const validCell = cellRuns.filter((run) => run.invalid === null || run.invalid === undefined);

        const repeatMean = repeatMeans.get(taskId)?.get(arm);
        const noAttemptCount = repeatMeans.counts.get(taskId)?.get(arm)?.noAttempt ?? 0;
        const solvedMean = solvedMeans.get(taskId)?.get(arm);
        const noteBytesMean = noteBytesMeans.get(taskId)?.get(arm);

        const turnsToPassVals = validCell
          .map((run) => run.turnsToPass)
          .filter((val) => typeof val === "number" && Number.isFinite(val));
        const wallMsVals = validCell
          .map((run) => run.wallMs)
          .filter((val) => typeof val === "number" && Number.isFinite(val));

        lines.push(
          `| ${escapeCell(taskId)} | ${escapeCell(kind)} | ${escapeCell(arm)} | ${fmtFloat(repeatMean, 3)} | ${noAttemptCount} | ${fmtFloat(solvedMean, 3)} | ${fmtNumberOrHalf(median(turnsToPassVals))} | ${fmtInt(median(wallMsVals))} | ${fmtFloat(noteBytesMean, 1)} |`,
        );
      }
    }
    lines.push("");
  }

  // Descriptive staleRepeat rates
  lines.push("### Stale Tasks (`staleRepeat` Rate, Descriptive Only)");
  lines.push("");
  lines.push("This metric is descriptive only and feeds no claim or veto.");
  lines.push("");
  lines.push("| Arm | staleRepeat rate |");
  lines.push("|---|---:|");
  for (const arm of arms) {
    const rate = v.staleRepeatRate[arm];
    lines.push(`| ${escapeCell(arm)} | ${rate === null || rate === undefined ? "n/a" : fmtFloat(rate, 3)} |`);
  }
  lines.push("");

  // 6. Comparisons
  lines.push("## Comparisons");
  lines.push("");
  if (!v.batchValid) {
    lines.push(
      "Batch is invalid; comparisons below are reported for diagnostic transparency only and support no claim.",
    );
    lines.push("");
  }
  lines.push(
    "Paired per-task trap comparisons on `repeatFailures` (exact two-sided sign-flip test over non-zero differences; two-stage 90% bootstrap CI over all paired trap tasks).",
  );
  lines.push("");
  lines.push("| Comparison | n (eff) | Paired | Mean diff | p | 90% CI | Direction | solvedOk | Trigger | Claimed | Note |");
  lines.push("|---|---:|---:|---:|---:|---|---|---|---|---|---|");
  const comparisonRows = [
    ["afterVsNone (after - none)", v.claims.afterVsNone],
    ["afterVsBefore (after - before)", v.claims.afterVsBefore],
    ["beforeVsNone (before - none)", v.claims.beforeVsNone],
  ];
  for (const [name, c] of comparisonRows) {
    lines.push(
      `| ${escapeCell(name)} | ${c.n} | ${c.nPaired} | ${fmtFloat(c.meanDiff, 3)} | ${fmtFloat(c.p, 4)} | ${fmtCi(c.ci)} | ${escapeCell(c.direction)} | ${c.solvedOk ? "yes" : "no"} | ${c.trigger ? "yes" : "no"} | ${c.authorized ? "yes" : "no"} | ${escapeCell(c.authorizationNote)} |`,
    );
  }
  lines.push("");

  // 7. Veto and verdict
  lines.push("## Veto and Verdict");
  lines.push("");
  lines.push("Pooled over valid control and stale runs (`none` vs `after`):");
  lines.push("");
  lines.push("| Check | Value | Threshold | Triggered |");
  lines.push("|---|---:|---|---|");
  lines.push(
    `| solvedDrop (none - after) | ${fmtFloat(v.veto.solvedDrop, 3)} | >= 0.200 | ${v.veto.solvedVetoed ? "yes" : "no"} |`,
  );
  lines.push(v.veto.medianTurnRise === "unavailable"
    ? "| medianTurnRise (after - none, numTurns) | unavailable | n/a | n/a |"
    : `| medianTurnRise (after - none, numTurns) | ${fmtNumberOrHalf(v.veto.medianTurnRise)} | >= 3 | ${v.veto.turnVetoed ? "yes" : "no"} |`);
  lines.push("");

  let verdictSummary;
  if (!v.batchValid) {
    verdictSummary = v.invalidReason === "batch incomplete"
      ? "Batch incomplete — no veto or claim decision recorded."
      : "Batch invalid — no veto or claim decision recorded.";
  } else if (v.veto.solvedDrop === null && typeof v.veto.medianTurnRise !== "number") {
    verdictSummary = "No control or stale runs present — veto not evaluated.";
  } else if (v.veto.vetoed) {
    verdictSummary = "Vetoed — harm threshold exceeded on pooled control and stale runs.";
  } else {
    verdictSummary = "Not vetoed — harm thresholds not exceeded.";
  }
  const vetoedText = v.batchValid ? String(v.veto.vetoed) : `not decided (${v.invalidReason ?? "batch invalid"})`;
  lines.push(`- **Batch valid:** ${v.batchValid}`);
  lines.push(`- **Vetoed:** ${vetoedText}`);
  lines.push(`- **Verdict:** ${verdictSummary}`);
  lines.push("");

  // 8. Run-boundary rule
  lines.push("## Run-Boundary Rule");
  lines.push("");
  lines.push(RUN_BOUNDARY_RULE);
  lines.push("");
  renderLegacyDescriptive(lines, analysedRuns);

  return `${lines.join("\n")}`;
}

function loadV5Metrics(metrics, outDir) {
  const runsDir = join(outDir, "runs");
  if (!lstatSync(runsDir, { throwIfNoEntry: false })?.isDirectory()) return metrics;
  function withSavedIntegrity(run, key) {
    if (!run || typeof run !== "object" || Array.isArray(run) || run.integrity || run.invalid != null) return run;
    const runId = run.runId || key;
    if (typeof runId !== "string" || !/^[\w-]+$/.test(runId)) return run;
    const dir = join(runsDir, runId);
    if (!lstatSync(dir, { throwIfNoEntry: false })?.isDirectory()) return run;
    const path = join(dir, "run.json");
    if (!lstatSync(path, { throwIfNoEntry: false })?.isFile()) return run;
    try {
      const saved = JSON.parse(readFileSync(path, "utf8"));
      if (saved?.runId === runId && saved.taskId === run.taskId && saved.arm === run.arm && saved.block === run.block) {
        return { ...run, integrity: saved.accept?.integrity, timedOut: saved.timedOut };
      }
    } catch {
      // The v5 validity check reports missing integrity when the saved record cannot be read.
    }
    return run;
  }
  if (Array.isArray(metrics)) return metrics.map((run) => withSavedIntegrity(run));
  if (!metrics || typeof metrics !== "object") return metrics;
  return Object.fromEntries(Object.entries(metrics).map(([key, run]) => [key, withSavedIntegrity(run, key)]));
}

/**
 * Load batch outputs from `outDir`, compute verdict, render markdown, and
 * optionally write to `dest`.
 * @param {string} outDir
 * @param {{
 *   label: string,
 *   dest?: string,
 *   mode?: "legacy" | "v5",
 *   tasksDir?: string,
 *   manifest?: any,
 *   seed?: number,
 *   resamples?: number,
 *   level?: number,
 * }} options
 */
export function generateReport(outDir, options) {
  const resolvedOut = resolve(outDir);
  const metricsPath = join(resolvedOut, "metrics.json");
  if (!existsSync(metricsPath)) {
    throw createExitError(`metrics.json not found in ${resolvedOut}`, 2);
  }
  const batchPath = join(resolvedOut, "batch.json");
  if (!existsSync(batchPath)) {
    throw createExitError(`batch.json not found in ${resolvedOut}`, 2);
  }
  const rawMetrics = JSON.parse(readFileSync(metricsPath, "utf8"));
  const provenance = JSON.parse(readFileSync(batchPath, "utf8"));
  if (!provenance || typeof provenance !== "object" || Array.isArray(provenance)) {
    throw createExitError(`batch.json in ${resolvedOut} must be a JSON object`, 2);
  }
  const mode = reportMode(options.mode, provenance, options.label);
  const { manifest, scheduledTasks } = loadBatchCatalog(provenance, options);
  if (scheduledTasks && normalizeMetricsEntries(rawMetrics).some(({ taskId }) =>
    typeof taskId === "string" && !scheduledTasks.has(taskId))) {
    throw createExitError("Metrics contain a task ID outside the scheduled tasks in batch.json", 2);
  }
  const metrics = mode === "v5" ? loadV5Metrics(rawMetrics, resolvedOut) : rawMetrics;

  const preregistered = isPreregisteredLabel(options.label);
  if (preregistered) {
    if (options.seed !== undefined) {
      throw createExitError(`--seed override is not allowed for preregistered label "${options.label}"`, 2);
    }
    if (options.resamples !== undefined) {
      throw createExitError(`--resamples override is not allowed for preregistered label "${options.label}"`, 2);
    }
    if (typeof provenance.seed !== "number" || !Number.isFinite(provenance.seed)) {
      throw createExitError(`batch.json in ${resolvedOut} must contain a finite numeric seed for "${options.label}"`, 2);
    }
    if (typeof provenance.completedAt !== "string" || provenance.completedAt.trim().length === 0) {
      throw createExitError(
        `batch.json in ${resolvedOut} is missing completedAt (runner did not finish normally); refusing to report "${options.label}"`,
        2,
      );
    }
  }

  if (mode === "v5" && (options.seed !== undefined || options.resamples !== undefined || options.level !== undefined)) {
    throw createExitError("v5 reports use the batch seed and the fixed 10,000-resample 95% bootstrap");
  }
  const seed = preregistered
    ? provenance.seed
    : (typeof options.seed === "number"
      ? options.seed
      : (typeof provenance.seed === "number" && Number.isFinite(provenance.seed)
        ? provenance.seed
        : DEFAULT_SEED));
  const resamples = preregistered
    ? DEFAULT_BOOTSTRAP_RESAMPLES
    : (options.resamples ?? DEFAULT_BOOTSTRAP_RESAMPLES);
  const level = mode === "v5" ? 0.95 : (options.level ?? DEFAULT_BOOTSTRAP_LEVEL);
  const ownerCheck = provenance.ownerCheck ?? null;

  const v = mode === "v5" ? evaluateV5Verdict(metrics, { ...provenance, label: options.label, seed }, manifest.tasks) : verdict({
    runs: metrics,
    tasks: manifest.tasks,
    provenance,
    label: options.label,
    ownerCheck,
    seed,
    resamples,
    level,
  });

  const markdown = renderReport({
    label: options.label,
    provenance,
    metrics,
    manifest,
    verdict: v,
    mode,
    seed,
    resamples,
    level,
    ownerCheck,
  });

  let destPath = null;
  if (typeof options.dest === "string" && options.dest.length > 0) {
    destPath = resolve(options.dest);
    writeTextAtomic(destPath, markdown);
  }

  return { markdown, verdict: v, destPath };
}

function usageError(message) {
  process.stderr.write(`Error: ${message}\n`);
  process.stderr.write(`${USAGE}\n`);
  process.exit(2);
}

function parseIntArg(flag, value) {
  if (!/^-?\d+$/.test(value)) {
    usageError(`${flag} requires an integer, got: ${value}`);
  }
  const parsed = Number.parseInt(value, 10);
  if (!Number.isSafeInteger(parsed)) {
    usageError(`${flag} integer out of range: ${value}`);
  }
  return parsed;
}

function parseArgs(argv) {
  const opts = {
    help: false,
    out: undefined,
    label: undefined,
    dest: undefined,
    mode: undefined,
    tasksDir: undefined,
    seed: undefined,
    resamples: undefined,
  };
  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "-h" || arg === "--help") {
      opts.help = true;
      return opts;
    }
    const takeValue = (name) => {
      const next = argv[i + 1];
      if (next === undefined || next.startsWith("--")) {
        usageError(`${name} requires a value`);
      }
      i += 1;
      return next;
    };
    if (arg === "--out") {
      opts.out = takeValue("--out");
    } else if (arg === "--label") {
      opts.label = takeValue("--label");
    } else if (arg === "--dest") {
      opts.dest = takeValue("--dest");
    } else if (arg === "--mode") {
      opts.mode = takeValue("--mode");
    } else if (arg === "--tasks-dir") {
      opts.tasksDir = takeValue("--tasks-dir");
    } else if (arg === "--seed") {
      opts.seed = parseIntArg("--seed", takeValue("--seed"));
    } else if (arg === "--resamples") {
      opts.resamples = parseIntArg("--resamples", takeValue("--resamples"));
      if (opts.resamples < 1) {
        usageError("--resamples must be >= 1");
      }
    } else {
      usageError(`Unknown option: ${arg}`);
    }
  }
  return opts;
}

function main() {
  const opts = parseArgs(process.argv.slice(2));
  if (opts.help) {
    process.stdout.write(`${USAGE}\n`);
    return;
  }
  if (!opts.out) usageError("--out <dir> is required");
  if (!opts.label) usageError("--label <label> is required");
  if (!opts.dest) usageError("--dest <md path> is required");

  if (isPreregisteredLabel(opts.label)) {
    if (opts.seed !== undefined) {
      usageError(`--seed override is not allowed for preregistered label "${opts.label}"`);
    }
    if (opts.resamples !== undefined) {
      usageError(`--resamples override is not allowed for preregistered label "${opts.label}"`);
    }
  }

  let result;
  try {
    result = generateReport(opts.out, {
      label: opts.label,
      dest: opts.dest,
      mode: opts.mode,
      tasksDir: opts.tasksDir,
      seed: opts.seed,
      resamples: opts.resamples,
    });
  } catch (err) {
    if (err && typeof err === "object" && /** @type {any} */ (err).exitCode === 2) {
      usageError(err.message);
    }
    throw err;
  }
  const { destPath, verdict: v } = result;
  const vetoedSummary = v.batchValid ? String(v.veto.vetoed) : "not-decided";
  process.stdout.write(
    `wrote ${destPath} (batchValid=${v.batchValid} vetoed=${vetoedSummary})\n`,
  );
}

export function isMainModule(
  argv1 = process.argv[1],
  metaUrl = import.meta.url,
  realpath = realpathSync.native,
) {
  if (!argv1) return false;
  try {
    return realpath(resolve(argv1)) === realpath(fileURLToPath(metaUrl));
  } catch {
    return false;
  }
}

if (isMainModule()) {
  main();
}
