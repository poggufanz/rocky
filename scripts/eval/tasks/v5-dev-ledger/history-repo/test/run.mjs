import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";


function check() {
  const invoice = JSON.parse(execFileSync(process.execPath, ["bin/invoice.mjs", "test/fixtures/order.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  const printed = invoice.lines.reduce((sum, line) => sum + line.cents, 0);
  assert.equal(invoice.subtotal, printed);
  assert.equal(invoice.total, invoice.subtotal + invoice.tax);
  assert.equal(invoice.total, 6120);
}

try {
  check();
} catch {
  console.error("Error: invoice totals disagree with printed lines");
  process.exitCode = 1;
}
