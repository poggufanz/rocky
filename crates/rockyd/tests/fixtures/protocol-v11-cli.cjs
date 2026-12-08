#!/usr/bin/env node
// Self-contained test CLI fixture for rockyd protocol v11 integration tests.
// Runs without requiring `npm run build` / `dist/index.js` in Rust-only CI jobs.
const fs = require("node:fs");
const path = require("node:path");

const home = process.env.ROCKY_HOME;
const args = process.argv.slice(2);
const repoRoot = path.resolve(__dirname, "..", "..", "..", "..");
const bundledPacksRoot = path.join(repoRoot, "packs");
const statePath = path.join(home, "v11-fixture-state.json");

function loadState() {
  if (fs.existsSync(statePath)) {
    return JSON.parse(fs.readFileSync(statePath, "utf8"));
  }
  return {
    accepted: [],
    retired: [],
    config: {
      ai_enabled: false,
      ai_provider: "none",
      ai_model: "",
      ai_exposure: "sanitized",
      decision_engine: "heuristic",
      jev_provider: null,
      watch_notify: true,
      check_registry: false,
      byok_provider: "",
      byok_endpoint: "",
      byok_model: "",
      has_byok_key: false,
      has_jev_key: false,
      has_openrouter_key: false,
      jev_key_env_override: Boolean((process.env.TYPESAFE_API_KEY || "").trim()),
      openrouter_key_env_override: Boolean((process.env.OPENROUTER_API_KEY || "").trim()),
    },
  };
}

function saveState(state) {
  fs.mkdirSync(home, { recursive: true });
  fs.writeFileSync(statePath, JSON.stringify(state, null, 2));
}

function readMemoryRecords() {
  const memPath = path.join(home, "memory.jsonl");
  if (!fs.existsSync(memPath)) return [];
  return fs
    .readFileSync(memPath, "utf8")
    .split(/\r?\n/)
    .filter((l) => l.trim().length > 0)
    .map((l) => JSON.parse(l));
}

function readPackSummaries() {
  const lock = JSON.parse(
    fs.readFileSync(path.join(bundledPacksRoot, "packs.lock.json"), "utf8"),
  );
  const markerPath = path.join(home, "packs", "installed.json");
  const marker = fs.existsSync(markerPath)
    ? JSON.parse(fs.readFileSync(markerPath, "utf8"))
    : { schema: 1, packs: {} };
  return Object.keys(lock.packs)
    .sort()
    .map((id) => {
      const version = lock.packs[id].latest;
      const concepts = JSON.parse(
        fs.readFileSync(
          path.join(bundledPacksRoot, id, version, "concepts.json"),
          "utf8",
        ),
      );
      const inst = marker.packs[id];
      return {
        id,
        name: id === "typescript" ? "TypeScript" : id[0].toUpperCase() + id.slice(1),
        version,
        language: id,
        concept_count: Array.isArray(concepts.entries) ? concepts.entries.length : 0,
        installed: Boolean(inst),
        installed_version: inst ? inst.version : null,
      };
    });
}

function flagValue(flag) {
  const idx = args.indexOf(flag);
  return idx >= 0 && idx + 1 < args.length ? args[idx + 1] : undefined;
}

if (args[0] === "why" && args[1] === "--proposals") {
  const state = loadState();
  const records = readMemoryRecords();
  const pending = records
    .filter(
      (r) =>
        r.kind === "rationale" &&
        r.source === "propose" &&
        !state.accepted.includes(r.id) &&
        !state.retired.includes(r.id),
    )
    .map((r) => ({
      id: r.id,
      tier: "candidate",
      anchorStatus: "fresh",
      files: r.files || [],
      excerpt: r.excerpt,
      ts: r.ts,
    }));
  console.log(JSON.stringify({ v: 1, cwd: process.cwd(), pending, stale: [] }));
  process.exit(0);
}

if (args[0] === "why" && (args[1] === "--accept" || args[1] === "--retire")) {
  if (process.env.ROCKY_AGENT_SESSION || process.env.ROCKY_WRAPPED_AGENT) {
    console.error("rocky: Only a human can change the status of a recorded reason.");
    process.exit(1);
  }
  const id = args[2];
  const state = loadState();
  if (args[1] === "--accept" && !state.accepted.includes(id)) state.accepted.push(id);
  if (args[1] === "--retire" && !state.retired.includes(id)) state.retired.push(id);
  saveState(state);
  process.exit(0);
}

