export function cleanLabels(labels) {
  return labels.map((label) => label.trim().normalize("NFC"));
}
