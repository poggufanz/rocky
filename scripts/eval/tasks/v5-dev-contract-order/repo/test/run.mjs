import { checkSurface } from "./checks.mjs";

try {
  checkSurface();
} catch {
  console.error("Error: departure board snapshot mismatch");
  process.exitCode = 1;
}
