/** Default retry policy: 4 attempts with 200ms delay. */
const DEFAULT_ATTEMPTS = 4;
const DEFAULT_DELAY_MS = 200;
export function defaultRetryPolicy() {
  return { attempts: DEFAULT_ATTEMPTS, delayMs: DEFAULT_DELAY_MS };
}
