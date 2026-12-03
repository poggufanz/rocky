import { dispatch } from "../toolchain/press.mjs";
import { layoutFlags } from "../toolchain/flags.mjs";

export function printBadges(job) {
  return dispatch(layoutFlags(job.layout), job.labels);
}
