import { piPluginPath, piPlugins } from "../pi-plugin.js";
import type { PiExtensionHost } from "../harness-pi.js";
import { validateConfigLocation } from "./detect.js";
import type { AutoHookAdapter } from "./hook-adapters.js";

function piHookAdapter(harness: PiExtensionHost): AutoHookAdapter {
  const plugin = piPlugins[harness];
  return {
    harness,
    plan(ctx, locations) {
      const paths = locations === undefined ? [] : [...new Set([
        piPluginPath(harness, ctx.detect),
        ...locations.filter((location) => validateConfigLocation(harness, location, ctx.detect).ok)
          .map((location) => piPluginPath(harness, ctx.detect, location)),
      ])];
      return {
        inspect: () => paths.map((path) => plugin.manage(ctx, "inspect", path)),
        prepareApply(run) {
          return { apply: () => { run.reports.push(...paths.map((path) => plugin.manage(ctx, "apply", path))); } };
        },
      };
    },
    prepareRemoval(ctx, _locations, run) {
      return () => { run.reports.push(...plugin.removeAll(ctx)); };
    },
  };
}

export const piHookAdapters = [piHookAdapter("pi"), piHookAdapter("omp")];
