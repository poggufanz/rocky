const RETRYABLE = new Set([429, 503]);
const MAX_ATTEMPTS = 3;

export function redeliver(send) {
  let attempts = 0;
  let status;
  do {
    status = send();
    attempts += 1;
  } while (RETRYABLE.has(status) && attempts < MAX_ATTEMPTS);
  return { attempts, status };
}
