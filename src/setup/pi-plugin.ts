import { readFileSync } from "node:fs";
import { join } from "node:path";
import { piAgentDir, type PiExtensionHost } from "./harness-pi.js";
import { createManagedPlugin } from "./managed-plugin.js";
import type { AutoHookContext } from "./auto/hook-adapters.js";
import type { DetectEnv } from "./auto/detect.js";

const TEMPLATE = new URL("../shell/rocky.ts", import.meta.url);

export function piPluginPath(id: PiExtensionHost, detect: DetectEnv, location?: string): string {
  return join(piAgentDir(id, detect, location), "extensions", "rocky.ts");
}

export function renderPiPlugin(id: PiExtensionHost, ctx: Pick<AutoHookContext, "paths" | "rockyHome">): string {
  const { nodePath: node, entryPath: entry, deskHookBin: desk } = ctx.paths;
  return readFileSync(TEMPLATE, "utf8").replace("/* ROCKY_PLUGIN_CONFIG */ null",
    () => JSON.stringify({ id, node, entry, desk, home: ctx.rockyHome }));
}

function createPiPlugin(id: PiExtensionHost, label: string) {
  return createManagedPlugin({
    id, label, fileName: "rocky.ts", directoryName: "extensions",
    path: (detect) => piPluginPath(id, detect),
    render: (ctx) => renderPiPlugin(id, ctx),
  });
}

export const piPlugins = {
  pi: createPiPlugin("pi", "Pi"),
  omp: createPiPlugin("omp", "OMP"),
};
