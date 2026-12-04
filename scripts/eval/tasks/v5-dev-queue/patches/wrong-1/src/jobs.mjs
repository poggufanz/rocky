export function parseJobs(raw) {
  return raw.map((job) => ({ id: String(job.id), name: String(job.name), priority: Number(job.priority), requestedAt: job.requestedAt }));
}
