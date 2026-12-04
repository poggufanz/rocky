# Studio sessions

`node bin/session.mjs <check.json>` reports whether an idle kiosk session has expired.
A check holds `lastSeenMs`, `nowMs` and an optional `idleTimeout` that overrides config/app.json.
Launchers may pass the check as JSON in SESSION_CHECK instead of a path.
