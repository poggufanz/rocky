import { manageOpencodePlugin, opencodePluginRemovalPaths } from "../opencode-plugin.js";
import type { AutoHookAdapter } from "./hook-adapters.js";

export const opencodeHookAdapter: AutoHookAdapter = {
  harness: "opencode",
  plan(ctx, locations) {
    return {
      inspect: () => locations === undefined ? [] : [manageOpencodePlugin(ctx, "inspect")],
      prepareApply(run) {
        return {
          apply() {
            if (locations !== undefined) run.reports.push(manageOpencodePlugin(ctx, "apply"));
          },
        };
      },
    };
  },
  prepareRemoval(ctx, _locations, run) {
    return () => {
      for (const path of opencodePluginRemovalPaths(ctx)) {
        run.reports.push(manageOpencodePlugin(ctx, "remove", path));
      }
    };
  },
};
