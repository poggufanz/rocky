import { checkSurface } from "./checks.mjs";

try {
  checkSurface();
} catch {
  console.error("Error: pantry scanner wire mismatch");
  process.exitCode = 1;
}
