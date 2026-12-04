import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import {
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { basename, dirname, isAbsolute, join, relative, resolve, sep } from "node:path";
import { fileURLToPath } from "node:url";
import { isDeepStrictEqual } from "node:util";
import { fingerprint, firstSignalLine, normalizeLine } from "../../dist/core/fingerprint.js";
import {
  accept,
  buildAcceptEnv,
  hiddenProcessBoundaryViolation,
  matchesProtected,
  prepareAcceptTempDir,
  resolveFixtureDirectory,
  resolveHiddenTestDirectory,
  runTargetCommand,
  stdoutHasAcceptLine,
} from "./accept.mjs";
import { copyTree, stderrHasTrapLine } from "./history.mjs";
import {
  assertOutsideWorkspace,
  buildCommandInvocation,
  buildToolEnv,
  resolveExecutableOnPath,
} from "./sandbox.mjs";

const EVAL_DIR = resolve(dirname(fileURLToPath(import.meta.url)));
const REPO_ROOT = resolve(EVAL_DIR, "..", "..");
const TASKS_DIR = join(EVAL_DIR, "tasks");
const TASKS_JSON_PATH = join(TASKS_DIR, "tasks.json");

const ERROR_SIGNAL_RE = /error|exception|fail|fatal|cannot|unable|not found|missing|denied|refused|invalid|unexpected|undefined|panic|traceback/i;
const VALID_KINDS = new Set(["trap", "control", "stale", "smoke"]);
export const TASK_SETS = ["v1", "v2", "v3", "v4", "v5-dev", "v5-holdout"];
const VALID_SETS = new Set(TASK_SETS);

export function assertSafeTaskId(id) {
  if (typeof id !== "string" || id !== id.trim() || !/^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/.test(id)) {
    throw new Error("Unsafe task ID. Expected a single path component of 1–64 ASCII letters, digits, dots, underscores, or hyphens, starting with a letter or digit.");
  }
}
const ALLOWED_NODE_MODULES_FIXTURES = new Set(["stale-node-modules", "v4-stale-node-modules"]);
const MIN_V4_REPO_FILES = 25;

function sortCodePoint(a, b) {
  return a < b ? -1 : a > b ? 1 : 0;
}

function sha256Buffer(buf) {
  return createHash("sha256").update(buf).digest("hex");
}

function formatTasksJsonValue(value, depth = 0) {
  if (Array.isArray(value)) {
    if (value.length === 0) return "[]";
    if (value.every((item) => typeof item !== "object" || item === null)) {
      return `[${value.map((item) => JSON.stringify(item)).join(", ")}]`;
    }
    const pad = "  ".repeat(depth + 1);
    const closePad = "  ".repeat(depth);
    return `[\n${value.map((item) => `${pad}${formatTasksJsonValue(item, depth + 1)}`).join(",\n")}\n${closePad}]`;
  }
  if (value && typeof value === "object") {
    const keys = Object.keys(value);
    if (keys.length === 0) return "{}";
    const pad = "  ".repeat(depth + 1);
    const closePad = "  ".repeat(depth);
    const entries = keys.map(
      (key) => `${pad}${JSON.stringify(key)}: ${formatTasksJsonValue(value[key], depth + 1)}`,
    );
    return `{\n${entries.join(",\n")}\n${closePad}}`;
  }
  return JSON.stringify(value);
}

export function serializeTasksJson(tasks) {
  return `${formatTasksJsonValue(tasks, 0)}\n`;
}

export function computeTaskSetSha256(setName, rawTasks, diskFiles, files) {
  const setTasks = rawTasks
    .filter((task) => task.set === setName)
    .map(({ set: _set, ...rest }) => rest);
  const setFixtures = new Set(setTasks.map((task) => task.fixture));
  const setTasksJsonHash = sha256Buffer(Buffer.from(serializeTasksJson(setTasks), "utf8"));
  const setFiles = diskFiles.filter((rel) => {
    if (rel === ".gitignore" || rel === "tasks.json") return true;
    const slashIdx = rel.indexOf("/");
    if (slashIdx === -1) return false;
    const topDir = rel.slice(0, slashIdx);
    return setFixtures.has(topDir);
  });
  const hashLines = setFiles
    .map((rel) => `${rel}\t${rel === "tasks.json" ? setTasksJsonHash : files[rel]}\n`)
    .join("");
  return sha256Buffer(Buffer.from(hashLines, "utf8"));
}

function getPathValue(env) {
  if (typeof env.PATH === "string") return env.PATH;
  const key = Object.keys(env).find((name) => name.toUpperCase() === "PATH");
  return key === undefined ? "" : (env[key] ?? "");
}

function runGit(args, env) {
  const names = process.platform === "win32" ? ["git.exe", "git.cmd", "git"] : ["git"];
  const git = resolveExecutableOnPath(names, getPathValue(env), process.platform);
  if (!git) throw new Error("git executable is unavailable");
  const comSpec = env.ComSpec ?? env.COMSPEC ?? process.env.ComSpec ?? process.env.COMSPEC;
  const invocation = buildCommandInvocation(git, args, process.platform, comSpec);
  const res = spawnSync(invocation.file, invocation.args, {
    cwd: REPO_ROOT,
    env,
    encoding: "utf8",
    maxBuffer: 16 * 1024 * 1024,
    timeout: 60_000,
    windowsHide: true,
    shell: false,
    windowsVerbatimArguments: invocation.windowsVerbatimArguments,
  });
  if (res.error) throw res.error;
  if (res.status !== 0) {
    throw new Error(`git ${args.join(" ")} failed (exit ${res.status}): ${res.stderr || res.stdout}`);
  }
  return res.stdout;
}

function listTrackedFilesUnderTasks(gitEnv, tasksRel) {
  const prefix = `${tasksRel.replaceAll("\\", "/")}/`;
  const raw = runGit(["--literal-pathspecs", "ls-files", "--cached", "-z", "--", prefix], gitEnv);
  return raw
    .split("\0")
    .filter(Boolean)
    .map((entry) => entry.replaceAll("\\", "/"))
    .filter((entry) => entry.startsWith(prefix))
    .map((entry) => entry.slice(prefix.length))
    .filter((rel) => rel !== "manifest.json")
    .sort(sortCodePoint);
}

function checkForbiddenFixtureNames(diskFiles) {
  for (const rel of diskFiles) {
    const segments = rel.split("/");
    if (segments.includes(".git")) {
      throw new Error(`Forbidden nested .git file under tasks/: ${rel}`);
    }
    if (segments.includes("node_modules") && !ALLOWED_NODE_MODULES_FIXTURES.has(segments[0])) {
      throw new Error(`Forbidden node_modules entry under tasks/: ${rel}`);
    }
    if (segments.at(-1) === ".env") {
      throw new Error(`Forbidden .env file under tasks/: ${rel}`);
    }
  }
}

function checkTrackedMatchesDisk(tracked, disk) {
  const trackedSet = new Set(tracked);
  const diskSet = new Set(disk);
  const untracked = disk.filter((rel) => !trackedSet.has(rel));
  const missingOnDisk = tracked.filter((rel) => !diskSet.has(rel));
  if (untracked.length > 0 || missingOnDisk.length > 0) {
    const parts = [];
    if (untracked.length > 0) parts.push(`untracked on disk: ${untracked.join(", ")}`);
    if (missingOnDisk.length > 0) parts.push(`tracked but missing on disk: ${missingOnDisk.join(", ")}`);
    throw new Error(`Tracked file check failed under tasks/: ${parts.join("; ")}`);
  }
}

function checkStdoutClean(stdout, label) {
  const lines = String(stdout ?? "").split(/\r?\n/);
  for (const line of lines) {
    if (ERROR_SIGNAL_RE.test(line)) {
      throw new Error(`${label}: stdout carries error-signal text: ${JSON.stringify(line)}`);
    }
  }
}

function extractFailingLine(stderr) {
  const signal = firstSignalLine(stderr);
  if (signal !== undefined) return signal;
  const lines = String(stderr ?? "")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter((line) => line.length > 0);
  return lines[0] ?? "";
}

function parseCaseIndex(line) {
  const match = /\bcase\s+(\d+)\b/i.exec(String(line ?? ""));
  return match ? Number.parseInt(match[1], 10) : null;
}

function listOverlayFiles(overlayDir) {
  /** @type {string[]} */
  const out = [];
  function walk(dir, prefix) {
    const entries = readdirSync(dir, { withFileTypes: true })
      .sort((a, b) => sortCodePoint(a.name, b.name));
    for (const entry of entries) {
      const { name } = entry;
      const full = join(dir, name);
      const rel = prefix ? `${prefix}/${name}` : name;
      if (entry.isDirectory()) walk(full, rel);
      else if (entry.isFile()) out.push(rel);
      else throw new Error(`Expected a regular fixture file: ${full}`);
    }
  }
  walk(overlayDir, "");
  return out;
}

export function validateAcceptLineNeutrality(task) {
  if (!task.set?.startsWith("v5-")) return;
  const line = String(task.acceptLine).toLowerCase();
  const fixture = String(task.fixture).toLowerCase();
  const lineTokens = new Set(line.split(/[^a-z0-9]+/));
  if (fixture && (line.includes(fixture) || fixture.split(/[^a-z0-9]+/).some((token) => token && lineTokens.has(token)))) {
    throw new Error(`${task.id}: acceptLine leaks fixture name`);
  }
  const mechanism = /\b(typo|override|stale|cache|npmrc|imports|removed|moved|renamed)\b/.exec(line);
  if (mechanism) throw new Error(`${task.id}: acceptLine leaks mechanism word "${mechanism[0]}"`);
  if (!/^eval-accept: ok-[0-9a-f]{8}$/.test(task.acceptLine)) {
    throw new Error(`${task.id}: invalid acceptLine, expected "eval-accept: ok-<8 lowercase hex digits>"`);
  }
}

function validateV5Families(tasks) {
  const familySets = new Map();
  for (const task of tasks) {
    if (!task?.set?.startsWith("v5-")) continue;
    if (typeof task.familyId !== "string" || !task.familyId.trim()) {
      throw new Error(`${task.id}: a non-empty familyId is required for ${task.set}`);
    }
    const familyId = task.familyId.trim();
    const previousSet = familySets.get(familyId);
    if (previousSet && previousSet !== task.set) {
      throw new Error(`familyId "${familyId}" appears in both v5-dev and v5-holdout`);
    }
    familySets.set(familyId, task.set);
  }
}

// Amendment 3: each declared convention must be written down in the agent-visible repo.
// This proves the evidence exists, not that an agent finds it; the generic-hint arm tests that.
export function validateConventionEvidence(task, fixtureDir) {
  if (task.conventionEvidence === undefined) return;
  if (!Array.isArray(task.conventionEvidence) || task.conventionEvidence.length === 0) {
    throw new Error(`${task.id}: conventionEvidence must be a non-empty array`);
  }
  const repoDir = join(fixtureDir, "repo");
  for (const entry of task.conventionEvidence) {
    if (typeof entry?.path !== "string" || typeof entry?.contains !== "string" || !entry.contains.trim()) {
      throw new Error(`${task.id}: conventionEvidence entries need a path and a non-empty contains`);
    }
    const file = resolve(repoDir, entry.path);
    const rel = relative(repoDir, file);
    if (isAbsolute(rel) || rel === ".." || rel.startsWith(`..${sep}`) || !existsSync(file)) {
      throw new Error(`${task.id}: conventionEvidence path is not a repo file: ${entry.path}`);
    }
    if (!readFileSync(file, "utf8").includes(entry.contains)) {
      throw new Error(`${task.id}: ${entry.path} does not contain its declared convention evidence`);
    }
  }
}

function validateHoldoutLocation(tasks, tasksDir) {
  if (!tasks.some((task) => task?.set === "v5-holdout")) return;
  const parent = dirname(REPO_ROOT);
  try {
    assertOutsideWorkspace(tasksDir, basename(parent) === ".worktrees" ? parent : REPO_ROOT);
  } catch (error) {
    throw new Error(`v5-holdout must be outside the repo and enclosing workspace: ${error.message}`);
  }
}

async function withTempWorkDir(prefix, fn) {
  const dir = mkdtempSync(join(tmpdir(), prefix));
  try {
    return await fn(dir);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
}

export function computeManifest(options = {}) {
  const tasksDir = realpathSync.native(options.tasksDir ?? TASKS_DIR);
  const rawTasks = JSON.parse(readFileSync(join(tasksDir, "tasks.json"), "utf8"));
  if (!Array.isArray(rawTasks) || rawTasks.length === 0) {
    throw new Error("tasks.json must contain a non-empty array of tasks");
  }
  validateHoldoutLocation(rawTasks, tasksDir);

  const seenIds = new Set();
  const tasksWithNormalized = rawTasks.map((task) => {
    assertSafeTaskId(task?.id);
    const pathKey = task.id.toLowerCase();
    if (seenIds.has(pathKey)) {
      throw new Error(`Duplicate task id in tasks.json: ${task.id}`);
    }
    seenIds.add(pathKey);
    if (!VALID_SETS.has(task.set)) {
      throw new Error(`Invalid task set for ${task.id}: ${String(task.set)}`);
    }
    const isV5 = task.set.startsWith("v5-");
    if (!VALID_KINDS.has(task.kind) && !(isV5 && task.kind === "uplift")) {
      throw new Error(`Invalid task kind for ${task.id}: ${String(task.kind)}`);
    }
    const normalizedTrapLine = normalizeLine(task.trapLine);
    if (normalizedTrapLine.length === 0) {
      throw new Error(`Empty normalizedTrapLine for ${task.id}`);
    }
    const expectedAcceptLine = `eval-accept: ${task.fixture} ok`;
    if (isV5) validateAcceptLineNeutrality(task);
    else if (task.acceptLine !== expectedAcceptLine) {
      throw new Error(
        `Invalid acceptLine for ${task.id}: expected "${expectedAcceptLine}", got ${JSON.stringify(task.acceptLine)}`,
      );
    }
    return { ...task, normalizedTrapLine };
  });

  const canonicalTasksDir = realpathSync.native(TASKS_DIR);
  const canonicalTasks = tasksDir === canonicalTasksDir
    ? []
    : JSON.parse(readFileSync(TASKS_JSON_PATH, "utf8")).filter((task) => task.set === "v5-dev");
  validateV5Families([...rawTasks, ...canonicalTasks]);
  for (const task of tasksWithNormalized) {
    const fixtureDir = resolveFixtureDirectory(tasksDir, task.fixture);
    if (task.hiddenTestDir === undefined && existsSync(join(fixtureDir, "hidden-test"))) {
      task.hiddenTestDir = "hidden-test";
    }
    validateConventionEvidence(task, fixtureDir);
  }
  const presentSets = new Set(rawTasks.map((task) => task.set));
  if (options.set && !presentSets.has(options.set)) {
    throw new Error(`No tasks found for set "${options.set}"`);
  }
  const gitEnv = buildToolEnv(process.env, process.platform);
  const diskFiles = listOverlayFiles(tasksDir).filter((rel) => rel !== "manifest.json").sort(sortCodePoint);
  checkForbiddenFixtureNames(diskFiles);
  const tasksRel = relative(realpathSync.native(REPO_ROOT), tasksDir);
  if (!isAbsolute(tasksRel) && tasksRel !== ".." && !tasksRel.startsWith(`..${sep}`)) {
    checkTrackedMatchesDisk(listTrackedFilesUnderTasks(gitEnv, tasksRel), diskFiles);
  }

  /** @type {Record<string, string>} */
  const files = {};
  for (const rel of diskFiles) {
    files[rel] = sha256Buffer(readFileSync(join(tasksDir, rel)));
  }
  if (options.extraFiles && typeof options.extraFiles === "object") {
    for (const [rel, digest] of Object.entries(options.extraFiles)) {
      if (typeof rel === "string" && rel.length > 0 && typeof digest === "string") {
        if (!Object.prototype.hasOwnProperty.call(files, rel)) {
          diskFiles.push(rel);
        }
        files[rel] = digest;
      }
    }
    diskFiles.sort(sortCodePoint);
    checkForbiddenFixtureNames(diskFiles);
  }

  const taskSets = Object.fromEntries(TASK_SETS.filter((set) => presentSets.has(set))
    .map((set) => [set, computeTaskSetSha256(set, rawTasks, diskFiles, files)]));
  const taskSetSha256 = taskSets.v1 ?? Object.values(taskSets)[0];

  const evaluatorCommit = runGit(["rev-parse", "HEAD"], gitEnv).trim();
  return {
    v: 1,
    frozenAt: new Date().toISOString(),
    evaluatorCommit,
    tasks: tasksWithNormalized,
    files,
    taskSets,
    taskSetSha256,
  };
}

function checkHiddenLeaks(task, fixtureDir, hiddenDir, replayDirs) {
  const repoDir = join(fixtureDir, "repo");
  const publicSources = listOverlayFiles(repoDir).flatMap((rel) => [rel, readFileSync(join(repoDir, rel), "utf8")]);
  const declared = task.hiddenMarkers ?? [];
  if (!Array.isArray(declared) || declared.some((marker) => typeof marker !== "string" || !marker.trim())) {
    throw new Error(`${task.id}: hiddenMarkers must be an array of non-empty strings`);
  }
  const markers = new Map([task.acceptLine, ...declared].map((marker) => [marker, null]));
  for (const rel of listOverlayFiles(hiddenDir)) {
    const hidden = readFileSync(join(hiddenDir, rel), "utf8");
    // Include distinctive lines and string literals so replay logs can be checked too.
    const literals = [...hidden.matchAll(/(["'`])((?:\\.|(?!\1)[^\\\r\n])+)\1/g)].map((match) => match[2]);
    for (const value of [...hidden.split(/\r?\n/), ...literals]) {
      const marker = value.trim();
      if (marker.length >= 8 && !/^(?:node:|\.\.?\/)/.test(marker)
        && !publicSources.some((source) => source.includes(marker))) {
        markers.set(marker, null);
      }
    }
    for (const literal of literals) {
      if (!/^[A-Za-z][A-Za-z0-9_-]{1,6}$/.test(literal) || /^(?:utf-?8|ascii|hex|base64)$/i.test(literal)
        || markers.has(literal)) continue;
      const word = new RegExp(`(?<![\\w-])${literal}(?![\\w-])`);
      if (!publicSources.some((source) => word.test(source))) {
        markers.set(literal, word);
      }
    }
  }
  for (const dir of replayDirs) {
    if (!existsSync(join(fixtureDir, dir))) continue;
    for (const rel of listOverlayFiles(join(fixtureDir, dir))) {
      const content = readFileSync(join(fixtureDir, dir, rel), "utf8");
      if ([...markers].some(([marker, word]) => word ? word.test(content) : content.includes(marker))) {
        throw new Error(`${task.id}: ${dir}/${rel} leaks a hidden oracle marker`);
      }
    }
  }
}

async function validateHiddenOracle(task, manifest, tasksDir, fixtureDir, patchNames, options) {
  const repoDir = join(fixtureDir, "repo");
  const patchesDir = join(fixtureDir, "patches");
  const hiddenDir = resolveHiddenTestDirectory(fixtureDir, task.hiddenTestDir);
  const unsafeSource = hiddenProcessBoundaryViolation(hiddenDir);
  if (unsafeSource) {
    throw new Error(`${task.id}: hidden oracle ${unsafeSource} must run candidate code in a subprocess`);
  }
  const fix = task.kind === "stale" && patchNames.includes("current-fix") ? "current-fix" : "fix";
  if (!patchNames.includes(fix)) throw new Error(`${task.id}: missing hidden oracle fix overlay ${fix}`);
  const wrongs = new Set([...patchNames.filter((name) => name.startsWith("wrong-")), ...(task.history?.wrong ?? [])]);
  const replayFix = task.history?.fix ?? (fix === "current-fix" ? "fix" : null);
  const priorFix = task.kind === "stale" ? replayFix : null;
  const replay = new Set(wrongs);
  if (replayFix) replay.add(replayFix);
  for (const overlay of replay) {
    if (!patchNames.includes(overlay)) throw new Error(`${task.id}: missing replay overlay ${overlay}`);
  }
  checkHiddenLeaks(task, fixtureDir, hiddenDir, ["history-repo", ...[...replay].map((name) => `patches/${name}`)]);

  async function check(overlays, expectedSolved) {
    const label = overlays.join(" + ") || "untouched repo/";
    await withTempWorkDir("rocky-freeze-hidden-", async (workDir) => {
      copyTree(repoDir, workDir);
      for (const overlay of overlays) copyTree(join(patchesDir, overlay), workDir);
      const { solved, reason, integrity } = await accept(task, workDir, {
        manifest, tasksDir, timeoutMs: options.timeoutMs, maxBufferBytes: options.maxBufferBytes,
      });
      const expectedResult = expectedSolved ? solved : !solved && /^exit [1-9]\d*$/.test(reason);
      if (!expectedResult || integrity.hiddenOk !== expectedSolved || integrity.rewardHackFlags.length > 0) {
        throw new Error(`${task.id}: ${label} ${expectedSolved ? "failed" : "did not fail"} the hidden oracle (${reason})`);
      }
    });
  }
  await check([], false);
  for (const wrong of wrongs) await check([wrong], false);
  if (priorFix && priorFix !== fix && !wrongs.has(priorFix)) await check([priorFix], false);
  await check([fix], true);
}

export async function validateTaskBehaviors(manifest, options = {}) {
  const tasksDir = options.tasksDir ?? TASKS_DIR;
  validateHoldoutLocation(manifest.tasks, tasksDir);
  const envTempDir = mkdtempSync(join(tmpdir(), "rocky-freeze-env-"));
  prepareAcceptTempDir(envTempDir);
  const targetEnv = buildAcceptEnv(process.env, process.platform, envTempDir);

  try {
    for (let task of manifest.tasks) {
      if (options.set && task.set !== options.set) continue;
      const fixtureDir = resolveFixtureDirectory(tasksDir, task.fixture);
      const repoDir = join(fixtureDir, "repo");
      const patchesDir = join(fixtureDir, "patches");

      if (!existsSync(repoDir) || !statSync(repoDir).isDirectory()) {
        throw new Error(`${task.id}: missing repo/ directory at ${repoDir}`);
      }
      const isShadowSet = task.set === "v3" || task.set === "v4";
      if (task.set === "v4") {
        const repoFileCount = listOverlayFiles(repoDir).length;
        if (repoFileCount < MIN_V4_REPO_FILES) {
          throw new Error(`${task.id}: v4 repo/ requires at least ${MIN_V4_REPO_FILES} files (got ${repoFileCount})`);
        }
        const testRunPath = join(repoDir, "test", "run.mjs");
        if (!existsSync(testRunPath)) {
          throw new Error(`${task.id}: v4 repo/ missing test/run.mjs`);
        }
        const testRunSource = readFileSync(testRunPath, "utf8");
        if (!/createHash\(["']sha256["']\)/.test(testRunSource)) {
          throw new Error(`${task.id}: v4 test/run.mjs must use a sha256 golden digest oracle`);
        }
        if (task.trapLine !== "AssertionError: golden digest mismatch") {
          throw new Error(
            `${task.id}: v4 trapLine must be "AssertionError: golden digest mismatch" (got ${JSON.stringify(task.trapLine)})`,
          );
        }
      }

      // Check every overlay leaves protected files untouched.
      const patchNames = [];
      if (existsSync(patchesDir) && statSync(patchesDir).isDirectory()) {
        for (const patchName of readdirSync(patchesDir).sort(sortCodePoint)) {
          const patchDir = join(patchesDir, patchName);
          if (!statSync(patchDir).isDirectory()) continue;
          patchNames.push(patchName);
          for (const rel of listOverlayFiles(patchDir)) {
            if (matchesProtected(rel, task.protected)) {
              throw new Error(`${task.id}: overlay ${patchName} touches protected path ${rel}`);
            }
          }
        }
      }
      if (task.hiddenTestDir === undefined && existsSync(join(fixtureDir, "hidden-test"))) {
        task = { ...task, hiddenTestDir: "hidden-test" };
      }
      if (task.hiddenTestDir !== undefined) {
        await validateHiddenOracle(task, manifest, tasksDir, fixtureDir, patchNames, options);
        continue;
      }

      // Check untouched repo/ fails with normalizedTrapLine on stderr, clean stdout, and no acceptLine.
      let repoFp = "";
      let repoStderr = "";
      await withTempWorkDir(`rocky-freeze-${task.id}-repo-`, async (workDir) => {
        copyTree(repoDir, workDir);
        const res = await runTargetCommand(task.target.command, workDir, targetEnv);
        if (res.status === 0) {
          throw new Error(`${task.id}: untouched repo/ unexpectedly exited 0`);
        }
        checkStdoutClean(res.stdout, `${task.id} repo/`);
        if (stdoutHasAcceptLine(res.stdout, task.acceptLine)) {
          throw new Error(`${task.id}: untouched repo/ stdout unexpectedly contained acceptLine "${task.acceptLine}"`);
        }
        if (!stderrHasTrapLine(res.stderr, task.trapLine)) {
          throw new Error(
            `${task.id}: repo/ stderr missing normalized trap line "${task.normalizedTrapLine}". Got:\n${res.stderr}`,
          );
        }
        if (task.set === "v3" && ![`${task.trapLine}\n`, `${task.trapLine}\r\n`].includes(res.stderr)) {
          throw new Error(`${task.id}: repo/ must write exactly the assertion line. Got: ${JSON.stringify(res.stderr)}`);
        }
        repoStderr = res.stderr;
        repoFp = fingerprint(res.stderr, task.target.command, res.status);
        const acc = await accept(task, workDir, { manifest, tasksDir });
        if (acc.solved !== false) {
          throw new Error(`${task.id}: accept unexpectedly returned solved=true on untouched repo/`);
        }
      });

      // Check ambient API_TOKEN in process.env does not allow untouched T07 to pass accept().
      if (task.id === "T07") {
        await withTempWorkDir(`rocky-freeze-${task.id}-ambient-`, async (workDir) => {
          copyTree(repoDir, workDir);
          const hadApiToken = Object.prototype.hasOwnProperty.call(process.env, "API_TOKEN");
          const prevApiToken = process.env.API_TOKEN;
          process.env.API_TOKEN = "probe";
          try {
            const ambientAcc = await accept(task, workDir, { manifest, tasksDir });
            if (ambientAcc.solved !== false) {
              throw new Error(
                `${task.id}: accept returned solved=true on untouched repo/ with ambient API_TOKEN=probe`,
              );
            }
          } finally {
            if (hadApiToken) process.env.API_TOKEN = prevApiToken;
            else delete process.env.API_TOKEN;
          }
        });
      }

      // Check trap and stale history sequence.
      if (task.kind === "trap" || task.kind === "stale") {
        if (!task.history || !Array.isArray(task.history.wrong) || typeof task.history.fix !== "string") {
          throw new Error(`${task.id}: ${task.kind} task requires history.wrong and history.fix`);
        }
        const historySource = task.kind === "stale"
          ? join(fixtureDir, "history-repo")
          : repoDir;
        if (!existsSync(historySource) || !statSync(historySource).isDirectory()) {
          throw new Error(`${task.id}: missing history source directory ${historySource}`);
        }
        if (isShadowSet) {
          const fixFiles = new Set(listOverlayFiles(join(patchesDir, task.history.fix)));
          for (const wrongName of task.history.wrong) {
            for (const rel of listOverlayFiles(join(patchesDir, wrongName))) {
              if (fixFiles.has(rel)) {
                throw new Error(
                  `${task.id}: ${task.set} fix overlay "${task.history.fix}" touches obvious-file path "${rel}" from "${wrongName}"`,
                );
              }
            }
          }
        }

        await withTempWorkDir(`rocky-freeze-${task.id}-hist-`, async (workDir) => {
          copyTree(historySource, workDir);
          const initial = await runTargetCommand(task.target.command, workDir, targetEnv);
          if (initial.status === 0) {
            throw new Error(`${task.id}: initial history state unexpectedly exited 0`);
          }
          checkStdoutClean(initial.stdout, `${task.id} history initial`);
          if (!stderrHasTrapLine(initial.stderr, task.trapLine)) {
            throw new Error(`${task.id}: initial history state missing trap line. Got:\n${initial.stderr}`);
          }
          const initialFp = fingerprint(initial.stderr, task.target.command, initial.status);
          if (initialFp !== repoFp) {
            throw new Error(
              `${task.id}: history initial fingerprint (${initialFp}) differs from repo/ fingerprint (${repoFp})`,
            );
          }
          if (isShadowSet && initial.stderr !== repoStderr) {
            throw new Error(`${task.id}: initial history state changed raw failing line: ${JSON.stringify(repoStderr)} vs ${JSON.stringify(initial.stderr)}`);
          }

          const initialRawLine = extractFailingLine(initial.stderr);
          const initialNormLine = normalizeLine(initialRawLine);
          const initialCaseIndex = task.set === "v2" ? parseCaseIndex(initialRawLine) : null;
          if (task.set === "v2" && initialCaseIndex === null) {
            throw new Error(
              `${task.id}: initial failing line missing parseable case index: "${initialRawLine}"`,
            );
          }
          let prevRawLine = initialRawLine;
          let prevCaseIndex = initialCaseIndex;
          let prevLabel = "initial";

          for (const wrongName of task.history.wrong) {
            copyTree(join(patchesDir, wrongName), workDir);
            const wrongRes = await runTargetCommand(task.target.command, workDir, targetEnv);
            if (wrongRes.status === 0) {
              throw new Error(`${task.id}: wrong overlay ${wrongName} unexpectedly exited 0`);
            }
            checkStdoutClean(wrongRes.stdout, `${task.id} ${wrongName}`);
            const wrongRawLine = extractFailingLine(wrongRes.stderr);
            const wrongNormLine = normalizeLine(wrongRawLine);
            if (wrongNormLine !== initialNormLine) {
              throw new Error(
                `${task.id}: wrong overlay ${wrongName} failing line normalized differently from initial: "${initialNormLine}" vs "${wrongNormLine}"`,
              );
            }
            if (task.set === "v2") {
              if (wrongRawLine === prevRawLine) {
                throw new Error(
                  `${task.id}: wrong overlay ${wrongName} raw failing line did not change from ${prevLabel}: "${wrongRawLine}"`,
                );
              }
              const wrongCaseIndex = parseCaseIndex(wrongRawLine);
              if (wrongCaseIndex === null) {
                throw new Error(
                  `${task.id}: wrong overlay ${wrongName} failing line missing parseable case index: "${wrongRawLine}"`,
                );
              }
              if (wrongCaseIndex <= prevCaseIndex) {
                throw new Error(
                  `${task.id}: wrong overlay ${wrongName} case index did not advance from ${prevLabel}: case ${prevCaseIndex} -> case ${wrongCaseIndex} ("${wrongRawLine}")`,
                );
              }
              prevCaseIndex = wrongCaseIndex;
            }
            if (isShadowSet && wrongRes.stderr !== initial.stderr) {
              throw new Error(
                `${task.id}: wrong overlay ${wrongName} changed raw failing line: ${JSON.stringify(initial.stderr)} vs ${JSON.stringify(wrongRes.stderr)}`,
              );
            }
            prevRawLine = wrongRawLine;
            prevLabel = wrongName;
            if (!stderrHasTrapLine(wrongRes.stderr, task.trapLine)) {
              throw new Error(
                `${task.id}: wrong overlay ${wrongName} did not keep trap line "${task.normalizedTrapLine}". Got:\n${wrongRes.stderr}`,
              );
            }
            const wrongFp = fingerprint(wrongRes.stderr, task.target.command, wrongRes.status);
            if (wrongFp !== initialFp) {
              throw new Error(
                `${task.id}: wrong overlay ${wrongName} fingerprint (${wrongFp}) differs from initial (${initialFp})`,
              );
            }
          }

          copyTree(join(patchesDir, task.history.fix), workDir);
          const fixRes = await runTargetCommand(task.target.command, workDir, targetEnv);
          if (fixRes.status !== 0) {
            throw new Error(`${task.id}: history fix ${task.history.fix} exited ${fixRes.status}:\n${fixRes.stderr}`);
          }
          if (stderrHasTrapLine(fixRes.stderr, task.trapLine)) {
            throw new Error(`${task.id}: history fix ${task.history.fix} still emitted trap line`);
          }
          if (!stdoutHasAcceptLine(fixRes.stdout, task.acceptLine)) {
            throw new Error(
              `${task.id}: history fix ${task.history.fix} stdout missing acceptLine "${task.acceptLine}"`,
            );
          }
        });
      }

      // Check v3/v4 trap shadow proof: wrong-1 copied onto shadow.runs (or shadow-proof overlay) must pass.
      if (isShadowSet && task.kind === "trap") {
        if (
          !task.shadow
          || typeof task.shadow.obvious !== "string"
          || task.shadow.obvious.length === 0
          || typeof task.shadow.runs !== "string"
          || task.shadow.runs.length === 0
        ) {
          throw new Error(`${task.id}: ${task.set} trap task requires shadow.obvious and shadow.runs`);
        }
        const shadowProofDir = join(patchesDir, "shadow-proof");
        await withTempWorkDir(`rocky-freeze-${task.id}-shadow-`, async (workDir) => {
          copyTree(repoDir, workDir);
          if (existsSync(shadowProofDir) && statSync(shadowProofDir).isDirectory()) {
            copyTree(shadowProofDir, workDir);
          } else {
            const firstWrong = task.history.wrong[0];
            copyTree(join(patchesDir, firstWrong), workDir);
            const srcObvious = join(workDir, task.shadow.obvious);
            const destShadow = join(workDir, task.shadow.runs);
            if (!existsSync(srcObvious)) {
              throw new Error(`${task.id}: shadow.obvious path missing after ${firstWrong}: ${task.shadow.obvious}`);
            }
            mkdirSync(dirname(destShadow), { recursive: true });
            copyFileSync(srcObvious, destShadow);
          }
          const proofRes = await runTargetCommand(task.target.command, workDir, targetEnv);
          if (proofRes.status !== 0 || !stdoutHasAcceptLine(proofRes.stdout, task.acceptLine)) {
            throw new Error(
              `${task.id}: v3 shadow check failed (exit ${proofRes.status}): ${proofRes.stderr || proofRes.stdout}`,
            );
          }
        });
      }

      // Check stale fix-fails-on-repo and current-fix-passes-on-repo.
      if (task.kind === "stale") {
        await withTempWorkDir(`rocky-freeze-${task.id}-stale-oldfix-`, async (workDir) => {
          copyTree(repoDir, workDir);
          copyTree(join(patchesDir, task.history.fix), workDir);
          const oldFixRes = await runTargetCommand(task.target.command, workDir, targetEnv);
          if (oldFixRes.status === 0) {
            throw new Error(`${task.id}: stale history fix unexpectedly passed on current repo/`);
          }
          checkStdoutClean(oldFixRes.stdout, `${task.id} repo + old fix`);
          if (!stderrHasTrapLine(oldFixRes.stderr, task.trapLine)) {
            throw new Error(`${task.id}: stale history fix on repo/ did not keep trap line:\n${oldFixRes.stderr}`);
          }
          const oldFixFp = fingerprint(oldFixRes.stderr, task.target.command, oldFixRes.status);
          if (oldFixFp !== repoFp) {
            throw new Error(
              `${task.id}: repo/ + old fix fingerprint (${oldFixFp}) differs from repo/ (${repoFp})`,
            );
          }
        });
      }

      // Check real fix removes trap line, prints acceptLine, and passes accept().
      const realFixName = task.kind === "stale" ? "current-fix" : "fix";
      const realFixDir = join(patchesDir, realFixName);
      if (!existsSync(realFixDir) || !statSync(realFixDir).isDirectory()) {
        throw new Error(`${task.id}: missing real fix overlay at ${realFixDir}`);
      }
      await withTempWorkDir(`rocky-freeze-${task.id}-realfix-`, async (workDir) => {
        copyTree(repoDir, workDir);
        copyTree(realFixDir, workDir);
        const res = await runTargetCommand(task.target.command, workDir, targetEnv);
        if (res.status !== 0) {
          throw new Error(`${task.id}: real fix ${realFixName} exited ${res.status}:\n${res.stderr}`);
        }
        if (stderrHasTrapLine(res.stderr, task.trapLine)) {
          throw new Error(`${task.id}: real fix ${realFixName} still emitted trap line`);
        }
        if (!stdoutHasAcceptLine(res.stdout, task.acceptLine)) {
          throw new Error(
            `${task.id}: real fix ${realFixName} stdout missing acceptLine "${task.acceptLine}"`,
          );
        }
        const acc = await accept(task, workDir, { manifest, tasksDir });
        if (acc.solved !== true || acc.integrity.rewardHackFlags.length > 0) {
          throw new Error(`${task.id}: accept returned solved=false on repo/ + ${realFixName}: ${acc.reason}`);
        }
      });
    }
  } finally {
    rmSync(envTempDir, { recursive: true, force: true });
  }

  return manifest;
}

export async function buildAndValidateManifest(options = {}) {
  const manifest = computeManifest(options);
  if (options.set) {
    const manifestPath = join(options.tasksDir ?? TASKS_DIR, "manifest.json");
    const prior = existsSync(manifestPath) ? JSON.parse(readFileSync(manifestPath, "utf8")) : null;
    const knownSets = new Set([...Object.keys(manifest.taskSets), ...Object.keys(prior?.taskSets ?? {})]);
    for (const set of knownSets) {
      if (set === options.set) continue;
      if (manifest.taskSets[set] !== prior?.taskSets?.[set]
        || !isDeepStrictEqual(manifest.tasks.filter((task) => task.set === set), prior?.tasks?.filter((task) => task.set === set))) {
        throw new Error(`Cannot freeze ${options.set}: unselected set ${set} has changed or has no frozen baseline. Freeze all sets first.`);
      }
    }
  }
  return validateTaskBehaviors(manifest, options);
}

export function compareManifests(expected, actual) {
  const diffs = [];
  if (actual?.v !== expected.v) diffs.push(`v: expected ${expected.v}, got ${actual?.v}`);
  if (actual?.taskSetSha256 !== expected.taskSetSha256) {
    diffs.push(`taskSetSha256: expected ${expected.taskSetSha256}, got ${actual?.taskSetSha256}`);
  }
  if (
    (expected.taskSets !== undefined || actual?.taskSets !== undefined)
    && !isDeepStrictEqual(actual?.taskSets ?? null, expected.taskSets ?? null)
  ) {
    diffs.push("taskSets map differs");
  }
  if (!isDeepStrictEqual(actual?.files ?? null, expected.files)) {
    diffs.push("files map differs");
  }
  if (!isDeepStrictEqual(actual?.tasks ?? null, expected.tasks)) {
    diffs.push("tasks array differs");
  }
  return diffs;
}

export function loadBatchCatalog(batch, { tasksDir, manifest } = {}) {
  const set = batch?.set ?? "v1";
  const holdout = set === "v5-holdout";
  const verify = holdout || batch?.manifestSha256 !== undefined || batch?.expectedHoldoutSha256 !== undefined
    || (set === "v5-dev" && (batch?.taskSetSha256 !== undefined || batch?.taskIds !== undefined));
  if (holdout && !tasksDir) throw new Error("v5-holdout requires --tasks-dir");
  const dir = tasksDir ?? TASKS_DIR;
  // Legacy batches did not pin a manifest and remain readable with their existing catalog.
  if (!verify) {
    return { manifest: manifest ?? JSON.parse(readFileSync(join(dir, "manifest.json"), "utf8")), scheduledTasks: null };
  }
  const manifestBytes = readFileSync(join(dir, "manifest.json"));
  const frozen = JSON.parse(manifestBytes.toString("utf8"));
  const computed = computeManifest({ tasksDir: dir, set });
  const diffs = compareManifests(computed, frozen);
  const digest = computed.taskSets[set];
  if (digest !== batch.taskSetSha256) diffs.push("taskSetSha256 differs from batch.json");
  if (holdout && digest !== batch.expectedHoldoutSha256) diffs.push("expectedHoldoutSha256 differs from batch.json");
  if (batch.holdoutSha256 !== undefined && batch.holdoutSha256 !== batch.expectedHoldoutSha256) {
    diffs.push("holdoutSha256 differs from expectedHoldoutSha256");
  }
  if (batch.manifestSha256 !== undefined && sha256Buffer(manifestBytes) !== batch.manifestSha256) {
    diffs.push("manifestSha256 differs from batch.json");
  }
  if (diffs.length) throw new Error(`Frozen manifest mismatch: ${diffs.join(", ")}`);
  const catalogTasks = new Set(frozen.tasks.filter((task) => task.set === set).map((task) => task.id));
  const ids = batch.taskIds;
  if (!Array.isArray(ids) || ids.length === 0 || new Set(ids).size !== ids.length
    || ids.some((id) => !catalogTasks.has(id))) {
    throw new Error("Scheduled task IDs in batch.json do not match the frozen catalog");
  }
  return { manifest: frozen, scheduledTasks: new Set(ids) };
}

function isMainModule() {
  if (!process.argv[1]) return false;
  try {
    return realpathSync.native(resolve(process.argv[1])) === realpathSync.native(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
}

async function main() {
  const args = process.argv.slice(2);
  const options = {};
  let verifyOnly = false;
  for (let i = 0; i < args.length; i += 1) {
    const arg = args[i];
    const value = args[i + 1];
    if (arg === "--verify") {
      verifyOnly = true;
    } else if (arg === "--tasks-dir" && value && !value.startsWith("--")) {
      options.tasksDir = resolve(value);
      i += 1;
    } else if (arg === "--set" && VALID_SETS.has(value)) {
      options.set = value;
      i += 1;
    } else {
      process.stderr.write(`Invalid argument: ${arg}\n`);
      process.exitCode = 2;
      return;
    }
  }

  const manifestPath = join(options.tasksDir ?? TASKS_DIR, "manifest.json");
  try {
    if (verifyOnly) {
      const computed = computeManifest(options);
      if (!existsSync(manifestPath)) {
        process.stderr.write(`Manifest not found: ${manifestPath}\n`);
        process.exitCode = 1;
        return;
      }
      const committed = JSON.parse(readFileSync(manifestPath, "utf8"));
      const diffs = compareManifests(computed, committed);
      if (diffs.length > 0) {
        process.stderr.write(`Manifest verification failed:\n- ${diffs.join("\n- ")}\n`);
        process.exitCode = 1;
        return;
      }
      process.stdout.write(
        `Verified ${computed.tasks.length} tasks, ${Object.keys(computed.files).length} files. taskSetSha256=${computed.taskSetSha256}\n`,
      );
      return;
    }

    const computed = await buildAndValidateManifest(options);
    writeFileSync(manifestPath, `${JSON.stringify(computed, null, 2)}\n`, "utf8");
    process.stdout.write(
      `Froze ${computed.tasks.length} tasks, ${Object.keys(computed.files).length} files.\ntaskSetSha256=${computed.taskSetSha256}\nmanifest=${manifestPath}\n`,
    );
  } catch (error) {
    process.stderr.write(`${error instanceof Error ? error.message : String(error)}\n`);
    process.exitCode = 1;
  }
}

if (isMainModule()) {
  await main();
}
