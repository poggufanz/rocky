export function auditEntry(actor, action) {
  return { actor: String(actor), action: String(action) };
}
