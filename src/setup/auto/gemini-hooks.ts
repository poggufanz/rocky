import { existsSync, statSync } from "node:fs";
import { dirname } from "node:path";
import { inspectHookDirectories, retainedCopyMatches, topologyGuard } from "../agent-hooks.js";
import { deskHookCommandFor } from "../desk-hooks.js";
import { geminiCliHookCommand, geminiHookEdits } from "../gemini-hooks.js";
import { editJsoncPathsAtomicSync, inspectJsonTransaction, readJsoncObject, recoverJsonTransaction } from "../json-config.js";
import type { AutoHookAdapter, AutoHookContext } from "./hook-adapters.js";
import { mcpTargets, type McpTarget } from "./mcp.js";
import type { AutoTargetReport } from "./types.js";

function targets(ctx: AutoHookContext, locations: readonly string[]) {
  // Gemini's hook runner loads ~/.gemini/settings.json on Windows too.
  return mcpTargets("gemini-cli", { ...ctx.detect, appData: undefined }, locations)
    .filter(({ source, path }) => source !== undefined || existsSync(dirname(path)));
}

function operate(ctx: AutoHookContext, { path, refusal }: McpTarget, action: "inspect" | "apply" | "remove") {
  const desk = ctx.paths.deskHookBin;
  const report: AutoTargetReport = {
    harness: "gemini-cli", kind: desk === undefined ? "agent-hooks" : "desk-hooks", path, state: "refused",
  };
  if (refusal !== undefined) return { report: { ...report, detail: refusal } };

  try {
    const command = action === "remove" ? undefined : desk === undefined
      ? geminiCliHookCommand(ctx.paths.nodePath, ctx.paths.entryPath)
      : deskHookCommandFor(desk, "gemini-cli", (bin) => statSync(bin, { throwIfNoEntry: false })?.isFile() === true);
    const topology = inspectHookDirectories(path);
    if (topology.missing.length > 0) return { report: { ...report, detail: "parent directory is missing" } };
    const guard = topologyGuard(topology);
    if (action === "inspect") {
      if (inspectJsonTransaction(path).status === "pending") {
        return { report: { ...report, state: "error" as const, detail: "A Gemini settings transaction is pending." } };
      }
    } else {
      const recovery = recoverJsonTransaction(path, guard);
      if (recovery.status === "manual") {
        const detail = recovery.recoveryPath === undefined ? "Gemini settings need manual recovery."
          : `Gemini settings need manual recovery at ${recovery.recoveryPath}`;
        return { report: { ...report, state: "error" as const, detail } };
      }
    }

    const prior = readJsoncObject(path);
    if (prior.status === "invalid" || !guard.unchanged()) {
      return { report: { ...report, detail: "Unable to read Gemini settings safely." } };
    }
    const config = prior.value.hooksConfig as { enabled?: unknown; disabled?: unknown } | undefined;
    if (command !== undefined && (config?.enabled === false
      || (Array.isArray(config?.disabled) && config.disabled.includes(command)))) {
      return { report: { ...report, detail: "Gemini settings disable this hook." } };
    }
    const { edits, owned } = geminiHookEdits(prior.value, command);
    if (edits.length === 0) report.state = "ok";
    else if (action === "inspect") report.state = owned ? "stale" : "missing";
    else {
      const result = editJsoncPathsAtomicSync(path, edits, { mutationGuard: guard, prior });
      report.state = result.status === "recovery-required" ? "error" : result.status;
      if (result.recoveryPath !== undefined && (result.status !== "written"
        || prior.status !== "valid" || !retainedCopyMatches(result.recoveryPath, prior.bytes))) {
        report.detail = `Previous Gemini settings retained at ${result.recoveryPath}`;
      }
    }
    return { report, command, guard };
  } catch {
    return { report: { ...report, detail: "Unable to configure Gemini hooks safely." } };
  }
}

export const geminiHookAdapter: AutoHookAdapter = {
  harness: "gemini-cli",
  plan(ctx, locations) {
    return {
      inspect: () => locations === undefined ? [] : targets(ctx, locations).map((target) => operate(ctx, target, "inspect").report),
      prepareApply: (run) => ({
        apply() {
          if (locations === undefined) return;
          for (const target of targets(ctx, locations)) {
            const { report, command, guard } = operate(ctx, target, "apply");
            run.reports.push(report);
            if ((report.state !== "written" && report.state !== "ok") || command === undefined) continue;
            run.candidates.push({
              path: target.path,
              snippets: [JSON.stringify(command)],
              verification: {
                readBytes() {
                  try {
                    if (!guard?.unchanged()) return undefined;
                    const after = readJsoncObject(target.path);
                    if (after.status === "valid" && guard.unchanged() && geminiHookEdits(after.value, command).edits.length === 0) {
                      return after.bytes.toString("utf8");
                    }
                  } catch {
                    // A concurrent settings edit can invalidate the hook layout.
                  }
                  return undefined;
                },
                failureDetail: "Unable to verify Gemini hook events after apply.",
              },
            });
          }
        },
      }),
    };
  },
  prepareRemoval(ctx, locations, run) {
    return () => {
      for (const target of targets(ctx, locations)) {
        const { report } = operate(ctx, target, "remove");
        run.reports.push(report);
        if (report.state === "written" || report.state === "ok") run.touched.add(target.path);
      }
    };
  },
};
