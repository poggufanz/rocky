import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { COPILOT_HOOK_EVENTS } from "../../harnesses/decoders/copilot-cli.js";
import { copilotCliHookCommand, copilotEventCommand, copilotHookEdits, copilotRepoHookConflict } from "../copilot-hooks.js";
import { createJsonHookAdapter } from "./json-hooks.js";
import type { AutoHookContext } from "./hook-adapters.js";
import { mcpTargets } from "./mcp.js";
import { hookBinPath } from "./state.js";

function deskBins(ctx: AutoHookContext): string[] {
  const bins = [hookBinPath(ctx.rockyHome, ctx.detect.platform)];
  if (ctx.paths.deskHookBin !== undefined) bins.push(ctx.paths.deskHookBin);
  return bins;
}

export const copilotHookAdapter = createJsonHookAdapter({
  harness: "copilot-cli",
  label: "Copilot CLI",
  settings: "Copilot hook settings",
  targets(ctx, locations) {
    return mcpTargets("copilot-cli", ctx.detect, locations)
      .filter(({ source, path }) => source !== undefined || existsSync(dirname(path)))
      .map((target) => ({ ...target, path: join(dirname(target.path), "hooks", "rocky.json") }));
  },
  cliCommand: copilotCliHookCommand,
  edits: (root, command, ctx) => copilotHookEdits(root, command, deskBins(ctx)),
  snippets: (command) => COPILOT_HOOK_EVENTS.map((event) => JSON.stringify(copilotEventCommand(command, event))),
  createParent: true,
  conflict: () => copilotRepoHookConflict(process.cwd()),
  migrateConflict: (root, ctx) => copilotHookEdits(root, undefined, deskBins(ctx), true),
});
