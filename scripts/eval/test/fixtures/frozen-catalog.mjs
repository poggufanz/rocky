import { createHash } from "node:crypto";
import { cpSync, readFileSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { computeManifest } from "../../freeze.mjs";

const defaults = fileURLToPath(new URL("../../tasks/", import.meta.url));
const template = JSON.parse(readFileSync(join(defaults, "tasks.json"), "utf8")).find(({ id }) => id === "T01");

export function freezeHoldout(tasksDir, tasks) {
  const set = "v5-holdout";
  const taskRows = tasks.map((task) => ({ ...template, set, acceptLine: "eval-accept: ok-1a2b3c4d", ...task }));
  cpSync(join(defaults, template.fixture), join(tasksDir, template.fixture), { recursive: true });
  writeFileSync(join(tasksDir, "tasks.json"), JSON.stringify(taskRows));
  const manifest = computeManifest({ tasksDir, set });
  const bytes = JSON.stringify(manifest);
  writeFileSync(join(tasksDir, "manifest.json"), bytes);
  const taskSetSha256 = manifest.taskSets[set];
  return {
    set, taskIds: taskRows.map(({ id }) => id), taskSetSha256, expectedHoldoutSha256: taskSetSha256,
    manifestSha256: createHash("sha256").update(bytes).digest("hex"),
  };
}
