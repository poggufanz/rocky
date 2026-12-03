export function checkCode(code) {
  if (!/^[A-Z][A-Z0-9-]*$/.test(code)) throw new Error("Invalid stock code");
  return code;
}
