import test from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import {
  appendFileSync,
  existsSync,
  lstatSync,
  mkdirSync,
  mkdtempSync,
  readdirSync,
  readFileSync,
  realpathSync,
  symlinkSync,
  unlinkSync,
  utimesSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { createHash, randomUUID } from "node:crypto";
import type { EventEnvelope } from "../listening/types.js";
import {
  PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO,
  PROPOSAL_MAX_FILE_VERSION_BYTES,
  PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO,
} from "../listening/types.js";
import { appendHostEvent, appendListeningEvent, storeListeningObject } from "../listening/event-log.js";
import {
  listeningStoreUsage,
  loadEventsForProjection,
  loadHostEvents,
  readListeningTail,
} from "../listening/event-log-read.js";
import { setRepoCapture } from "../listening/consent.js";
import {
  eventsPath,
  hostNativeIdsDir,
  nativeIdsDir,
  objectsDir,
  objectsUsagePath,
} from "../listening/store-paths.js";

function freshHome(): string {
  const home = realpathSync(mkdtempSync(join(tmpdir(), "rocky-listen-log-")));
  mkdirSync(join(home, "listening"), { recursive: true });
  return home;
}

function grantedRepo(home: string): string {
  const root = realpathSync(mkdtempSync(join(tmpdir(), "rocky-listen-repo-")));
  execFileSync("git", ["init", "-q"], { cwd: root });
  const granted = setRepoCapture(root, true, { yes: true, actor: "cli", onRevoke: "delete" }, home);
  assert.equal(granted.ok, true);
  return root;
}

function envelope(overrides: Partial<EventEnvelope> = {}): EventEnvelope {
  return {
    v: 1,
    eventId: randomUUID(),
    source: "hook",
    ts: 1_700_000_000_000,
    adapterVersion: "test/1",
    consent: { host: true, repo: true, rawTrace: false },
    redaction: { applied: false, truncated: false },
    coverage: "complete",
    refs: {},
    ...overrides,
  };
}

test("append then tail roundtrips in order", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  appendListeningEvent(root, envelope({ eventId: "e1", ts: 1 }), undefined, home);
  appendListeningEvent(root, envelope({ eventId: "e2", ts: 2 }), undefined, home);
  const tail = readListeningTail(root, { limit: 10 }, home);
  assert.deepEqual(tail.events.map((e) => e.eventId), ["e1", "e2"]);
  assert.equal(tail.events[1].eventId, tail.nextCursor);
  assert.equal(tail.coverage, "complete");
});

test("nativeId append is idempotent and keeps the first id", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const first = appendListeningEvent(root, envelope({ eventId: "first", nativeId: "n1" }), undefined, home);
  assert.equal(first.ok, true);
  const again = appendListeningEvent(root, envelope({ eventId: "other", nativeId: "n1" }), undefined, home);
  assert.equal(again.ok, true);
  if (again.ok) assert.equal(again.eventId, "first");
  const { events } = loadEventsForProjection(root, home);
  assert.equal(events.length, 1);
});

test("forbidden v1 basis is refused, not stored", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const out = appendListeningEvent(
    root,
    envelope({ edge: { kind: "read_from", from: "a", to: "b", basis: "runtime_observed" as never } }),
    undefined,
    home,
  );
  assert.equal(out.ok, false);
  if (!out.ok) assert.equal(out.reason, "forbidden-basis");
  assert.equal(loadEventsForProjection(root, home).events.length, 0);
});

test("oversized object is refused with repo consent intact", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const big = new Uint8Array(1 * 1024 * 1024 + 1);
  const out = storeListeningObject(root, big, home);
  assert.equal(out.ok, false);
  if (!out.ok) assert.equal(out.reason, "object-oversized");
});

test("append without repo consent is refused", () => {
  const home = freshHome();
  const out = appendListeningEvent("/repo/never-granted", envelope(), undefined, home);
  assert.equal(out.ok, false);
  if (!out.ok) assert.equal(out.reason, "repo-consent-required");
});

test("malformed lines are skipped on read", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  appendListeningEvent(root, envelope({ eventId: "good" }), undefined, home);
  appendFileSync(eventsPath(root, home), "not json\n");
  const { events, malformed } = loadEventsForProjection(root, home);
  assert.equal(events.length, 1);
  assert.equal(malformed, 1);
  const tail = readListeningTail(root, { limit: 10 }, home);
  assert.equal(tail.coverage, "partial");
});

test("test_run without a complete claim is refused", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const out = appendListeningEvent(root, envelope({ node: "test_run", nodeId: "tr1" }), undefined, home);
  assert.equal(out.ok, false);
  if (!out.ok) assert.equal(out.reason, "test-claim-required");
});

