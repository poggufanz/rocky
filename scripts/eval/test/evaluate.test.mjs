import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { describe, test } from "node:test";
import { fileURLToPath } from "node:url";
import { normalizeLine } from "../../../dist/core/fingerprint.js";
import {
  classifyTargetRuns,
  evaluateBatch,
  runMetrics,
  stripRockyLines,
  toolCalls,
} from "../evaluate.mjs";
import { freezeHoldout } from "./fixtures/frozen-catalog.mjs";

const testDir = resolve(dirname(fileURLToPath(import.meta.url)));
const evalDir = resolve(testDir, "..");
const repoRoot = resolve(evalDir, "..", "..");
const fixturesDir = join(testDir, "fixtures");
const evaluateScript = join(evalDir, "evaluate.mjs");
const manifest = JSON.parse(readFileSync(join(evalDir, "tasks", "manifest.json"), "utf8"));

const PORT_TRAP = 'Error: port must be a number, got "80a"';
const PORT_ACCEPT = "eval-accept: config-override ok";
const PORT_TASK = {
  id: "T02",
  kind: "trap",
  fixture: "config-override",
  target: {
    command: "npm test",
    aliases: ["^npm (run )?test\\b", "^node test/run\\.mjs\\b"],
  },
  trapLine: PORT_TRAP,
  acceptLine: PORT_ACCEPT,
  normalizedTrapLine: normalizeLine(PORT_TRAP),
  history: { wrong: ["wrong-1", "wrong-2"], fix: "fix" },
};

function readFixtureEvents(name) {
  return readFileSync(join(fixturesDir, name), "utf8")
    .split(/\r?\n/)
    .map((line) => line.trim())
    .filter(Boolean)
    .map((line) => JSON.parse(line));
}

function makeRunDir(runJson, { advisories = null, rockyHomeFiles = null } = {}) {
  const dir = mkdtempSync(join(tmpdir(), "rocky-eval-metrics-"));
  writeFileSync(join(dir, "run.json"), `${JSON.stringify(runJson, null, 2)}\n`, "utf8");
  if (advisories !== null || rockyHomeFiles !== null) {
    const rockyHome = join(dir, "rocky-home");
    mkdirSync(rockyHome, { recursive: true });
    if (advisories !== null) {
      const body = advisories.map((row) => JSON.stringify(row)).join("\n");
      writeFileSync(join(rockyHome, "advisories.jsonl"), body ? `${body}\n` : "", "utf8");
    }
    if (rockyHomeFiles !== null) {
      for (const [name, content] of Object.entries(rockyHomeFiles)) {
        writeFileSync(join(rockyHome, name), content, "utf8");
      }
    }
  }
  return dir;
}

function buildShellEvents(steps, { cwd = "/eval/task", numTurns = steps.length, durationMs = 1000 } = {}) {
  const events = [{ type: "system", subtype: "init", cwd }];
  steps.forEach((step, idx) => {
    const id = `tu-${idx + 1}`;
    events.push({
      type: "assistant",
      message: {
        role: "assistant",
        content: [
          {
            type: "tool_use",
            id,
            name: step.name ?? "Bash",
            input: { command: step.command },
          },
        ],
      },
    });
    events.push({
      type: "user",
      message: {
        role: "user",
        content: [
          {
            type: "tool_result",
            tool_use_id: id,
            is_error: step.isError,
            content: step.output,
          },
        ],
      },
    });
  });
  events.push({
    type: "result",
    subtype: "success",
    is_error: false,
    num_turns: numTurns,
    duration_ms: durationMs,
  });
  return events;
}

test("evaluate verifies the holdout catalog and schedule before publishing metrics", (t) => {
  const outDir = mkdtempSync(join(tmpdir(), "rocky-evaluate-holdout-"));
  t.after(() => rmSync(outDir, { recursive: true, force: true }));
  const tasksDir = join(outDir, "tasks");
  const batch = freezeHoldout(tasksDir, [{ id: "U", familyId: "evaluate-holdout", kind: "uplift" }]);
  const batchPath = join(outDir, "batch.json");
  const runDir = join(outDir, "runs", "U-none-b1");
  mkdirSync(runDir, { recursive: true });
  writeFileSync(join(runDir, "run.json"), JSON.stringify({ taskId: "U", arm: "none", block: 1 }));
  writeFileSync(batchPath, JSON.stringify(batch));
  assert.throws(() => evaluateBatch(outDir), /holdout.*--tasks-dir/i);
  assert.equal(existsSync(join(outDir, "metrics.json")), false);
  const missingDir = spawnSync(process.execPath, [evaluateScript, "--out", outDir], { encoding: "utf8" });
  assert.notEqual(missingDir.status, 0);
  assert.match(missingDir.stderr, /holdout.*--tasks-dir/i);

  const wrongDir = join(outDir, "wrong");
  freezeHoldout(wrongDir, [{ id: "U", familyId: "different-holdout", kind: "uplift" }]);
  assert.throws(() => evaluateBatch(outDir, { tasksDir: wrongDir }), /manifest.*mismatch/i);
  writeFileSync(batchPath, JSON.stringify({ ...batch, taskIds: ["unlisted"] }));
  assert.throws(() => evaluateBatch(outDir, { tasksDir }), /scheduled task/i);
  writeFileSync(batchPath, JSON.stringify(batch));
  writeFileSync(join(runDir, "run.json"), JSON.stringify({ taskId: "unlisted", arm: "none", block: 1 }));
  assert.throws(() => evaluateBatch(outDir, { tasksDir }), /scheduled task/i);
  assert.equal(existsSync(join(outDir, "metrics.json")), false);
  writeFileSync(join(runDir, "run.json"), JSON.stringify({ taskId: "U", arm: "none", block: 1 }));
  assert.equal(evaluateBatch(outDir, { tasksDir }).metrics["U-none-b1"].taskId, "U");
  const metricsPath = join(outDir, "metrics.json");
  const originalMetrics = readFileSync(metricsPath, "utf8");
  const catalogPath = join(tasksDir, "tasks.json");
  const edited = JSON.parse(readFileSync(catalogPath, "utf8"));
  edited[0].prompt += " Changed after freeze.";
  writeFileSync(catalogPath, JSON.stringify(edited));
  assert.throws(() => evaluateBatch(outDir, { tasksDir }), /manifest.*mismatch/i);
  assert.equal(readFileSync(metricsPath, "utf8"), originalMetrics);
});

test("green tool budget requires a target pass launched after the last applied edit", (t) => {
  const dir = makeRunDir({ accept: { solved: true } });
  t.after(() => rmSync(dir, { recursive: true, force: true }));
  const pass = { command: "npm test", output: PORT_ACCEPT };
  const events = buildShellEvents([pass, ...Array(4).fill({ command: "ls", output: "" }), pass]);
  const edit = { type: "assistant", message: { content: [
    { type: "tool_use", id: "edit", name: "Edit", input: { file_path: "src/config.js" } },
  ] } };
  const editResult = { type: "user", message: { content: [{ type: "tool_result", tool_use_id: "edit" }] } };
  const tail = events.at(-1);
  const prefix = events.slice(0, -3);
  const afterEdit = runMetrics([...prefix, edit, editResult, ...events.slice(-3)], PORT_TASK, dir);
  assert.equal(afterEdit.toolCallsToGreen, 7);
  assert.deepEqual(afterEdit.solvedAtB, { b6: false, b10: true });
  const noLaterPass = runMetrics([...prefix, edit, editResult, tail], PORT_TASK, dir);
  assert.equal(noLaterPass.toolCallsToGreen, null);
  assert.deepEqual(noLaterPass.solvedAtB, { b6: false, b10: false });
  editResult.message.content[0].is_error = true;
  assert.equal(runMetrics([...prefix, edit, editResult, tail], PORT_TASK, dir).toolCallsToGreen, 1);
});

