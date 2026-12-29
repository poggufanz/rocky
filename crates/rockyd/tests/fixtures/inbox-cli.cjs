#!/usr/bin/env node
// Self-contained test CLI fixture for rockyd inbox integration tests.
// Records argv + agent env presence and simulates why --proposals --json,
// why --accept, why --retire, and invariants --promote --yes.
const fs = require("node:fs");
const path = require("node:path");

const home = process.env.ROCKY_HOME;
const args = process.argv.slice(2);
const statePath = path.join(home, "fake-inbox-cli-state.json");
const logPath = path.join(home, "fake-inbox-cli.log");

fs.appendFileSync(
  logPath,
  JSON.stringify({
    cwd: process.cwd(),
    argv: args,
    hasAgentSession: process.env.ROCKY_AGENT_SESSION !== undefined,
    hasWrappedAgent: process.env.ROCKY_WRAPPED_AGENT !== undefined,
  }) + "\n",
);

const state = fs.existsSync(statePath)
  ? JSON.parse(fs.readFileSync(statePath, "utf8"))
  : { pending: [], stale: [] };

if (args[0] === "why" && args[1] === "--proposals") {
  const limitIdx = args.indexOf("--limit");
  const offsetIdx = args.indexOf("--offset");
  const limit = limitIdx >= 0 ? Number(args[limitIdx + 1]) : 20;
  const offset = offsetIdx >= 0 ? Number(args[offsetIdx + 1]) : 0;
  console.log(
    JSON.stringify({
      v: 1,
      cwd: process.cwd(),
      pending: state.pending.slice(offset, offset + limit),
      stale: state.stale.slice(offset, offset + limit),
    }),
  );
  process.exit(0);
}

// Human-only guard identical to real CLI: refuse if agent env vars leaked through.
if (process.env.ROCKY_AGENT_SESSION || process.env.ROCKY_WRAPPED_AGENT) {
  console.error("rocky: Only a human can change the status of a recorded reason.");
  process.exit(1);
}

// Without a terminal the real CLI also needs the marker rockyd sets for Desk clicks.
if (process.env.ROCKY_DESK_ACTION !== "1") {
  console.error("rocky: Only a human can change the status of a recorded reason. Run this in a terminal.");
  process.exit(1);
}

if (args[0] === "why" && (args[1] === "--accept" || args[1] === "--retire")) {
  const id = args[2];
  const before = state.pending.length + state.stale.length;
  state.pending = state.pending.filter((e) => e.id !== id);
  state.stale = state.stale.filter((e) => e.id !== id);
  if (state.pending.length + state.stale.length === before) {
    console.error(`rocky: No recorded reason found with id ${id}.`);
    process.exit(1);
  }
  fs.writeFileSync(statePath, JSON.stringify(state));
  process.exit(0);
}

if (args[0] === "invariants" && args[1] === "--promote") {
  const id = args[2];
  if (!args.includes("--yes")) {
    console.error("rocky: Promotion needs confirmation; pass --yes.");
    process.exit(1);
  }
  const idx = state.pending.findIndex((e) => e.id === id);
  if (idx === -1) {
    console.error(`rocky: No recorded reason found with id ${id}.`);
    process.exit(1);
  }
  state.pending.splice(idx, 1);
  fs.writeFileSync(statePath, JSON.stringify(state));
  process.exit(0);
}

console.error(`rocky: Unexpected arguments: ${args.join(" ")}`);
process.exit(2);
