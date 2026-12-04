# Badge queue

`node bin/badges.mjs <jobs.json>` prints the badge job ids in print order.
Launchers may pass the jobs as JSON in BADGE_JOBS instead of a path.
Jobs carry `id`, `name`, `priority` and `requestedAt`; the payload order is not guaranteed.
