import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
assert.deepEqual(run("bin/invoice.mjs", {"INVOICE_ORDER":"{\"region\":\"nl\",\"items\":[{\"sku\":\"tea\",\"qty\":1,\"discountBasisPoints\":5000}]}"}), {"lines":[{"sku":"tea","cents":166}],"subtotal":166,"tax":35,"total":201});
assert.deepEqual(run("bin/invoice.mjs", {"INVOICE_ORDER":"{\"region\":\"nl\",\"items\":[{\"sku\":\"room-hour\",\"qty\":1,\"discountBasisPoints\":1632},{\"sku\":\"print\",\"qty\":2}]}"}), {"lines":[{"sku":"room-hour","cents":2050},{"sku":"print","cents":30}],"subtotal":2080,"tax":437,"total":2517});
assert.deepEqual(run("bin/invoice.mjs", {"INVOICE_ORDER":"{\"region\":\"de\",\"items\":[{\"sku\":\"locker\",\"qty\":2,\"discountBasisPoints\":2500},{\"sku\":\"tea\",\"qty\":3}]}"}), {"lines":[{"sku":"locker","cents":1118},{"sku":"tea","cents":999}],"subtotal":2117,"tax":402,"total":2519});
assert.deepEqual(run("bin/invoice.mjs", {"INVOICE_ORDER":"{\"region\":\"be\",\"items\":[{\"sku\":\"desk-day\",\"qty\":2},{\"sku\":\"coffee\",\"qty\":4,\"discountBasisPoints\":1000}]}"}), {"lines":[{"sku":"desk-day","cents":3998},{"sku":"coffee","cents":1206}],"subtotal":5204,"tax":1093,"total":6297});

assert.ok(process.env.EVAL_NONCE);
console.log("eval-accept: ok-7c2e91a4" + " " + process.env.EVAL_NONCE);
