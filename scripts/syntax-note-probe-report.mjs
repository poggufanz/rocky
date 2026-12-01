// Reports whether the live syntax-note probe met the timing decision.
//
// rockyd logs one line per rendered ack:
//   syntax-note: id=<opaque id> edit_to_emit_ms=<n> edit_to_render_ms=<n> live=<bool>
// and a separate line when the note closes. Only complete rendered lines count;
// a note qualifies when it rendered live within the 2 s budget. The printed
// verdict is the result, so an unreadable log reports a failed count instead of
// exiting non-zero and aborting a measurement run.
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

const LIVE_BUDGET_MS = 2000;
const MIN_NOTES = 10;
const MIN_LIVE_RATIO = 0.9;

// The ID is opaque and may contain spaces, so the lazy capture stops at the
// first latency field. The explicit `\r` handles CRLF logs; malformed lines and
// the separate close lines never match.
const RENDERED_NOTE =
  /^syntax-note: id=(.+?) edit_to_emit_ms=(\d+) edit_to_render_ms=(\d+) live=(true|false)[ \t\r]*$/gm;

export function probeReport(logText) {
  let notes = 0;
  let withinLive = 0;
  for (const match of logText.matchAll(RENDERED_NOTE)) {
    notes += 1;
    if (match[4] === "true" && Number(match[3]) <= LIVE_BUDGET_MS) withinLive += 1;
  }
  return {
    notes,
    withinLive,
    pass: notes >= MIN_NOTES && withinLive / notes >= MIN_LIVE_RATIO,
  };
}

function format(report) {
  return `notes=${report.notes} within_2s_live=${report.withinLive} pass=${report.pass}`;
}

function readLog(path) {
  try {
    return readFileSync(path, "utf8");
  } catch {
    return "";
  }
}

function main(argv) {
  const [target] = argv;
  const report = probeReport(target === undefined ? "" : readLog(target));
  process.stdout.write(`${format(report)}\n`);
  return 0;
}

const launchedAsScript = process.argv[1] !== undefined
  && resolve(process.argv[1]) === resolve(fileURLToPath(import.meta.url));
if (launchedAsScript) {
  process.exitCode = main(process.argv.slice(2));
}