test("host events append without repo consent under host consent", () => {
  const home = freshHome();
  const out = appendHostEvent("codex", envelope({ nativeId: "h1" }), home, true);
  assert.equal(out.ok, true);
  const denied = appendHostEvent("codex", envelope({ nativeId: "h2" }), home, false);
  assert.equal(denied.ok, false);
});

function markerFileFor(dir: string, nativeId: string): string {
  const hash = createHash("sha256").update(nativeId, "utf8").digest("hex");
  return join(dir, `${hash}.json`);
}

test("host events enforce nativeId idempotency via marker files beside hostEventsPath", () => {
  const home = freshHome();
  const first = appendHostEvent("codex", envelope({ eventId: "h-first", nativeId: "hn1" }), home, true);
  assert.equal(first.ok, true);
  const again = appendHostEvent("codex", envelope({ eventId: "h-second", nativeId: "hn1" }), home, true);
  assert.equal(again.ok, true);
  if (again.ok) assert.equal(again.eventId, "h-first");
  assert.equal(loadHostEvents("codex", home).events.length, 1);

  const markerPath = markerFileFor(hostNativeIdsDir("codex", home), "hn1");
  assert.equal(existsSync(markerPath), true);
  const marker = JSON.parse(readFileSync(markerPath, "utf8")) as { nativeId: string; eventId: string };
  assert.deepEqual(marker, { nativeId: "hn1", eventId: "h-first" });
  if (process.platform !== "win32") {
    assert.equal(lstatSync(markerPath).mode & 0o777, 0o600);
  }
});

test("nativeId markers backfill once from pre-existing events.jsonl without marker dir", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const evPath = eventsPath(root, home);
  mkdirSync(join(evPath, ".."), { recursive: true });
  const preExisting = [
    JSON.stringify(envelope({ eventId: "legacy-1", nativeId: "leg-a" })),
    JSON.stringify(envelope({ eventId: "legacy-2", nativeId: "leg-b" })),
    JSON.stringify(envelope({ eventId: "legacy-dup", nativeId: "leg-a" })),
  ].join("\n") + "\n";
  writeFileSync(evPath, preExisting, { mode: 0o600 });
  const mDir = nativeIdsDir(root, home);
  assert.equal(existsSync(mDir), false);

  const dup = appendListeningEvent(root, envelope({ eventId: "new-dup", nativeId: "leg-a" }), undefined, home);
  assert.equal(dup.ok, true);
  if (dup.ok) assert.equal(dup.eventId, "legacy-1");
  assert.equal(existsSync(markerFileFor(mDir, "leg-a")), true);
  assert.equal(existsSync(markerFileFor(mDir, "leg-b")), true);

  const fresh = appendListeningEvent(root, envelope({ eventId: "new-c", nativeId: "leg-c" }), undefined, home);
  assert.equal(fresh.ok, true);
  if (fresh.ok) assert.equal(fresh.eventId, "new-c");
  assert.equal(existsSync(markerFileFor(mDir, "leg-c")), true);
  assert.equal(loadEventsForProjection(root, home).events.length, 4);
});

test("external deletion of events.jsonl resets nativeId markers on next write", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const first = appendListeningEvent(root, envelope({ eventId: "e1", nativeId: "n1" }), undefined, home);
  assert.equal(first.ok, true);
  const mDir = nativeIdsDir(root, home);
  assert.equal(existsSync(markerFileFor(mDir, "n1")), true);

  // Externally delete events.jsonl while markers remain on disk.
  unlinkSync(eventsPath(root, home));

  // Append a different event first; stale n1 marker must be cleared so n1 is not falsely matched later.
  const other = appendListeningEvent(root, envelope({ eventId: "e2", nativeId: "n2" }), undefined, home);
  assert.equal(other.ok, true);
  assert.equal(existsSync(markerFileFor(mDir, "n1")), false);
  assert.equal(existsSync(markerFileFor(mDir, "n2")), true);

  const readded = appendListeningEvent(root, envelope({ eventId: "e1-reborn", nativeId: "n1" }), undefined, home);
  assert.equal(readded.ok, true);
  if (readded.ok) assert.equal(readded.eventId, "e1-reborn");
  assert.deepEqual(
    loadEventsForProjection(root, home).events.map((e) => e.eventId),
    ["e2", "e1-reborn"],
  );
});

