export function normalizeMember(raw) {
  return { id: String(raw.id), name: String(raw.name), emails: { ...(raw.emails ?? {}) } };
}
