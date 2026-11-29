import { claudeHookAdapter } from "./claude-settings.js";
import { codexHookAdapter } from "./codex-hooks.js";
import { geminiHookAdapter } from "./gemini-hooks.js";
import { cursorHookAdapter } from "./cursor-hooks.js";
import { copilotHookAdapter } from "./copilot-hooks.js";
import { antigravityHookAdapter } from "./antigravity-hooks.js";
import { piHookAdapters } from "./pi-hooks.js";
import { opencodeHookAdapter } from "./opencode-hooks.js";
import type { DetectEnv } from "./detect.js";
import type { ExpectedFile, ExpectedRecord, AutoHarnessId } from "./state.js";
import type { AutoTargetReport, Paths } from "./types.js";

export interface AutoHookContext {
  rockyHome: string;
  detect: DetectEnv;
  paths: Paths;
}

export interface ExpectedCandidate extends ExpectedFile {
  verification?: { readBytes(): string | undefined; failureDetail: string };
}

export interface HookApplyState {
  expected: ExpectedRecord;
  reports: AutoTargetReport[];
  candidates: ExpectedCandidate[];
}

export interface HookRemovalState {
  expected: ExpectedRecord;
  reports: AutoTargetReport[];
  touched: Set<string>;
}

interface AutoHookPlan {
  inspect(): AutoTargetReport[];
  prepareApply(run: HookApplyState, recordedLocations: readonly string[]): {
    apply(): void | Promise<void>;
    finish?(): void;
  };
}

export interface AutoHookAdapter {
  harness: AutoHarnessId;
  /** Undefined locations mean the harness is out of scope, but its prior ownership may still be tracked. */
  plan(ctx: AutoHookContext, locations: readonly string[] | undefined): AutoHookPlan;
  prepareRemoval(
    ctx: AutoHookContext,
    locations: readonly string[],
    run: HookRemovalState,
    mode: "all" | "harness",
  ): () => void | Promise<void>;
}

/** Hook removal follows registration order, including for undetected or disabled harnesses. */
export const AUTO_HOOK_ADAPTERS: readonly AutoHookAdapter[] = [
  claudeHookAdapter, codexHookAdapter, geminiHookAdapter, cursorHookAdapter, copilotHookAdapter, antigravityHookAdapter,
  opencodeHookAdapter, ...piHookAdapters,
];