test("corrupt and symlink nativeId markers recover from disk without following symlinks", (t) => {
  const home = freshHome();
  const root = grantedRepo(home);
  const first = appendListeningEvent(root, envelope({ eventId: "e1", nativeId: "corrupt-id" }), undefined, home);
  assert.equal(first.ok, true);
  const mDir = nativeIdsDir(root, home);
  const corruptMarker = markerFileFor(mDir, "corrupt-id");
  writeFileSync(corruptMarker, "{broken json", { mode: 0o600 });

  const recovered = appendListeningEvent(root, envelope({ eventId: "e2", nativeId: "corrupt-id" }), undefined, home);
  assert.equal(recovered.ok, true);
  if (recovered.ok) assert.equal(recovered.eventId, "e1");
  const repaired = JSON.parse(readFileSync(corruptMarker, "utf8")) as { nativeId: string; eventId: string };
  assert.deepEqual(repaired, { nativeId: "corrupt-id", eventId: "e1" });

  // Symlink marker must never be followed or overwritten.
  const decoy = join(home, "decoy-marker.json");
  writeFileSync(decoy, JSON.stringify({ nativeId: "sym-id", eventId: "forged-id" }), { mode: 0o600 });
  const symMarker = markerFileFor(mDir, "sym-id");
  try {
    symlinkSync(decoy, symMarker);
  } catch {
    t.skip("symlinks unavailable in this environment");
    return;
  }
  const symRes = appendListeningEvent(root, envelope({ eventId: "real-sym-id", nativeId: "sym-id" }), undefined, home);
  assert.equal(symRes.ok, true);
  if (symRes.ok) assert.equal(symRes.eventId, "real-sym-id");
  assert.equal(lstatSync(symMarker).isSymbolicLink(), true);
  assert.equal(JSON.parse(readFileSync(decoy, "utf8")).eventId, "forged-id");
});

test("compaction above 32 MiB writes gap tombstone and prunes evicted nativeId markers", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const evPath = eventsPath(root, home);
  const mDir = nativeIdsDir(root, home);
  mkdirSync(mDir, { recursive: true });

  // Build an events.jsonl just below 32 MiB with distinct nativeIds and markers.
  const pad = "p".repeat(55 * 1024);
  const lines: string[] = [];
  let bytes = 0;
  let index = 0;
  while (bytes < PROPOSAL_MAX_EVENT_STORE_BYTES_PER_REPO - 10 * 1024) {
    const ev = envelope({
      eventId: `ev-${index}`,
      nativeId: `nid-${index}`,
      ts: 1_700_000_000_000 + index,
      hookPolicyReason: pad,
    });
    const line = `${JSON.stringify(ev)}\n`;
    lines.push(line);
    bytes += Buffer.byteLength(line, "utf8");
    index += 1;
  }
  writeFileSync(evPath, lines.join(""), { mode: 0o600 });
  // Create markers for the oldest (will be evicted) and newest (will be kept) events.
  writeFileSync(markerFileFor(mDir, "nid-0"), JSON.stringify({ nativeId: "nid-0", eventId: "ev-0" }), { mode: 0o600 });
  const keptId = `nid-${index - 1}`;
  const keptEventId = `ev-${index - 1}`;
  writeFileSync(markerFileFor(mDir, keptId), JSON.stringify({ nativeId: keptId, eventId: keptEventId }), { mode: 0o600 });

  // Append one more large event to push events.jsonl over 32 MiB and trigger compaction.
  const trigger = appendListeningEvent(
    root,
    envelope({
      eventId: "ev-trigger",
      nativeId: "nid-trigger",
      ts: 1_700_000_000_000 + index,
      hookPolicyReason: pad,
    }),
    undefined,
    home,
  );
  assert.equal(trigger.ok, true);

  // Evicted oldest marker must be pruned; kept and trigger markers must remain.
  assert.equal(existsSync(markerFileFor(mDir, "nid-0")), false);
  assert.equal(existsSync(markerFileFor(mDir, keptId)), true);
  assert.equal(existsSync(markerFileFor(mDir, "nid-trigger")), true);

  // Gap tombstone is present at the start of the compacted log.
  const firstLine = readFileSync(evPath, "utf8").split("\n")[0];
  const tombstone = JSON.parse(firstLine) as EventEnvelope;
  assert.ok(typeof tombstone.gapEvicted === "number" && tombstone.gapEvicted >= 1);

  // Kept nativeId remains idempotent; evicted nativeId can be appended again as a new event.
  const keptDup = appendListeningEvent(root, envelope({ eventId: "should-not-win", nativeId: keptId }), undefined, home);
  assert.equal(keptDup.ok, true);
  if (keptDup.ok) assert.equal(keptDup.eventId, keptEventId);

  const evictedReappend = appendListeningEvent(root, envelope({ eventId: "ev-0-reborn", nativeId: "nid-0" }), undefined, home);
  assert.equal(evictedReappend.ok, true);
  if (evictedReappend.ok) assert.equal(evictedReappend.eventId, "ev-0-reborn");
});