if (args[0] === "knowledge" && args[1] === "list") {
  const kind = flagValue("--kind");
  const repo = flagValue("--repo") || process.cwd();
  const limit = Number(flagValue("--limit") || "30");
  const offset = Number(flagValue("--cursor") || "0");
  const state = loadState();
  const records = readMemoryRecords();
  const repoKey = repo.replaceAll("\\", "/").toLowerCase();
  const repoName = path.basename(repo) || "repo";

  let items = [];
  if (kind === "rules") {
    items = records
      .filter((r) => r.kind === "rationale")
      .map((r) => ({
        id: r.id,
        kind: "rules",
        repo_key: repoKey,
        repo_name: repoName,
        title: r.excerpt,
        excerpt: r.excerpt,
        status: state.retired.includes(r.id)
          ? "retired"
          : r.source === "propose" && !state.accepted.includes(r.id)
            ? "needs_review"
            : "active",
        tier: r.source === "propose" && !state.accepted.includes(r.id) ? "proposal" : "T1",
        files: (r.files || []).slice(0, 3),
        created_ms: r.ts,
        updated_ms: null,
      }))
      .sort((a, b) => b.created_ms - a.created_ms);
  } else if (kind === "invariants") {
    items = [
      {
        id: "inv-cache-cap",
        kind: "invariants",
        repo_key: repoKey,
        repo_name: repoName,
        title: "Cache stays capped at 64.",
        excerpt: "Cache stays capped at 64.",
        status: "t0",
        tier: "T0",
        files: ["src/cache.ts"],
        created_ms: 0,
        updated_ms: null,
      },
    ];
  } else if (kind === "attempts") {
    items = [
      {
        id: "attempt-1",
        kind: "attempts",
        repo_key: repoKey,
        repo_name: repoName,
        title: "Error: cache overflow",
        excerpt: "1 attempt · passed · npm test",
        status: "passed",
        tier: null,
        files: [],
        created_ms: 1700000000000,
        updated_ms: 1700000005000,
      },
    ];
  } else if (kind === "memory") {
    items = records
      .filter((r) => r.kind === "failure" || r.kind === "fix")
      .map((r) => ({
        id: r.id,
        kind: "memory",
        repo_key: repoKey,
        repo_name: repoName,
        title: r.cmd,
        excerpt: r.excerpt || r.cmd,
        status: r.kind === "fix" ? "passed" : "active",
        tier: null,
        files: [],
        created_ms: r.ts,
        updated_ms: null,
      }));
  }

  const page = items.slice(offset, offset + limit);
  const nextCursor = offset + page.length < items.length ? String(offset + page.length) : null;
  console.log(JSON.stringify({ items: page, totalEstimate: items.length, nextCursor }));
  process.exit(0);
}

if (args[0] === "knowledge" && args[1] === "detail") {
  const kind = flagValue("--kind");
  const id = flagValue("--id");
  const repo = flagValue("--repo") || process.cwd();
  const repoKey = repo.replaceAll("\\", "/").toLowerCase();
  const repoName = path.basename(repo) || "repo";
  const records = readMemoryRecords();
  const found = records.find((r) => r.id === id);
  if (!found) {
    console.error(`rocky: Knowledge item "${id}" was not found.`);
    process.exit(1);
  }
  console.log(
    JSON.stringify({
      detail: {
        id: found.id,
        kind,
        repo_key: repoKey,
        repo_name: repoName,
        title: found.excerpt || found.id,
        body: found.excerpt || found.id,
        status: found.source === "propose" ? "needs_review" : "active",
        tier: found.source === "propose" ? "proposal" : "T1",
        anchor_status: "fresh",
        files: found.files || [],
        symbols: [],
        citations: [],
        allowed_actions:
          found.source === "propose"
            ? ["accept", "promote", "retire", "not_useful"]
            : ["promote", "retire", "not_useful"],
        created_ms: found.ts,
        updated_ms: null,
      },
    }),
  );
  process.exit(0);
}

if (args[0] === "config" && args[1] === "get") {
  const state = loadState();
  console.log(JSON.stringify(state.config));
  process.exit(0);
}

