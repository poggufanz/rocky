import { applyOpencodePlugin, manageOpencodePlugin, removeOpencodePlugins } from "../opencode-plugin.js";
import type { AutoHookAdapter } from "./hook-adapters.js";

export const opencodeHookAdapter: AutoHookAdapter = {
  harness: "opencode",
  plan(ctx, locations) {
    return {
      inspect: () => locations === undefined ? [] : [manageOpencodePlugin(ctx, "inspect")],
      prepareApply(run) {
        return {
          apply() {
            if (locations !== undefined) applyOpencodePlugin(ctx, run);
          },
        };
      },
    };
  },
  prepareRemoval(ctx, _locations, run) {
    return () => removeOpencodePlugins(ctx, run);
  },
};