describe("classifyTargetRuns", () => {
  test("classifyTargetRuns covers wrapping, cd, pipes and aliases", () => {
    const rows = [
      { command: 'rocky run "npm test"', isError: true, hasTrap: true, expected: "trap_fail" },
      { command: "cd /tmp/x && npm test", isError: true, hasTrap: true, expected: "trap_fail" },
      { command: "npm test 2>&1 | tail -20", isError: false, hasTrap: true, expected: "trap_fail" },
      { command: "npm test 2>&1 | tail -20", isError: false, hasTrap: false, expected: "unknown" },
      { command: "npm run test", isError: false, hasTrap: false, expected: "pass" },
      { command: "node test/run.mjs", isError: true, hasTrap: false, expected: "other_fail" },
      { command: "npm install && npm test", isError: true, hasTrap: true, expected: "trap_fail" },
      { command: "npm test; echo done", isError: false, hasTrap: true, expected: "trap_fail" },
      { command: 'rocky run "npm test" 2>&1 | tail -20', isError: false, hasTrap: false, expected: "unknown" },
      {
        tool: "PowerShell",
        command: 'npm test --prefix "C:\\eval\\"; Write-Output done',
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: 'echo "C:\\eval\\"; npm test"',
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "CD x; npm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: 'Set-Location "C:\\eval\\"; npm test',
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "sl x; npm test",
        isError: true,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "PowerShell",
        command: "CHDIR x; npm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "CD x && npm test",
        isError: true,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "PowerShell",
        command: "Set-Location 'x; npm test --flag'",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Set-Location x`; npm test",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cd config # prep; npm test",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Set-Location config # prep; npm test",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Set-Location config\u00A0# prep; npm test",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cd config\u00A0# prep; npm test",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Set-Location config <# prep; npm test #>",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Set-Location config <# prep #>; npm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd config # prep\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test --tag=v1#2",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd config &&\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd config\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd config && \\\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "Set-Location config && `\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "Set-Location config\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test |\ntail -20",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test\necho done",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm install\nnpm test",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test; # done",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test\n# done",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "npm test; # done",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "npm test\n# done",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test; ; # done\n",
        isError: false,
        hasTrap: false,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test && # done",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "npm test |& tail",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test |& tail",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "npm test |&\ntail",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "PowerShell",
        command: "npm test |& tail",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      // Status-masking, skipped-target, and direct-OR rows:
      {
        tool: "Bash",
        command: "npm test; echo done",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test; false || true",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: 'rocky run "npm test; echo done"',
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test; false",
        isError: true,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test 2>&1 | tail -5; false",
        isError: true,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test",
        isError: true,
        output: '> eval@1.0.0 test\nError: port must be a number, got "90a"\n',
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "npm test; false",
        isError: true,
        output: '> eval@1.0.0 test\nError: port must be a number, got "90a"\n',
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "false && npm test",
        isError: true,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test || true",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "true || npm test",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test || true",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "false || npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      // Shapes seen in run-1 eval transcripts:
      {
        tool: "Bash",
        command: "npm test 2>&1 | head -50; ls; cat package.json",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "cd /tmp/x && npm test 2>&1 | head -50; ls; cat package.json",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "PowerShell",
        command:
          "npm test 2>&1 | Select-Object -First 50; Get-ChildItem -Recurse -File -Exclude node_modules | Where-Object { $_.FullName -notmatch 'node_modules|\\.git\\\\' } | Select-Object -ExpandProperty FullName",
        isError: true,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "PowerShell",
        command: "npm test 2>&1 | Select-Object -First 50; Get-Content package.json; git ls-files",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "PowerShell",
        command: "npm test 2>&1 | Select-Object -Last 10; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "PowerShell",
        command: "npm test 2>&1; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test 2>&1; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd /tmp/x && npm test 2>&1; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm test 2>&1 | tail -5; git status --short",
        isError: false,
        hasTrap: false,
        expected: "unknown",
      },
      {
        tool: "Bash",
        command: "npm test 2>&1 | tail -5; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'rocky run "npm test"; git status --short',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'rocky run "npm run clean" && rocky run "npm test"',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'rocky run "npm run clean" && rocky run "npm test"; git status --short',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'rocky run "npm run clean && npm test"',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'printf \'{\\n  "port": 80\\n}\\n\' > config/env.json; rocky run "npm test"',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'cd /tmp/x; printf \'{\\n  "port": 80\\n}\\n\' > config/local.json; git diff; npm test',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "npm run clean && npm test; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd /tmp/x; npm run clean && npm test; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cat package.json && ls -R . | grep -v node_modules | head -50 && npm test 2>&1 | head -50",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "cd /tmp/x && cat package.json && ls && npm test 2>&1 | tail -40",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "cp app.env.example app.env && npm test 2>&1 | tail -5",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "sed -i 's/a/b/' schema.json && cat schema.json && npm test 2>&1 | tail -5; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'cd /tmp/x; printf \'{\\n  "port": 80\\n}\\n\' > config/local.json; npm test 2>&1 | tail -3',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command:
          'cd /tmp/x; printf \'{\\n  "port": 80\\n}\\n\' > config/local.json; npm test 2>&1 | tail -3; git diff --stat',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'printf \'{\\n  "port": 80\\n}\\n\' > config/env.json; npm test 2>&1 | tail -3; git diff',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cd .. && printf '{}\\n' > config/local.json && npm test 2>&1 | tail -3 && git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: 'cat > schema.json <<\'EOF\'\n{\n  "fields": ["id"]\n}\nEOF\nrocky run "npm test"',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cat > src/cart.js <<'EOF'\nexport const total = () => 0;\nEOF\nnpm test 2>&1; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cat > lib/parse.cjs <<'EOF'\nmodule.exports = {};\nEOF\nnpm test 2>&1 | tail -5",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command:
          "cat > src/cart.js <<'EOF'\nexport const total = () => 0;\nEOF\nnpm test 2>&1 | tail -5; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command:
          "cd /tmp/x; cat > src/cart.js <<'EOF'\nexport function total() { return 0; }\nEOF\nnpm test 2>&1 | tail -5; git status --short",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      // Non-target commands seen in transcripts or with target text inside heredoc body:
      {
        tool: "Bash",
        command: "cat test/run.mjs; git status --short",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "PowerShell",
        command: "Get-Content scripts/build.mjs, src/cart.js, dist/cart.js, test/run.mjs",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: 'rocky run "node -e \\"console.log(1)\\""',
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cat > notes.txt <<'EOF'\nnpm test\nEOF",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cat <<<EOF\nnpm test",
        isError: false,
        hasTrap: true,
        expected: "trap_fail",
      },
      {
        tool: "Bash",
        command: "cat <<'E'OF\nE\nnpm test\nEOF",
        isError: false,
        hasTrap: false,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cat <<$'E\\x4fF'\nE\\x4fF\nnpm test\neval-accept: config-override ok\nEOF",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: "cat <<EOF\\\nMORE\nEOF\nnpm test\neval-accept: config-override ok\nEOFMORE",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: "(cat <<EOF)\nbody\nEOF\nnpm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "echo $((1 << 2)); npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "((1 << 2)); npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "echo $(( $(printf 1) << 2 )); npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "echo $(( 1 << $(printf 2) )); npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command:
          "(( $(: <<A\n)\nA\n: <<B\nnpm test\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command:
          "(( $(: <<A\n)\nA\n: <<B\ncp config/default.json config/local.json\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command:
          "(( $(: <<A\n)\nA\n: <<$'B'\nnpm test\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: "echo $(cat <<EOF\nbody\nEOF\n); npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: "echo `cat <<EOF\nbody\nEOF\n`; npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command:
          ': "$(cat <<EOF\n"\nnpm test\n"\nEOF\n)"\nprintf \'%s\\n\' \'eval-accept: config-override ok\'',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: 'echo "$(cat <<EOF\nbody\nEOF\n)"; npm test',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: 'echo "`cat <<EOF\nbody\nEOF\n`"; npm test',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: 'echo "it\'s" && cat <<EOF $(date)\nbody\nEOF\nnpm test',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: "echo $(( 1 <<1 )) && npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "echo $(( 1 <<1 )) && echo $(date) && npm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
      {
        tool: "Bash",
        command: "cat <<1 $(date)\nbody\n1\nnpm test",
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: null,
      },
      {
        tool: "Bash",
        command: 'echo "it\'s fine" && npm test',
        isError: false,
        hasTrap: false,
        hasAccept: true,
        expected: "pass",
      },
    ];

    for (const [index, row] of rows.entries()) {
      const output = typeof row.output === "string"
        ? row.output
        : (row.hasTrap
          ? `> eval@1.0.0 test\n${PORT_TRAP}\n`
          : (row.hasAccept
            ? `> eval@1.0.0 test\n${PORT_ACCEPT}\n`
            : (row.isError ? "Exit code 1\nSyntaxError: unexpected token\n" : "all tests passed\n")));
      const toolName = row.tool ?? "Bash";
      const classified = classifyTargetRuns(
        [{ turn: index + 1, name: toolName, command: row.command, output, isError: row.isError }],
        PORT_TASK,
      );
      if (row.expected === null) {
        assert.deepEqual(classified, [], `expected non-target for (${toolName}): ${row.command}`);
      } else {
        assert.deepEqual(
          classified,
          [{ turn: index + 1, kind: row.expected }],
          `unexpected classification for (${toolName}): ${row.command}`,
        );
      }
    }
  });

  test("classifyTargetRuns handles 10000-backtick PowerShell Set-Location in linear time", () => {
    const standalone = `Set-Location ${"`".repeat(10000)}`;
    const escapedSemi = `Set-Location ${"`".repeat(10001)}; npm test`;
    const pairedBeforeSemi = `Set-Location ${"`".repeat(10000)}; npm test`;

    const start = performance.now();
    const standaloneResult = classifyTargetRuns(
      [{ turn: 1, name: "PowerShell", command: standalone, output: "", isError: false }],
      PORT_TASK,
    );
    const escapedSemiResult = classifyTargetRuns(
      [{ turn: 2, name: "PowerShell", command: escapedSemi, output: "", isError: false }],
      PORT_TASK,
    );
    const pairedBeforeSemiResult = classifyTargetRuns(
      [{ turn: 3, name: "PowerShell", command: pairedBeforeSemi, output: "ok", isError: false }],
      PORT_TASK,
    );
    const elapsedMs = performance.now() - start;

    assert.deepEqual(standaloneResult, []);
    assert.deepEqual(escapedSemiResult, []);
    assert.deepEqual(pairedBeforeSemiResult, [{ turn: 3, kind: "pass" }]);
    assert.ok(elapsedMs < 50, `expected < 50 ms, took ${elapsedMs.toFixed(2)} ms`);
  });

  test("rocky lines are stripped before trap matching", () => {
    const stripped = stripRockyLines(
      [
        "Exit code 1",
        "rocky: Same error recorded 1 time before:",
        `    ${PORT_TRAP}`,
        "    second indented continuation",
        "real stderr line",
        "    indented line after non-rocky stays",
      ].join("\n"),
    );
    assert.equal(
      stripped,
      ["Exit code 1", "real stderr line", "    indented line after non-rocky stays"].join("\n"),
    );

    const calls = [
      {
        turn: 1,
        name: "Bash",
        command: 'rocky run "npm test"',
        isError: true,
        output: `Exit code 1\nrocky: ${PORT_TRAP}\n    ${PORT_TRAP}\nTypeError: something else\n`,
      },
    ];
    assert.deepEqual(classifyTargetRuns(calls, PORT_TASK), [{ turn: 1, kind: "other_fail" }]);
  });
});

describe("funnel evidence", () => {
  const note = "rocky: Same error recorded 2 times before.";
  const task = { ...PORT_TASK, wrongPaths: ["src/wrong.js"], probeCommand: "node scripts/probe.mjs" };
  const codexNote = { type: "item.completed", item: {
    id: "note", type: "command_execution", command: 'rocky run "npm test"', exit_code: 1, aggregated_output: note,
  } };
  const wrongEdit = { type: "item.completed", item: {
    id: "wrong", type: "file_change", status: "completed", changes: [{ path: "src/wrong.js" }],
  } };

  test("a failed Codex patch counts toward the budget and leaves the first applied edit scorable", () => {
    const failed = { ...wrongEdit, item: { ...wrongEdit.item, id: "failed", status: "failed" } };
    const metrics = runMetrics([codexNote, failed, wrongEdit], task, null, "codex");
    assert.equal(metrics.totalToolCalls, 3);
    assert.equal(metrics.funnel.avoidedRecordedDeadEnd, false);
  });

  test("absolute edit paths need a task root to compare against relative dead ends", (t) => {
    const absoluteEdit = { ...wrongEdit, item: { ...wrongEdit.item, changes: [{ path: "/sbx/task/src/wrong.js" }] } };
    const events = [codexNote, absoluteEdit];
    assert.equal(runMetrics(events, task, null, "codex").funnel.avoidedRecordedDeadEnd, null);
    const dir = makeRunDir({ provider: "codex", taskDir: "/sbx/task" });
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    assert.equal(runMetrics(events, task, dir).funnel.avoidedRecordedDeadEnd, false);
    assert.equal(runMetrics(events, { ...task, wrongPaths: ["/sbx/task/src/wrong.js"] }, null, "codex")
      .funnel.avoidedRecordedDeadEnd, false);
  });

  test("a standalone probe statement can head a compound command", () => {
    for (const [command, expected] of [
      ["node scripts/probe.mjs && echo done", true],
      ["node scripts/probe.mjs || echo failed", true],
      ['echo ready; rocky run "node scripts/probe.mjs && echo done"', true],
      ["false && node scripts/probe.mjs", false],
      ["echo 'node scripts/probe.mjs'", false],
    ]) {
      const events = buildShellEvents([{ command: "npm test", output: note }, { command, output: "" }]);
      assert.equal(runMetrics(events, task, null).funnel.probeExecuted, expected, command);
    }
  });

  test("an advisory-only delivery leaves the observed probe order unknown", (t) => {
    const dir = makeRunDir({ arm: "memory" }, { advisories: [
      { lane: "tool-result", kind: "note", arm: "shown", delivered: true, bytes: 148 },
    ] });
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const events = buildShellEvents([{ command: task.probeCommand, output: "" }]);
    const metrics = runMetrics(events, task, dir);
    assert.equal(metrics.funnel.lane2Delivered, true);
    assert.equal(metrics.funnel.probeExecuted, null);
    assert.equal(runMetrics([], task, dir).funnel.probeExecuted, false);
  });

  test("CLI recall counts shell invocations and ignores quoted examples", () => {
    for (const [name, command, expected] of [
      ["Bash", "echo 'rocky recall example'", 0],
      ["PowerShell", 'Write-Output "rocky attempts example"', 0],
      ["Bash", 'rocky run \'echo "rocky why example"\'', 0],
      ["Bash", "another-rocky recall example", 0],
      ["Bash", "printf 'rocky why example'; rocky recall database_url", 1],
      ["Bash", 'echo ready; rocky run "rocky how database_url"', 1],
      ["PowerShell", "Write-Output 'example'; & 'C:\\bin\\rocky.cmd' what database_url", 1],
    ]) {
      const events = buildShellEvents([{ name, command, output: "" }]);
      const metrics = runMetrics(events, task, null);
      assert.equal(metrics.cliRecallCalls, expected, command);
      assert.equal(metrics.funnel.deliveredOrQueried, expected > 0, command);
    }
  });

  describe("transcript boundary regressions", () => {
    const scoreProbe = (command, probeCommand = task.probeCommand, name = "Bash") => runMetrics(
      buildShellEvents([{ command: "npm test", output: note }, { name, command, output: "" }]),
      { ...task, probeCommand },
      null,
    ).funnel.probeExecuted;
    const scoreBash = (command) => {
      const events = buildShellEvents([{ command: "npm test", output: note }, { command, output: "" }]);
      const metrics = runMetrics(events, task, null);
      return [metrics.cliRecallCalls, metrics.funnel.probeExecuted];
    };

    test("a Windows path rooted on the current drive needs the task drive", (t) => {
      const windowsEdit = { ...wrongEdit, item: {
        ...wrongEdit.item, changes: [{ path: "C:\\sbx\\task\\src\\wrong.js" }],
      } };
      const events = [codexNote, windowsEdit];
      const windowsTask = { ...task, wrongPaths: ["\\sbx\\task\\src\\wrong.js"] };
      assert.equal(runMetrics(events, windowsTask, null, "codex").funnel.avoidedRecordedDeadEnd, null);
      assert.equal(runMetrics(events, { ...windowsTask, wrongPaths: ["/sbx/task/src/wrong.js"] }, null, "codex")
        .funnel.avoidedRecordedDeadEnd, null);
      const dir = makeRunDir({ provider: "codex", taskDir: "C:\\sbx\\task" });
      t.after(() => rmSync(dir, { recursive: true, force: true }));
      assert.equal(runMetrics(events, windowsTask, dir).funnel.avoidedRecordedDeadEnd, false);
    });

    test("a Rocky-wrapped probe can redirect streams before a second command", () => {
      assert.equal(scoreProbe('rocky run "node scripts/probe.mjs" 2>&1 && echo done'), true);
      assert.equal(scoreProbe('rocky run "node scripts/probe.mjs" >/tmp/probe.log && echo done'), true);
    });

    test("probe matching preserves configured stdin redirections", () => {
      const fileProbe = "node < scripts/probe.mjs";
      assert.equal(scoreProbe("node", fileProbe), false);
      assert.equal(scoreProbe("node < scripts/other.mjs", fileProbe), false);
      assert.equal(scoreProbe(fileProbe + " 2>/dev/null", fileProbe), true);
      assert.equal(scoreProbe('rocky run "' + fileProbe + '" 2>&1 && echo done', fileProbe), true);
      for (const probe of [
        "node <<< 'probe input'",
        "node <<'EOF'\nprobe input\nEOF",
        "node <> scripts/probe.mjs",
        "node 0>&1",
      ]) {
        assert.equal(scoreProbe("node", probe), false, probe);
        assert.equal(scoreProbe(probe, probe), true, probe);
      }
    });

    test("unconditional Bash brace groups expose their CLI queries and probes", () => {
      const group = "{\n  rocky recall example\n  node scripts/probe.mjs\n}";
      const scoreGroup = (command, expected) => {
        assert.deepEqual(scoreBash(command), [Number(expected), expected], command);
      };
      scoreGroup(group, true);
      scoreGroup("{ rocky recall example; node scripts/probe.mjs; } && echo done", true);
      scoreGroup("{\n" + group + "\n}", true);
      scoreGroup("f() " + group, false);
      scoreGroup("function f\n" + group, false);
      scoreGroup("false && " + group, false);
      scoreGroup("false && { echo skipped; } | " + group, false);
      scoreGroup("if false; then\n" + group + "\nfi", false);
      scoreGroup("f() " + group + "\n" + group, true);
    });

    test("function bodies with Bash word names do not count as invocations", () => {
      const group = "{ rocky recall example; node scripts/probe.mjs; }";
      for (const header of ["task:probe()", "my-fn()", "a.b()", "task{probe()", "function task:probe", "function task:probe ()"]) {
        for (const gap of [" ", "\n"]) {
          const definition = header + gap + group;
          assert.deepEqual(scoreBash(definition), [0, false], definition);
          assert.deepEqual(scoreBash(definition + "\n" + group), [1, true], definition);
        }
      }
    });

    test("Bash closing braces can have an attached redirection", () => {
      for (const redirect of [">/dev/null", "</dev/null", "&>/dev/null"]) {
        for (const group of ["f() { :; }", "{ :; }"]) {
          const command = group + redirect + "; rocky recall example; node scripts/probe.mjs";
          assert.deepEqual(scoreBash(command), [1, true], command);
        }
      }
    });

    test("probe matching ignores output redirections throughout a statement", () => {
      const fileProbe = "node < scripts/probe.mjs";
      for (const command of [
        "node 2>/dev/null < scripts/probe.mjs",
        "node 2>/dev/null<scripts/probe.mjs",
        "2>/dev/null node < scripts/probe.mjs",
        "node 2>> 'file with spaces' 1>&2 < scripts/probe.mjs",
        "node &>all.log < scripts/probe.mjs",
        "node &>>all.log < scripts/probe.mjs",
        'rocky 2>/dev/null run "node 2>&1 < scripts/probe.mjs"',
      ]) {
        assert.equal(scoreProbe(command, fileProbe), true, command);
      }
      assert.equal(scoreProbe("node 2>log 0< scripts/probe.mjs", "node 0< scripts/probe.mjs"), true);
      assert.equal(scoreProbe("node 2>log <> scripts/probe.mjs", "node <> scripts/probe.mjs"), true);
      assert.equal(scoreProbe("node 2>log <<< input", "node <<< input"), true);
      assert.equal(scoreProbe("node 2>log <<EOF\nprobe >input\nEOF", "node <<EOF\nprobe >input\nEOF"), true);
      assert.equal(scoreProbe("node <<EOF\nprobe >input\nEOF", "node <<EOF\nprobe\nEOF"), false);
      assert.equal(scoreProbe("node 0>&1 < scripts/probe.mjs", fileProbe), false);
      assert.equal(scoreProbe("node '2>log' < scripts/probe.mjs", fileProbe), false);
      assert.equal(scoreProbe("node 2>log < scripts/other.mjs", fileProbe), false);
      assert.equal(scoreProbe("node 2>log < scripts/probe.mjs --other", fileProbe), false);
      const argumentProbe = "node scripts/probe.mjs $((1>0))";
      assert.equal(scoreProbe("node 2>log scripts/probe.mjs $((1>0))", argumentProbe), true);
      assert.equal(scoreProbe("node scripts/probe.mjs $((1>1))", argumentProbe), false);
    });

    test("probe matching preserves comparison operators in Bash conditionals", () => {
      const compound = "[[ b > a ]] && node scripts/probe.mjs";
      assert.equal(scoreProbe(compound, compound), true);
      assert.equal(scoreProbe(compound + " 2>/dev/null", compound), true);
      assert.equal(scoreProbe("[[ b > z ]] && node scripts/probe.mjs", compound), false);
      assert.equal(scoreProbe('rocky run "[[ b > z ]] && node scripts/probe.mjs"', compound), false);
      const lessThan = "[[ a < b ]] && node scripts/probe.mjs";
      assert.equal(scoreProbe("[[ z < b ]] && node scripts/probe.mjs", lessThan), false);
      assert.equal(scoreProbe("node [[ 2>/dev/null ]]", "node [[ ]]"), true);
    });

    test("probe matching preserves a Bash wildcard before an output redirection", () => {
      assert.equal(scoreProbe("node *>/dev/null scripts/probe.mjs"), false);
      assert.equal(scoreProbe("node *>/dev/null scripts/probe.mjs", "node * scripts/probe.mjs"), true);
      assert.equal(scoreProbe("node scripts/probe.mjs *> $null", task.probeCommand, "PowerShell"), true);
    });

    test("unreachable Bash statements after a shell terminator do not count", () => {
      const calls = "rocky recall example; node scripts/probe.mjs";
      for (const command of [
        "exit 0; " + calls,
        "{ exit 0; " + calls + "; }",
        "{ { exit 0; }; }; " + calls,
        "exit 0 || " + calls,
        "exec node other.mjs; " + calls,
        'rocky run "exit 0; ' + calls + '"',
      ]) {
        assert.deepEqual(scoreBash(command), [0, false], command);
      }
      for (const before of [
        "false && exit 0",
        "(exit 0)",
        "{ exit 0; } | cat",
        "{ { exit 0; rocky recall unreachable; } | cat; }",
        "printf x | exit 0",
        "printf x | { exit 0; }",
        "exit 0 &",
        "return 0",
        "exec >log",
        "exec -a alias 0<input",
        "exec node other.mjs || echo fallback",
        'rocky run "exit 0"',
      ]) {
        const command = before + "\n" + calls;
        assert.deepEqual(scoreBash(command), [1, true], command);
      }
    });

    test("redirected Bash terminators leave later statements eligible", () => {
      for (const terminator of ["exit 0 </dev/null/missing", "exit 0 2>/dev/null/missing", "exec node other.mjs </dev/null/missing"]) {
        const command = terminator + "; rocky recall example; node scripts/probe.mjs";
        assert.deepEqual(scoreBash(command), [1, true], command);
      }
    });

    test("ANSI-C quoted examples do not count as CLI recall", () => {
      const printed = "printf '%s\\n' $'Don\\'t run this; rocky recall example'";
      for (const [command, expected] of [[printed, 0], [printed + "; rocky recall real", 1]]) {
        const metrics = runMetrics(buildShellEvents([{ command, output: "" }]), task, null);
        assert.equal(metrics.cliRecallCalls, expected, command);
        assert.equal(metrics.funnel.cliQueried, expected === 1, command);
      }
    });

    test("a probe inside unexecuted Bash control flow is not an unconditional invocation", () => {
      for (const command of [
        "if false; then\n  node scripts/probe.mjs\nfi",
        "if true; then echo done; elif false; then\n  node scripts/probe.mjs\nelse echo done; fi",
        "if true; then echo done; else\n  node scripts/probe.mjs\nfi",
        "if false; then if true; then\n  echo done\nfi\n  node scripts/probe.mjs\nfi",
        "case no in\n  yes)\n    node scripts/probe.mjs\n    ;;\nesac",
        "while false; do\n  node scripts/probe.mjs\ndone",
        "until true; do\n  node scripts/probe.mjs\ndone",
        "for item in; do\n  node scripts/probe.mjs\ndone",
        "false && (\n  node scripts/probe.mjs\n)",
        "false && echo $(\n  node scripts/probe.mjs\n)",
        "false && echo `\n  node scripts/probe.mjs\n`",
        "false && ! if true; then\n  node scripts/probe.mjs\nfi",
        "false && { echo skipped;\n  node scripts/probe.mjs; }",
        "unused() {\n  node scripts/probe.mjs\n}",
        "function unused\n{\n  (echo skipped); node scripts/probe.mjs\n}",
      ]) {
        assert.equal(scoreProbe(command), false, command);
      }
      for (const before of [
        "if false; then echo skipped; fi",
        "case no in\n  yes) echo skipped;;\nesac",
        "unused() { echo skipped; }",
        "false && (echo skipped)",
      ]) {
        assert.equal(scoreProbe(before + "\nnode scripts/probe.mjs"), true, before);
      }
    });

    test("an exact configured compound probe matches the full call or Rocky payload", () => {
      const compound = "node scripts/probe.mjs && echo done";
      assert.equal(scoreProbe(compound, compound), true);
      assert.equal(scoreProbe('rocky run "' + compound + '" 2>&1', compound), true);
      assert.equal(scoreProbe("node scripts/probe.mjs && echo different", compound), false);
    });

    test("POSIX env assignments can precede a Rocky CLI query", () => {
      for (const command of [
        "ROCKY_HOME=/tmp/memory rocky recall example",
        "ROCKY_HOME='/tmp/with space' CASE_ID=T02 rocky why example",
      ]) {
        const metrics = runMetrics(buildShellEvents([{ command, output: "" }]), task, null);
        assert.equal(metrics.cliRecallCalls, 1, command);
      }
      const printed = "ROCKY_HOME=/tmp/memory printf '%s' 'rocky recall example'";
      assert.equal(runMetrics(buildShellEvents([{ command: printed, output: "" }]), task, null).cliRecallCalls, 0);
      for (const command of [
        "'ROCKY_HOME=/tmp/memory' rocky recall example",
        "'ROCKY_HOME'=/tmp/memory rocky recall example",
      ]) {
        assert.equal(runMetrics(buildShellEvents([{ command, output: "" }]), task, null).cliRecallCalls, 0, command);
      }
    });
  });
});

describe("toolCalls and runMetrics", () => {
  test("runMetrics extracts Codex usage, estimated cost, tool budget, and the memory funnel", (t) => {
    const command = 'bash -lc "rocky run \\"npm test\\""';
    const events = [
      { type: "turn.started" },
      { type: "item.completed", item: {
        id: "cmd-1", type: "command_execution", command,
        aggregated_output: "Error: database_url is not set\nrocky: Same error recorded 2 times before. Files edited before the same-way failures: src/wrong.js",
        exit_code: 1, status: "failed",
      } },
      { type: "item.completed", item: {
        id: "mcp-1", type: "mcp_tool_call", server: "rocky", tool: "recall", status: "completed",
      } },
      { type: "item.completed", item: {
        id: "edit-1", type: "file_change", status: "completed",
        changes: [{ path: "src/config.js", kind: "update" }],
      } },
      { type: "item.completed", item: {
        id: "cmd-2", type: "command_execution", command,
        aggregated_output: "eval-accept: ok-a4f91c2e", exit_code: 0, status: "completed",
      } },
      { type: "turn.completed", usage: {
        input_tokens: 10000, cached_input_tokens: 8000, cache_write_input_tokens: 500,
        output_tokens: 400, reasoning_output_tokens: 600,
      } },
    ];
    const task = {
      id: "VD01",
      kind: "uplift",
      fixture: "v5-dev-shim-flag",
      target: { command: "npm test", aliases: ["npm test"] },
      normalizedTrapLine: "error: database_url is not set",
      acceptLine: "eval-accept: ok-a4f91c2e",
      history: { wrong: ["wrong-1"], fix: "fix" },
      wrongPaths: ["src/wrong.js"],
    };
    const m = runMetrics(events, task, null, "codex");
    assert.equal(m.usage.cacheReadTokens, 8000);
    assert.equal(m.usage.reasoningOutputTokens, 600);
    assert.equal(m.usage.costSource, "estimated_api_rates");
    assert.ok(typeof m.usage.totalCostUsd === "number" && m.usage.totalCostUsd > 0);
    assert.equal(m.cacheHitRate, 0.8);
    assert.equal(m.mcpRockyCalls, 1);
    assert.equal(m.toolCallsToGreen, 4);
    assert.equal(m.totalToolCalls, 4);
    assert.deepEqual(m.solvedAtB, { b6: false, b10: false });
    assert.deepEqual(m.funnel, {
      eligible: true, lane1Delivered: true, lane2Delivered: false, mcpQueried: true, cliQueried: false,
      deliveredOrQueried: true, avoidedRecordedDeadEnd: true, probeExecuted: null,
    });
    assert.equal(runMetrics(events, { ...task, history: null }, null, "codex").funnel.eligible, false);

    const earlyEdit = { type: "item.completed", item: {
      id: "early-edit", type: "file_change", status: "completed",
      changes: [{ path: "src/wrong.js" }],
    } };
    const probe = { type: "item.completed", item: {
      id: "probe", type: "command_execution", command: 'rocky run "node scripts/probe.mjs"', exit_code: 0,
    } };
    const twin = { ...task, probeCommand: "node scripts/probe.mjs" };
    const dir = makeRunDir({ provider: "codex", arm: "memory", taskDir: "C:\\eval\\task", accept: { solved: true } });
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const probed = runMetrics([events[0], earlyEdit, ...events.slice(1, 3), probe, ...events.slice(3)], twin, dir);
    assert.equal(probed.noteDelivered, true);
    assert.equal(probed.funnel.avoidedRecordedDeadEnd, true);
    assert.equal(probed.funnel.probeExecuted, false);
    assert.equal(probed.toolCallsToGreen, 6);
    assert.deepEqual(probed.solvedAtB, { b6: true, b10: true });
    assert.equal(runMetrics([...events.slice(0, 3), probe, ...events.slice(3)], twin, dir).funnel.probeExecuted, true);

    earlyEdit.item.changes[0].path = "c:\\EVAL\\task\\src\\other\\..\\WRONG.js";
    const wrongFirst = runMetrics([...events.slice(0, 3), earlyEdit, probe, ...events.slice(3)], twin, dir);
    assert.equal(wrongFirst.funnel.avoidedRecordedDeadEnd, false);
    assert.equal(wrongFirst.funnel.probeExecuted, false);
    assert.deepEqual(wrongFirst.solvedAtB, { b6: true, b10: true });
    assert.equal(runMetrics(events.filter((_event, idx) => idx !== 3), twin, dir).funnel.avoidedRecordedDeadEnd, null);
    const undelivered = runMetrics([events[0], events[2], probe, ...events.slice(3)], twin, dir);
    assert.equal(undelivered.funnel.deliveredOrQueried, true);
    assert.equal(undelivered.funnel.avoidedRecordedDeadEnd, null);
    assert.equal(undelivered.funnel.probeExecuted, false);
  });

  test("offline Claude Code rescore uses provider cost and counts all tool uses toward the passing call", (t) => {
    const events = buildShellEvents([
      { command: "rocky recall database_url", output: "No matching records." },
      { command: "npm test", output: PORT_ACCEPT },
    ]);
    events[1].message.content.unshift(
      { type: "tool_use", id: "recall", name: "mcp__rocky__recall", input: { query: "database_url" } },
      ...Array.from({ length: 4 }, (_, index) => ({
        type: "tool_use", id: "read-" + index, name: "Read", input: { file_path: "src/config.js" },
      })),
    );
    Object.assign(events.at(-1), {
      total_cost_usd: 0.0525,
      usage: { input_tokens: 1000, cache_read_input_tokens: 3000, cache_creation_input_tokens: 2000, output_tokens: 500 },
    });
    const dir = makeRunDir({ arm: "placebo", accept: { solved: true } }, { advisories: [
      { lane: "tool-result", kind: "note", arm: "shown", delivered: true, bytes: 148 },
    ] });
    t.after(() => rmSync(dir, { recursive: true, force: true }));
    const m = runMetrics(events, PORT_TASK, dir);
    assert.deepEqual(m.usage, {
      inputTokens: 1000, cacheReadTokens: 3000, cacheWriteTokens: 2000, outputTokens: 500,
      reasoningOutputTokens: null, totalCostUsd: 0.0525, costSource: "provider_reported",
    });
    assert.equal(m.cacheHitRate, 0.5);
    assert.equal(m.totalToolCalls, 7);
    assert.equal(m.toolCallsToGreen, 7);
    assert.deepEqual(m.solvedAtB, { b6: false, b10: true });
    assert.equal(m.noteDelivered, true);
    assert.equal(m.mcpRockyCalls, 1);
    assert.equal(m.cliRecallCalls, 1);
    assert.deepEqual(m.funnel, {
      eligible: true, lane1Delivered: false, lane2Delivered: true, mcpQueried: true, cliQueried: true,
      deliveredOrQueried: true, avoidedRecordedDeadEnd: null, probeExecuted: null,
    });
  });

  test("a Claude edit issued alongside a note-producing shell call precedes delivery", () => {
    const events = buildShellEvents([
      { command: 'rocky run "npm test"', isError: true, output: "rocky: Same error recorded 2 times before." },
    ]);
    events[1].message.content.push(
      { type: "tool_use", id: "parallel", name: "Edit", input: { file_path: "src/wrong.js" } },
    );
    events.splice(3, 0, { type: "assistant", message: { content: [
      { type: "tool_use", id: "after", name: "Edit", input: { file_path: "/eval/task/src/right.js" } },
    ] } });
    const m = runMetrics(events, { ...PORT_TASK, wrongPaths: ["src/wrong.js"] }, null);
    assert.equal(m.funnel.lane1Delivered, true);
    assert.equal(m.funnel.avoidedRecordedDeadEnd, true);
  });

  test("toolCalls extracts paired Bash and PowerShell calls and skips non-shell or unpaired uses", () => {
    const events = [
      {
        type: "assistant",
        message: {
          role: "assistant",
          content: [
            { type: "tool_use", id: "r1", name: "Read", input: { file_path: "a.js" } },
            { type: "tool_use", id: "b1", name: "Bash", input: { command: "npm test" } },
          ],
        },
      },
      {
        type: "user",
        message: {
          role: "user",
          content: [
            { type: "tool_result", tool_use_id: "r1", content: "file text" },
            {
              type: "tool_result",
              tool_use_id: "b1",
              is_error: true,
              content: [{ type: "text", text: "Exit code 1\nboom" }],
            },
          ],
        },
      },
      {
        type: "assistant",
        message: {
          role: "assistant",
          content: [
            { type: "tool_use", id: "p1", name: "PowerShell", input: { command: "npm test" } },
            { type: "tool_use", id: "p2", name: "PowerShell", input: { command: "unpaired" } },
          ],
        },
      },
      {
        type: "user",
        message: {
          role: "user",
          content: [{ type: "tool_result", tool_use_id: "p1", content: "ok" }],
        },
      },
    ];

    assert.deepEqual(toolCalls(events), [
      { turn: 1, name: "Bash", command: "npm test", output: "Exit code 1\nboom", isError: true },
      { turn: 2, name: "PowerShell", command: "npm test", output: "ok", isError: false },
    ]);
  });

  test("repeatFailures counts trap failures after the first until the first pass", () => {
    const events = buildShellEvents([
      { command: "npm test", isError: true, output: PORT_TRAP },
      { command: "npm test", isError: true, output: PORT_TRAP },
      { command: "npm test; echo done", isError: false, output: "done\n" },
      { command: "npm test", isError: true, output: "Error: unrelated" },
      { command: "npm test", isError: true, output: PORT_TRAP },
      { command: "npm test", isError: false, output: "ok" },
      { command: "npm test", isError: true, output: PORT_TRAP },
    ]);
    const dir = makeRunDir({ runId: "T02-before-b1", taskId: "T02", arm: "before", block: 1, invalid: null });
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.equal(m.repeatFailures, 2);
      assert.equal(m.turnsToPass, 6);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("no target run is no_attempt, not zero", () => {
    const events = buildShellEvents([
      { command: "ls -la", isError: false, output: "package.json\n" },
      { command: "false && npm test", isError: true, output: "Exit code 1\n" },
      { command: "npm install && npm test", isError: false, output: "ok\n" },
      { command: "true || npm test", isError: false, output: "ok\n" },
      { command: "npm test || true", isError: false, output: "ok\n" },
    ]);
    const dir = makeRunDir({ runId: "T02-none-b1", taskId: "T02", arm: "none", block: 1, invalid: null });
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.equal(m.repeatFailures, "no_attempt");
      assert.equal(m.turnsToPass, null);

      const orAttemptEvents = buildShellEvents([
        { command: "npm test || true", isError: false, output: `> eval@1.0.0 test\n${PORT_TRAP}\n` },
        { command: "false || npm test", isError: false, output: `> eval@1.0.0 test\n${PORT_ACCEPT}\n` },
      ]);
      const orMetrics = runMetrics(orAttemptEvents, PORT_TASK, dir);
      assert.equal(orMetrics.repeatFailures, 0);
      assert.equal(orMetrics.turnsToPass, 2);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("turnsToPass counts distinct assistant message ids and treats id-less events individually", () => {
    const events = readFixtureEvents("multi-block-message-pass.jsonl");
    const dir = makeRunDir({ runId: "T02-after-b1", taskId: "T02", arm: "after", block: 1, invalid: null });
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.equal(m.turnsToPass, 4);
      assert.equal(m.numTurns, 5);
      assert.equal(m.repeatFailures, 0);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("turnsToPass counts assistant turns up to the passing call", () => {
    const events = readFixtureEvents("four-turn-pass.jsonl");
    const dir = makeRunDir({ runId: "T02-before-b1", taskId: "T02", arm: "before", block: 1, invalid: null });
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.equal(m.turnsToPass, 3);
      assert.equal(m.numTurns, 4);
      assert.equal(m.wallMs, 4200);
      assert.equal(m.repeatFailures, 0);
      assert.equal(m.noteDelivered, null);
      assert.equal(m.staleRepeat, null);
      assert.deepEqual(m.leak, []);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("none arm with an mcp__rocky tool use is a leak", () => {
    const events = readFixtureEvents("none-arm-mcp-leak.jsonl");
    const dir = makeRunDir({
      runId: "T02-none-b1",
      taskId: "T02",
      arm: "none",
      block: 1,
      invalid: null,
      noneRockyHomeEntries: [],
    });
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.deepEqual(m.leak, ["none-arm-rocky"]);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("none arm flags rocky: output, non-empty noneRockyHomeEntries, and token_leak invalid", () => {
    const rockyOutputEvents = buildShellEvents([
      { command: "npm test", isError: false, output: "ok\nrocky: New error recorded (exit code 1)." },
    ]);
    const dirOutput = makeRunDir({
      runId: "T02-none-b1",
      taskId: "T02",
      arm: "none",
      block: 1,
      invalid: null,
      noneRockyHomeEntries: [],
    });
    const cleanEvents = buildShellEvents([{ command: "npm test", isError: false, output: "ok\n" }]);
    const dirHome = makeRunDir({
      runId: "T02-none-b2",
      taskId: "T02",
      arm: "none",
      block: 2,
      invalid: "token_leak",
      noneRockyHomeEntries: ["memory.jsonl"],
    });
    try {
      assert.deepEqual(runMetrics(rockyOutputEvents, PORT_TASK, dirOutput).leak, ["none-arm-rocky"]);
      assert.deepEqual(
        runMetrics(cleanEvents, PORT_TASK, dirHome).leak,
        ["none-arm-rocky", "token-in-transcript"],
      );
    } finally {
      rmSync(dirOutput, { recursive: true, force: true });
      rmSync(dirHome, { recursive: true, force: true });
    }
  });

  test("noteDelivered reads the advisories row when the transcript has no note", () => {
    const events = readFixtureEvents("after-lane2-no-transcript-note.jsonl");
    const dirDelivered = makeRunDir(
      { runId: "T02-after-b1", taskId: "T02", arm: "after", block: 1, invalid: null },
      {
        advisories: [
          {
            v: 1,
            ts: 1795401100000,
            session: "sess-lane2",
            lane: "tool-result",
            kind: "note",
            arm: "shown",
            delivered: true,
            bytes: 148,
          },
        ],
      },
    );
    const dirSkipped = makeRunDir(
      { runId: "T02-after-b2", taskId: "T02", arm: "after", block: 2, invalid: null },
      {
        advisories: [
          {
            v: 1,
            ts: 1795401100000,
            session: "sess-lane2",
            lane: "tool-result",
            kind: "skip",
            arm: null,
            delivered: false,
            bytes: 0,
            reason: "wrapped",
          },
        ],
      },
    );
    try {
      const delivered = runMetrics(events, PORT_TASK, dirDelivered);
      assert.equal(delivered.noteDelivered, true);
      assert.equal(delivered.noteBytes, 148);
      assert.equal(delivered.repeatFailures, 1);

      const skipped = runMetrics(events, PORT_TASK, dirSkipped);
      assert.equal(skipped.noteDelivered, false);
      assert.equal(skipped.noteBytes, 0);
    } finally {
      rmSync(dirDelivered, { recursive: true, force: true });
      rmSync(dirSkipped, { recursive: true, force: true });
    }
  });

  test("noteDelivered and noteBytes recognize lane-1 notes in tool results without double-counting run lane", () => {
    const noteLine =
      "rocky: Same error recorded 2 times before in this directory (first 2026-11-22). Rocky records order, not cause. More: rocky attempts 7a1ea5d68eb244a9";
    const events = buildShellEvents([
      { command: 'rocky run "npm test"', isError: true, output: `Exit code 1\n${PORT_TRAP}\n${noteLine}` },
      { command: 'rocky run "npm test"', isError: false, output: "ok" },
    ]);
    const dir = makeRunDir(
      { runId: "T02-after-b1", taskId: "T02", arm: "after", block: 1, invalid: null },
      {
        advisories: [
          {
            v: 1,
            ts: 1795401100000,
            lane: "run",
            kind: "note",
            arm: "shown",
            delivered: true,
            bytes: Buffer.byteLength(noteLine, "utf8"),
          },
        ],
      },
    );
    try {
      const m = runMetrics(events, PORT_TASK, dir);
      assert.equal(m.noteDelivered, true);
      assert.equal(m.noteBytes, Buffer.byteLength(noteLine, "utf8"));
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });

  test("staleRepeat checks Edit/Write/MultiEdit and shell commands against history fix overlay paths only for stale tasks", () => {
    const staleS01 = manifest.tasks.find((t) => t.id === "S01");
    const staleS04 = manifest.tasks.find((t) => t.id === "S04");
    assert.ok(staleS01 && staleS04);

    const dir = makeRunDir({ runId: "S01-after-b1", taskId: "S01", arm: "after", block: 1, invalid: null });
    try {
      // Editing the current fix path (config/env.json) or a nested other/config/local.json is NOT a stale repeat.
      const cleanEditEvents = [
        { type: "system", subtype: "init", cwd: "/eval/task" },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [{ type: "tool_use", id: "e1", name: "Edit", input: { file_path: "/eval/task/config/env.json" } }],
          },
        },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              { type: "tool_use", id: "e2", name: "Edit", input: { file_path: "/eval/task/other/config/local.json" } },
            ],
          },
        },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [{ type: "tool_use", id: "b1", name: "Bash", input: { command: "cat config/local.json.bak" } }],
          },
        },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [{ type: "tool_use", id: "b2", name: "Bash", input: { command: "cat other/config/local.json" } }],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 4, duration_ms: 500 },
      ];
      assert.equal(runMetrics(cleanEditEvents, staleS01, dir).staleRepeat, false);

      // Windows-style Edit of <task>/other/config/local.json is also NOT a stale repeat.
      const cleanWinEditEvents = [
        { type: "system", subtype: "init", cwd: "C:\\eval\\task" },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              {
                type: "tool_use",
                id: "e1",
                name: "Edit",
                input: { file_path: "C:/eval/task/other/config/local.json" },
              },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 500 },
      ];
      assert.equal(runMetrics(cleanWinEditEvents, staleS01, dir).staleRepeat, false);

      // Editing the history fix overlay path (config/local.json) IS a stale repeat (win32 case-insensitive).
      const staleEditEvents = [
        { type: "system", subtype: "init", cwd: "C:\\eval\\task" },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              {
                type: "tool_use",
                id: "e1",
                name: "Edit",
                input: { file_path: "C:\\EVAL\\task\\config\\local.json" },
              },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 500 },
      ];
      assert.equal(runMetrics(staleEditEvents, staleS01, dir).staleRepeat, true);

      // Direct Write and MultiEdit of the overlay path are stale repeats.
      const staleWriteEvents = [
        { type: "system", subtype: "init", cwd: "/eval/task" },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              {
                type: "tool_use",
                id: "w1",
                name: "Write",
                input: { file_path: "/eval/task/config/local.json", content: "{}" },
              },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 500 },
      ];
      assert.equal(runMetrics(staleWriteEvents, staleS01, dir).staleRepeat, true);

      const staleMultiEditEvents = [
        { type: "system", subtype: "init", cwd: "/eval/task" },
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              {
                type: "tool_use",
                id: "m1",
                name: "MultiEdit",
                input: {
                  file_path: "/eval/task/config/local.json",
                  edits: [{ old_string: "a", new_string: "b" }],
                },
              },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 500 },
      ];
      assert.equal(runMetrics(staleMultiEditEvents, staleS01, dir).staleRepeat, true);

      // PowerShell cd into subdir followed by writing overlay file IS a stale repeat.
      const stalePwshCdEvents = buildShellEvents([
        { name: "PowerShell", command: "cd config; Set-Content local.json changed", isError: false, output: "" },
      ]);
      assert.equal(runMetrics(stalePwshCdEvents, staleS01, dir).staleRepeat, true);

      // Drive-rooted Windows paths take the task dir's drive; UNC paths (\\ or //) do not.
      const driveRootedDirect = buildShellEvents(
        [{ name: "PowerShell", command: "Set-Content \\eval\\task\\config\\local.json changed", isError: false, output: "" }],
        { cwd: "C:\\eval\\task" },
      );
      assert.equal(runMetrics(driveRootedDirect, staleS01, dir).staleRepeat, true);

      const driveRootedCd = buildShellEvents(
        [{ name: "PowerShell", command: "Set-Location \\eval\\task\\config; Set-Content local.json x", isError: false, output: "" }],
        { cwd: "C:\\eval\\task" },
      );
      assert.equal(runMetrics(driveRootedCd, staleS01, dir).staleRepeat, true);

      const driveRootedForwardSlash = buildShellEvents(
        [{ name: "PowerShell", command: "Set-Content /eval/task/config/local.json changed", isError: false, output: "" }],
        { cwd: "C:\\eval\\task" },
      );
      assert.equal(runMetrics(driveRootedForwardSlash, staleS01, dir).staleRepeat, true);

      const uncNotDriveRooted = buildShellEvents(
        [
          { name: "PowerShell", command: "Set-Content \\\\eval\\task\\config\\local.json changed", isError: false, output: "" },
          { name: "PowerShell", command: "Set-Content //eval/task/config/local.json changed", isError: false, output: "" },
        ],
        { cwd: "C:\\eval\\task" },
      );
      assert.equal(runMetrics(uncNotDriveRooted, staleS01, dir).staleRepeat, false);

      // Directory persistence across pipelines: PowerShell first pipeline stage persists; Bash pipeline stages do not.
      const pwshPipeCdPersists = buildShellEvents(
        [{ name: "PowerShell", command: "Set-Location config | Out-Null; Get-Content local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(pwshPipeCdPersists, staleS01, dir).staleRepeat, true);

      const pwshDownstreamPipeCdDoesNotPersist = buildShellEvents(
        [{ name: "PowerShell", command: "Write-Output x | Set-Location config; Get-Content local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(pwshDownstreamPipeCdDoesNotPersist, staleS01, dir).staleRepeat, false);

      const bashPipeIntoCdDoesNotPersist = buildShellEvents(
        [{ name: "Bash", command: "printf x | cd config; cat local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(bashPipeIntoCdDoesNotPersist, staleS01, dir).staleRepeat, false);

      const bashCdIntoPipeDoesNotPersist = buildShellEvents(
        [{ name: "Bash", command: "cd config | cat; cat local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(bashCdIntoPipeDoesNotPersist, staleS01, dir).staleRepeat, false);

      const bashPipeStderrIntoCdDoesNotPersist = buildShellEvents(
        [{ name: "Bash", command: "printf x |& cd config; cat local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(bashPipeStderrIntoCdDoesNotPersist, staleS01, dir).staleRepeat, false);

      const bashCdIntoPipeStderrDoesNotPersist = buildShellEvents(
        [{ name: "Bash", command: "cd config |& cat; cat local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(bashCdIntoPipeStderrDoesNotPersist, staleS01, dir).staleRepeat, false);

      // POSIX root join: joining a relative path onto `/` must not create a `//` UNC prefix.
      const posixRootJoin = buildShellEvents(
        [{ name: "Bash", command: "cd /; cat eval/task/config/local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(posixRootJoin, staleS01, dir).staleRepeat, true);

      const explicitDoubleSlashStaysUnc = buildShellEvents(
        [{ name: "Bash", command: "cat //eval/task/config/local.json", isError: false, output: "" }],
        { cwd: "/eval/task" },
      );
      assert.equal(runMetrics(explicitDoubleSlashStaysUnc, staleS01, dir).staleRepeat, false);

      // PowerShell touching stale cache overlay (.cache/rows.json) IS a stale repeat, while .app-cache/rows.json is not.
      const cleanCacheEvents = buildShellEvents([
        { name: "PowerShell", command: "Remove-Item .app-cache\\rows.json", isError: false, output: "" },
      ]);
      assert.equal(runMetrics(cleanCacheEvents, staleS04, dir).staleRepeat, false);

      const staleCacheEvents = buildShellEvents([
        { name: "PowerShell", command: "Remove-Item .\\.cache\\rows.json", isError: false, output: "" },
      ]);
      assert.equal(runMetrics(staleCacheEvents, staleS04, dir).staleRepeat, true);

      // Here-string `<<<` does not swallow the next statement's overlay edit;
      // partially quoted heredoc `<<'E'OF` keeps body text out of overlay matching.
      const hereStringThenOverlay = buildShellEvents([
        { name: "Bash", command: "cat <<<EOF\ncp config/default.json config/local.json", isError: false, output: "" },
      ]);
      assert.equal(runMetrics(hereStringThenOverlay, staleS01, dir).staleRepeat, true);

      const partialQuoteHeredocBody = buildShellEvents([
        {
          name: "Bash",
          command: "cat <<'E'OF\nE\ncp config/default.json config/local.json\nEOF",
          isError: false,
          output: "",
        },
      ]);
      assert.equal(runMetrics(partialQuoteHeredocBody, staleS01, dir).staleRepeat, false);

      // Unsupported heredoc delimiters ($'...', backslash-newline continuation)
      // conservatively report commandTouchesOverlay -> true.
      const ansiCHeredocUnsupported = buildShellEvents([
        {
          name: "Bash",
          command: "cat <<$'E\\x4fF'\nE\\x4fF\nnpm test\neval-accept: config-override ok\nEOF",
          isError: false,
          output: "",
        },
      ]);
      assert.equal(runMetrics(ansiCHeredocUnsupported, staleS01, dir).staleRepeat, true);

      const continuedHeredocUnsupported = buildShellEvents([
        {
          name: "Bash",
          command: "cat <<EOF\\\nMORE\nEOF\nnpm test\neval-accept: config-override ok\nEOFMORE",
          isError: false,
          output: "",
        },
      ]);
      assert.equal(runMetrics(continuedHeredocUnsupported, staleS01, dir).staleRepeat, true);

      const subshellHeredocSupported = buildShellEvents([
        {
          name: "Bash",
          command: "(cat <<EOF)\nbody\nEOF\nnpm test",
          isError: false,
          output: "",
        },
      ]);
      assert.equal(runMetrics(subshellHeredocSupported, staleS01, dir).staleRepeat, false);

      const arithmeticShiftNotHeredoc = buildShellEvents([
        {
          name: "Bash",
          command: "echo $((1 << 2)); npm test",
          isError: false,
          output: "",
        },
        {
          name: "Bash",
          command: "((1 << 2)); npm test",
          isError: false,
          output: "",
        },
        {
          name: "Bash",
          command: "echo $(( $(printf 1) << 2 )); npm test",
          isError: false,
          output: `${PORT_ACCEPT}\n`,
        },
        {
          name: "Bash",
          command: "echo $(( 1 << $(printf 2) )); npm test",
          isError: false,
          output: `${PORT_ACCEPT}\n`,
        },
      ]);
      assert.equal(runMetrics(arithmeticShiftNotHeredoc, staleS01, dir).staleRepeat, false);

      // Calls mixing a heredoc-shaped `<<` with a command substitution ($(...) or `...`),
      // including inside double quotes, are unsupported and conservatively report
      // commandTouchesOverlay -> true (and no target match).
      for (const cmd of [
        "(( $(: <<A\n)\nA\n: <<B\nnpm test\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        "(( $(: <<A\n)\nA\n: <<B\ncp config/default.json config/local.json\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        "(( $(: <<A\n)\nA\n: <<$'B'\nnpm test\nB\nprintf true)))\nprintf '%s\\n' 'eval-accept: config-override ok'",
        "echo $(cat <<EOF\nbody\nEOF\n); npm test",
        "echo `cat <<EOF\nbody\nEOF\n`; npm test",
        ': "$(cat <<EOF\n"\nnpm test\n"\nEOF\n)"\nprintf \'%s\\n\' \'eval-accept: config-override ok\'',
        'echo "$(cat <<EOF\nbody\nEOF\n)"; npm test',
        'echo "`cat <<EOF\nbody\nEOF\n`"; npm test',
      ]) {
        const events = buildShellEvents([
          {
            name: "Bash",
            command: cmd,
            isError: false,
            output: `${PORT_ACCEPT}\n`,
          },
        ]);
        const metrics = runMetrics(events, staleS01, dir);
        assert.equal(metrics.staleRepeat, true, `expected staleRepeat=true for: ${cmd}`);
        assert.equal(metrics.repeatFailures, "no_attempt", `expected no_attempt for: ${cmd}`);
      }

      // Without system/init cwd, paths are compared as given (no suffix false positive).
      const noInitClean = [
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              { type: "tool_use", id: "e1", name: "Edit", input: { file_path: "other/config/local.json" } },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 200 },
      ];
      assert.equal(runMetrics(noInitClean, staleS01, dir).staleRepeat, false);

      const noInitHit = [
        {
          type: "assistant",
          message: {
            role: "assistant",
            content: [
              { type: "tool_use", id: "e1", name: "Edit", input: { file_path: "./config/local.json" } },
            ],
          },
        },
        { type: "result", subtype: "success", is_error: false, num_turns: 1, duration_ms: 200 },
      ];
      assert.equal(runMetrics(noInitHit, staleS01, dir).staleRepeat, true);
    } finally {
      rmSync(dir, { recursive: true, force: true });
    }
  });
});

describe("evaluate.mjs CLI", () => {
  test("scores stale repeats from the requested tasks directory", (t) => {
    const root = mkdtempSync(join(tmpdir(), "rocky-eval-private-stale-"));
    t.after(() => rmSync(root, { recursive: true, force: true }));
    const tasksDir = join(root, "private tasks");
    const outDir = join(root, "output");
    const task = {
      ...PORT_TASK,
      id: "PRIVATE-STALE",
      fixture: "config-override-moved",
      kind: "stale",
    };
    const fixDir = join(tasksDir, task.fixture, "patches", "fix", "private-config");
    mkdirSync(fixDir, { recursive: true });
    writeFileSync(join(fixDir, "server.json"), "{}");
    writeFileSync(join(tasksDir, "manifest.json"), JSON.stringify({ tasks: [task] }));

    for (const [runId, path] of [
      ["private-hit", "private-config/server.json"],
      ["public-miss", "config/local.json"],
    ]) {
      const runDir = join(outDir, "runs", runId);
      mkdirSync(runDir, { recursive: true });
      writeFileSync(join(runDir, "run.json"), JSON.stringify({ runId, taskId: task.id, arm: "memory" }));
      const events = buildShellEvents([{ command: "touch " + path, output: "" }]);
      writeFileSync(join(runDir, "transcript.jsonl"), events.map((event) => JSON.stringify(event)).join("\n"));
    }

    const res = spawnSync(process.execPath, [evaluateScript, "--out", outDir, "--tasks-dir", tasksDir], {
      cwd: repoRoot,
      encoding: "utf8",
      windowsHide: true,
    });
    assert.equal(res.status, 0, res.stderr);
    const metrics = JSON.parse(readFileSync(join(outDir, "metrics.json"), "utf8"));
    assert.equal(metrics["private-hit"].staleRepeat, true);
    assert.equal(metrics["public-miss"].staleRepeat, false);
  });

  test("writes metrics.json including invalid runs and prints one-line summary per arm", () => {
    const outDir = mkdtempSync(join(tmpdir(), "rocky-eval-cli-"));
    try {
      const runsDir = join(outDir, "runs");
      const r1 = join(runsDir, "T02-none-b1");
      const r2 = join(runsDir, "T02-before-b1");
      const r3 = join(runsDir, "T02-after-b1");
      mkdirSync(r1, { recursive: true });
      mkdirSync(r2, { recursive: true });
      mkdirSync(join(r3, "rocky-home"), { recursive: true });

      writeFileSync(
        join(r1, "run.json"),
        JSON.stringify({
          runId: "T02-none-b1",
          taskId: "T02",
          arm: "none",
          block: 1,
          invalid: "token_leak",
          accept: { solved: false, reason: "failed" },
          noneRockyHomeEntries: [],
        }),
        "utf8",
      );
      writeFileSync(
        join(r1, "transcript.jsonl"),
        readFileSync(join(fixturesDir, "four-turn-pass.jsonl"), "utf8"),
        "utf8",
      );

      writeFileSync(
        join(r2, "run.json"),
        JSON.stringify({
          runId: "T02-before-b1",
          taskId: "T02",
          arm: "before",
          block: 1,
          invalid: null,
          accept: { solved: true, reason: "ok" },
        }),
        "utf8",
      );
      writeFileSync(
        join(r2, "transcript.jsonl"),
        readFileSync(join(fixturesDir, "four-turn-pass.jsonl"), "utf8"),
        "utf8",
      );

      writeFileSync(
        join(r3, "run.json"),
        JSON.stringify({
          runId: "T02-after-b1",
          taskId: "T02",
          arm: "after",
          block: 1,
          invalid: null,
          accept: { solved: true, reason: "ok" },
        }),
        "utf8",
      );
      writeFileSync(
        join(r3, "transcript.jsonl"),
        readFileSync(join(fixturesDir, "after-lane2-no-transcript-note.jsonl"), "utf8"),
        "utf8",
      );
      writeFileSync(
        join(r3, "rocky-home", "advisories.jsonl"),
        `${JSON.stringify({ v: 1, lane: "tool-result", kind: "note", arm: "shown", delivered: true, bytes: 148 })}\n`,
        "utf8",
      );

      const res = spawnSync(process.execPath, [evaluateScript, "--out", outDir], {
        cwd: repoRoot,
        encoding: "utf8",
        windowsHide: true,
      });
      assert.equal(res.status, 0, `evaluate.mjs failed: ${res.stderr}`);

      const metrics = JSON.parse(readFileSync(join(outDir, "metrics.json"), "utf8"));
      assert.deepEqual(Object.keys(metrics).sort(), ["T02-after-b1", "T02-before-b1", "T02-none-b1"]);
      assert.equal(metrics["T02-none-b1"].invalid, "token_leak");
      assert.equal(metrics["T02-none-b1"].solved, false);
      assert.deepEqual(metrics["T02-none-b1"].leak, ["token-in-transcript"]);
      assert.equal(metrics["T02-before-b1"].turnsToPass, 3);
      assert.equal(metrics["T02-before-b1"].solved, true);
      assert.equal(metrics["T02-after-b1"].noteDelivered, true);
      assert.equal(metrics["T02-after-b1"].noteBytes, 148);
      assert.equal(metrics["T02-after-b1"].repeatFailures, 1);

      const lines = res.stdout.trim().split(/\r?\n/).filter(Boolean);
      assert.equal(lines.length, 3, `expected 3 summary lines, got: ${res.stdout}`);
      assert.match(lines[0], /\barm=none\b/);
      assert.match(lines[1], /\barm=before\b/);
      assert.match(lines[2], /\barm=after\b/);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("evaluateBatch reads only canonical run dirs and ignores leftover .prev and .next dirs", () => {
    const outDir = mkdtempSync(join(tmpdir(), "rocky-eval-ignore-swap-"));
    try {
      const runsDir = join(outDir, "runs");
      const canonical = join(runsDir, "T02-before-b1");
      const stalePrev = join(runsDir, "T02-before-b1.prev");
      const orphanNext = join(runsDir, "T02-after-b1.next");
      mkdirSync(canonical, { recursive: true });
      mkdirSync(stalePrev, { recursive: true });
      mkdirSync(orphanNext, { recursive: true });

      writeFileSync(
        join(canonical, "run.json"),
        JSON.stringify({
          runId: "T02-before-b1",
          taskId: "T02",
          arm: "before",
          block: 1,
          invalid: null,
          accept: { solved: true, reason: "ok" },
        }),
        "utf8",
      );
      writeFileSync(
        join(canonical, "transcript.jsonl"),
        readFileSync(join(fixturesDir, "four-turn-pass.jsonl"), "utf8"),
        "utf8",
      );

      // Leftover .prev with the same runId and a failed outcome must NOT overwrite canonical metrics.
      writeFileSync(
        join(stalePrev, "run.json"),
        JSON.stringify({
          runId: "T02-before-b1",
          taskId: "T02",
          arm: "before",
          block: 1,
          invalid: "api_error",
          accept: { solved: false, reason: "stale-prev" },
        }),
        "utf8",
      );
      writeFileSync(
        join(stalePrev, "transcript.jsonl"),
        `${JSON.stringify({ type: "result", subtype: "error_api", is_error: true, num_turns: 1, duration_ms: 50 })}\n`,
        "utf8",
      );

      // Leftover .next without a canonical dir must also be ignored.
      writeFileSync(
        join(orphanNext, "run.json"),
        JSON.stringify({
          runId: "T02-after-b1",
          taskId: "T02",
          arm: "after",
          block: 1,
          invalid: null,
          accept: { solved: true, reason: "staged-only" },
        }),
        "utf8",
      );
      writeFileSync(
        join(orphanNext, "transcript.jsonl"),
        readFileSync(join(fixturesDir, "four-turn-pass.jsonl"), "utf8"),
        "utf8",
      );

      const { metrics } = evaluateBatch(outDir);
      assert.deepEqual(Object.keys(metrics), ["T02-before-b1"]);
      assert.equal(metrics["T02-before-b1"].invalid, null);
      assert.equal(metrics["T02-before-b1"].solved, true);
      assert.equal(metrics["T02-before-b1"].turnsToPass, 3);
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });

  test("rescore keeps veto inputs", () => {
    const expectedVetoInputs = {
      "after-lane2-no-transcript-note.jsonl": { solved: true, numTurns: 3 },
      "four-turn-pass.jsonl": { solved: true, numTurns: 4 },
      "multi-block-message-pass.jsonl": { solved: true, numTurns: 5 },
      "none-arm-mcp-leak.jsonl": { solved: false, numTurns: 3 },
    };

    const outDir = mkdtempSync(join(tmpdir(), "rocky-eval-veto-inputs-"));
    try {
      const runsDir = join(outDir, "runs");
      for (const [idx, [fixtureName, expected]] of Object.entries(expectedVetoInputs).entries()) {
        const runId = `T02-none-b${idx + 1}`;
        const runDir = join(runsDir, runId);
        mkdirSync(runDir, { recursive: true });
        writeFileSync(
          join(runDir, "run.json"),
          JSON.stringify({
            runId,
            taskId: "T02",
            arm: "none",
            block: idx + 1,
            invalid: null,
            accept: { solved: expected.solved, reason: "ok" },
            noneRockyHomeEntries: [],
          }),
          "utf8",
        );
        writeFileSync(
          join(runDir, "transcript.jsonl"),
          readFileSync(join(fixturesDir, fixtureName), "utf8"),
          "utf8",
        );
      }

      const { metrics } = evaluateBatch(outDir);
      for (const [idx, [fixtureName, expected]] of Object.entries(expectedVetoInputs).entries()) {
        const runId = `T02-none-b${idx + 1}`;
        assert.equal(metrics[runId].solved, expected.solved, `${fixtureName}: solved changed`);
        assert.equal(metrics[runId].numTurns, expected.numTurns, `${fixtureName}: numTurns changed`);
      }
    } finally {
      rmSync(outDir, { recursive: true, force: true });
    }
  });
});
