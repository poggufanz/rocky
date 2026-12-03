import { render } from "../vendor/report.mjs";
import { reportOptions } from "../ops/options.mjs";

export function writeReport(style, rows) {
  return render(reportOptions[style], rows);
}
