import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { ANTIGRAVITY_HOOK_EVENTS, antigravityCliHookCommand, antigravityHookEdits, antigravityRepoHookConflict } from "../antigravity-hooks.js";
import { validateDefaultParent } from "../config-path.js";
import type { AutoHookContext } from "./hook-adapters.js";
import { createJsonHookAdapter } from "./json-hooks.js";
import { hookBinPath } from "./state.js";

function deskBins(ctx: AutoHookContext): string[] {
  const bins = [hookBinPath(ctx.rockyHome, ctx.detect.platform)];
  if (ctx.paths.deskHookBin !== undefined) bins.push(ctx.paths.deskHookBin);
  return bins;
}

export const antigravityHookAdapter = createJsonHookAdapter({
  harness: "antigravity",
  label: "Antigravity",
  settings: "Antigravity hook settings",
  targets({ detect }) {
    const gemini = join(detect.home, ".gemini");
    if (!existsSync(gemini)) return [];
    const path = join(gemini, "config", "hooks.json");
    return [{ harness: "antigravity", format: "json", path, refusal: validateDefaultParent(dirname(path), detect) }];
  },
  cliCommand: antigravityCliHookCommand,
  edits: (root, command, ctx) => antigravityHookEdits(root, command, deskBins(ctx)),
  snippets: (command) => ANTIGRAVITY_HOOK_EVENTS.map((event) => JSON.stringify(`${command} ${event}`)),
  createParent: true,
  conflict: (ctx) => antigravityRepoHookConflict(process.cwd(), deskBins(ctx)),
});
