import test from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

interface Report {
  notes: number;
  withinLive: number;
  pass: boolean;
}

const packageRoot = join(dirname(fileURLToPath(import.meta.url)), "..", "..");
const reportScript = join(packageRoot, "scripts", "syntax-note-probe-report.mjs");
const { probeReport } = await import(pathToFileURL(reportScript).href) as {
  probeReport(logText: string): Report;
};

// Rendered acks carry both latencies; close acks carry their own line. The
// report must count only the rendered form.
function rendered(id: string, emitMs: number, renderMs: number, live = true): string {
  return `syntax-note: id=${id} edit_to_emit_ms=${emitMs} edit_to_render_ms=${renderMs} live=${live}`;
}

function closed(id: string, closeMs: number, live = true): string {
  return `syntax-note: id=${id} closed edit_to_close_ms=${closeMs} live=${live}`;
}

function renderedNotes(count: number, renderMs: (index: number) => number): string[] {
  return Array.from({ length: count }, (_, index) => rendered(`note-${index + 1}`, 100, renderMs(index)));
}

test("nine live renders within two seconds out of ten pass", () => {
  const log = [...renderedNotes(9, () => 1200), rendered("slow", 900, 2001)].join("\n");
  assert.deepEqual(probeReport(log), { notes: 10, withinLive: 9, pass: true });
});

test("eight live renders within two seconds out of ten fail the ratio", () => {
  const log = [
    ...renderedNotes(8, () => 200),
    rendered("late-1", 100, 2001),
    rendered("late-2", 100, 6000),
  ].join("\n");
  assert.deepEqual(probeReport(log), { notes: 10, withinLive: 8, pass: false });
});

test("nine qualifying notes fail the minimum count", () => {
  const log = renderedNotes(9, () => 1999).join("\n");
  assert.deepEqual(probeReport(log), { notes: 9, withinLive: 9, pass: false });
});

test("the two second boundary counts and a non-live render does not", () => {
  const log = [
    rendered("boundary", 100, 2000, true),
    rendered("over-budget", 100, 2001, true),
    rendered("not live yet note with spaces", 100, 20, false),
  ].join("\n");
  assert.deepEqual(probeReport(log), { notes: 3, withinLive: 1, pass: false });
});

test("non-matching log lines are ignored", () => {
  const log = [
    "syntax-note: test probe armed",
    "daemon listening on \\\\.\\pipe\\rockyd",
    "",
    rendered("counted-1", 100, 400),
    rendered("truncated", 100, 400).replace(" live=true", ""),
    rendered("bad-flag", 100, 400, true).replace("live=true", "live=yes"),
    closed("counted-1", 5000),
    rendered("counted-2", 250, 900, true),
    rendered("counted-2", 250, 900, true) + " trailing text",
  ].join("\n");
  assert.deepEqual(probeReport(log), { notes: 2, withinLive: 2, pass: false });
});

test("windows line endings still count ten qualifying notes", () => {
  const log = renderedNotes(10, () => 2000).join("\r\n");
  assert.deepEqual(probeReport(log), { notes: 10, withinLive: 10, pass: true });
});

test("the CLI prints the verdict and exits 0", (t) => {
  const tempRoot = mkdtempSync(join(tmpdir(), "rocky-syntax-note-report-"));
  t.after(() => rmSync(tempRoot, { recursive: true, force: true }));
  const logPath = join(tempRoot, "rockyd.log");
  writeFileSync(
    logPath,
    [...renderedNotes(9, () => 800), rendered("slow", 100, 2001), closed("note-1", 3000)].join("\r\n"),
  );

  const result = spawnSync(process.execPath, [reportScript, logPath], { encoding: "utf8" });
  assert.equal(result.status, 0, result.stderr);
  assert.equal(result.stdout, "notes=10 within_2s_live=9 pass=true\n");
  assert.equal(result.stderr, "");
});

test("an unreadable log or missing argument keeps status 0 and fails the count", (t) => {
  const tempRoot = mkdtempSync(join(tmpdir(), "rocky-syntax-note-report-"));
  t.after(() => rmSync(tempRoot, { recursive: true, force: true }));

  for (const args of [[join(tempRoot, "missing.log")], []]) {
    const result = spawnSync(process.execPath, [reportScript, ...args], { encoding: "utf8" });
    assert.equal(result.status, 0, result.stderr);
    assert.equal(result.stdout, "notes=0 within_2s_live=0 pass=false\n");
    assert.equal(result.stderr, "");
  }
});
