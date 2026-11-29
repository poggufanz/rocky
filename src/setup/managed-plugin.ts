import { createHash, randomUUID } from "node:crypto";
import { lstatSync, mkdirSync, readdirSync } from "node:fs";
import { basename, dirname, join } from "node:path";
import {
  inspectManagedPluginFile, readPluginReceipt, removeManagedPluginFile, writeManagedPluginFile,
} from "../harnesses/shared/plugin-file-store.js";
import { canonicalPath } from "../core/memory-read.js";
import type { DetectEnv } from "./auto/detect.js";
import { validateDefaultParent } from "./config-path.js";
import { atomicWriteJson, AtomicJsonWriteError } from "./json-config.js";
import type { AutoHookContext, HookApplyState, HookRemovalState } from "./auto/hook-adapters.js";
import type { AutoTargetReport } from "./auto/types.js";
import type { InspectionResult, SetupClientAdapter } from "./clients.js";
import type { PluginHarnessId } from "../harnesses/plugin-harness.js";

export interface ManagedPlugin {
  id: PluginHarnessId;
  label: string;
  fileName: string;
  directoryName: string;
  path(detect: DetectEnv): string;
  render(ctx: Pick<AutoHookContext, "paths" | "rockyHome">): string;
}

export function createManagedPlugin(plugin: ManagedPlugin) {
  const { id, label, fileName, directoryName } = plugin;
  const unreadableReceipt = `${label} plugin ownership record is unreadable`;

  function receiptsDir(home: string): string {
    return join(home, "setup", "plugins", id);
  }

  function pathKey(ctx: AutoHookContext, path: string): string {
    return canonicalPath(path, { platform: ctx.detect.platform });
  }

  function receiptPath(ctx: AutoHookContext, path: string): string {
    const key = createHash("sha256").update(pathKey(ctx, path)).digest("hex");
    return join(receiptsDir(ctx.rockyHome), `${key}.json`);
  }

  function readReceipt(path: string): { path: string; digest: string; receiptDigest: string } | undefined {
    const receipt = readPluginReceipt(path);
    if (receipt.status === "missing") return undefined;
    if (receipt.status === "present") {
      try {
        const entry = JSON.parse(receipt.bytes.toString("utf8"));
        if (typeof entry?.path === "string" && basename(entry.path) === fileName
          && basename(dirname(entry.path)) === directoryName && typeof entry.digest === "string"
          && /^[a-f0-9]{64}$/u.test(entry.digest)) {
          return { path: entry.path, digest: entry.digest, receiptDigest: receipt.digest };
        }
      } catch {
        // A malformed receipt carries no ownership evidence.
      }
    }
    throw new Error(unreadableReceipt);
  }

  function pluginReport(
    ctx: AutoHookContext,
    path: string,
    state: AutoTargetReport["state"],
    detail?: string,
  ): AutoTargetReport {
    return {
      harness: id, kind: ctx.paths.deskHookBin ? "desk-hooks" : "agent-hooks", path, state, detail,
    };
  }

  function removeAll(ctx: AutoHookContext): AutoTargetReport[] {
    const current = plugin.path(ctx.detect);
    const currentReceipt = receiptPath(ctx, current);
    const paths = new Map([[pathKey(ctx, current), current]]);
    const dir = receiptsDir(ctx.rockyHome);
    const errors: AutoTargetReport[] = [];
    let files: string[];
    try {
      files = readdirSync(dir);
    } catch (error) {
      if ((error as NodeJS.ErrnoException).code === "ENOENT") return [manage(ctx, "remove", current)];
      return [pluginReport(ctx, dir, "error", `Cannot list ${label} plugin ownership records`)];
    }
    for (const file of files) {
      if (!/^[a-f0-9]{64}\.json$/u.test(file)) continue;
      const receiptFile = join(dir, file);
      if (receiptFile === currentReceipt) continue;
      try {
        const receipt = readReceipt(receiptFile);
        if (!receipt) continue;
        if (receiptPath(ctx, receipt.path) !== receiptFile) throw new Error(unreadableReceipt);
        paths.set(pathKey(ctx, receipt.path), receipt.path);
      } catch {
        errors.push(pluginReport(ctx, receiptFile, "error", unreadableReceipt));
      }
    }
    return [...paths.values()].map((path) => manage(ctx, "remove", path)).concat(errors);
  }

  function validateParent(path: string, detect: DetectEnv): string | undefined {
    let parent = dirname(path);
    const refusal = validateDefaultParent(parent, detect);
    if (refusal !== undefined) return refusal;
    while (!lstatSync(parent, { throwIfNoEntry: false })) {
      parent = dirname(parent);
    }
    if (!lstatSync(parent).isDirectory()) return "plugin parent is not a regular directory";
    return validateDefaultParent(parent, detect);
  }

  function manage(
    ctx: AutoHookContext,
    action: "inspect" | "apply" | "remove",
    path = plugin.path(ctx.detect),
  ): AutoTargetReport {
    const report = (state: AutoTargetReport["state"], detail?: string) => pluginReport(ctx, path, state, detail);
    try {
      const refusal = validateParent(path, ctx.detect);
      if (refusal !== undefined) return report("refused", refusal);
      const receiptFile = receiptPath(ctx, path);
      const receipt = readReceipt(receiptFile);
      if (receipt && pathKey(ctx, receipt.path) !== pathKey(ctx, path)) return report("error", unreadableReceipt);
      const owned = receipt?.digest;
      const current = inspectManagedPluginFile(path);
      if (current.status === "changed" || (current.status === "present" && current.digest !== owned)) {
        if (action === "remove" && receipt) return report("error", `${label} plugin was edited and needs manual removal`);
        return report("foreign", `${label} plugin was edited or is unmanaged`);
      }
      if (action === "remove") {
        if (receipt !== undefined) {
          const removed = removeManagedPluginFile(path, receipt.digest);
          if (removed.status === "changed") return report("error", removed.recoveryPath ?? `${label} plugin changed during removal`);
          const cleared = removeManagedPluginFile(receiptFile, receipt.receiptDigest);
          if (cleared.status === "changed") return report("error", cleared.recoveryPath ?? "Plugin ownership changed during removal");
          return report(removed.status === "removed" ? "written" : "ok");
        }
        return report("ok");
      }
      const content = plugin.render(ctx);
      const digest = createHash("sha256").update(content).digest("hex");
      if (current.status === "present" && current.digest === digest) return report("ok");
      if (action === "inspect") return report(current.status === "missing" ? "missing" : "stale");

      mkdirSync(dirname(receiptFile), { recursive: true, mode: 0o700 });
      mkdirSync(dirname(path), { recursive: true, mode: 0o700 });
      const finalRefusal = validateParent(path, ctx.detect);
      if (finalRefusal !== undefined) return report("refused", finalRefusal);
      const result = writeManagedPluginFile(path, content, owned, (digest) => {
        try {
          atomicWriteJson(receiptFile, { path, digest, revision: randomUUID() });
        } catch (error) {
          if (!(error instanceof AtomicJsonWriteError && error.committed)) throw error;
        }
      });
      if (result.status !== "written") return report("refused", result.recoveryPath ?? `${label} plugin changed during setup`);
      const verified = inspectManagedPluginFile(path);
      return verified.status === "present" && verified.digest === result.digest
        ? report("written")
        : report("refused", `${label} plugin changed after setup`);
    } catch (error) {
      return report("error", error instanceof Error ? error.message : `${label} plugin setup failed`);
    }
  }

  function createAdapter(ctx: AutoHookContext, detected: boolean): SetupClientAdapter {
    const describe = (result: AutoTargetReport): string =>
      `${label} plugin ${result.state} at ${result.path}${result.detail ? ` (${result.detail})` : ""}`;
    const inspect = (): InspectionResult => {
      const result = manage(ctx, "inspect");
      const state = result.state === "ok" ? "identical"
        : result.state === "missing" ? detected ? "absent" : "blocked"
        : result.state === "stale" || result.state === "foreign" ? "conflict" : "unreadable";
      return { state, detail: describe(result) };
    };
    return {
      id,
      kind: "agent-hooks",
      async inspect(_registration, mode) {
        return mode === "remove" ? { state: "absent" } : inspect();
      },
      async configure() {
        if (!detected) {
          const result = inspect();
          if (result.state === "blocked") return { client: id, status: "skipped", detail: result.detail };
        }
        const result = manage(ctx, "apply");
        const status = result.state === "written" ? "configured" : result.state === "ok" ? "already-configured" : "failed";
        return { client: id, status, detail: describe(result) };
      },
      async check() {
        const result = inspect();
        const status = result.state === "identical" ? "healthy"
          : result.state === "blocked" ? "skipped" : result.state === "absent" ? "not-configured" : "failed";
        return { client: id, status, detail: result.detail };
      },
      async remove() {
        const results = removeAll(ctx);
        const failures = results.filter(({ state }) => state !== "ok" && state !== "written");
        const status = failures.length > 0 ? "failed"
          : results.some(({ state }) => state === "written") ? "removed" : "not-configured";
        return { client: id, status, detail: (failures.length > 0 ? failures : results).map(describe).join(", ") };
      },
    };
  }

  function apply(ctx: AutoHookContext, run: HookApplyState, path?: string): void {
    const result = manage(ctx, "apply", path);
    run.reports.push(result);
    if (result.state === "written" || result.state === "ok") {
      run.candidates.push({ path: result.path, snippets: ["// Managed by Rocky setup."] });
    }
  }

  function remove(ctx: AutoHookContext, run: HookRemovalState): void {
    for (const result of removeAll(ctx)) {
      run.reports.push(result);
      if (result.state === "written" || result.state === "ok") run.touched.add(result.path);
    }
  }

  return { manage, apply, remove, createAdapter };
}
