import { manageOpencodePlugin, removeOpencodePlugins } from "../opencode-plugin.js";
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
      run.reports.push(...removeOpencodePlugins(ctx));
    };
  },
};
