export function createContext(tag = "default") {
  return { tag, createdAt: 1700000000000, trace: [] };
}
