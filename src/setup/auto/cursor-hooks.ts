import { existsSync } from "node:fs";
import { dirname, join } from "node:path";
import { cursorCliHookCommand, cursorHookEdits } from "../cursor-hooks.js";
import { createJsonHookAdapter } from "./json-hooks.js";
import { mcpTargets } from "./mcp.js";

export const cursorHookAdapter = createJsonHookAdapter({
  harness: "cursor",
  label: "Cursor",
  settings: "Cursor hook settings",
  targets(ctx, locations) {
    return mcpTargets("cursor", ctx.detect, locations)
      .filter(({ source, path }) => source !== undefined || existsSync(dirname(path)))
      .map((target) => ({ ...target, path: join(dirname(target.path), "hooks.json") }));
  },
  cliCommand: cursorCliHookCommand,
  edits: cursorHookEdits,
});
