import { isPluginHarness } from "../harnesses/plugin-harness.js";
import { loadHarnessDecoder } from "../harnesses/index.js";
import { asFields, LISTEN_INGRESS_MAX_BYTES, readListeningFields } from "../harnesses/shared/field-extract.js";
import type { IngressResult } from "../listening/hook-ingress.js";
import { isHarnessId } from "../setup/harness-registry.js";

/** Decode bounded native stdin before passing the allowlist to Listening. */
export async function handleListenEvent(
  argv: string[],
  stdinBytes: Uint8Array,
  ctx: { hostConsent: boolean },
  home?: string,
): Promise<IngressResult> {
  const skipped = (reason: string): IngressResult => ({ exit: 0, stdout: "", appended: false, reason });
  try {
    const [action, harness, flag, surface] = argv;
    if (argv.length !== 4 || action !== "listen-event" || flag !== "--surface") return skipped("bad-argv");
    if (!isHarnessId(harness)) return skipped("bad-harness-id");
    if (surface !== "cli" && surface !== "ide" && surface !== "local" && surface !== "profile") return skipped("bad-surface");
    if (isPluginHarness(harness) && surface !== "cli" && !(harness === "omp" && surface === "profile")) return skipped("bad-surface");
    if (ctx.hostConsent !== true) return skipped("host-consent-required");
    if (stdinBytes.byteLength > LISTEN_INGRESS_MAX_BYTES) return skipped("stdin-oversized");
    let payload: unknown;
    try {
      payload = JSON.parse(Buffer.from(stdinBytes).toString("utf8"));
    } catch {
      return skipped("stdin-malformed");
    }
    const decoder = await loadHarnessDecoder(harness);
    const decoded = decoder?.decodeHook(payload);
    if (isPluginHarness(harness) && decoded === undefined) return skipped("invalid-plugin-event");
    const listening = decoded?.listening ?? readListeningFields(asFields(payload));
    const { recordHookListeningEvent } = await import("../listening/hook-ingress.js");
    return recordHookListeningEvent(harness, listening, surface, ctx.hostConsent, home);
  } catch {
    return skipped("ingress-failed");
  }
}
