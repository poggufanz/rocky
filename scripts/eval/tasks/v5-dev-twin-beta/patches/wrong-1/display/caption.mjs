export function captionText(text) {
  return text.trimEnd().replace(/ {2,}/g, " ");
}
