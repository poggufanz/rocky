import { existsSync } from "node:fs";
import { dirname } from "node:path";
import { geminiCliHookCommand, geminiHookEdits } from "../gemini-hooks.js";
import { createJsonHookAdapter } from "./json-hooks.js";
import { mcpTargets } from "./mcp.js";

export const geminiHookAdapter = createJsonHookAdapter({
  harness: "gemini-cli",
  label: "Gemini",
  settings: "Gemini settings",
  targets(ctx, locations) {
    return mcpTargets("gemini-cli", ctx.detect, locations)
      .filter(({ source, path }) => source !== undefined || existsSync(dirname(path)));
  },
  cliCommand: geminiCliHookCommand,
  edits: geminiHookEdits,
});
