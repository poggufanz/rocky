export function parseJobs(raw) {
  return [...raw]
    .sort((a, b) => Date.parse(a.requestedAt) - Date.parse(b.requestedAt))
    .map((job) => ({ id: String(job.id), name: String(job.name), priority: job.priority, requestedAt: job.requestedAt }));
}
