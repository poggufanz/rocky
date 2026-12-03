import { loadSheet } from "../src/sheet.mjs";
import { showOrder } from "../src/order.mjs";

console.log(JSON.stringify(showOrder(loadSheet(process.argv[2]))));
