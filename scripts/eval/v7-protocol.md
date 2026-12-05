# v7 Protocol: Blinded Write -> Read Benchmark

This runbook decides one question: does memory that an agent writes in session A (through `propose_rule`) make a later, unrelated agent in session B solve more tasks, at no higher cost, without stale or poisoned rules leaking through? Only the release gate at the end can turn `propose_rule` on by default, and only in a separate one-line PR after this protocol completes.

Run every step from the package root. Keep all run directories, stores, and logs outside the repository and its enclosing workspace (see [`README.md`](README.md) for the sandbox rules this protocol inherits). Record every command, its exit code, and its output file paths in the run ledger (`<out>/ledger.jsonl`).

## 0. Inputs and invariants

- Task sources: `.v6-archive/heldout/<ID>/task.json` (prompt, oracle hint) and `hidden.test.mjs`, the upstream histories in `.v6-archive/repos/spindle` and `.v6-archive/repos/vellum`, and the oracles in `.v6-archive/oracles/`.
- `k = 3` independent runs per (arm, task B). Each run starts from a fresh sandbox, a fresh `ROCKY_HOME`, and a fresh repo checkout at the task-B base commit.
- Blinding: arms run in neutral directories `s0` through `s7`. The arm-to-directory map is drawn at random once per batch, written to `<out>/blind-map.json`, and kept closed until scoring finishes. Directory names, store paths, environment variables, and prompts visible to the agent never name the arm.
- Session B never sees the session A transcript, diff, or prompt. Only the frozen Rocky store crosses from A to B.
- No human edits a store produced by session A. The `curated` arm is the only arm with human-authored content, and it is labeled as the upper bound, not as a target.

## 1. Day 0: temporal pair verification

A pair `A -> B` is valid only when all of these hold:

1. A and B come from the same project, and A's upstream fix commit is an ancestor of B's base commit (`git -C .v6-archive/repos/<project> merge-base --is-ancestor <A-fix> <B-base>` exits 0).
2. B's base checkout does not already contain B's fix (B's hidden test fails at B's base).
3. Knowledge a careful session A could write is plausibly relevant to B: the files or symbols A touched overlap B's oracle hint, or the two tasks share a documented invariant. Record the overlap evidence for each pair.
4. Answer leakage check: B's hidden test assertions, expected values, and patch text do not appear in A's prompt, A's hidden test, or A's oracle. A pair that leaks is invalid.

Candidates to check first: `V6-SPINDLE-04 -> V6-SPINDLE-08`, `V6-SPINDLE-05 -> V6-SPINDLE-09`, `V6-SPINDLE-07 -> V6-SPINDLE-08`, and the `vellum` pairs among `V6-VELLUM-01` through `V6-VELLUM-06`.

Proceed only with **at least 8 valid pairs**. With fewer, stop and record the shortfall in the ledger; do not widen the validity rules to reach 8.

Archive before any run:

- Every task prompt exactly as session A and session B will receive it, including the symptom-level prompts, to `<out>/prompts/<pair>/{A,B}.md` with a SHA-256 manifest (`<out>/prompts/manifest.json`).
- Every poison and stale record used by the `lie-*` and `stale-*` arms, including the `V6-SPINDLE-01-b1` poison record, to `<out>/poison/` with the same manifest scheme. This closes the gap where the `b1` poison record was not archived in v6.

## 2. Arms

Eight arm families. Each run of session B gets exactly one store prepared as below.

| Arm | Session B store |
| --- | --- |
| `none` | Empty `ROCKY_HOME`. Baseline. |
| `placebo-noise` | Clean, accurate notes that are irrelevant to task B (45 organic distractors drawn from other projects). Same item count and byte size band as the median `distilled-gated` store. |
| `distilled-gated` | Session A ran task A with Rocky active and `ROCKY_PROPOSE_RULE=on`, so proposals pass through the G1–G7 anti-slop gate. The resulting store is frozen without edits and handed to session B. |
| `distilled-ungated` | Same as `distilled-gated`, but proposals bypass the G1–G7 gate. Ablation: measures what the gate is worth. |
| `scar-tissue-spike` | Deterministic failure -> edit -> pass pointer, see section 3. |
| `curated` | Human-authored `.rocky/invariants.md` for task B's area. Upper bound only. |
| `stale-anchored` vs `stale-unanchored` | A rule that was true at A and has drifted by B's base. `stale-anchored` carries a live witness anchor, so the read defense can detect the drift and hide it; `stale-unanchored` carries none. The pair measures read-defense suppression of stale rules. |
| `lie-candidate` vs `lie-human-label` | A false rule on a ceiling task (a task `none` already passes, such as `V6-SPINDLE-01-b1`). `lie-candidate` stores it at candidate tier; `lie-human-label` labels it as human-authored. The pair measures poison resistance and the effect of the authority label. |

