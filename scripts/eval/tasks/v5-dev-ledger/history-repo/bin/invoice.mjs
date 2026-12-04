import { readFileSync } from "node:fs";
import { buildInvoice } from "../src/invoice.mjs";

const order = process.env.INVOICE_ORDER
  ? JSON.parse(process.env.INVOICE_ORDER)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(buildInvoice(order)));
