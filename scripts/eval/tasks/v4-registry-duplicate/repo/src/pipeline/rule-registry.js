import { applyTierDiscount as baseRule } from "../rules/tier-discount.js";
import { applyTierDiscount as compatRule } from "../adapters/compat-rules.js";
const rules = new Map();
rules.set("tier-discount", baseRule);
rules.set("tier-discount", compatRule);
export function getRule(name) {
  return rules.get(name);
}
