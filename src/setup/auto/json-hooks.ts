import { mkdirSync, statSync } from "node:fs";
import { dirname } from "node:path";
import { inspectHookDirectories, retainedCopyMatches, topologyGuard, type JsonObject } from "../agent-hooks.js";
import { deskHookCommandFor } from "../desk-hooks.js";
import { editJsoncPathsAtomicSync, inspectJsonTransaction, readJsoncObject, recoverJsonTransaction, type JsoncPathEdit } from "../json-config.js";
import type { AutoHookAdapter, AutoHookContext } from "./hook-adapters.js";
import type { McpTarget } from "./mcp.js";
import type { AutoTargetReport } from "./types.js";

interface JsonHookAdapterOptions {
  harness: AutoHookAdapter["harness"];
  label: string;
  settings: string;
  targets(ctx: AutoHookContext, locations: readonly string[]): McpTarget[];
  cliCommand(node: string, entry: string): string;
  edits(root: JsonObject, command: string | undefined, ctx: AutoHookContext): HookEdits;
  snippets?(command: string): string[];
  createParent?: boolean;
  conflict?(ctx: AutoHookContext): { kind: "conflict" | "error"; detail: string } | undefined;
  migrateConflict?(root: JsonObject, ctx: AutoHookContext): HookEdits;
}

interface HookEdits {
  edits: JsoncPathEdit[];
  owned: boolean;
  disabled: boolean;
  snippets?: string[];
}

function operate(ctx: AutoHookContext, { path, refusal }: McpTarget, action: "inspect" | "apply" | "remove", options: JsonHookAdapterOptions) {
  const { harness, label, settings } = options;
  const desk = ctx.paths.deskHookBin;
  const report: AutoTargetReport = {
    harness, kind: desk === undefined ? "agent-hooks" : "desk-hooks", path, state: "refused",
  };
  if (refusal !== undefined) return { report: { ...report, detail: refusal } };

  try {
    const conflict = action === "remove" ? undefined : options.conflict?.(ctx);
    if (conflict?.kind === "error") {
      return { report: { ...report, state: "error" as const, detail: conflict.detail } };
    }
    const migrate = conflict === undefined ? undefined : options.migrateConflict;
    if (conflict !== undefined && migrate === undefined) return { report: { ...report, detail: conflict.detail } };
    const command = action === "remove" || migrate !== undefined ? undefined : desk === undefined
      ? options.cliCommand(ctx.paths.nodePath, ctx.paths.entryPath)
      : deskHookCommandFor(desk, harness, (bin) => statSync(bin, { throwIfNoEntry: false })?.isFile() === true);
    let topology = inspectHookDirectories(path);
    if (topology.missing.length > 0) {
      if (conflict !== undefined) return { report: { ...report, detail: conflict.detail } };
      if (!options.createParent || topology.missing.length !== 1 || topology.missing[0] !== dirname(path)) {
        return { report: { ...report, detail: "parent directory is missing" } };
      }
      if (action === "inspect") return { report: { ...report, state: "missing" as const } };
      if (action === "remove") return { report: { ...report, state: "ok" as const } };
      const parentGuard = topologyGuard(topology);
      if (!parentGuard.unchanged()) throw new Error("Hook directories changed");
      try {
        mkdirSync(dirname(path), { mode: 0o700 });
      } catch (error) {
        if ((error as NodeJS.ErrnoException).code !== "EEXIST") throw error;
      }
      topology = inspectHookDirectories(path);
      if (!parentGuard.unchanged() || topology.missing.length > 0) throw new Error("Hook directories changed");
    }
    const guard = topologyGuard(topology);
    if (action === "inspect") {
      if (inspectJsonTransaction(path).status === "pending") {
        return { report: { ...report, state: "error" as const, detail: `A ${settings} transaction is pending.` } };
      }
    } else {
      const recovery = recoverJsonTransaction(path, guard);
      if (recovery.status === "manual") {
        const detail = recovery.recoveryPath === undefined ? `${settings} need manual recovery.`
          : `${settings} need manual recovery at ${recovery.recoveryPath}`;
        return { report: { ...report, state: "error" as const, detail } };
      }
    }

    const prior = readJsoncObject(path);
    if (prior.status === "invalid" || !guard.unchanged()) {
      return { report: { ...report, detail: `Unable to read ${settings} safely.` } };
    }
    const plan = (root: JsonObject) => migrate === undefined ? options.edits(root, command, ctx) : migrate(root, ctx);
    const planned = plan(prior.value);
    const { edits, owned, disabled } = planned;
    if (action !== "remove" && disabled) {
      return { report: { ...report, detail: `${settings} disable this hook.` } };
    }
    if (conflict !== undefined && !owned) return { report: { ...report, detail: conflict.detail } };
    if (edits.length === 0) report.state = "ok";
    else if (action === "inspect") report.state = owned ? "stale" : "missing";
    else {
      const result = editJsoncPathsAtomicSync(path, edits, { mutationGuard: guard, prior });
      report.state = result.status === "recovery-required" ? "error" : result.status;
      if (result.recoveryPath !== undefined && (result.status !== "written"
        || prior.status !== "valid" || !retainedCopyMatches(result.recoveryPath, prior.bytes))) {
        report.detail = `Previous ${settings} retained at ${result.recoveryPath}`;
      }
    }
    if (action !== "apply" || (report.state !== "written" && report.state !== "ok")) return { report };
    const snippets = command === undefined
      ? planned.snippets ?? []
      : options.snippets?.(command) ?? [JSON.stringify(command)];
    return {
      report,
      candidate: {
        path, snippets,
        verification: {
          readBytes() {
            try {
              if (!guard.unchanged()) return undefined;
              const after = readJsoncObject(path);
              if (after.status === "valid" && guard.unchanged()) {
                const { disabled, edits } = plan(after.value);
                if (!disabled && edits.length === 0) return after.bytes.toString("utf8");
              }
            } catch {
              // A concurrent settings edit can invalidate the hook layout.
            }
            return undefined;
          },
          failureDetail: `Unable to verify ${label} hook events after apply.`,
        },
      },
    };
  } catch {
    return { report: { ...report, detail: `Unable to configure ${label} hooks safely.` } };
  }
}

export function createJsonHookAdapter(options: JsonHookAdapterOptions): AutoHookAdapter {
  return {
    harness: options.harness,
    plan(ctx, locations) {
      return {
        inspect: () => locations === undefined ? [] : options.targets(ctx, locations).map((target) => operate(ctx, target, "inspect", options).report),
        prepareApply: (run) => ({
          apply() {
            if (locations === undefined) return;
            for (const target of options.targets(ctx, locations)) {
              const { report, candidate } = operate(ctx, target, "apply", options);
              run.reports.push(report);
              if (candidate !== undefined) run.candidates.push(candidate);
            }
          },
        }),
      };
    },
    prepareRemoval(ctx, locations, run) {
      return () => {
        for (const target of options.targets(ctx, locations)) {
          const { report } = operate(ctx, target, "remove", options);
          run.reports.push(report);
          if (report.state === "written" || report.state === "ok") run.touched.add(target.path);
        }
      };
    },
  };
}
