# Order delivery

`node bin/deliver.mjs <script.json>` replays a scripted upstream and prints how delivery ended.
A script holds `statuses`, the HTTP statuses the upstream returns in order (the last one repeats).
Launchers may pass the script as JSON in DELIVERY_SCRIPT instead of a path.
