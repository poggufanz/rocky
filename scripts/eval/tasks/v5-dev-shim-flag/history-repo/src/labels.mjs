export function validateLabels(labels) {
  if (!Array.isArray(labels) || labels.some((label) => typeof label !== "string" || !label.trim())) {
    throw new Error("A badge needs a label");
  }
  return labels;
}
