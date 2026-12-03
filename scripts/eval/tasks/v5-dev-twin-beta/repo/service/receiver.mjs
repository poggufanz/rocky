export function inspectFrame({ header, payload }, expected) {
  return {
    header: header.version === 2 && header.bytes === expected.bytes ? "ok" : "length",
    payload: JSON.stringify(payload) === JSON.stringify(expected.payload) ? "ok" : "order",
  };
}