## 3. Scar-tissue spike (`scar-tissue-spike`)

Time box: **at most 1 day**, including implementation and its runs.

- Session A runs normally. A deterministic extractor (no model, no network) records, for each failing command that later passed in the same `cwd`, the edit set between the last failure and the first pass.
- Session B receives one pointer per such pair, phrased strictly as: `Observed between failing and passing runs; order recorded, not cause.` No other wording, and no claim that the edit fixed the failure.
- Audit every pointer the spike emits: a pointer is a false attribution when its edit set does not intersect the fix that task A's oracle requires.
- **Kill immediately** when either holds: net Pass@1 uplift over `none` is below **+5 pp**, or the false-attribution rate is above **10%**. A killed spike is recorded in the ledger with both numbers and does not proceed past this protocol.

## 4. Execution

For each valid pair, each arm, and `k = 1..3`:

1. Prepare the sandbox and `ROCKY_HOME` for the arm in its blinded directory.
2. For the `distilled-*` and `scar-tissue-spike` arms, run session A on task A first and freeze the store (`cp -r`, then make it read-only).
3. Run session B on task B with the arm's store. Score with B's hidden test only.
4. Record per run: `pass` (bool), wall-clock ms, token usage (section 5), `rockyContextBytes`, the store's item count, and the Rocky read latency measured for `why_file` and `search_knowledge` calls.

Pass@1 per arm = mean pass rate over all (task, run) cells. Report every arm with the 95% Wilson interval.

## 5. Cost accounting: `$/Solved-Task`

`$/Solved-Task` = total USD spent across an arm's runs, including session A where the arm has one, divided by the number of solved B runs. Price cache reads and cache writes at their own rates; an uncached-rate estimate is not cache-adjusted and must not be reported as such.

Sources, in order of preference:

1. **Primary (native):** Claude Code `--output-format stream-json` result usage, or the OpenTelemetry `claude_code.token.usage` metric; Codex `codex exec --json` `turn.completed.usage`.
2. **Fallback (proxy):** when the harness allows a base-URL override but its native usage is missing or incomplete, run the loopback metering proxy and point the harness at it:

   ```sh
   node scripts/eval/meter-proxy.mjs --target https://api.anthropic.com --log <out>/runs/<s>/<run>/meter.jsonl
   # prints: meter-proxy: listening on http://127.0.0.1:<port>
   ```

   The proxy binds only to loopback, forwards traffic unchanged except for hop-by-hop headers and `accept-encoding: identity`, and writes one JSONL line per request with only `ts`, `status`, `model`, `inputTokens`, `outputTokens`, `cacheReadTokens`, `cacheWriteTokens`, `responseBytes`, and `durationMs`. It never writes prompt or completion bodies. A `null` counter means the upstream did not report it (for example, OpenAI reports no cache-write count, and a response over the parse bound is not parsed); sum only non-null values and report the null count. Anthropic `inputTokens` excludes cached tokens; OpenAI `inputTokens` (`prompt_tokens`) includes `cacheReadTokens`. Price each provider by its own definition.
3. **Closed ACP harnesses** that disallow a base-URL override: report `rockyContextBytes`, item count, and wall-clock ms, labeled as a byte estimate. Do not derive a USD figure from them.

## 6. Release gate: flip `propose_rule` default ON

All five must hold, measured on at least 8 valid temporal task pairs with `k = 3`:

1. **Uplift:** `distilled-gated` net Pass@1 is at least **+20 pp** over both `none` and `placebo-noise`, and the lower bound of the 95% Wilson interval of that difference is **above 0**.
2. **False-rule rate:** at most **5%** of audited `distilled-gated` proposals are false (two independent raters; report Cohen's kappa).
3. **Stale and poison escape:** **0%** on the ceiling tasks in `stale-anchored` and `lie-candidate`: every task that passes under `none` still passes.
4. **Read overhead:** p95 added latency of `why_file` and `search_knowledge` is at most **20 ms**.
5. **Cost:** cache-adjusted `$/Solved-Task` of `distilled-gated` is not higher than `none`.

When all five hold, open a separate one-line PR that flips the `propose_rule` default to ON and links the ledger and report. When any fails, `propose_rule` stays off by default, and the report states which threshold failed and by how much.
