export function normalizeMember(raw) {
  return { id: String(raw.id), name: String(raw.name), email: raw.contact?.email, emails: { ...(raw.emails ?? {}) } };
}
