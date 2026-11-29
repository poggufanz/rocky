import { readFileSync } from "node:fs";
import type { AutoHookContext } from "./auto/hook-adapters.js";
import { opencodePluginPath } from "./harness-opencode.js";
import { createManagedPlugin } from "./managed-plugin.js";

const NAME = "rocky-opencode.js";
const TEMPLATE = new URL(`../shell/${NAME}`, import.meta.url);

export function renderOpencodePlugin(ctx: Pick<AutoHookContext, "paths" | "rockyHome">): string {
  const { nodePath: node, entryPath: entry, deskHookBin: desk } = ctx.paths;
  return readFileSync(TEMPLATE, "utf8").replace("/* ROCKY_PLUGIN_CONFIG */ null",
    () => JSON.stringify({ node, entry, desk, home: ctx.rockyHome }));
}

export const {
  manage: manageOpencodePlugin,
  apply: applyOpencodePlugin,
  remove: removeOpencodePlugins,
  createAdapter: createOpencodePluginAdapter,
} = createManagedPlugin({
  id: "opencode", label: "OpenCode", fileName: NAME, directoryName: "plugins",
  path: opencodePluginPath, render: renderOpencodePlugin,
});
