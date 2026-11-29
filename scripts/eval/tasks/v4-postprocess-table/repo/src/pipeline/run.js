import { formatAmount } from "../core/currency.js";
import { applyCurrencyStyle } from "./postprocess.js";
export function renderAmounts(list) {
  return list.map((cents) => {
    formatAmount(cents);
    return applyCurrencyStyle(cents);
  });
}