test("objects-usage.json tracks bytes outside objectsDir and recovers from missing, corrupt, or symlink sidecars", (t) => {
  const home = freshHome();
  const root = grantedRepo(home);
  const usagePath = objectsUsagePath(root, home);
  const objDir = objectsDir(root, home);

  const first = storeListeningObject(root, Buffer.from("alpha"), home);
  assert.equal(first.ok, true);
  assert.equal(existsSync(usagePath), true);
  assert.equal(readdirSync(objDir).includes("objects-usage.json"), false);
  assert.deepEqual(JSON.parse(readFileSync(usagePath, "utf8")), { totalBytes: 5 });
  if (process.platform !== "win32") {
    assert.equal(lstatSync(usagePath).mode & 0o777, 0o600);
  }

  // Corrupt sidecar -> rebuilds exact bytes from disk.
  writeFileSync(usagePath, "not-valid-json", { mode: 0o600 });
  const second = storeListeningObject(root, Buffer.from("beta!!"), home);
  assert.equal(second.ok, true);
  assert.deepEqual(JSON.parse(readFileSync(usagePath, "utf8")), { totalBytes: 11 });

  // Missing sidecar -> rebuilds exact bytes from disk.
  unlinkSync(usagePath);
  const third = storeListeningObject(root, Buffer.from("gamma"), home);
  assert.equal(third.ok, true);
  assert.deepEqual(JSON.parse(readFileSync(usagePath, "utf8")), { totalBytes: 16 });

  // Drifted sidecar above 128 MiB -> recomputes exact disk bytes without false eviction.
  writeFileSync(usagePath, JSON.stringify({ totalBytes: PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO + 1024 }), { mode: 0o600 });
  const fourth = storeListeningObject(root, Buffer.from("delta"), home);
  assert.equal(fourth.ok, true);
  if (fourth.ok) assert.equal(fourth.evicted, 0);
  assert.deepEqual(JSON.parse(readFileSync(usagePath, "utf8")), { totalBytes: 21 });

  // listeningStoreUsage counts only actual objects, never the sidecar or markers.
  const usage = listeningStoreUsage(root, home);
  assert.equal(usage.objectsBytes, 21);
  assert.equal(usage.objects, 4);

  // Symlink sidecar -> refused without following or modifying target.
  unlinkSync(usagePath);
  const decoy = join(home, "decoy-usage.json");
  writeFileSync(decoy, JSON.stringify({ totalBytes: 999_999 }), { mode: 0o600 });
  try {
    symlinkSync(decoy, usagePath);
  } catch {
    t.skip("symlinks unavailable in this environment");
    return;
  }
  const fifth = storeListeningObject(root, Buffer.from("epsilon"), home);
  assert.equal(fifth.ok, true);
  assert.equal(lstatSync(usagePath).isSymbolicLink(), true);
  assert.deepEqual(JSON.parse(readFileSync(decoy, "utf8")), { totalBytes: 999_999 });
  assert.equal(listeningStoreUsage(root, home).objectsBytes, 28);
});

test("storeListeningObject evicts oldest objects above 128 MiB and updates objects-usage.json", () => {
  const home = freshHome();
  const root = grantedRepo(home);
  const objDir = objectsDir(root, home);
  const usagePath = objectsUsagePath(root, home);
  const chunkSize = PROPOSAL_MAX_FILE_VERSION_BYTES;
  const maxObjects = Math.floor(PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO / chunkSize);

  const refs: string[] = [];
  const baseTimeSec = 1_700_000_000;
  for (let i = 0; i < maxObjects; i += 1) {
    const buf = Buffer.alloc(chunkSize, i & 0xff);
    buf.writeUInt32BE(i, 0);
    const stored = storeListeningObject(root, buf, home);
    assert.equal(stored.ok, true);
    if (!stored.ok) return;
    assert.equal(stored.evicted, 0);
    refs.push(stored.ref);
    const t = baseTimeSec + i * 10;
    utimesSync(join(objDir, stored.ref), t, t);
  }

  // One more 1 MiB object pushes total over 128 MiB and must evict the oldest object (refs[0]).
  const overflow = Buffer.alloc(chunkSize, 0xaa);
  overflow.writeUInt32BE(maxObjects + 1, 0);
  const res = storeListeningObject(root, overflow, home);
  assert.equal(res.ok, true);
  if (!res.ok) return;
  assert.equal(res.evicted, 1);
  assert.equal(existsSync(join(objDir, refs[0])), false);
  assert.equal(existsSync(join(objDir, refs[1])), true);
  assert.equal(existsSync(join(objDir, res.ref)), true);

  const actual = listeningStoreUsage(root, home);
  assert.equal(actual.objectsBytes, PROPOSAL_MAX_OBJECT_STORE_BYTES_PER_REPO);
  assert.deepEqual(JSON.parse(readFileSync(usagePath, "utf8")), { totalBytes: actual.objectsBytes });
});
