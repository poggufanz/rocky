# Metered usage

`node bin/usage.mjs <input.json>` counts metered events per billing period.
The input holds `periods` (`id`, `start`, `end`) and `events` (`id`, `at`).
Launchers may pass the input as JSON in USAGE_INPUT instead of a path.
