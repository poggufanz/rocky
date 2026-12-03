import { closeSync, openSync, unlinkSync } from "node:fs";
import { join } from "node:path";

export function withLease(dir, action) {
  const lock = join(dir, "registry.lock");
  const fd = openSync(lock, "wx");
  try {
    return action();
  } finally {
    closeSync(fd);
    unlinkSync(lock);
  }
}
