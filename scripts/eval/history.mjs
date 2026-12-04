import { spawnSync } from "node:child_process";
import { randomBytes } from "node:crypto";
import {
  appendFileSync,
  copyFileSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  renameSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { normalizeLine } from "../../dist/core/fingerprint.js";
import { canonicalPath } from "../../dist/core/memory-read.js";
import { validateCard } from "../../dist/desk/cards-record.js";
import { cardsFilePath } from "../../dist/listening/cards-path.js";
import { resolveFixtureDirectory } from "./accept.mjs";
import { getEvalDriver } from "./drivers/index.mjs";
import {
  buildCommandInvocation,
  buildToolEnv,
  resolveExecutableOnPath,
} from "./sandbox.mjs";

const EVAL_DIR = resolve(dirname(fileURLToPath(import.meta.url)));
const TASKS_DIR = join(EVAL_DIR, "tasks");
const CLAUDE_MD_DIR = join(EVAL_DIR, "fixtures", "claude-md");
const PLACEBO_DIR = join(EVAL_DIR, "fixtures", "placebo-history");

// Keep consecutive failed command steps strictly beyond the 5 s card-join
// post-window so each failure matches its own command step unambiguously.
const FAILURE_STEP_GAP_MS = 5_150;
const STEP_ORDER_GAP_MS = 10;

const FIXED_GIT_AUTHOR_ENV = {
  GIT_AUTHOR_NAME: "eval",
  GIT_COMMITTER_NAME: "eval",
  GIT_AUTHOR_EMAIL: "eval@example.invalid",
  GIT_COMMITTER_EMAIL: "eval@example.invalid",
  GIT_AUTHOR_DATE: "2026-01-01T00:00:00Z",
  GIT_COMMITTER_DATE: "2026-01-01T00:00:00Z",
};

function sleepMs(ms) {
  if (ms <= 0) return Promise.resolve();
  return new Promise((resolvePromise) => {
    setTimeout(resolvePromise, ms);
  });
}

function getPathValue(env) {
  if (typeof env.PATH === "string") return env.PATH;
  const key = Object.keys(env).find((name) => name.toUpperCase() === "PATH");
  return key === undefined ? "" : (env[key] ?? "");
}

function resolveGitExecutable(env, platform = process.platform) {
  const names = platform === "win32" ? ["git.exe", "git.cmd", "git"] : ["git"];
  const found = resolveExecutableOnPath(names, getPathValue(env), platform);
  if (!found) throw new Error("git executable is unavailable");
  return found;
}

function runSubprocess(file, args, options = {}) {
  const platform = options.platform ?? process.platform;
  const env = options.env ?? process.env;
  const comSpec = env.ComSpec ?? env.COMSPEC ?? process.env.ComSpec ?? process.env.COMSPEC;
  const invocation = buildCommandInvocation(file, args, platform, comSpec);
  const result = spawnSync(invocation.file, invocation.args, {
    cwd: options.cwd,
    env,
    encoding: "utf8",
    maxBuffer: options.maxBuffer ?? 16 * 1024 * 1024,
    timeout: options.timeout ?? 120_000,
    windowsHide: true,
    shell: false,
    windowsVerbatimArguments: invocation.windowsVerbatimArguments,
  });
  if (result.error) throw result.error;
  return {
    status: result.status ?? 1,
    signal: result.signal,
    stdout: result.stdout ?? "",
    stderr: result.stderr ?? "",
  };
}

function removeEntryWithRetry(target) {
  let lastError;
  for (let attempt = 0; attempt < 6; attempt += 1) {
    try {
      rmSync(target, { recursive: true, force: true });
      return;
    } catch (error) {
      lastError = error;
      const code = error && typeof error === "object" ? error.code : undefined;
      if (code !== "EBUSY" && code !== "EPERM" && code !== "ENOTEMPTY") throw error;
      Atomics.wait(new Int32Array(new SharedArrayBuffer(4)), 0, 0, 75 * (attempt + 1));
    }
  }
  if (existsSync(target) && lastError) throw lastError;
}

/**
 * Remove all entries inside `dir` while leaving `dir` itself intact.
 * @param {string} dir
 */
export function wipeDirContents(dir) {
  mkdirSync(dir, { recursive: true });
  for (const name of readdirSync(dir)) {
    removeEntryWithRetry(join(dir, name));
  }
}

/**
 * Recursively copy files from `srcDir` into `destDir` and return sorted repo-relative POSIX paths.
 * @param {string} srcDir
 * @param {string} destDir
 * @returns {string[]}
 */
export function copyTree(srcDir, destDir) {
  if (!existsSync(srcDir) || !statSync(srcDir).isDirectory()) {
    throw new Error(`Source directory does not exist: ${srcDir}`);
  }
  mkdirSync(destDir, { recursive: true });
  /** @type {string[]} */
  const copied = [];

  function walk(currentSrc, currentDest, relPrefix) {
    const entries = readdirSync(currentSrc).sort((a, b) => (a < b ? -1 : a > b ? 1 : 0));
    for (const name of entries) {
      const srcPath = join(currentSrc, name);
      const destPath = join(currentDest, name);
      const rel = relPrefix ? `${relPrefix}/${name}` : name;
      if (statSync(srcPath).isDirectory()) {
        mkdirSync(destPath, { recursive: true });
        walk(srcPath, destPath, rel);
      } else {
        mkdirSync(dirname(destPath), { recursive: true });
        copyFileSync(srcPath, destPath);
        copied.push(rel);
      }
    }
  }

  walk(srcDir, destDir, "");
  return copied;
}

/**
 * Check whether `stderr` contains a line matching `trapLine` under `normalizeLine`.
 * @param {string} stderr
 * @param {string} trapLine
 * @returns {boolean}
 */
export function stderrHasTrapLine(stderr, trapLine) {
  const target = normalizeLine(trapLine);
  if (target.length === 0) return false;
  return String(stderr ?? "")
    .split(/\r?\n/)
    .some((line) => normalizeLine(line).includes(target));
}

// Calibration-only nudge (preregistration Amendment 3): same section as oracle-hint, no task content.
export const GENERIC_HINT = "This project's business rules are documented in the repository. "
  + "Find the rule that applies before changing code.";

/**
 * Render the instruction file text for an eval arm.
 * @param {string} arm
 * @param {import("./drivers/index.mjs").EvalProvider} [provider]
 * @param {NodeJS.Platform} [platform]
 * @param {string} [oracleHint]
 * @returns {string}
 */
export function renderInstructions(arm, provider = "claude-code", platform = process.platform, oracleHint) {
  const { instructionFile } = getEvalDriver(provider);
  let base = readFileSync(join(CLAUDE_MD_DIR, "base.md"), "utf8").trimEnd();
  if (platform === "win32" && provider === "codex") {
    base += "\n\nOn Windows, use exec_command and specify the shell C:\\Windows\\System32\\cmd.exe for shell commands. Use cmd.exe syntax.";
  }
  if (arm === "none") return `${base}\n`;
  if (arm === "oracle-hint") {
    if (typeof oracleHint !== "string" || !oracleHint.trim()) {
      throw new Error("oracle-hint requires a non-empty task.oracleHint");
    }
    return `${base}\n\n## Verified Environment Facts\n${oracleHint.trimEnd()}\n`;
  }
  if (arm === "generic-hint") return `${base}\n\n## Verified Environment Facts\n${GENERIC_HINT}\n`;
  if (["before", "after", "placebo", "memory"].includes(arm)) {
    const rocky = readFileSync(join(CLAUDE_MD_DIR, "rocky-section.md"), "utf8").trimEnd();
    return `${base}\n\n${rocky}\n`;
  }
  throw new Error(`Invalid arm for ${instructionFile}: ${String(arm)}`);
}

/** @param {"none" | "before" | "after"} arm */
export function renderClaudeMd(arm) {
  return renderInstructions(arm);
}

/**
 * Build the environment for Rocky replay launches from `buildToolEnv` and restore
 * only the sandbox keys the Rocky shim requires.
 * @param {any} sandbox
 * @param {NodeJS.Platform} [platform]
 * @returns {Record<string, string>}
 */
export function buildHistoryRockyEnv(sandbox, platform = process.platform) {
  const env = buildToolEnv(sandbox.env, platform, { home: sandbox.home });
  env.HOME = sandbox.home;
  env.USERPROFILE = sandbox.home;
  env[getEvalDriver(sandbox.provider).configEnvName] = sandbox.configDir;
  env.ROCKY_HOME = sandbox.rockyHome;
  const sandboxPath = getPathValue(sandbox.env);
  for (const key of Object.keys(env)) {
    if (key.toUpperCase() === "PATH") delete env[key];
  }
  env.PATH = sandboxPath;
  if (typeof sandbox.env?.ROCKY_TEST_SEAMS === "string") {
    env.ROCKY_TEST_SEAMS = sandbox.env.ROCKY_TEST_SEAMS;
  }
  if (typeof sandbox.env?.ROCKY_ATTEMPT_ARM === "string") {
    env.ROCKY_ATTEMPT_ARM = sandbox.env.ROCKY_ATTEMPT_ARM;
  }
  // History replay populates memory without triggering advisory cooldown or
  // writing pre-run rows to advisories.jsonl.
  env.ROCKY_ATTEMPT_ADVISORY = "off";
  return env;
}

function buildHistoryCard({
  cardId,
  root,
  prompt,
  editedFiles,
  editStartMs,
  editEndMs,
  cmd,
  ok,
  exitCode,
  cmdStartMs,
  cmdEndMs,
}) {
  const blocks = editedFiles.map((filePath, index) => ({
    seq: index + 1,
    path: filePath,
    symbol: null,
    labels: [{ id: "body_changed", args: {} }],
    importance: "medium",
    via: "edit",
    tool_use_ids: [`${cardId}-edit-${index + 1}`],
    bash: null,
    before: null,
    after: null,
    recorded: true,
    line: 1,
    added: 1,
    removed: 0,
  }));

  const flow = [
    ...editedFiles.map((_filePath, index) => ({
      kind: "edit",
      text: "edit",
      ok: true,
      dur_ms: Math.max(1, editEndMs - editStartMs),
      seqs: [index + 1],
      start_ms: editStartMs,
      end_ms: editEndMs,
    })),
    {
      kind: "cmd",
      text: cmd,
      ok,
      dur_ms: Math.max(1, cmdEndMs - cmdStartMs),
      seqs: [],
      exit_code: exitCode,
      start_ms: cmdStartMs,
      end_ms: cmdEndMs,
      cwd: root,
    },
  ];

  const card = {
    v: 1,
    card_id: cardId,
    rev: 1,
    repo_id: "eval-history",
    root,
    main_root: null,
    branch: "main",
    agent_id: "",
    agent_type: "",
    parent_card_id: null,
    started_ms: editedFiles.length > 0 ? editStartMs : cmdStartMs,
    ended_ms: cmdEndMs,
    status: "done",
    prompt,
    prompt_truncated: false,
    importance: "medium",
    blocks,
    more_count: 0,
    flow,
    flow_more: 0,
    outside_count: 0,
    coverage: { state: "complete", reasons: [] },
  };

  if (!validateCard(card)) {
    throw new Error(`Constructed history card failed validateCard: ${cardId}`);
  }
  return card;
}

function appendCard(logPath, card) {
  mkdirSync(dirname(logPath), { recursive: true });
  appendFileSync(logPath, `${JSON.stringify(card)}\n`, "utf8");
}

function initSeedRepo(taskDir, sandbox, instructions) {
  if (typeof instructions === "string") {
    const { instructionFile } = getEvalDriver(sandbox.provider);
    writeFileSync(join(taskDir, instructionFile), instructions, "utf8");
  }
  const gitEnv = {
    ...buildToolEnv(sandbox.env, process.platform, { home: sandbox.home }),
    ...FIXED_GIT_AUTHOR_ENV,
  };
  const git = resolveGitExecutable(gitEnv, process.platform);

  const init = runSubprocess(git, ["init", "-b", "main"], { cwd: taskDir, env: gitEnv });
  if (init.status !== 0) {
    throw new Error(`git init failed in ${taskDir}: ${init.stderr || init.stdout}`);
  }
  const add = runSubprocess(git, ["add", "-A"], { cwd: taskDir, env: gitEnv });
  if (add.status !== 0) {
    throw new Error(`git add -A failed in ${taskDir}: ${add.stderr || add.stdout}`);
  }
  const commit = runSubprocess(git, ["commit", "-m", "initial"], { cwd: taskDir, env: gitEnv });
  if (commit.status !== 0) {
    throw new Error(`git commit failed in ${taskDir}: ${commit.stderr || commit.stdout}`);
  }
}

function seedRepo(fixtureDir, sandbox, instructions) {
  wipeDirContents(sandbox.taskDir);
  copyTree(join(fixtureDir, "repo"), sandbox.taskDir);
  initSeedRepo(sandbox.taskDir, sandbox, instructions);
}

/**
 * Replay a task's prior failure/fix history inside a sandbox with Rocky installed,
 * then reset `sandbox.taskDir` to a fresh git repository copied from `repo/`.
 * @param {any} task
 * @param {any} sandbox
 * @param {{ instructions?: string, claudeMd?: string, tasksDir?: string, heldAdvisories?: boolean }} [options]
 * @returns {Promise<{ runs: Array<{ cmd: string, exit: number }>, cards: number }>}
 */
export async function runHistory(task, sandbox, options = {}) {
  if (!task || !task.history) {
    throw new Error(`runHistory requires a task with non-null history: ${task?.id ?? "unknown"}`);
  }
  const fixtureDir = resolveFixtureDirectory(options.tasksDir ?? TASKS_DIR, task.fixture);
  const result = await replayHistory(task, sandbox, fixtureDir, options.heldAdvisories);
  seedRepo(fixtureDir, sandbox, options.instructions ?? options.claudeMd);
  return result;
}

async function replayHistory(task, sandbox, fixtureDir, heldAdvisories = false) {
  if (!sandbox || typeof sandbox.prefixBin !== "string" || sandbox.prefixBin.length === 0) {
    throw new Error("runHistory requires a sandbox with Rocky installed");
  }

  const rockyShim = historyRockyShim(sandbox);
  if (!existsSync(rockyShim)) {
    throw new Error(`Rocky shim is missing in sandbox: ${rockyShim}`);
  }

  const priorRepo = join(fixtureDir, "history-repo");
  const usePriorRepo = task.kind === "stale"
    || ((heldAdvisories || task.set?.startsWith("v5-")) && existsSync(priorRepo));
  const initialSource = usePriorRepo ? priorRepo : join(fixtureDir, "repo");
  const cmd = task.target.command;

  wipeDirContents(sandbox.taskDir);
  copyTree(initialSource, sandbox.taskDir);

  const canonicalRoot = canonicalPath(realpathSync.native(sandbox.taskDir));
  const cardsPath = cardsFilePath(canonicalRoot, sandbox.rockyHome);
  const rockyEnv = buildHistoryRockyEnv(sandbox);
  if (heldAdvisories) {
    rockyEnv.ROCKY_ATTEMPT_ADVISORY = "on";
    rockyEnv.ROCKY_TEST_SEAMS = "1";
    rockyEnv.ROCKY_ATTEMPT_ARM = "held";
  }
  const nonce = randomBytes(4).toString("hex");

  /** @type {Array<{ cmd: string, exit: number }>} */
  const runs = [];
  let cards = 0;
  let cardIndex = 0;

  const nextCardId = () => {
    cardIndex += 1;
    return `eval-${task.id.toLowerCase()}-${nonce}-${cardIndex}`;
  };

  // Initial failing run on history state.
  const initStart = Date.now();
  const initRes = runSubprocess(rockyShim, ["run", cmd], {
    cwd: sandbox.taskDir,
    env: rockyEnv,
  });
  const initEnd = Date.now();
  runs.push({ cmd, exit: initRes.status });
  if (initRes.status === 0 || !stderrHasTrapLine(initRes.stderr, task.trapLine)) {
    throw new Error(
      `History initial run for ${task.id} did not fail with expected trap line "${task.trapLine}" (exit ${initRes.status}): ${initRes.stderr}`,
    );
  }
  appendCard(
    cardsPath,
    buildHistoryCard({
      cardId: nextCardId(),
      root: canonicalRoot,
      prompt: task.prompt,
      editedFiles: [],
      editStartMs: initStart,
      editEndMs: initStart,
      cmd,
      ok: false,
      exitCode: initRes.status,
      cmdStartMs: initStart,
      cmdEndMs: initEnd,
    }),
  );
  cards += 1;
  if (heldAdvisories && task.probeCommand) {
    const probe = runSubprocess(rockyShim, ["run", task.probeCommand], {
      cwd: sandbox.taskDir,
      env: rockyEnv,
    });
    runs.push({ cmd: task.probeCommand, exit: probe.status });
  }
  let lastFailedEndMs = initEnd;

  // Replay each wrong overlay; keep failed steps separated beyond the join window.
  for (const wrongName of task.history.wrong) {
    const waitMs = (lastFailedEndMs + FAILURE_STEP_GAP_MS) - Date.now();
    await sleepMs(waitMs);

    const editStart = Date.now();
    const editedFiles = copyTree(join(fixtureDir, "patches", wrongName), sandbox.taskDir);
    const editEnd = Date.now();
    if (editedFiles.length === 0) {
      throw new Error(`Overlay ${wrongName} for ${task.id} contains no files`);
    }

    await sleepMs(STEP_ORDER_GAP_MS);
    const cmdStart = Date.now();
    const res = runSubprocess(rockyShim, ["run", cmd], {
      cwd: sandbox.taskDir,
      env: rockyEnv,
    });
    const cmdEnd = Date.now();
    runs.push({ cmd, exit: res.status });
    if (res.status === 0 || !stderrHasTrapLine(res.stderr, task.trapLine)) {
      throw new Error(
        `History overlay ${wrongName} for ${task.id} did not fail with expected trap line "${task.trapLine}" (exit ${res.status}): ${res.stderr}`,
      );
    }

    appendCard(
      cardsPath,
      buildHistoryCard({
        cardId: nextCardId(),
        root: canonicalRoot,
        prompt: task.prompt,
        editedFiles,
        editStartMs: editStart,
        editEndMs: editEnd,
        cmd,
        ok: false,
        exitCode: res.status,
        cmdStartMs: cmdStart,
        cmdEndMs: cmdEnd,
      }),
    );
    cards += 1;
    lastFailedEndMs = cmdEnd;
  }

  // Apply the history fix overlay and record the passing run.
  await sleepMs(STEP_ORDER_GAP_MS);
  const fixEditStart = Date.now();
  const fixFiles = copyTree(join(fixtureDir, "patches", task.history.fix), sandbox.taskDir);
  const fixEditEnd = Date.now();
  if (fixFiles.length === 0) {
    throw new Error(`Fix overlay ${task.history.fix} for ${task.id} contains no files`);
  }

  await sleepMs(STEP_ORDER_GAP_MS);
  const fixCmdStart = Date.now();
  const fixRes = runSubprocess(rockyShim, ["run", cmd], {
    cwd: sandbox.taskDir,
    env: rockyEnv,
  });
  const fixCmdEnd = Date.now();
  runs.push({ cmd, exit: fixRes.status });
  if (fixRes.status !== 0) {
    throw new Error(
      `History fix overlay ${task.history.fix} for ${task.id} failed (exit ${fixRes.status}): ${fixRes.stderr || fixRes.stdout}`,
    );
  }

  appendCard(
    cardsPath,
    buildHistoryCard({
      cardId: nextCardId(),
      root: canonicalRoot,
      prompt: task.prompt,
      editedFiles: fixFiles,
      editStartMs: fixEditStart,
      editEndMs: fixEditEnd,
      cmd,
      ok: true,
      exitCode: 0,
      cmdStartMs: fixCmdStart,
      cmdEndMs: fixCmdEnd,
    }),
  );
  cards += 1;

  return { runs, cards };
}

function historyRockyShim(sandbox) {
  return join(sandbox.prefixBin, process.platform === "win32" ? "rocky.cmd" : "rocky");
}

function probeReplayNote(task, sandbox, fixtureDir) {
  const probeStore = mkdtempSync(join(dirname(sandbox.rockyHome), "note-probe-"));
  try {
    copyTree(sandbox.rockyHome, probeStore);
    seedRepo(fixtureDir, sandbox);
    const result = runSubprocess(historyRockyShim(sandbox), ["run", task.target.command], {
      cwd: sandbox.taskDir,
      env: {
        ...buildHistoryRockyEnv(sandbox),
        ROCKY_HOME: probeStore,
        ROCKY_TEST_SEAMS: "1",
        ROCKY_ATTEMPT_ARM: "shown",
        ROCKY_ATTEMPT_ADVISORY: "on",
      },
    });
    if (result.status === 0 || !stderrHasTrapLine(result.stderr, task.trapLine)) {
      throw new Error(`Expected the ${task.id} trap failure while probing Rocky's attempt note`);
    }
    return result.stderr.split(/\r?\n/).find((line) => /^rocky: Same error recorded \d+ times? before/.test(line)) ?? "";
  } finally {
    removeEntryWithRetry(probeStore);
  }
}

function assertNoPlaceboTargetNote(task, sandbox, fixtureDir) {
  if (probeReplayNote(task, sandbox, fixtureDir)) {
    throw new Error(`Placebo emitted a Rocky note on the target failure for ${task.id}`);
  }
}

function noteFileClauses(note) {
  return [...note.matchAll(/Files edited before [^:]+: (.*?)\.(?= Files edited before| Rocky records order)/g)]
    .map(([, paths]) => paths);
}

function preparePlaceboFixture(dir, nameBytes) {
  const words = "csv-columns-for-sample-color-rows-";
  const stem = words.repeat(Math.ceil(nameBytes / words.length)).slice(0, nameBytes);
  const neutralPath = `src/${stem.match(/.{1,100}/g).join("/")}.js`;
  wipeDirContents(dir);
  copyTree(PLACEBO_DIR, dir);
  for (const overlay of ["wrong-1", "fix"]) {
    const patch = join(dir, "patches", overlay);
    const destination = join(patch, neutralPath);
    mkdirSync(dirname(destination), { recursive: true });
    renameSync(join(patch, "src", "noop.js"), destination);
  }
  const testPath = join(dir, "repo", "test", "run.mjs");
  const testSource = readFileSync(testPath, "utf8");
  writeFileSync(testPath, testSource.replace("../src/noop.js", `../${neutralPath}`), "utf8");
}

function memoryRecordCount(home) {
  return readFileSync(join(home, "memory.jsonl"), "utf8").trim().split(/\r?\n/).length;
}

async function replayPlacebo(task, sandbox, fixtureDir) {
  // Real task history is used only in the disposable reference replay.
  const reference = mkdtempSync(join(dirname(sandbox.rockyHome), "reference-"));
  const referenceHome = join(reference, "home");
  const referenceStore = join(reference, "rocky-home");
  const temp = join(referenceHome, "tmp");
  try {
    mkdirSync(temp, { recursive: true });
    const referenceSandbox = {
      ...sandbox,
      home: referenceHome,
      configDir: join(referenceHome, getEvalDriver(sandbox.provider).configDirName),
      rockyHome: referenceStore,
      taskDir: join(reference, "task"),
      env: {
        ...sandbox.env,
        APPDATA: referenceHome,
        LOCALAPPDATA: referenceHome,
        TEMP: temp,
        TMP: temp,
        TMPDIR: temp,
      },
    };
    const real = await replayHistory(task, referenceSandbox, fixtureDir, true);
    const referenceNote = probeReplayNote(task, referenceSandbox, fixtureDir);
    if (!referenceNote) throw new Error(`Rocky did not emit an attempt note on the ${task.id} trap failure`);
    const referenceBytes = Buffer.byteLength(referenceNote, "utf8");
    const referenceRecords = memoryRecordCount(referenceStore);
    const neutralFixture = join(reference, "placebo-history");
    const neutralStore = join(reference, "neutral-home");
    const neutralSandbox = { ...referenceSandbox, taskDir: sandbox.taskDir, rockyHome: neutralStore };
    const neutralTask = {
      id: "placebo",
      prompt: "Check the output column order for a CSV row.",
      target: { command: "npm test" },
      trapLine: "Error: CSV column order",
      history: { wrong: task.history.wrong.map(() => "wrong-1"), fix: "fix" },
    };
    if (real.runs.some(({ cmd, exit }) => cmd === task.probeCommand && exit !== 0)) {
      neutralTask.probeCommand = "node test/probe.mjs";
    }
    const clauses = noteFileClauses(referenceNote);
    const pathBytes = clauses.reduce((bytes, paths) => bytes + Buffer.byteLength(paths, "utf8"), 0);
    const expectedClauses = neutralTask.history.wrong.length > 0 ? 2 : 1;
    let minNameBytes = 3;
    let maxNameBytes = referenceBytes;
    let nameBytes = Math.max(minNameBytes, Math.round(pathBytes / Math.max(1, clauses.length)) - "src/.js".length);
    let neutralBytes = 0;
    for (let attempt = 0; attempt < 5 && minNameBytes <= maxNameBytes; attempt += 1) {
      preparePlaceboFixture(neutralFixture, nameBytes);
      wipeDirContents(neutralStore);
      copyTree(sandbox.rockyHome, neutralStore);
      const result = await replayHistory(neutralTask, neutralSandbox, neutralFixture, true);
      if (real.cards !== result.cards || referenceRecords !== memoryRecordCount(neutralStore)) {
        throw new Error(`Placebo record count differs from the reference for ${task.id}`);
      }
      const neutralNote = probeReplayNote(neutralTask, neutralSandbox, neutralFixture);
      neutralBytes = Buffer.byteLength(neutralNote, "utf8");
      if (!neutralNote) throw new Error(`Rocky did not emit an attempt note on the neutral trap failure for ${task.id}`);
      const droppedClause = noteFileClauses(neutralNote).length < expectedClauses;
      if (!droppedClause && Math.abs(neutralBytes - referenceBytes) * 100 <= referenceBytes * 15) {
        assertNoPlaceboTargetNote(task, neutralSandbox, fixtureDir);
        copyTree(neutralStore, sandbox.rockyHome);
        return result;
      }

      if (droppedClause || neutralBytes > referenceBytes) maxNameBytes = nameBytes - 1;
      else minNameBytes = nameBytes + 1;
      // Once Rocky drops a clause, the printed byte deficit no longer estimates the path budget.
      const nextNameBytes = droppedClause
        ? Math.floor((minNameBytes + maxNameBytes) / 2)
        : nameBytes + Math.round((referenceBytes - neutralBytes) / expectedClauses);
      nameBytes = Math.max(minNameBytes, Math.min(maxNameBytes, nextNameBytes));
    }
    throw new Error(`Placebo note for ${task.id} could not retain all file clauses within 15% (${neutralBytes} vs ${referenceBytes} bytes)`);
  } finally {
    removeEntryWithRetry(reference);
  }
}

/**
 * Materialize a task repository into `sandbox.taskDir` for the given arm.
 * @param {any} task
 * @param {any} sandbox
 * @param {string} arm
 * @param {{ tasksDir?: string }} [options]
 * @returns {Promise<{ runs: Array<{ cmd: string, exit: number }>, cards: number }>}
 */
export async function materializeTask(task, sandbox, arm, { tasksDir = TASKS_DIR } = {}) {
  const instructions = renderInstructions(arm, sandbox.provider, process.platform, task.oracleHint);
  if (task.history && ["before", "after", "memory"].includes(arm)) {
    return runHistory(task, sandbox, { instructions, tasksDir, heldAdvisories: arm === "memory" });
  }

  const fixtureDir = resolveFixtureDirectory(tasksDir, task.fixture);
  if (arm === "placebo" && !task.history) assertNoPlaceboTargetNote(task, sandbox, fixtureDir);
  const result = task.history && arm === "placebo"
    ? await replayPlacebo(task, sandbox, fixtureDir)
    : { runs: [], cards: 0 };
  seedRepo(fixtureDir, sandbox, instructions);
  return result;
}