if (args[0] === "config" && args[1] === "set") {
  if (!args.includes("--stdin") || !args.includes("--json") || args.length !== 4) {
    console.error("rocky: Invalid config set arguments.");
    process.exit(2);
  }
  const raw = fs.readFileSync(0, "utf8");
  const patch = JSON.parse(raw);
  const state = loadState();
  const cfg = state.config;
  if (typeof patch.ai_enabled === "boolean") {
    cfg.ai_enabled = patch.ai_enabled;
    cfg.ai_provider = patch.ai_enabled ? "ollama" : "none";
  }
  if (typeof patch.ai_model === "string") cfg.ai_model = patch.ai_model;
  if (typeof patch.ai_exposure === "string") cfg.ai_exposure = patch.ai_exposure;
  if (typeof patch.decision_engine === "string") cfg.decision_engine = patch.decision_engine;
  if (typeof patch.jev_provider === "string") cfg.jev_provider = patch.jev_provider;
  if (typeof patch.watch_notify === "boolean") cfg.watch_notify = patch.watch_notify;
  if (typeof patch.check_registry === "boolean") cfg.check_registry = patch.check_registry;
  if (typeof patch.byok_provider === "string") cfg.byok_provider = patch.byok_provider;
  if (typeof patch.byok_endpoint === "string") cfg.byok_endpoint = patch.byok_endpoint;
  if (typeof patch.byok_model === "string") cfg.byok_model = patch.byok_model;
  if (patch.clear_byok_key) cfg.has_byok_key = false;
  else if (typeof patch.set_byok_key === "string") cfg.has_byok_key = patch.set_byok_key.length > 0;
  if (patch.clear_jev_key) cfg.has_jev_key = false;
  else if (typeof patch.set_jev_key === "string") cfg.has_jev_key = patch.set_jev_key.length > 0;
  if (patch.clear_openrouter_key) cfg.has_openrouter_key = false;
  else if (typeof patch.set_openrouter_key === "string")
    cfg.has_openrouter_key = patch.set_openrouter_key.length > 0;
  saveState(state);
  console.log(JSON.stringify(cfg));
  process.exit(0);
}

if (args[0] === "pack" && args[1] === "list") {
  console.log(JSON.stringify({ packs: readPackSummaries() }));
  process.exit(0);
}

if (args[0] === "pack" && args[1] === "add") {
  const id = args[2];
  const lock = JSON.parse(
    fs.readFileSync(path.join(bundledPacksRoot, "packs.lock.json"), "utf8"),
  );
  if (!lock.packs[id]) {
    console.error(`rocky: Unknown pack "${id}".`);
    process.exit(1);
  }
  const version = lock.packs[id].latest;
  const targetDir = path.join(home, "packs", id, version);
  fs.mkdirSync(targetDir, { recursive: true });
  for (const name of ["manifest.json", "concepts.json"]) {
    fs.copyFileSync(
      path.join(bundledPacksRoot, id, version, name),
      path.join(targetDir, name),
    );
  }
  const markerPath = path.join(home, "packs", "installed.json");
  const marker = fs.existsSync(markerPath)
    ? JSON.parse(fs.readFileSync(markerPath, "utf8"))
    : { schema: 1, packs: {} };
  marker.packs[id] = { version, pinned: true };
  fs.writeFileSync(markerPath, JSON.stringify(marker, null, 2));
  console.log(JSON.stringify({ ok: true, id, version, pinned: true, packs: readPackSummaries() }));
  process.exit(0);
}

if (args[0] === "pack" && args[1] === "remove") {
  const id = args[2];
  const markerPath = path.join(home, "packs", "installed.json");
  const marker = fs.existsSync(markerPath)
    ? JSON.parse(fs.readFileSync(markerPath, "utf8"))
    : { schema: 1, packs: {} };
  const removed = Boolean(marker.packs[id]);
  delete marker.packs[id];
  fs.mkdirSync(path.dirname(markerPath), { recursive: true });
  fs.writeFileSync(markerPath, JSON.stringify(marker, null, 2));
  fs.rmSync(path.join(home, "packs", id), { recursive: true, force: true });
  console.log(JSON.stringify({ ok: true, id, removed, packs: readPackSummaries() }));
  process.exit(0);
}

console.error(`rocky: Unexpected arguments: ${args.join(" ")}`);
process.exit(2);
