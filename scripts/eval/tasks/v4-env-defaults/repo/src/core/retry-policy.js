/** Default retry policy: 4 attempts with 200ms delay. */
export function defaultRetryPolicy() {
  return { attempts: 2, delayMs: 200 };
}
