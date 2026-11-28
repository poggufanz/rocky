import { closeSync, constants, fstatSync, lstatSync, openSync, readSync } from "node:fs";
import hostPath from "node:path";
import { NO_BLOCK_FLAG, NO_FOLLOW_FLAG, sameFilesystemIdentity } from "../core/fs-safety.js";
import { detectCodexInlineHooksConflict } from "../harnesses/shared/toml-snippet.js";
import { validateHooks } from "./agent-hooks.js";
import { isCanonicalAbsoluteDirectory } from "./claude-code.js";

const MAX_CODEX_CONFIG_BYTES = 1024 * 1024;

export type CodexHooksTarget = { codexHome: string; hooksPath: string; configTomlPath: string };

export type CodexHooksTargetResolution =
  | { status: "resolved"; target: CodexHooksTarget }
  | { status: "refused"; reason: "empty" | "unusable" };

export function defaultCodexHooksTarget(
  home: string,
  env: NodeJS.ProcessEnv = process.env,
  _cwd?: string,
): CodexHooksTargetResolution {
  const configured = env.CODEX_HOME;
  if (configured === "") return { status: "refused", reason: "empty" };
  const usable = configured === undefined
    ? isCanonicalAbsoluteDirectory(home, hostPath)
    : isCanonicalAbsoluteDirectory(configured, hostPath) && configured.normalize("NFC") === configured;
  if (!usable) return { status: "refused", reason: "unusable" };

  const codexHome = configured ?? hostPath.join(home, ".codex");
  return {
    status: "resolved",
    target: {
      codexHome,
      hooksPath: hostPath.join(codexHome, "hooks.json"),
      configTomlPath: hostPath.join(codexHome, "config.toml"),
    },
  };
}

export function buildCodexHookEntries(command: string): Record<string, unknown> {
  return {
    UserPromptSubmit: [{ hooks: [{ type: "command", command }] }],
    PostToolUse: [{ matcher: "^apply_patch$", hooks: [{ type: "command", command }] }],
    Stop: [{ hooks: [{ type: "command", command }] }],
  };
}

export function validateCodexHooksRoot(root: Record<string, unknown>): Record<string, unknown> | undefined {
  for (const key of Object.keys(root)) {
    if (key !== "hooks" && key !== "description") throw new Error("unsupported top-level key in Codex hooks.json");
  }
  return validateHooks(root);
}

export function inspectCodexInlineHooksConflict(configTomlPath: string): "clear" | "conflict" | "unreadable" {
  try {
    const before = lstatSync(configTomlPath, { bigint: true, throwIfNoEntry: false });
    if (before === undefined) return "clear";
    if (!before.isFile() || before.size > MAX_CODEX_CONFIG_BYTES) return "unreadable";

    const descriptor = openSync(configTomlPath, constants.O_RDONLY | NO_FOLLOW_FLAG | NO_BLOCK_FLAG);
    try {
      const opened = fstatSync(descriptor, { bigint: true });
      if (!sameFilesystemIdentity(before, opened) || opened.size > MAX_CODEX_CONFIG_BYTES) return "unreadable";

      const bytes = Buffer.alloc(Number(opened.size));
      let offset = 0;
      while (offset < bytes.length) {
        const count = readSync(descriptor, bytes, offset, bytes.length - offset, offset);
        if (count === 0) return "unreadable";
        offset += count;
      }

      const after = lstatSync(configTomlPath, { bigint: true });
      if (!sameFilesystemIdentity(opened, after)
        || opened.size !== after.size
        || opened.mtimeNs !== after.mtimeNs
        || opened.ctimeNs !== after.ctimeNs) return "unreadable";

      return detectCodexInlineHooksConflict(bytes.toString("utf8")) ? "conflict" : "clear";
    } finally {
      closeSync(descriptor);
    }
  } catch {
    return "unreadable";
  }
}
