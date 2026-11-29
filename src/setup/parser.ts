import { isHarnessId, type HarnessId } from "./harness-registry.js";
 import type { Exposure } from "../core/config-read.js";
 import type { AgentHooksAction, RepoCaptureAction, SetupMode, SetupOptions } from "./clients.js";

const agentHooksActions = new Map<string, AgentHooksAction>([
  ["--agent-hooks", "install"],
  ["--uninstall-agent-hooks", "uninstall"],
  ["--remove-agent-hooks", "uninstall"],
  ["--status", "status"],
  ["--agent-hooks-status", "status"],
]);

export class SetupUsageError extends Error {
  readonly exitCode = 2;

  constructor(message: string) {
    super(message);
    this.name = "SetupUsageError";
  }
}

export function parseSetupArgs(argv: readonly string[]): SetupOptions {
  let mode: SetupMode = "configure";
  let modeOption: "--check" | "--remove" | undefined;
  let exposure: Exposure = "sanitized";
  let exposureProvided = false;
  let replace = false;
  let yes = false;
  let agentHooksAction: AgentHooksAction | undefined;
  let deskHooksAction: SetupOptions["deskHooksAction"];
  let deskHookBin: string | undefined;
  let rationaleGate = true;
  let rationaleGateProvided = false;
  const harnesses: HarnessId[] = [];
  let mcp = false;
  let listening = false;
  let repo: string | undefined;
  let repoAction: SetupOptions["repoAction"];
  let rawTrace = false;
  let wizard = false;

  for (let index = 0; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--check" || argument === "--remove") {
      if (modeOption !== undefined && modeOption !== argument) {
        throw new SetupUsageError("--check and --remove are mutually exclusive");
      }
      modeOption = argument;
      mode = argument === "--check" ? "check" : "remove";
      continue;
    }
    if (argument === "--replace") {
      replace = true;
      continue;
    }
    if (argument === "--yes") {
      yes = true;
      continue;
    }
    if (argument === "--no-rationale-gate") {
      rationaleGate = false;
      rationaleGateProvided = true;
      continue;
    }
    const selectedAgentHooks = agentHooksActions.get(argument);
    if (selectedAgentHooks !== undefined) {
      if (agentHooksAction !== undefined) {
        throw new SetupUsageError("agent hook actions are mutually exclusive");
      }
      agentHooksAction = selectedAgentHooks;
      continue;
    }
    if (argument === "--desk-hooks") {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new SetupUsageError("--desk-hooks requires an absolute path value");
      }
      if (deskHooksAction !== undefined) {
        throw new SetupUsageError("desk hook actions are mutually exclusive");
      }
      deskHooksAction = "install";
      deskHookBin = value;
      index += 1;
      continue;
    }
    if (argument === "--uninstall-desk-hooks") {
      if (deskHooksAction !== undefined) {
        throw new SetupUsageError("desk hook actions are mutually exclusive");
      }
      deskHooksAction = "uninstall";
      continue;
    }
    if (argument === "--mcp-exposure") {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new SetupUsageError("--mcp-exposure requires a value: sanitized or raw");
      }
      if (value !== "sanitized" && value !== "raw") {
        throw new SetupUsageError("--mcp-exposure must be sanitized or raw");
      }
      exposure = value;
      exposureProvided = true;
      index += 1;
      continue;
    }
    if (argument === "--harness") {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        wizard = true; // bare --harness opens the picker
        continue;
      }
      if (!isHarnessId(value)) {
        throw new SetupUsageError(`unknown harness id: ${value}`);
      }
      if (!harnesses.includes(value)) harnesses.push(value);
      index += 1;
      continue;
    }
    if (argument === "--mcp") {
      mcp = true;
      continue;
    }
    if (argument === "--listening") {
      listening = true;
      continue;
    }
    if (argument === "--repo") {
      const value = argv[index + 1];
      if (value === undefined || value.startsWith("--")) {
        throw new SetupUsageError("--repo requires an absolute path value");
      }
      repo = value;
      index += 1;
      continue;
    }
    if (
      argument === "--allow-capture"
      || argument === "--revoke-capture"
      || argument === "--check-capture"
      || argument === "--purge-capture"
    ) {
      if (repoAction !== undefined) {
        throw new SetupUsageError(
          "--repo action flags --allow-capture, --revoke-capture, --check-capture, and --purge-capture are mutually exclusive",
        );
      }
      repoAction = argument.slice(2) as RepoCaptureAction;
      continue;
    }
    if (argument === "--raw-trace") {
      rawTrace = true;
      continue;
    }
    if (argument !== "--" && argument.startsWith("--")) {
      throw new SetupUsageError(`unknown setup option: ${argument}`);
    }
    throw new SetupUsageError(`setup does not accept positional input: ${argument}`);
  }

  if (wizard) {
    if (
      harnesses.length > 0 || mcp || listening || rawTrace
      || modeOption !== undefined || agentHooksAction !== undefined || deskHooksAction !== undefined
      || rationaleGateProvided || repo !== undefined || repoAction !== undefined
    ) {
      throw new SetupUsageError("--harness without a value opens the picker and cannot combine with other selectors or actions");
    }
    return { mode, exposure, replace, yes, harnesses, mcp: true, listening: false, rawTrace: false, wizard: true };
  }

  if (repo !== undefined || repoAction !== undefined) {
    if (repo === undefined || repoAction === undefined) {
      throw new SetupUsageError("--repo requires exactly one of --allow-capture, --revoke-capture, --check-capture");
    }
    if (
      harnesses.length > 0 || mcp || listening || rawTrace
      || modeOption !== undefined || replace || exposureProvided
      || agentHooksAction !== undefined || deskHooksAction !== undefined || rationaleGateProvided
    ) {
      throw new SetupUsageError("--repo actions are standalone and cannot combine with host or feature flags");
    }
    return { mode, exposure, replace, yes, harnesses, ...(harnesses.length > 0 ? { harness: [...harnesses] } : {}), mcp: true, listening: false, repo, repoAction, rawTrace: false };
  }

  if (rawTrace) {
    const rawTraceModeOk = modeOption === undefined || modeOption === "--check" || modeOption === "--remove";
    if (!listening || harnesses.length !== 1 || !rawTraceModeOk || agentHooksAction !== undefined || deskHooksAction !== undefined) {
      throw new SetupUsageError("--raw-trace requires --listening and exactly one --harness on setup, --check, or --remove");
    }
  }

  if (deskHooksAction !== undefined && agentHooksAction !== undefined) {
    throw new SetupUsageError("desk hook actions cannot combine with agent hook actions");
  }

  if (agentHooksAction === "status" && (mcp || listening)) {
    throw new SetupUsageError("--status accepts --harness but not --mcp or --listening");
  }
  if ((mcp || listening) && (agentHooksAction !== undefined || rationaleGateProvided)) {
    throw new SetupUsageError("--mcp and --listening only scope setup, --check, and --remove; they cannot combine with agent hook actions");
  }
  if (replace && listening && !mcp) {
    throw new SetupUsageError("--replace only replaces MCP state; --replace with --listening requires --mcp");
  }
  if (exposureProvided && !mcp && (listening || harnesses.length > 0)) {
    throw new SetupUsageError("--mcp-exposure applies to MCP registration only; pass --mcp to select it");
  }

  if (mode !== "configure" && (replace || exposureProvided)) {
    throw new SetupUsageError("--replace and --mcp-exposure are valid only in configure mode");
  }

  if (deskHooksAction !== undefined) {
    if (harnesses.some((harness) => harness !== "claude-code")) {
      throw new SetupUsageError("Desk hook setup supports only the claude-code harness");
    }
    if (modeOption !== undefined || replace || exposureProvided || mcp) {
      throw new SetupUsageError("desk hook actions cannot combine with MCP options");
    }
    if (listening) {
      throw new SetupUsageError("desk hook actions cannot combine with --listening");
    }
    if (rationaleGateProvided) {
      throw new SetupUsageError("--no-rationale-gate is valid only with --agent-hooks");
    }
    return { mode, exposure, replace, yes, deskHooksAction, ...(deskHookBin === undefined ? {} : { deskHookBin }), harnesses, ...(harnesses.length > 0 ? { harness: [...harnesses] } : {}), mcp: false, listening: false, rawTrace: false };
  }

  if (agentHooksAction !== undefined) {
    if (modeOption !== undefined || replace || exposureProvided) {
      throw new SetupUsageError("agent hook actions cannot combine with MCP options");
    }
    if (rationaleGateProvided && agentHooksAction !== "install") {
      throw new SetupUsageError("--no-rationale-gate is valid only with --agent-hooks");
    }
    return { mode, exposure, replace, yes, agentHooksAction, rationaleGate, harnesses, ...(harnesses.length > 0 ? { harness: [...harnesses] } : {}), mcp: false, listening: false, rawTrace: false };
  }

  if (rationaleGateProvided) {
    throw new SetupUsageError("--no-rationale-gate is valid only with --agent-hooks");
  }

  if (harnesses.includes("generic") && (listening || mode !== "configure")) {
    throw new SetupUsageError("The generic harness supports only manual MCP setup. Run rocky setup --harness generic");
  }

  return { mode, exposure, replace, yes, harnesses, ...(harnesses.length > 0 ? { harness: [...harnesses] } : {}), mcp: mcp || !listening, listening, rawTrace };
}
