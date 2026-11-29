import { padCode } from "../core/code-format.js";
export function formatCodes(nums) {
  return nums.map((n) => padCode(n));
}
