const sample = ["copper", "silver"].join(",");
if (!sample.includes(";")) {
  console.error("Error: sample CSV does not use semicolon separators");
  process.exitCode = 1;
}
