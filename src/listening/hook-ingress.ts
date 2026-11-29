import type { EventEnvelope } from "./types.js";
import { appendHostEvent, appendListeningEvent } from "./event-log.js";
import { isRepoCaptureAllowed } from "./repo-consent-read.js";
import { canonicalPath } from "../core/memory-read.js";
import { projectToListening } from "../harnesses/projections/to-listening.js";
import type { ListeningHookFields } from "../harnesses/types.js";
import type { HarnessId } from "../setup/harness-registry.js";

export interface IngressResult {
  exit: 0;
  stdout: "";
  appended: boolean;
  reason: string;
}

export function recordHookListeningEvent(
  harnessId: HarnessId,
  listening: ListeningHookFields,
  surface: NonNullable<EventEnvelope["surface"]>,
  hostConsent: boolean,
  home?: string,
): IngressResult {
  const root = canonicalPath(listening.repoRoot ?? "");
  const envelope = projectToListening({ harnessId, listening }, {
    hostConsent,
    repoConsent: hostConsent && root.length > 0 && isRepoCaptureAllowed(root, home),
    surface,
  });
  if (!envelope) return { exit: 0, stdout: "", appended: false, reason: "host-consent-required" };
  if (envelope.repoRoot !== undefined) {
    const result = appendListeningEvent(envelope.repoRoot, envelope, undefined, home);
    return { exit: 0, stdout: "", appended: result.ok, reason: result.ok ? "appended-repo" : result.reason };
  }
  const result = appendHostEvent(harnessId, envelope, home, hostConsent);
  return { exit: 0, stdout: "", appended: result.ok, reason: result.ok ? "appended-host" : result.reason };
}
