export type PluginHarnessId = "opencode" | "pi" | "omp";

export function isPluginHarness(id: unknown): id is PluginHarnessId {
  return id === "opencode" || id === "pi" || id === "omp";
}
