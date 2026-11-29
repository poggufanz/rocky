import assert from "node:assert/strict";
import test from "node:test";
import { HARNESS_IDS as SETUP_IDS, getHarnessDefinition, isHarnessId as isSetupId } from "../../setup/harness-registry.js";
import { HARNESS_IDS as LISTENING_IDS, isHarnessId, type HarnessFamily, type HarnessId } from "../../listening/types.js";

test("listening/types re-exports the registry IDs, guard, and types", () => {
  const id: HarnessId = "generic";
  const family: HarnessFamily = getHarnessDefinition(id).family;
  assert.equal(LISTENING_IDS, SETUP_IDS);
  assert.equal(isHarnessId, isSetupId);
  assert.equal(isHarnessId(id), true);
  assert.equal(family, "generic");
});

test("every harness declares 3-dimension capability metadata with verified facts", () => {
  for (const id of SETUP_IDS) {
    const def = getHarnessDefinition(id);
    assert.ok(def.matrix.vendorDocumented.length > 0, `${id} missing vendorDocumented`);
    assert.ok(def.matrix.versionSurface.length > 0, `${id} missing versionSurface`);
    assert.ok(["verified", "probe-required", "documented", "unverified"].includes(def.matrix.rockyStatus));
  }
  assert.equal(getHarnessDefinition("claude-code").matrix.rockyStatus, "verified");
  const codex = getHarnessDefinition("codex").matrix;
  assert.equal(codex.configFormat, "json");
  assert.equal(codex.rockyStatus, "verified");
  assert.equal(codex.verifiedVersion, "0.171.0");
  assert.equal(codex.syncResponse, "supported");
  assert.equal(getHarnessDefinition("opencode").matrix.rockyStatus, "documented");
});
