import assert from "node:assert/strict";
import test from "node:test";
import { mergeJsonHooks, ownedHookProjection, removeOwnedHooks } from "../setup/agent-hooks.js";

test("grouped JSON merge keeps foreign commands in mixed groups and replaces only named events", () => {
  const old = { type: "command", command: "rocky-old" };
  const next = { type: "command", command: "rocky-next" };
  const foreign = { type: "command", command: "keep" };
  const owns = (entry: Record<string, unknown>) => entry.command === old.command || entry.command === next.command;
  const existing = { theme: "dark", hooks: {
    BeforeTool: [{ matcher: "example", hooks: [old, foreign] }],
    AfterTool: [{ hooks: [foreign] }],
  } };
  const additions = { BeforeTool: [{ hooks: [next] }] };
  const merged = mergeJsonHooks(existing, additions, owns);
  assert.deepEqual(merged, { theme: "dark", hooks: {
    BeforeTool: [{ matcher: "example", hooks: [foreign] }, { hooks: [next] }],
    AfterTool: [{ hooks: [foreign] }],
  } });
  assert.deepEqual(ownedHookProjection(merged, owns), { hooks: additions });
  assert.deepEqual(mergeJsonHooks(merged, additions, owns), merged);
});

test("flat JSON merge, projection, and removal retain version and foreign entries", () => {
  const old = { command: "rocky-old" };
  const next = { command: "rocky-next" };
  const foreign = { bash: "keep", powershell: "keep" };
  const owns = (entry: Record<string, unknown>) => entry.command === old.command || entry.command === next.command;
  const existing = { version: 1, hooks: { preToolUse: [old, foreign], postToolUse: [old], stop: [] } };
  const merged = mergeJsonHooks(existing, { preToolUse: [next], postToolUse: [] }, owns, "flat");
  assert.deepEqual(merged, { version: 1, hooks: { preToolUse: [foreign, next], stop: [] } });
  assert.deepEqual(ownedHookProjection(merged, owns, "flat"), { hooks: { preToolUse: [next] } });
  assert.deepEqual(removeOwnedHooks(merged, owns, "flat"), { version: 1, hooks: { preToolUse: [foreign], stop: [] } });
  assert.throws(() => mergeJsonHooks({ hooks: { stop: [null] } }, {}, owns, "flat"), /entry must be an object/);
});
