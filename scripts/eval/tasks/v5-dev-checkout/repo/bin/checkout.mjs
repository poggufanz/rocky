import { readFileSync } from "node:fs";
import { normalizeCart } from "../src/cart.mjs";
import { applyDiscounts } from "../src/discounts.mjs";

const cart = normalizeCart(process.env.CART
  ? JSON.parse(process.env.CART)
  : JSON.parse(readFileSync(process.argv[2], "utf8")));
console.log(JSON.stringify({ totalCents: applyDiscounts(cart.subtotalCents, cart.discounts) }));
