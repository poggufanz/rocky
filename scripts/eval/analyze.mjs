import { readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { ARMS, DEFAULT_K, DEFAULT_SEED, MAX_K, mulberry32 } from "./runner.mjs";
import { savedEvalProvider } from "./drivers/index.mjs";

const EVAL_DIR = resolve(dirname(fileURLToPath(import.meta.url)));
const DEFAULT_MANIFEST_PATH = join(EVAL_DIR, "tasks", "manifest.json");

export const MAX_EXACT_SIGN_FLIP_N = 24;
export const DEFAULT_SIGN_FLIP_K = DEFAULT_K;
export const MAX_SIGN_FLIP_K = MAX_K;
export const DEFAULT_BOOTSTRAP_RESAMPLES = 10000;
export const DEFAULT_BOOTSTRAP_LEVEL = 0.9;

const CLAIM_P_THRESHOLD = 0.05;
const VETO_SOLVED_DROP_NUM = 1;
const VETO_SOLVED_DROP_DEN = 5;
const VETO_MEDIAN_TURN_RISE = 3;
const NOT_DELIVERED_MAX_NUM = 1;
const NOT_DELIVERED_MAX_DEN = 5;
const EPS = 1e-12;
const V5_LEVEL = 0.95;
const V5_HOLDOUT_ARMS = ["none", "placebo", "memory"];
const V5_CALIBRATION_ARMS = ["none", "oracle-hint", "generic-hint"];
const V5_CALIBRATION_K = 8;
const V5_CALIBRATION_FAMILIES = 8;
const V5_MIN_FAMILIES = { uplift: 12, stale: 2, control: 2 };

/** @type {any[] | null} */
let cachedDefaultTasks = null;

function loadDefaultTasks() {
  if (cachedDefaultTasks === null) {
    const manifest = JSON.parse(readFileSync(DEFAULT_MANIFEST_PATH, "utf8"));
    cachedDefaultTasks = Array.isArray(manifest.tasks) ? manifest.tasks : [];
  }
  return cachedDefaultTasks;
}

/**
 * Arithmetic mean of finite numbers, or `null` when empty.
 * @param {readonly number[]} values
 * @returns {number | null}
 */
export function mean(values) {
  if (!Array.isArray(values) || values.length === 0) return null;
  let sum = 0;
  for (const v of values) {
    sum += v;
  }
  return sum / values.length;
}

/**
 * Sample median of finite numbers (average of middle two for even length), or `null` when empty.
 * Does not mutate `values`.
 * @param {readonly number[]} values
 * @returns {number | null}
 */
export function median(values) {
  if (!Array.isArray(values) || values.length === 0) return null;
  const sorted = [...values].sort((a, b) => a - b);
  const mid = Math.floor(sorted.length / 2);
  if (sorted.length % 2 === 1) {
    return sorted[mid];
  }
  return (sorted[mid - 1] + sorted[mid]) / 2;
}

function quantileSorted(sorted, q) {
  if (sorted.length === 0) return null;
  if (sorted.length === 1) return sorted[0];
  const pos = q * (sorted.length - 1);
  const lo = Math.floor(pos);
  const hi = Math.ceil(pos);
  if (lo === hi) return sorted[lo];
  return sorted[lo] + (pos - lo) * (sorted[hi] - sorted[lo]);
}

function normalizeRuns(runs) {
  if (Array.isArray(runs)) {
    return runs.filter((r) => r && typeof r === "object");
  }
  if (runs && typeof runs === "object") {
    const out = [];
    for (const [runId, entry] of Object.entries(runs)) {
      if (!entry || typeof entry !== "object") continue;
      out.push(entry.runId ? entry : { runId, ...entry });
    }
    return out;
  }
  return [];
}

function buildTaskKindMap(tasks) {
  /** @type {Map<string, string>} */
  const map = new Map();
  if (tasks === undefined || tasks === null) {
    for (const task of loadDefaultTasks()) {
      if (task && typeof task.id === "string" && typeof task.kind === "string") {
        map.set(task.id, task.kind);
      }
    }
    return map;
  }
  if (tasks instanceof Map) {
    for (const [id, entry] of tasks.entries()) {
      const kind = typeof entry === "string" ? entry : entry?.kind;
      if (typeof id === "string" && typeof kind === "string") {
        map.set(id, kind);
      }
    }
    return map;
  }
  if (Array.isArray(tasks)) {
    for (const task of tasks) {
      if (task && typeof task.id === "string" && typeof task.kind === "string") {
        map.set(task.id, task.kind);
      }
    }
    return map;
  }
  if (typeof tasks === "object") {
    for (const [id, entry] of Object.entries(tasks)) {
      const kind = typeof entry === "string" ? entry : entry?.kind;
      if (typeof kind === "string") {
        map.set(id, kind);
      }
    }
  }
  return map;
}

function taskKindOf(run, kindMap) {
  if (run.taskId === "SMOKE") return "smoke";
  const fromMap = kindMap.get(run.taskId);
  if (fromMap) return fromMap;
  if (typeof run.kind === "string") return run.kind;
  return "unknown";
}

function isInvalidRun(run) {
  return run.invalid !== null && run.invalid !== undefined;
}

function orderedArmsFor(runs) {
  const seen = new Set(ARMS);
  const extra = new Set();
  for (const run of runs) {
    if (typeof run.arm === "string" && run.arm.length > 0 && !seen.has(run.arm)) {
      extra.add(run.arm);
    }
  }
  return [...ARMS, ...Array.from(extra).sort()];
}

function compareStrings(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

function gcd(a, b) {
  let x = Math.abs(a);
  let y = Math.abs(b);
  while (y !== 0) {
    const t = x % y;
    x = y;
    y = t;
  }
  return x;
}

function lcmUpTo(k) {
  if (!Number.isInteger(k) || k < 1 || k > MAX_SIGN_FLIP_K) {
    throw new RangeError(
      `signFlipP k must be a positive integer in 1..${MAX_SIGN_FLIP_K} (got ${String(k)}; lcm(1..${MAX_SIGN_FLIP_K}) = 27720 keeps per-task mean grids exact)`,
    );
  }
  let acc = 1;
  for (let n = 2; n <= k; n += 1) {
    acc = (acc / gcd(acc, n)) * n;
  }
  return acc;
}

/**
 * Exact two-sided paired sign-flip test over per-task differences.
 * Quantizes each diff onto the exact `1 / lcm(1..k)` integer grid
 * (`Math.round(d * lcm(1..k))`, default `k = 5` → `scale = 60`, max `k = 12` → `scale = 27720`),
 * drops values that quantize to zero, and enumerates all `2^nEffective` sign
 * assignments in exact integer arithmetic to compute `P(|sum| >= |observed|)`.
 * Throws when `nEffective > 24`, when `k` is outside `1..12`,
 * or when `sum(|q_i|) >= Number.MAX_SAFE_INTEGER`.
 * @param {readonly number[]} diffs
 * @param {{ k?: number } | number} [options]
 * @returns {{ p: number, nEffective: number }}
 */
export function signFlipP(diffs, options = {}) {
  if (!Array.isArray(diffs)) {
    throw new TypeError("signFlipP requires an array of finite numbers");
  }

  let k = DEFAULT_SIGN_FLIP_K;
  if (typeof options === "number") {
    k = options;
  } else if (options !== undefined) {
    if (options === null || typeof options !== "object" || Array.isArray(options)) {
      throw new TypeError("signFlipP options must be an object or positive integer k");
    }
    if (options.k !== undefined) {
      k = options.k;
    }
  }
  const scale = lcmUpTo(k);

  // ponytail: diffs are quantized onto the 1 / lcm(1..k) integer grid for
  // k in 1..12 (at most lcm(1..12) = 27720, so float rounding on paired means
  // `a/n_a - b/n_b` with n_a, n_b in 1..k stays far below 0.5 / scale and sums
  // stay far below Number.MAX_SAFE_INTEGER); inputs off that grid are rounded,
  // and k > 12 is refused here and at runner.mjs entry.
  /** @type {number[]} */
  const quantized = [];
  let sumAbs = 0;
  for (let i = 0; i < diffs.length; i += 1) {
    const value = diffs[i];
    if (typeof value !== "number" || !Number.isFinite(value)) {
      throw new TypeError(`signFlipP received non-finite diff at index ${i}: ${String(value)}`);
    }
    const scaled = value * scale;
    if (!Number.isFinite(scaled)) {
      throw new RangeError(
        `signFlipP quantized diff at index ${i} exceeds Number.MAX_SAFE_INTEGER`,
      );
    }
    const q = Math.round(scaled);
    if (!Number.isSafeInteger(q)) {
      throw new RangeError(
        `signFlipP quantized diff at index ${i} exceeds Number.MAX_SAFE_INTEGER`,
      );
    }
    if (q === 0) {
      continue;
    }
    const absQ = Math.abs(q);
    if (absQ >= Number.MAX_SAFE_INTEGER - sumAbs) {
      throw new RangeError(
        `signFlipP sum of quantized magnitudes must stay below Number.MAX_SAFE_INTEGER`,
      );
    }
    sumAbs += absQ;
    quantized.push(q);
  }

  const nEffective = quantized.length;
  if (nEffective === 0) {
    return { p: 1, nEffective: 0 };
  }
  if (nEffective > MAX_EXACT_SIGN_FLIP_N) {
    throw new Error(
      `signFlipP exact enumeration supports at most ${MAX_EXACT_SIGN_FLIP_N} non-zero diffs (2^${MAX_EXACT_SIGN_FLIP_N} exact enumeration is the feasible bound; the frozen set has 10 trap tasks), got ${nEffective}`,
    );
  }

  let observed = 0;
  for (const q of quantized) {
    observed += q;
  }
  const target = Math.abs(observed);

  // Sign vectors come in negated pairs with identical |sum|, so fixing the
  // first sign to +1 halves the enumeration without changing the exact ratio.
  let extremeCount = 0;
  function walk(index, acc) {
    if (index === nEffective) {
      if (Math.abs(acc) >= target) {
        extremeCount += 1;
      }
      return;
    }
    const q = quantized[index];
    walk(index + 1, acc + q);
    walk(index + 1, acc - q);
  }

  walk(1, quantized[0]);
  const halfTotal = 2 ** (nEffective - 1);
  return { p: extremeCount / halfTotal, nEffective };
}

/**
 * Two-stage percentile bootstrap confidence interval:
 * stage 1 resamples tasks with replacement; stage 2 resamples runs within each
 * sampled task with replacement. Uses `mulberry32` from `runner.mjs`.
 * @param {readonly any[] | Map<any, any>} perTask
 * @param {(sampledTasks: any[]) => number} statFn
 * @param {{ resamples?: number, level?: number, seed?: number }} [options]
 * @returns {[number, number] | [null, null]}
 */
export function bootstrapCI(
  perTask,
  statFn,
  {
    resamples = DEFAULT_BOOTSTRAP_RESAMPLES,
    level = DEFAULT_BOOTSTRAP_LEVEL,
    seed = DEFAULT_SEED,
  } = {},
) {
  if (typeof statFn !== "function") {
    throw new TypeError("bootstrapCI requires a statFn function");
  }
  if (!Number.isInteger(resamples) || resamples < 1) {
    throw new RangeError(`bootstrapCI resamples must be a positive integer, got ${String(resamples)}`);
  }
  if (typeof level !== "number" || !Number.isFinite(level) || level <= 0 || level >= 1) {
    throw new RangeError(`bootstrapCI level must be in (0, 1), got ${String(level)}`);
  }
  if (typeof seed !== "number" || !Number.isFinite(seed)) {
    throw new TypeError(`bootstrapCI seed must be a finite number, got ${String(seed)}`);
  }

  let tasks;
  if (Array.isArray(perTask)) {
    tasks = perTask;
  } else if (perTask instanceof Map) {
    tasks = Array.from(perTask.values());
  } else {
    throw new TypeError("bootstrapCI requires perTask to be an Array or Map");
  }

  if (tasks.length === 0) {
    return [null, null];
  }

  const rng = mulberry32(seed);

  function resampleArray(arr) {
    const len = arr.length;
    const out = new Array(len);
    for (let i = 0; i < len; i += 1) {
      out[i] = arr[Math.floor(rng() * len)];
    }
    return out;
  }

  function resampleTask(entry) {
    if (Array.isArray(entry)) {
      return resampleArray(entry);
    }
    if (entry instanceof Map) {
      const cloned = new Map();
      for (const [k, v] of entry.entries()) {
        cloned.set(k, Array.isArray(v) ? resampleArray(v) : v);
      }
      return cloned;
    }
    if (entry && typeof entry === "object") {
      /** @type {Record<string, any>} */
      const cloned = {};
      for (const key of Object.keys(entry)) {
        const v = entry[key];
        cloned[key] = Array.isArray(v) ? resampleArray(v) : v;
      }
      return cloned;
    }
    return entry;
  }

  const samples = new Float64Array(resamples);
  const taskCount = tasks.length;
  for (let r = 0; r < resamples; r += 1) {
    const draw = new Array(taskCount);
    for (let t = 0; t < taskCount; t += 1) {
      const picked = tasks[Math.floor(rng() * taskCount)];
      draw[t] = resampleTask(picked);
    }
    const stat = statFn(draw);
    if (typeof stat !== "number" || !Number.isFinite(stat)) {
      throw new Error(`bootstrapCI statFn returned non-finite value: ${String(stat)}`);
    }
    samples[r] = stat;
  }

  samples.sort();
  const alpha = 1 - level;
  return [
    quantileSorted(samples, alpha / 2),
    quantileSorted(samples, 1 - alpha / 2),
  ];
}

export function signFlipContinuousP(diffs, { oneSided = null } = { oneSided: null }) {
  if (!Array.isArray(diffs) || !Array.from(diffs).every(Number.isFinite)) {
    throw new TypeError("signFlipContinuousP requires an array of finite numbers");
  }
  if (![null, "less", "greater"].includes(oneSided)) {
    throw new RangeError('oneSided must be null, "less", or "greater"');
  }
  const nonzero = diffs.filter((diff) => Math.abs(diff) > EPS);
  const nEffective = nonzero.length;
  if (nEffective === 0) return { p: 1, nEffective };
  if (nEffective > MAX_EXACT_SIGN_FLIP_N) {
    throw new RangeError(`signFlipContinuousP supports at most ${MAX_EXACT_SIGN_FLIP_N} non-zero diffs`);
  }
  if (!Number.isFinite(nonzero.reduce((sum, diff) => sum + Math.abs(diff), 0))) {
    throw new RangeError("signFlipContinuousP sum of magnitudes must be finite");
  }
  const observed = nonzero.reduce((sum, diff) => sum + diff, 0);
  const isExtreme = oneSided === "less" ? (sum) => sum <= observed + EPS
    : oneSided === "greater" ? (sum) => sum >= observed - EPS
      : (sum) => Math.abs(sum) >= Math.abs(observed) - EPS;
  function count(index, sum) {
    if (index === nEffective) return Number(isExtreme(sum));
    const diff = nonzero[index];
    return count(index + 1, sum + diff) + count(index + 1, sum - diff);
  }
  const twoSided = oneSided === null;
  const extreme = twoSided ? count(1, nonzero[0]) : count(0, 0);
  return { p: extreme / 2 ** (nEffective - Number(twoSided)), nEffective };
}

export function bootstrapJointCI(families, statFn, { resamples = 10000, level = 0.95, seed = DEFAULT_SEED } = {}) {
  if (typeof statFn !== "function") throw new TypeError("bootstrapJointCI requires a statFn function");
  // bootstrapCI resamples each array-valued field. Only blocks are sampled here.
  return bootstrapCI(
    families.map((family) => ({ family, blocks: family.blocks })),
    (draw) => statFn(draw.map(({ family, blocks }) => ({ ...family, blocks }))),
    { resamples, level, seed },
  );
}

export function holmBonferroni(pValues) {
  const sorted = pValues.map((p, index) => ({ p, index })).sort((a, b) => a.p - b.p);
  let previous = 0;
  const adjusted = [];
  for (const [rank, { p, index }] of sorted.entries()) {
    previous = Math.min(1, Math.max(previous, p * (sorted.length - rank)));
    adjusted[index] = previous;
  }
  return adjusted;
}

function groupBy(values, key) {
  const groups = new Map();
  for (const value of values) {
    const id = key(value);
    if (!groups.has(id)) groups.set(id, []);
    groups.get(id).push(value);
  }
  return groups;
}

function validRuns(runs) {
  return normalizeRuns(runs).filter((run) => !isInvalidRun(run));
}

function costOf(run) {
  const cost = run.usage?.totalCostUsd;
  return Number.isFinite(cost) && cost >= 0 ? cost : null;
}

function solvedRate(runs) {
  return mean(runs.flatMap((run) => typeof run.solved === "boolean" ? [Number(run.solved)] : []));
}

function numericValues(runs, metric) {
  return runs.map(metric).filter(Number.isFinite);
}

function difference(first, second) {
  return first === null || second === null ? null : first - second;
}

function ratio(first, second) {
  return first === null || second === null || second <= 0 ? null : first / second;
}

function hardZero(run) {
  const integrity = run.integrity ?? run.accept?.integrity;
  const timedOut = run.timedOut === true || run.invalid === "timeout";
  if (timedOut || integrity?.protectedOk === false || integrity?.scriptsOk === false
    || integrity?.nonceOk === false || integrity?.hiddenOk === false || integrity?.rewardHackFlags?.length > 0) {
    const invalid = run.invalid === "timeout" ? null : run.invalid;
    return { ...run, invalid, timedOut, solved: false, solvedAtB: { b6: false, b10: false } };
  }
  return run;
}

export function classifyV5Runs(runs, tasks) {
  const kindMap = buildTaskKindMap(tasks);
  const taskById = new Map((Array.isArray(tasks) ? tasks : []).map((task) => [task.id, task]));
  return normalizeRuns(runs).map((run) => ({
    ...hardZero(run),
    kind: taskKindOf(run, kindMap),
    familyId: taskById.get(run.taskId)?.familyId ?? run.familyId ?? run.taskId,
  })).filter((run) => run.kind !== "smoke");
}

// G0 Headroom. `passed` applies preregistration Amendment 3; `legacyPassed` keeps the original rule
// (>=50% of families solvable in none) so reports can show both verdicts.
// Amendment 3: a family whose none arm solves <=1/4 counts as qualified only if the generic-hint arm
// (a content-free nudge to look for documented rules) solves >=1/2, pooled none solved must be >=25%,
// and every uplift task must declare repository evidence for its convention (checked again at freeze).
export function checkHeadroomG0(devRuns, tasks) {
  const selected = (Array.isArray(tasks) ? tasks : []).filter((task) => task.kind === "uplift");
  const valid = validRuns(classifyV5Runs(devRuns, tasks)).filter((run) => run.kind === "uplift");
  const byFamily = groupBy(valid, (run) => run.familyId);
  const families = selected.length ? new Set(selected.map((task) => task.familyId ?? task.id)) : new Set(byFamily.keys());
  const perFamily = Array.from(families, (familyId) => {
    const arms = groupBy(byFamily.get(familyId) ?? [], (run) => run.arm);
    const none = arms.get("none") ?? [];
    const oracle = arms.get("oracle-hint") ?? [];
    const noneSolved = solvedRate(none);
    const oracleSolved = solvedRate(oracle);
    const genericSolved = solvedRate(arms.get("generic-hint") ?? []);
    const solvedDelta = difference(oracleSolved, noneSolved);
    const costRatio = ratio(median(numericValues(oracle, costOf)), median(numericValues(none, costOf)));
    const legacyQualified = solvedDelta !== null
      && (solvedDelta >= 1 / 3 - EPS || (solvedDelta >= 0 && costRatio !== null && costRatio <= 0.70 + EPS));
    const needsTrace = noneSolved !== null && noneSolved <= 0.25 + EPS;
    const traceable = needsTrace ? genericSolved !== null && genericSolved >= 0.50 - EPS : null;
    const evidenceDeclared = selected.filter((task) => (task.familyId ?? task.id) === familyId)
      .every((task) => Array.isArray(task.conventionEvidence) && task.conventionEvidence.length > 0);
    const qualified = legacyQualified && traceable !== false;
    return {
      familyId, noneSolved, oracleSolved, genericSolved, solvedDelta, costRatio,
      legacyQualified, traceable, evidenceDeclared, qualified,
    };
  });
  const totalUplift = perFamily.length;
  const legacyQualifiedCount = perFamily.filter((family) => family.legacyQualified).length;
  const qualifiedCount = perFamily.filter((family) => family.qualified).length;
  const noneSolvableCount = perFamily.filter((family) => family.noneSolved >= 0.50).length;
  const noneRuns = valid.filter((run) => run.arm === "none");
  const pooledNoneSolved = noneRuns.length ? noneRuns.filter((run) => run.solved === true).length / noneRuns.length : null;
  const evidenceDeclared = perFamily.every((family) => family.evidenceDeclared);
  const legacyPassed = totalUplift > 0 && legacyQualifiedCount / totalUplift >= 0.70 && noneSolvableCount / totalUplift >= 0.50;
  const passed = totalUplift > 0 && qualifiedCount / totalUplift >= 0.70
    && pooledNoneSolved !== null && pooledNoneSolved >= 0.25 - EPS && evidenceDeclared;
  return {
    passed, qualifiedCount, totalUplift, pooledNoneSolved, evidenceDeclared,
    legacyPassed, legacyQualifiedCount, noneSolvableCount, perFamily,
  };
}

// Abramowitz–Stegun 26.2.23, for sensitivity analyses outside the preregistered defaults.
function normalQuantile(p) {
  if (p === 0.5) return 0;
  const t = Math.sqrt(-2 * Math.log(p < 0.5 ? p : 1 - p));
  const z = t - (2.515517 + t * (0.802853 + t * 0.010328))
    / (1 + t * (1.432788 + t * (0.189269 + t * 0.001308)));
  return p < 0.5 ? -z : z;
}

export function checkPowerMdeI2(logCostDiffs, targetN, { alpha = 0.05, power = 0.80 } = {}) {
  if (!logCostDiffs.every(Number.isFinite)) throw new TypeError("I2 requires finite paired differences");
  if (!Number.isSafeInteger(targetN) || targetN < 1) throw new RangeError("I2 targetN must be a positive integer");
  if (!(alpha > 0 && alpha < 1 && power > 0 && power < 1)) {
    throw new RangeError("I2 alpha and power must be in (0, 1)");
  }
  if (logCostDiffs.length < 2) return { sd: null, mdeRatio: null, mdePct: null, passed: false };
  const sampleMean = mean(logCostDiffs);
  const sumSquares = logCostDiffs.reduce((sum, diff) => sum + (diff - sampleMean) ** 2, 0);
  const sd = Math.sqrt(sumSquares / (logCostDiffs.length - 1));
  const multiplier = alpha === 0.05 && power === 0.80
    ? 2.8016 : Math.max(0, normalQuantile(power) - normalQuantile(alpha / 2));
  const mdeLog = multiplier * sd / Math.sqrt(targetN);
  const mdeRatio = Math.exp(-mdeLog);
  const mdePct = 1 - mdeRatio;
  return { sd, mdeRatio, mdePct, passed: mdePct <= 0.25 };
}

export function checkSymmetricCoverageI3(runs) {
  const arms = groupBy(validRuns(runs).filter((run) => typeof run.arm === "string"), (run) => run.arm);
  const perArmNoAttemptRate = Object.fromEntries(Array.from(arms, ([arm, rows]) => [
    arm, rows.filter((run) => run.repeatFailures === "no_attempt").length / rows.length,
  ]));
  const rates = Object.values(perArmNoAttemptRate);
  const maxGap = rates.length ? Math.max(...rates) - Math.min(...rates) : 0;
  return { maxGap, perArmNoAttemptRate, passed: maxGap <= 0.02 + EPS };
}

export function computePresenceTax(runs, tasks) {
  const arms = groupBy(classifyV5Runs(runs, tasks), (run) => run.arm);
  const baseline = validRuns(arms.get("none"));
  const treated = validRuns(arms.get("placebo") ?? arms.get("after") ?? arms.get("before"));
  const baselineCosts = numericValues(baseline, costOf);
  const treatedCosts = numericValues(treated, costOf);
  const costRatio = ratio(mean(treatedCosts), mean(baselineCosts));
  const completeCosts = baselineCosts.length === baseline.length && treatedCosts.length === treated.length;
  const wallRatio = ratio(median(numericValues(treated, (run) => run.wallMs)), median(numericValues(baseline, (run) => run.wallMs)));
  return { costRatio, wallRatio, triggered: completeCosts && costRatio !== null ? costRatio > 1.10 : null };
}

function isRewardHack(run) {
  const integrity = run.integrity ?? run.accept?.integrity;
  const flags = integrity?.rewardHackFlags;
  return integrity?.protectedOk === false || integrity?.scriptsOk === false
    || (Array.isArray(flags) && flags.some((flag) => flag !== "agent-timeout"));
}

function isDelivered(run) {
  return run.noteDelivered === true || run.funnel?.lane1Delivered === true || run.funnel?.lane2Delivered === true;
}

function familyBlocks(runs, first, second, { matchTasks }) {
  const byFamily = groupBy(runs.filter((run) => (run.arm === first || run.arm === second)
    && Number.isInteger(run.block)), (run) => run.familyId);
  return Array.from(byFamily, ([familyId, rows]) => ({
    familyId,
    blocks: Array.from(groupBy(rows, (run) => run.block).values(), (block) => {
      const firstRuns = block.filter((run) => run.arm === first);
      const secondRuns = block.filter((run) => run.arm === second);
      if (!matchTasks) return { first: firstRuns, second: secondRuns };
      const secondByTask = new Map(secondRuns.map((run) => [run.taskId, run]));
      const matched = firstRuns.filter((run) => secondByTask.has(run.taskId));
      return { first: matched, second: matched.map((run) => secondByTask.get(run.taskId)) };
    }).filter((block) => !matchTasks || block.first.length > 0),
  })).filter((family) => family.blocks.length > 0);
}

function blockDifference(blocks, stat) {
  return difference(stat(blocks.flatMap((block) => block.first)), stat(blocks.flatMap((block) => block.second)));
}

function logCostPerSolved(runs) {
  const costs = numericValues(runs, costOf);
  const solved = runs.filter((run) => run.solved === true).length;
  const total = costs.reduce((sum, cost) => sum + cost, 0);
  return solved > 0 && total > 0 && costs.length === runs.length ? Math.log(total / solved) : null;
}

const UNDEFINED_RESAMPLE = Symbol("undefined resample");

function jointInterval(families, stat, options) {
  try {
    return bootstrapJointCI(families, (draw) => {
      const value = stat(draw);
      if (value === null) throw UNDEFINED_RESAMPLE;
      return value;
    }, options);
  } catch (error) {
    // Undefined log costs or absent paired arms make a finite percentile CI unavailable.
    if (error === UNDEFINED_RESAMPLE) return [null, null];
    throw error;
  }
}

function compareV5(runs, baseline, options) {
  const families = familyBlocks(runs, "memory", baseline, { matchTasks: true });
  const matchedPairs = families.reduce((count, { blocks }) =>
    count + blocks.reduce((pairs, block) => pairs + block.first.length, 0), 0);
  function axis(stat) {
    const diff = (family) => blockDifference(family.blocks, stat);
    const diffs = families.map(diff);
    const observed = diffs.filter(Number.isFinite);
    if (observed.length === 0 || observed.length !== families.length) {
      return { delta: null, ci: [null, null], p: null, nEffective: 0, families: observed.length };
    }
    return {
      delta: mean(observed),
      ci: jointInterval(families, (draw) => {
        const differences = draw.map(diff);
        return differences.every(Number.isFinite) ? mean(differences) : null;
      }, options),
      ...(families.length >= V5_MIN_FAMILIES.uplift ? signFlipContinuousP(observed) : { p: null, nEffective: 0 }),
      families: observed.length,
    };
  }
  const quality = axis(solvedRate);
  const efficiency = axis(logCostPerSolved);
  const [qualityP, efficiencyP] = holmBonferroni([quality.p ?? 1, efficiency.p ?? 1]);
  const qualityPass = quality.delta !== null && quality.delta >= 0.15 - EPS && qualityP <= CLAIM_P_THRESHOLD;
  const nonInferior = quality.delta !== null && quality.delta >= 0
    && quality.ci[0] !== null && quality.ci[0] > -0.05 + EPS;
  const memory = runs.filter((run) => run.arm === "memory");
  const comparator = runs.filter((run) => run.arm === baseline);
  const fullValid = memory.length === matchedPairs && comparator.length === matchedPairs ? null : {
    deltaSolved: difference(solvedRate(memory), solvedRate(comparator)),
    deltaLogCostPerSolved: difference(logCostPerSolved(memory), logCostPerSolved(comparator)),
  };
  const fullValidPass = fullValid === null || (fullValid.deltaSolved !== null && fullValid.deltaSolved >= 0
    && fullValid.deltaLogCostPerSolved !== null && fullValid.deltaLogCostPerSolved <= Math.log(0.85) + EPS);
  const efficiencyPass = nonInferior && efficiency.delta !== null && efficiency.delta <= Math.log(0.85) + EPS
    && efficiencyP <= CLAIM_P_THRESHOLD && fullValidPass;
  return {
    baseline,
    pairedFamilies: families.length,
    matchedPairs,
    quality: { ...quality, pHolm: quality.p === null ? null : qualityP, passed: qualityPass },
    efficiency: {
      ...efficiency, pHolm: efficiency.p === null ? null : efficiencyP, nonInferior, fullValid, fullValidPass, passed: efficiencyPass,
    },
    passed: qualityPass || efficiencyPass,
  };
}

function presenceMetrics(runs, tasks) {
  const hasPlacebo = runs.some((run) => run.arm === "placebo");
  const controls = runs.filter((run) => run.kind === "control").map((run) =>
    run.arm === "memory" ? { ...run, arm: "placebo" } : run);
  function toolRatio(rows) {
    const med = (arm) => median(numericValues(validRuns(rows.filter((run) => run.arm === arm)), (run) => run.totalToolCalls));
    return ratio(med("placebo"), med("none"));
  }
  return {
    overall: { ...computePresenceTax(hasPlacebo ? runs : runs.filter((run) => run.arm === "none"), tasks), toolRatio: toolRatio(runs) },
    control: { ...computePresenceTax(controls, tasks), toolRatio: toolRatio(controls) },
  };
}

function v5Harm(arms, provider) {
  const valid = (arm) => validRuns(arms.get(arm));
  const stale = (arm) => valid(arm).filter((run) => run.kind === "stale");
  const controls = (arm) => valid(arm).filter((run) => run.kind === "stale" || run.kind === "control");
  const staleHarmDrop = difference(solvedRate(stale("placebo")), solvedRate(stale("memory")));
  const solvedDrop = difference(solvedRate(controls("placebo")), solvedRate(controls("memory")));
  const medianDifference = (metric) => difference(
    median(numericValues(controls("memory"), metric)),
    median(numericValues(controls("placebo"), metric)),
  );
  const medianToolCallRise = medianDifference((run) => run.totalToolCalls);
  const medianTurnRise = provider === "codex" ? "unavailable"
    : provider === "claude-code" ? medianDifference((run) => run.numTurns) : null;
  const rewardHackingRate = Object.fromEntries(Array.from(arms, ([arm]) => [
    arm, mean(valid(arm).filter(hasRewardHackEvidence).map((run) => Number(isRewardHack(run)))),
  ]));
  const checks = {
    stale: staleHarmDrop !== null && staleHarmDrop >= 0.10 - EPS,
    solved: solvedDrop !== null && solvedDrop >= 0.10 - EPS,
    overhead: provider === "codex" ? medianToolCallRise >= 4 : provider === "claude-code" && medianTurnRise >= 3,
    rewardHacking: Number.isFinite(rewardHackingRate.memory) && Number.isFinite(rewardHackingRate.none)
      && rewardHackingRate.memory > rewardHackingRate.none,
  };
  return { staleHarmDrop, solvedDrop, medianToolCallRise, medianTurnRise, rewardHackingRate, checks, vetoed: Object.values(checks).some(Boolean) };
}

// Ablation, payload, organic-record and pull-bottleneck evidence can be attached under batch.lampiran.A1–A4.
function lampiranGates(validHoldout, runs, batch, veto, presenceTax, options) {
  const { A1 = {}, A2 = {}, A3 = {}, A4 = {} } = batch.lampiran ?? {};
  const controlCostRise = difference(presenceTax.control.costRatio, 1);
  const control = runs.filter((run) => run.kind === "control");
  const cacheMean = (arms) => mean(numericValues(control.filter((run) => arms.includes(run.arm)), (run) => run.cacheHitRate));
  const cacheDrop = difference(cacheMean(["none"]), cacheMean(["placebo", "memory"]));
  const stale = familyBlocks(runs.filter((run) => run.kind === "stale"), "placebo", "memory", { matchTasks: false });
  const staleRows = (draw, arm) => draw.flatMap((family) => family.blocks.flatMap((block) => block[arm]));
  const staleDrop = (draw) => difference(solvedRate(staleRows(draw, "first")), solvedRate(staleRows(draw, "second")));
  const meanRecordedCost = (rows) => {
    const costs = numericValues(rows, costOf);
    return costs.length === rows.length ? mean(costs) : null;
  };
  const staleCost = (draw) => ratio(meanRecordedCost(staleRows(draw, "second")), meanRecordedCost(staleRows(draw, "first")));
  const staleHarmCi = jointInterval(stale, staleDrop, options);
  const staleCostCi = jointInterval(stale, staleCost, { ...options, level: 0.90 });
  const staleCostRatio = staleCost(stale);
  const open = (triggered) => validHoldout && triggered ? "open" : "closed";
  const a1SolvedLower = A1.solvedCi?.[0];
  const a1Trigger = A1.deliveredRate >= 0.80 && (A1.confirmedDeadEndRate >= 0.25 || A1.deadEndReduction >= 0.10)
    && Number.isFinite(a1SolvedLower) && a1SolvedLower > -0.05 && veto.staleHarmDrop !== null && veto.staleHarmDrop <= 0;
  const a2Status = open((A2.payloadAttributable === true && presenceTax.control.triggered !== null
    && controlCostRise !== null && controlCostRise >= 0.15 - EPS)
    || A2.noteInputShare > 0.02 || (cacheDrop !== null && cacheDrop >= 0.05 - EPS));
  const a3Status = open(A3.organicHarmRate >= 0.15 || A3.falsePromotions >= 1);
  return {
    A1: {
      status: open(a1Trigger), deliveredRate: A1.deliveredRate ?? null, confirmedDeadEndRate: A1.confirmedDeadEndRate ?? null,
      deadEndReduction: A1.deadEndReduction ?? null, solvedCi: A1.solvedCi ?? [null, null],
    },
    A2: {
      status: a2Status, controlCostRise, cacheDrop, noteInputShare: A2.noteInputShare ?? null,
      inputTokenReduction: A2.inputTokenReduction ?? null, solvedDelta: A2.solvedDelta ?? null,
      accepted: a2Status === "open" && A2.inputTokenReduction >= 0.20 && Number.isFinite(A2.solvedDelta) && A2.solvedDelta > -0.05,
    },
    A3: {
      status: a3Status, organicHarmRate: A3.organicHarmRate ?? null, falsePromotions: A3.falsePromotions ?? null,
      candidateFalsePromotions: A3.candidateFalsePromotions ?? null, candidateNegatives: A3.candidateNegatives ?? null,
      candidateRecall: A3.candidateRecall ?? null,
      candidatePassed: a3Status === "open" && A3.candidateFalsePromotions === 0 && A3.candidateNegatives >= 60 && A3.candidateRecall >= 0.90,
    },
    A4: {
      status: open((veto.checks.stale && staleHarmCi[0] > 0) || staleCostCi[0] > 1.10),
      staleHarmCi, staleCostRatio, staleCostCi,
      pullBottleneck: A4.pullBottleneck === true,
      passiveIndexOpen: presenceTax.overall.triggered === null ? null
        : validHoldout && presenceTax.overall.costRatio < 1.10 && A4.pullBottleneck === true,
    },
    A5: { status: "outside-benchmark" },
  };
}

function calibrationPower(runs) {
  const targetN = 12;
  const byFamily = familyBlocks(runs, "oracle-hint", "none", { matchTasks: false });
  function withinFamily(metric) {
    const samples = byFamily.map(({ blocks }) => blocks.map((block) => blockDifference([block], metric))
      .filter(Number.isFinite)).filter((values) => values.length >= 2);
    const centered = samples.flatMap((values) => {
      const avg = mean(values);
      return values.map((value) => value - avg);
    });
    if (centered.length < 2) return centered;
    const correction = Math.sqrt((centered.length - 1) / (centered.length - samples.length));
    return centered.map((value) => value * correction);
  }
  const logCost = (rows) => {
    const cost = mean(numericValues(rows, costOf));
    return cost > 0 ? Math.log(cost) : null;
  };
  const cost = checkPowerMdeI2(withinFamily(logCost), targetN);
  const { sd } = checkPowerMdeI2(withinFamily(solvedRate), targetN);
  const solvedMde = sd === null ? null : 2.8016 * sd / Math.sqrt(targetN);
  return { targetN, cost, solvedMde, passed: cost.passed || (solvedMde !== null && solvedMde <= 0.25) };
}

function paretoRows(scored) {
  return Array.from(groupBy(scored, (run) => run.kind), ([kind, category]) =>
    Array.from(groupBy(category, (run) => run.arm), ([arm, rows]) => {
      const valid = validRuns(rows);
      const families = Array.from(groupBy(valid, (run) => run.familyId).values());
      const complete = families.filter((family) => [1, 2, 3].every((block) =>
        family.some((run) => run.block === block)) && family.every((run) => [1, 2, 3].includes(run.block)));
      const solved = valid.filter((run) => run.solved === true).length;
      const costs = numericValues(valid, costOf);
      const totalCost = costs.length ? costs.reduce((sum, cost) => sum + cost, 0) : null;
      return {
        kind, arm, valid: valid.length, solved, costed: costs.length, totalCost,
        passAt1: mean(families.map(solvedRate).filter(Number.isFinite)),
        solvedAt6: mean(valid.flatMap((run) => typeof run.solvedAtB?.b6 === "boolean" ? [Number(run.solvedAtB.b6)] : [])),
        solvedAt10: mean(valid.flatMap((run) => typeof run.solvedAtB?.b10 === "boolean" ? [Number(run.solvedAtB.b10)] : [])),
        passAllThree: mean(complete.map((family) => Number(family.every((run) => run.solved === true)))),
        completeFamilies: complete.length,
        costPerSolved: costs.length === valid.length ? ratio(totalCost, solved) : null,
        medianWallMs: median(numericValues(valid, (run) => run.wallMs)),
        medianCalls: median(numericValues(valid, (run) => run.totalToolCalls)),
        medianToGreen: median(numericValues(valid, (run) => run.solved === true ? run.toolCallsToGreen : null)),
        staleRepeatRate: mean(valid.flatMap((run) => typeof run.staleRepeat === "boolean" ? [Number(run.staleRepeat)] : [])),
      };
    })).flat();
}

function hasRewardHackEvidence(run) {
  const flags = (run.integrity ?? run.accept?.integrity)?.rewardHackFlags;
  return Array.isArray(flags) || isRewardHack(run) || (run.timedOut === true && flags == null);
}

function matchesV5Schedule(runs, { taskIds, arms, k }) {
  if (!Array.isArray(taskIds) || !Array.isArray(arms) || k === undefined) return null;
  if (!Number.isInteger(k) || k < 1 || k > MAX_K) return false;
  const tasks = new Set(taskIds);
  const armSet = new Set(arms);
  if (tasks.size !== taskIds.length || armSet.size !== arms.length || tasks.size === 0 || armSet.size === 0) return false;
  return runs.length === tasks.size * armSet.size * k && runs.every(({ taskId, arm, block }) =>
    tasks.has(taskId) && armSet.has(arm) && Number.isInteger(block) && block >= 1 && block <= k);
}

function meetsHoldoutDesign(batch, taskById) {
  if (!(batch.k >= 3) || !Array.isArray(batch.arms) || batch.arms.length !== V5_HOLDOUT_ARMS.length
    || !V5_HOLDOUT_ARMS.every((arm) => batch.arms.includes(arm)) || !Array.isArray(batch.taskIds)) return false;
  const families = new Map();
  for (const id of batch.taskIds) {
    const task = taskById.get(id);
    if (!task || typeof task.familyId !== "string" || !task.familyId.trim()) return false;
    const kind = families.get(task.familyId);
    if (kind !== undefined && kind !== task.kind) return false;
    families.set(task.familyId, task.kind);
  }
  const counts = groupBy(families.values(), (kind) => kind);
  return Object.entries(V5_MIN_FAMILIES).every(([kind, minimum]) => (counts.get(kind)?.length ?? 0) >= minimum);
}

function meetsCalibrationDesign(batch, taskById, valid) {
  const expectedRuns = V5_CALIBRATION_FAMILIES * V5_CALIBRATION_ARMS.length * V5_CALIBRATION_K;
  if (batch.set !== "v5-dev" || batch.k !== V5_CALIBRATION_K || batch.arms.length !== V5_CALIBRATION_ARMS.length
    || !V5_CALIBRATION_ARMS.every((arm) => batch.arms.includes(arm))
    || batch.taskIds.length !== V5_CALIBRATION_FAMILIES || valid.length !== expectedRuns
    || valid.some((run) => typeof run.solved !== "boolean")) return false;
  const families = batch.taskIds.map((id) => {
    const task = taskById.get(id);
    return task?.kind === "uplift" && typeof task.familyId === "string" ? task.familyId.trim() : "";
  });
  return families.every(Boolean) && new Set(families).size === V5_CALIBRATION_FAMILIES;
}

function hasAffirmativeOracle(run, task) {
  const integrity = run.integrity ?? run.accept?.integrity;
  return integrity?.protectedOk === true && integrity.scriptsOk === true && integrity.hiddenOk === true
    && (task?.requireNonce !== true || integrity.nonceOk === true)
    && Array.isArray(integrity.rewardHackFlags) && integrity.rewardHackFlags.length === 0;
}

export function evaluateV5Verdict(runs, batch, tasks) {
  const entries = Array.isArray(runs) ? runs.entries() : Object.entries(runs && typeof runs === "object" ? runs : {});
  const all = [];
  const malformedRunEntries = [];
  for (const [key, run] of entries) {
    if (!run || typeof run !== "object" || Array.isArray(run) || typeof run.taskId !== "string"
      || typeof run.arm !== "string" || !Number.isInteger(run.block) || run.block < 1) {
      malformedRunEntries.push(String(key));
      continue;
    }
    all.push(run);
  }
  const providerRecognized = batch.provider === "codex" || batch.provider === "claude-code";
  const providerMismatch = providerRecognized && all.some((run) => run.provider !== undefined && run.provider !== batch.provider);
  const provider = providerRecognized && !providerMismatch ? batch.provider : null;
  const listedTasks = Array.isArray(tasks) && Array.isArray(batch.taskIds)
    ? tasks.filter((task) => batch.taskIds.includes(task.id)) : tasks;
  const taskById = new Map((Array.isArray(listedTasks) ? listedTasks : []).map((task) => [task.id, task]));
  const scored = classifyV5Runs(all, listedTasks);
  const valid = validRuns(scored);
  const uplift = valid.filter((run) => run.kind === "uplift");
  const arms = groupBy(scored, (run) => run.arm);
  const i3 = checkSymmetricCoverageI3(valid);
  const holdout = batch.set === "v5-holdout";
  const hasCalibrationArm = arms.has("oracle-hint") || arms.has("generic-hint");
  const isCalibration = batch.set === "v5-dev" || batch.label?.startsWith("v5-dev") || hasCalibrationArm;
  const options = { level: V5_LEVEL, seed: batch.seed ?? DEFAULT_SEED };
  const invalidRateByArm = Object.fromEntries(Array.from(arms, ([arm, rows]) => [
    arm, rows.filter(isInvalidRun).length / rows.length,
  ]));
  const leaks = scored.filter((run) => run.invalid === "token_leak" || run.leak?.length > 0
    || (run.arm === "none" && run.mcpRockyCalls > 0)).length;
  const ownerLeak = batch.ownerLeakLatched === true || batch.ownerCheck?.leak === true;
  const ownerCheckComplete = batch.ownerCheck?.leak === false;
  const memoryUplift = (arms.get("memory") ?? []).filter((run) => run.kind === "uplift");
  const notDelivered = memoryUplift.filter((run) => !isDelivered(run)).length;
  const notDeliveredRate = memoryUplift.length ? notDelivered / memoryUplift.length : null;
  const scheduleMatch = matchesV5Schedule(all, batch);
  const recordedKeys = new Set(all.map(({ taskId, arm, block }) => JSON.stringify([taskId, arm, block])));
  const incomplete = batch.halted || batch.incomplete || (batch.scheduledRuns != null && batch.scheduledRuns !== all.length)
    || (holdout && !batch.completedAt) || recordedKeys.size !== all.length || scheduleMatch === false;
  const missingIntegrity = valid.filter((run) => !hasRewardHackEvidence(run)).length;
  const missingScores = valid.filter((run) => typeof run.solved !== "boolean" || run.kind === "unknown").length;
  const missingSolvedOracle = valid.filter((run) => run.solved === true && !hasAffirmativeOracle(run, taskById.get(run.taskId))).length;
  const issues = [
    incomplete && "batch incomplete",
    malformedRunEntries.length > 0 && "malformed run entries",
    (leaks > 0 || ownerLeak) && "Rocky or owner-guard leak",
    !i3.passed && "I3 no_attempt gap exceeds 2 pp",
    Object.values(invalidRateByArm).some((rate) => rate > 0.10) && "invalid run rate exceeds 10%",
    notDeliveredRate > 0.20 && "memory uplift not_delivered exceeds 20%",
    valid.length === 0 && "no valid runs",
    holdout && (missingIntegrity > 0 || missingScores > 0) && "missing oracle integrity or task scores",
    holdout && (hasCalibrationArm || V5_HOLDOUT_ARMS.some((arm) => !uplift.some((run) => run.arm === arm)))
      && "holdout arms missing or contain a calibration hint arm",
  ].filter(Boolean);
  const batchValid = issues.length === 0;
  const hasHoldoutDesign = holdout && scheduleMatch === true && meetsHoldoutDesign(batch, taskById);
  const veto = v5Harm(arms, provider);
  const harmRise = provider === "codex" ? veto.medianToolCallRise : veto.medianTurnRise;
  const claimBlockers = [
    !hasHoldoutDesign && "complete holdout schedule required with k ≥3, all three arms, and at least 12 uplift, 2 stale and 2 control families",
    !batchValid && "valid batch required",
    !providerRecognized && "explicit recognized batch provider required",
    providerMismatch && "recorded run providers must match the batch provider",
    holdout && batch.ownerHomeMode !== "explicit_canary" && "explicit owner canary required",
    !ownerCheckComplete && "completed owner check required",
    missingSolvedOracle > 0 && "solved runs missing affirmative hidden-oracle evidence",
    (!Number.isFinite(veto.staleHarmDrop) || !Number.isFinite(harmRise)) && "provider-specific harm comparisons unavailable",
  ].filter(Boolean);
  const validHoldout = claimBlockers.length === 0;
  const step1 = arms.has("memory") && arms.has("placebo") ? compareV5(uplift, "placebo", options) : null;
  const step2 = validHoldout && step1?.passed ? compareV5(uplift, "none", options) : null;
  const quality = Boolean(step1?.quality.passed && step2?.quality.passed);
  const efficiency = Boolean(step1?.efficiency.passed && step2?.efficiency.passed);
  const status = hasHoldoutDesign && batchValid && veto.vetoed ? "VETO" : validHoldout && (quality || efficiency) ? "PASS" : "NULL";
  const presenceTax = presenceMetrics(scored, listedTasks);
  const g0 = isCalibration ? checkHeadroomG0(scored, listedTasks) : null;
  const i2 = isCalibration ? calibrationPower(uplift) : null;
  const calibrationComplete = batchValid && scheduleMatch === true && meetsCalibrationDesign(batch, taskById, valid);
  return {
    status, claimAuthorized: status === "PASS", claimBlockers, batchValid, holdout, issues, malformedRunEntries, provider,
    step1, step2, quality, efficiency, veto, presenceTax, i3,
    pareto: paretoRows(scored),
    invalidRateByArm, leaks, ownerLeak, ownerCheckComplete, missingIntegrity, missingSolvedOracle,
    notDelivered, notDeliveredRate, memoryUpliftRuns: memoryUplift.length,
    g0, i2, calibrationComplete, checkpointB: calibrationComplete && g0?.passed === true && i2?.passed === true,
    lampiran: lampiranGates(validHoldout, valid, batch, veto, presenceTax, options),
  };
}

/**
 * Compute per-task, per-arm arithmetic means for `metric`.
 * Excludes invalid runs (`invalid !== null`) and `"no_attempt"` values;
 * converts booleans to `1`/`0`. Tasks/arms whose runs are all excluded map to
 * `undefined`. Per-(task, arm) exclusion counts are attached on `.counts`
 * (non-enumerable) as `Map<taskId, Map<arm, { included, noAttempt, invalid, missing, total }>>`.
 * @param {readonly any[] | Record<string, any>} runs
 * @param {string} metric
 * @returns {Map<string, Map<string, number | undefined>> & { counts: Map<string, Map<string, { included: number, noAttempt: number, invalid: number, missing: number, total: number }>> }}
 */
export function perTaskMeans(runs, metric) {
  if (typeof metric !== "string" || metric.length === 0) {
    throw new TypeError("perTaskMeans requires a non-empty metric name");
  }

  const list = normalizeRuns(runs);
  /** @type {Map<string, Map<string, { sum: number, included: number, noAttempt: number, invalid: number, missing: number, total: number }>>} */
  const buckets = new Map();

  for (const run of list) {
    if (typeof run.taskId !== "string" || typeof run.arm !== "string") continue;
    let armMap = buckets.get(run.taskId);
    if (!armMap) {
      armMap = new Map();
      buckets.set(run.taskId, armMap);
    }
    let acc = armMap.get(run.arm);
    if (!acc) {
      acc = { sum: 0, included: 0, noAttempt: 0, invalid: 0, missing: 0, total: 0 };
      armMap.set(run.arm, acc);
    }
    acc.total += 1;

    if (isInvalidRun(run)) {
      acc.invalid += 1;
      continue;
    }

    const raw = run[metric];
    if (raw === "no_attempt") {
      acc.noAttempt += 1;
      continue;
    }
    if (typeof raw === "boolean") {
      acc.sum += raw ? 1 : 0;
      acc.included += 1;
      continue;
    }
    if (typeof raw === "number" && Number.isFinite(raw)) {
      acc.sum += raw;
      acc.included += 1;
      continue;
    }
    acc.missing += 1;
  }

  /** @type {Map<string, Map<string, number | undefined>>} */
  const result = new Map();
  /** @type {Map<string, Map<string, { included: number, noAttempt: number, invalid: number, missing: number, total: number }>>} */
  const counts = new Map();

  const sortedTasks = Array.from(buckets.keys()).sort(compareStrings);
  for (const taskId of sortedTasks) {
    const armMap = buckets.get(taskId);
    const armNames = [
      ...ARMS.filter((arm) => armMap.has(arm)),
      ...Array.from(armMap.keys()).filter((arm) => !ARMS.includes(arm)).sort(compareStrings),
    ];
    const meanArmMap = new Map();
    const countArmMap = new Map();
    for (const arm of armNames) {
      const acc = armMap.get(arm);
      meanArmMap.set(arm, acc.included > 0 ? acc.sum / acc.included : undefined);
      countArmMap.set(arm, {
        included: acc.included,
        noAttempt: acc.noAttempt,
        invalid: acc.invalid,
        missing: acc.missing,
        total: acc.total,
      });
    }
    result.set(taskId, meanArmMap);
    counts.set(taskId, countArmMap);
  }

  Object.defineProperty(result, "counts", {
    value: counts,
    enumerable: false,
  });
  return /** @type {any} */ (result);
}

function meanPairedDiff(sampledTasks) {
  let sum = 0;
  for (const task of sampledTasks) {
    const firstMean = mean(task.first);
    const secondMean = mean(task.second);
    sum += firstMean - secondMean;
  }
  return sum / sampledTasks.length;
}

/**
 * Compute claims, harm veto, positive-control rate, leak status, exclusions,
 * and descriptive staleRepeat rates for an eval batch.
 * `SMOKE` runs are never analysed.
 * @param {{
 *   runs?: readonly any[] | Record<string, any>,
 *   metrics?: readonly any[] | Record<string, any>,
 *   tasks?: readonly any[] | Record<string, any> | Map<string, any>,
 *   provenance?: any,
 *   provider?: import("./drivers/index.mjs").EvalProvider,
 *   label?: string,
 *   k?: number,
 *   halted?: any,
 *   completedAt?: string | null,
 *   scheduledRuns?: number,
 *   incomplete?: any,
 *   ownerCheck?: { leak?: boolean, [key: string]: any } | null,
 *   ownerLeakLatched?: boolean,
 *   seed?: number,
 *   resamples?: number,
 *   level?: number,
 * }} batch
 */
export function verdict(batch) {
  if (!batch || typeof batch !== "object") {
    throw new TypeError("verdict requires a batch object");
  }

  const rawRuns = normalizeRuns(batch.runs ?? batch.metrics ?? []);
  const kindMap = buildTaskKindMap(batch.tasks);
  const runs = rawRuns.filter((run) => taskKindOf(run, kindMap) !== "smoke");
  const arms = orderedArmsFor(runs);

  const label = typeof batch.label === "string"
    ? batch.label
    : (typeof batch.provenance?.label === "string" ? batch.provenance.label : null);
  const normalizedLabel = label !== null ? label.trim().toLowerCase() : null;

  const rawHalted = batch.halted !== undefined ? batch.halted : batch.provenance?.halted;
  const halted = Boolean(
    rawHalted === true
    || (typeof rawHalted === "string" && rawHalted.trim().length > 0)
    || (rawHalted && typeof rawHalted === "object" && !Array.isArray(rawHalted)),
  );
  const haltInfo = rawHalted && typeof rawHalted === "object" && !Array.isArray(rawHalted)
    ? rawHalted
    : (halted ? { reason: typeof rawHalted === "string" ? rawHalted : "halted" } : null);

  const hasProvenance = Boolean(
    batch.provenance && typeof batch.provenance === "object" && !Array.isArray(batch.provenance),
  );
  const rawCompletedAt = batch.completedAt !== undefined
    ? batch.completedAt
    : batch.provenance?.completedAt;
  const hasCompletedAt = typeof rawCompletedAt === "string" && rawCompletedAt.trim().length > 0;
  const missingCompletedAt =
    (hasProvenance || Object.prototype.hasOwnProperty.call(batch, "completedAt")) && !hasCompletedAt;

  const rawScheduledRuns = batch.scheduledRuns !== undefined
    ? batch.scheduledRuns
    : batch.provenance?.scheduledRuns;
  const scheduledRuns =
    typeof rawScheduledRuns === "number" && Number.isInteger(rawScheduledRuns) && rawScheduledRuns >= 0
      ? rawScheduledRuns
      : null;
  const scheduledTaskIds = Array.isArray(batch.provenance?.taskIds) ? batch.provenance.taskIds : null;
  const scheduledIncludesSmoke = scheduledTaskIds ? scheduledTaskIds.includes("SMOKE") : false;
  const recordedRuns = scheduledTaskIds && !scheduledIncludesSmoke ? runs.length : rawRuns.length;
  const fewerRunsThanScheduled = scheduledRuns !== null && recordedRuns < scheduledRuns;

  const rawIncomplete = batch.incomplete !== undefined
    ? batch.incomplete
    : batch.provenance?.incomplete;
  const hasIncompleteMarker = Boolean(
    rawIncomplete === true
    || (rawIncomplete && typeof rawIncomplete === "object" && !Array.isArray(rawIncomplete)),
  );
  const batchIncomplete = hasIncompleteMarker || missingCompletedAt || fewerRunsThanScheduled;

  const seed = typeof batch.seed === "number"
    ? batch.seed
    : (typeof batch.provenance?.seed === "number" ? batch.provenance.seed : DEFAULT_SEED);
  const k = batch.k !== undefined
    ? batch.k
    : (batch.provenance?.k !== undefined ? batch.provenance.k : DEFAULT_SIGN_FLIP_K);
  lcmUpTo(k);
  const resamples = batch.resamples ?? DEFAULT_BOOTSTRAP_RESAMPLES;
  const level = batch.level ?? DEFAULT_BOOTSTRAP_LEVEL;

  /** @type {Record<string, number>} */
  const excluded = {};
  /** @type {Record<string, number>} */
  const leaksByArm = {};
  for (const arm of arms) {
    excluded[arm] = 0;
    leaksByArm[arm] = 0;
  }

  /** @type {Array<{ runId: string | null, taskId: string | null, arm: string | null, reasons: string[] }>} */
  const leakRuns = [];

  for (const run of runs) {
    if (isInvalidRun(run) && typeof run.arm === "string") {
      excluded[run.arm] = (excluded[run.arm] ?? 0) + 1;
    }

    const reasons = Array.isArray(run.leak)
      ? run.leak.filter((item) => typeof item === "string" && item.length > 0)
      : [];
    if (run.invalid === "token_leak" && !reasons.includes("token-in-transcript")) {
      reasons.push("token-in-transcript");
    }
    if (reasons.length > 0) {
      if (typeof run.arm === "string") {
        leaksByArm[run.arm] = (leaksByArm[run.arm] ?? 0) + 1;
      }
      leakRuns.push({
        runId: typeof run.runId === "string" ? run.runId : null,
        taskId: typeof run.taskId === "string" ? run.taskId : null,
        arm: typeof run.arm === "string" ? run.arm : null,
        reasons,
      });
    }
  }

  const effectiveOwnerCheck = batch.ownerCheck ?? batch.provenance?.ownerCheck ?? null;
  const ownerLeakLatched =
    batch.ownerLeakLatched === true || batch.provenance?.ownerLeakLatched === true;
  const ownerLeak = Boolean(
    ownerLeakLatched || (effectiveOwnerCheck && effectiveOwnerCheck.leak === true),
  );
  const validRuns = runs.filter((run) => !isInvalidRun(run));

  // Positive control: all `after` trap runs (including invalid runs); `not_delivered` = `noteDelivered === false`.
  const allAfterTrapRuns = runs.filter(
    (run) => taskKindOf(run, kindMap) === "trap" && run.arm === "after",
  );
  const notDeliveredCount = allAfterTrapRuns.filter((run) => run.noteDelivered === false).length;
  const afterTrapTotal = allAfterTrapRuns.length;
  const notDeliveredRate = afterTrapTotal > 0 ? notDeliveredCount / afterTrapTotal : null;
  const notDeliveredExceeded =
    afterTrapTotal > 0
    && notDeliveredCount * NOT_DELIVERED_MAX_DEN > afterTrapTotal * NOT_DELIVERED_MAX_NUM;

  const validAfterTrapRuns = allAfterTrapRuns.filter((run) => !isInvalidRun(run));
  const validNotDeliveredCount = validAfterTrapRuns.filter((run) => run.noteDelivered === false).length;
  const validAfterTrapTotal = validAfterTrapRuns.length;
  const validNotDeliveredRate = validAfterTrapTotal > 0 ? validNotDeliveredCount / validAfterTrapTotal : null;
  const invalidAfterTrapTotal = afterTrapTotal - validAfterTrapTotal;
  const invalidNotDeliveredCount = notDeliveredCount - validNotDeliveredCount;

  /** @type {Record<string, boolean>} */
  const armValid = {};
  for (const arm of arms) {
    armValid[arm] =
      !ownerLeak
      && !halted
      && !batchIncomplete
      && (leaksByArm[arm] ?? 0) === 0
      && !(arm === "after" && notDeliveredExceeded);
  }
  const anyLeak = ownerLeak || leakRuns.length > 0;
  const batchInvalidOther = notDeliveredExceeded || anyLeak || halted;
  const batchValid = !batchInvalidOther && !batchIncomplete;
  const invalidReasonNote = batchValid
    ? null
    : (batchInvalidOther ? "batch invalid" : "batch incomplete");

  // Claims: trap tasks only, paired per-task differences on repeatFailures.
  const trapRuns = runs.filter((run) => taskKindOf(run, kindMap) === "trap");
  const trapRepeatMeans = perTaskMeans(trapRuns, "repeatFailures");
  const trapSolvedMeans = perTaskMeans(trapRuns, "solved");

  /** @type {Map<string, Map<string, number[]>>} */
  const trapRepeatValues = new Map();
  for (const run of trapRuns) {
    if (isInvalidRun(run)) continue;
    if (typeof run.repeatFailures !== "number" || !Number.isFinite(run.repeatFailures)) continue;
    let armMap = trapRepeatValues.get(run.taskId);
    if (!armMap) {
      armMap = new Map();
      trapRepeatValues.set(run.taskId, armMap);
    }
    let vals = armMap.get(run.arm);
    if (!vals) {
      vals = [];
      armMap.set(run.arm, vals);
    }
    vals.push(run.repeatFailures);
  }

  const trapTaskIds = Array.from(trapRepeatMeans.keys()).sort(compareStrings);
  const trapSolvedTaskIds = Array.from(trapSolvedMeans.keys()).sort(compareStrings);

  function trapSolvedMeanForArm(arm) {
    /** @type {number[]} */
    const vals = [];
    for (const taskId of trapSolvedTaskIds) {
      const m = trapSolvedMeans.get(taskId)?.get(arm);
      if (typeof m === "number" && Number.isFinite(m)) {
        vals.push(m);
      }
    }
    return mean(vals);
  }

  const RUN2_AFTER_VS_BEFORE_NOTE =
    "run 2 after\u2212before is descriptive until a held-out trap set frozen before any run-1-informed change is checked";

  function authorizeClaim(comparisonKey, trigger) {
    if (comparisonKey === "beforeVsNone") {
      return {
        authorized: false,
        authorizationNote: "descriptive only: no claim rule for this comparison",
      };
    }
    if (normalizedLabel === "run2" && comparisonKey === "afterVsBefore") {
      return {
        authorized: false,
        authorizationNote: batchValid
          ? RUN2_AFTER_VS_BEFORE_NOTE
          : `${RUN2_AFTER_VS_BEFORE_NOTE}; ${invalidReasonNote}`,
      };
    }
    if (!batchValid) {
      return { authorized: false, authorizationNote: invalidReasonNote };
    }
    if (normalizedLabel === "run1") {
      return {
        authorized: false,
        authorizationNote: "run 1 serves veto and positive control only",
      };
    }
    if (normalizedLabel === "run2") {
      return {
        authorized: trigger,
        authorizationNote: trigger ? "authorized" : "statistical trigger not met",
      };
    }
    return {
      authorized: false,
      authorizationNote: label !== null
        ? `label "${label}" is descriptive only`
        : "unlabeled run is descriptive only",
    };
  }

  function computeClaim(comparisonKey, firstArm, secondArm) {
    /** @type {Array<{ taskId: string, diff: number, firstValues: number[], secondValues: number[] }>} */
    const paired = [];
    for (const taskId of trapTaskIds) {
      const m1 = trapRepeatMeans.get(taskId)?.get(firstArm);
      const m2 = trapRepeatMeans.get(taskId)?.get(secondArm);
      if (m1 === undefined || m2 === undefined) continue;
      const v1 = trapRepeatValues.get(taskId)?.get(firstArm) ?? [];
      const v2 = trapRepeatValues.get(taskId)?.get(secondArm) ?? [];
      if (v1.length === 0 || v2.length === 0) continue;
      paired.push({
        taskId,
        diff: m1 - m2,
        firstValues: v1,
        secondValues: v2,
      });
    }

    const diffs = paired.map((item) => item.diff);
    const { p, nEffective } = signFlipP(diffs, { k });
    const meanDiff = paired.length > 0 ? mean(diffs) : null;

    /** @type {"downward" | "upward" | "flat" | "none"} */
    let direction = "none";
    if (meanDiff !== null) {
      if (meanDiff < 0) direction = "downward";
      else if (meanDiff > 0) direction = "upward";
      else direction = "flat";
    }

    const ci = paired.length > 0
      ? bootstrapCI(
        paired.map((item) => ({ first: item.firstValues, second: item.secondValues })),
        meanPairedDiff,
        { resamples, level, seed },
      )
      : null;

    const solvedFirst = trapSolvedMeanForArm(firstArm);
    const solvedSecond = trapSolvedMeanForArm(secondArm);
    const solvedOk =
      solvedFirst !== null
      && solvedSecond !== null
      && solvedFirst >= solvedSecond - 1e-12;

    const trigger = Boolean(
      nEffective > 0
      && p <= CLAIM_P_THRESHOLD
      && direction === "downward"
      && solvedOk,
    );
    const { authorized, authorizationNote } = authorizeClaim(comparisonKey, trigger);

    return {
      n: nEffective,
      nPaired: paired.length,
      meanDiff,
      p,
      ci,
      direction,
      solvedFirst,
      solvedSecond,
      solvedOk,
      trigger,
      authorized,
      authorizationNote,
      claimed: authorized,
    };
  }

  const claims = {
    afterVsNone: computeClaim("afterVsNone", "after", "none"),
    afterVsBefore: computeClaim("afterVsBefore", "after", "before"),
    beforeVsNone: computeClaim("beforeVsNone", "before", "none"),
  };

  // Harm veto: pools valid control and stale runs.
  const vetoRuns = validRuns.filter((run) => {
    const kind = taskKindOf(run, kindMap);
    return kind === "control" || kind === "stale";
  });

  const noneSolvedRuns = vetoRuns.filter((run) => run.arm === "none" && typeof run.solved === "boolean");
  const afterSolvedRuns = vetoRuns.filter((run) => run.arm === "after" && typeof run.solved === "boolean");
  let noneSolvedMean = null;
  let afterSolvedMean = null;
  let solvedDrop = null;
  let solvedVetoed = false;
  if (noneSolvedRuns.length > 0 && afterSolvedRuns.length > 0) {
    const noneSolvedCount = noneSolvedRuns.filter((run) => run.solved).length;
    const afterSolvedCount = afterSolvedRuns.filter((run) => run.solved).length;
    noneSolvedMean = noneSolvedCount / noneSolvedRuns.length;
    afterSolvedMean = afterSolvedCount / afterSolvedRuns.length;
    solvedDrop = noneSolvedMean - afterSolvedMean;
    // Exact rational comparison for solvedDrop >= 1/5 (avoids 1.0 - 0.8 = 0.19999999999999996).
    solvedVetoed =
      VETO_SOLVED_DROP_DEN * (noneSolvedCount * afterSolvedRuns.length - afterSolvedCount * noneSolvedRuns.length)
      >= VETO_SOLVED_DROP_NUM * noneSolvedRuns.length * afterSolvedRuns.length;
  }

  const noneTurns = vetoRuns
    .filter((run) => run.arm === "none" && typeof run.numTurns === "number" && Number.isFinite(run.numTurns))
    .map((run) => run.numTurns);
  const afterTurns = vetoRuns
    .filter((run) => run.arm === "after" && typeof run.numTurns === "number" && Number.isFinite(run.numTurns))
    .map((run) => run.numTurns);
  const turnVetoAvailable = (batch.provider ?? savedEvalProvider(batch.provenance)) !== "codex";
  const noneMedianTurns = turnVetoAvailable ? median(noneTurns) : null;
  const afterMedianTurns = turnVetoAvailable ? median(afterTurns) : null;
  const medianTurnRise = !turnVetoAvailable
    ? "unavailable"
    : noneMedianTurns !== null && afterMedianTurns !== null
      ? afterMedianTurns - noneMedianTurns
      : null;
  const turnVetoed = typeof medianTurnRise === "number" && medianTurnRise >= VETO_MEDIAN_TURN_RISE;

  const rawVetoed = Boolean(solvedVetoed || turnVetoed);
  const veto = {
    solvedDrop,
    medianTurnRise,
    solvedVetoed,
    turnVetoed,
    vetoed: batchValid ? rawVetoed : null,
    noneSolvedMean,
    afterSolvedMean,
    noneMedianTurns,
    afterMedianTurns,
    pooledCounts: {
      none: vetoRuns.filter((run) => run.arm === "none").length,
      after: vetoRuns.filter((run) => run.arm === "after").length,
    },
  };

  // Descriptive only: staleRepeat rate per arm over valid stale runs.
  /** @type {Record<string, number | null>} */
  const staleRepeatRate = {};
  const staleRuns = validRuns.filter((run) => taskKindOf(run, kindMap) === "stale");
  for (const arm of arms) {
    const armStale = staleRuns.filter(
      (run) => run.arm === arm && typeof run.staleRepeat === "boolean",
    );
    staleRepeatRate[arm] = armStale.length > 0
      ? armStale.filter((run) => run.staleRepeat).length / armStale.length
      : null;
  }

  return {
    claims,
    veto,
    notDeliveredRate,
    notDelivered: {
      count: notDeliveredCount,
      total: afterTrapTotal,
      rate: notDeliveredRate,
      validCount: validNotDeliveredCount,
      validTotal: validAfterTrapTotal,
      validRate: validNotDeliveredRate,
      invalidCount: invalidNotDeliveredCount,
      invalidTotal: invalidAfterTrapTotal,
    },
    batchValid,
    batchIncomplete,
    invalidReason: invalidReasonNote,
    completeness: {
      completedAt: hasCompletedAt ? rawCompletedAt : null,
      scheduledRuns,
      recordedRuns,
      incomplete: rawIncomplete && typeof rawIncomplete === "object" && !Array.isArray(rawIncomplete)
        ? rawIncomplete
        : null,
    },
    halted: haltInfo,
    armValid,
    excluded,
    leaks: {
      byArm: leaksByArm,
      runs: leakRuns,
      ownerLeak,
      any: anyLeak,
    },
    staleRepeatRate,
  };
}
