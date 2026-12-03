export function normalizeCue({ id, after = [] }) {
  return { id: id.trim(), after };
}
