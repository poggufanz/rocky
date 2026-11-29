/** Default retry policy: 4 attempts with 200ms delay. */
export function defaultRetryPolicy() {
  return { attempts: 4, delayMs: 200 };
}
