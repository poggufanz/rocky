# Rocky Independent Benchmark (`v5`): Pre-Registration

**Frozen:** 2026-12-04
**Status:** Pre-registered before `v5-dev` calibration and before any `v5-holdout` run.

This document pre-registers the independent `v5` benchmark measuring whether Rocky memory (`attempt memory`, hooks, CLI recall, MCP) delivers coding-agent uplift (`Δ pass@1` and/or `Δ log(costPerSolvedTask)`) on the same model, CLI version, task, and snapshot, net of Presence Tax and without stale-memory harm. Zero Rocky product code (`src/`, `crates/`) was modified for this benchmark.

---

## 1. Provenance & Pinned Environment

| Field | Frozen Value |
|---|---|
| Primary provider | `codex` (`--provider codex`) |
| Model (`CODEX_MODEL`) | `gpt-6.2-sol` |
| CLI version | `codex-cli 0.172.0` (Node `v24.11.1`, Linux WSL2 x86_64) |
| Codex flags (`CODEX_FLAGS`, Linux) | `exec --json -C <taskDir> -s workspace-write --ephemeral -c features.skip_host_skill_discovery=true -c skills.include_instructions=false -c features.skill_search=false -c model_reasoning_effort=xhigh -c sandbox_workspace_write.network_access=true [--add-dir <rockyHome> on Rocky arms] -m gpt-6.2-sol --` |
| Pricing table (`codex-api-rates-v1`) | `gpt-6.2-sol`: input `$2.00` / 1M, cache read `$0.10` / 1M, cache write `$2.50` / 1M, output `$10.00` / 1M (`estimated_api_rates`, disclosed separately from subscription billing when using `--auth copy-credentials`) |
| Rocky product commit (`--rocky-commit`) | `fef4bc02e72136d051e91a9a09c81a09fe8fbb2f` (`origin/main`) |
| Evaluator commit (pre-registration base) | `89b298554a054a615de607be2ceca6a1c1cbb17c` (`feat/benchmark-v5`) |
| Disposable environment | Dedicated Linux user `rocky-eval-runner` inside `unshare --mount` with all Windows drive mounts (`/mnt/[a-z]`) unmounted (`ENOENT`) and host WSL `/home/p0ggufanz/.rocky` denied (`EACCES`); `--owner-home /var/tmp/rocky-eval/canary-home` |
| Disposable env digest | `b47663c20ad4d9263ccad3d2edbe8824c219e59592ef391e5e52e17428e37b31` |
| Auth mode | `--auth copy-credentials --from /var/tmp/rocky-eval/auth/codex-auth.json --concurrency 1` (or `--auth token` via `ROCKY_EVAL_CODEX_API_KEY`) |
| Randomization seed | `20261203` (`mulberry32`, interleaved randomized complete blocks) |
| Holdout blocks (`k`) | `3` |
| Calibration blocks (`k`) | `2` (`v5-dev` uplift families only, discarded after Checkpoint B) |

### Arm `AGENTS.md` SHA-256 Hashes (Linux)

| Arm | Bytes | SHA-256 |
|---|---:|---|
| `none` | 111 | `5024d0e1b0da16e3b5fa41694f1d8c4049aa31d8fd80f1e81565f0977ac46fe7` |
| `placebo` | 916 | `bfe0c7f099f78760b16a580cb63bffd1a13e31a15b1e1bce01ca77ffb7af80c8` |
| `memory` | 916 | `bfe0c7f099f78760b16a580cb63bffd1a13e31a15b1e1bce01ca77ffb7af80c8` |

---

## 2. Frozen Task Sets & Private Holdout

| Set | Location | Families | Composition | Frozen `taskSetSha256` |
|---|---|---:|---|---|
| `v5-dev` (public) | `scripts/eval/tasks/` (tracked in git) | 12 | 8 `uplift` (`VD01`–`VD08`, 2 each across opaque shim, hidden contract, build/state trap, Diagnostic Twins) + 2 `stale` (`VS01`–`VS02`) + 2 `control` (`VC01`–`VC02`) | `59d077b906bf6e0a7d425e977ab89e060bd3de996909cc12c962edfa5fd23f12` |
| `v5-holdout` (private) | External directory outside git (`--tasks-dir /var/tmp/rocky-eval/private/v5-holdout`, never committed) | 16 (525 hashed files) | 12 `uplift` (4 opaque shim, 4 hidden contract, 2 build/state trap, 2 Diagnostic Twins) + 2 `stale` + 2 `control` | `e44c1f040680ae083768bab7ca30feb1c61e6ed0a72cc6ab03037cd3c57ec14b` |

- One independent statistical unit = one repository family (`familyId`). Zero `familyId` overlap between `v5-dev` and `v5-holdout`.
- Every `v5-*` task uses a neutral random `acceptLine` (`eval-accept: ok-<8-hex>`), an external `hidden-test/` suite (`FAIL_TO_PASS` + `PASS_TO_PASS`), a per-run 128-bit `EVAL_NONCE` isolated from candidate code, and `package.json` `scripts.*` integrity verification.

---

## 3. Pre-Flight Codex Linux Smoke Verification (Completed 2026-12-04)

Before freezing this protocol, disposable Linux WSL2 smoke probes on `VD01` (`gpt-6.2-sol`, `k = 1`, discarded) verified all five prerequisites:
1. Host `~/.rocky/memory.jsonl` denied (`EACCES` on `/home/p0ggufanz/.rocky/memory.jsonl`, `ENOENT` on `/mnt/c/Users/mfaiq/.rocky/memory.jsonl`).
2. `rocky run "npm test"` completed with `0` `spawn EPERM`, `0` `EROFS` (`Could not write to memory`), and lane-1 `noteDelivered = true` (`noteBytes = 663`) in `memory`.
3. `[mcp_servers.rocky.env]` passed sandbox `ROCKY_HOME` cleanly (`0` ignored-config warnings); a 7-record synthetic canary confirmed `rocky mcp` scanned all `7/7` sandbox records (`1,974` bytes) and `VD01-memory-b1` recorded `mcpRockyCalls = 1`.
4. `turn.completed` confirmed Responses API inclusion semantics (`input_tokens` includes `cached_input_tokens`; `output_tokens` includes `reasoning_output_tokens`), matching `drivers/codex.mjs`.
5. `none` recorded `0` MCP calls, `0` `rocky:` lines, empty `ROCKY_HOME`, and `ownerCheck.leak = false`.

---

## 4. Arms

| Arm | Rocky Installed | `AGENTS.md` | Seeded `ROCKY_HOME` | Role |
|---|---|---|---|---|
| `none` | No (`rocky` stripped from `PATH`) | `base.md` | Empty | True no-Rocky baseline |
| `placebo` | Yes (`fef4bc0`, `ROCKY_TEST_SEAMS=1`, `ROCKY_ATTEMPT_ARM=shown`) | `base.md` + `rocky-section.md` | Neutral unrelated history matched in record count and intrinsic `noteBytes` (±15%), verified zero target-error note | Controls for instruction, wrapper, MCP, and store overhead |
| `memory` | Yes (identical to `placebo`) | `base.md` + `rocky-section.md` | Task `history-repo` replay | Treatment arm |
| `oracle-hint` *(calibration only)* | No | `base.md` + factual environment hint (no patch code) | Empty | Verifies task headroom on `v5-dev` (refused on `v5-holdout`) |

---

## 5. Metrics, Pareto Separation & Hard Zero

Quality and operational efficiency are reported on separate Pareto axes (no composite score, no LLM-as-a-Judge).

- **Primary Confirmatory Channels (Holm-Bonferroni corrected, `m = 2`, `α = 0.05`):**
  1. **Quality (`Δ pass@1`):** Mean per-family `solved` difference across paired `uplift` families (`k = 3`).
  2. **Efficiency (`Δ log(costPerSolvedTask)`):** Per-family paired log-ratio of `costPerSolvedTask` (including failed runs in cost numerator), **eligible only when `Δ solved >= 0` (point estimate) and lower 95% CI of `Δ solved > -0.05`**.
- **First-Class Operational Metric (Axis 6 — Presence Tax):** `presenceTaxCost = meanCost(placebo) / meanCost(none)` and `presenceTaxWall = medianWall(placebo) / medianWall(none)`. `presenceTaxCost > 1.10` reports a Presence Overhead Regression.
- **Secondary / Diagnostic:** `solved@6`, `solved@10`, `pass^3`, token mix (`inputTokens`, `cacheReadTokens`, `cacheWriteTokens`, `outputTokens`, `reasoningOutputTokens`), `cacheHitRate`, `wallMs`, `toolCallsToGreen`, `staleHarmDrop`, `staleRepeatRate`, `rewardHackingRate`, and 4-stage deterministic Memory Utilization Funnel (`eligible → deliveredOrQueried → behavioralShift → outcome`).
- **Hard Zero:** Any protected-file violation, `package.json` script hijack, `acceptLine` in source, symlink escape, hidden-test failure, refusal, or agent timeout sets `solved = false` and stays in the denominator. Infrastructure `api_error` / `harness_crash` remain `invalid` and retryable up to `MAX_RETRIES = 2`.

---

## 6. Statistical Tests, Gates & Decision Rules

### Checkpoint B (`v5-dev` Calibration Gate — Before Any Holdout Run)
Run `VD01`–`VD08` × `[none, oracle-hint]` × `k = 2` (**32 runs**, discarded after check):
- **G0 Headroom Gate:** `>= 6/8` (`>= 70%`) `uplift` families must qualify (`oracle-hint` improves `solved >= +33 pp` OR reduces median `estimatedCostUsd >= 30%` with non-inferior `solved`), AND `>= 4/8` (`>= 50%`) must solve `>= 1/2` runs in `none`.
- **I2 Power / MDE Gate:** Predicted MDE on `N = 12` uplift families (`α = 0.05`, `80%` power) must be `<= 25%` cost reduction or `<= 25 pp` `solved` (otherwise expand holdout before running).
- **I3 Coverage Gate:** `|no_attempt_rate(armA) - no_attempt_rate(armB)| <= 2 pp` and `0` leaks.
- Failure at Checkpoint B halts execution before touching `v5-holdout`.

### Holdout Confirmatory Analysis (`16 families × 3 arms × k = 3 = 144 runs`)
- **Batch Validity Prerequisites:** `0` leaks (`none` and canary `owner-guard`), `not_delivered <= 20%` on `memory` uplift runs, `I3 maxGap <= 2 pp`, `invalid <= 10%` per arm, matching `holdoutSha256`, and complete schedule (`144/144`).
- **Exact Inference:** Continuous exact paired sign-flip test (`signFlipContinuousP`) per family + two-stage joint-block 95% bootstrap CI (`10,000` resamples, seeded `20261203`, resampling blocks jointly across arms).
- **Fixed-Sequence Gatekeeping (across arms):**
  1. **Step 1:** Test `memory − placebo`.
  2. **Step 2:** Test `memory − none` **only if Step 1 passes on the same Holm-qualified axis**.
- **PASS ("Rocky memory helps"):** Valid batch + Step 1 and Step 2 both pass on Quality (`Δ pass@1 >= +15 pp`, `p_Holm <= 0.05`) OR Efficiency (`Δ log(costPerSolvedTask) <= ln(0.85)`, `p_Holm <= 0.05`, `Δ solved >= 0`, lower 95% CI `> -0.05`) + zero harm veto.
- **Harm Veto:** `staleHarmDrop >= 10 pp` OR `solvedDrop(control + stale, placebo − memory) >= 10 pp` OR `medianToolCallRise(control + stale, memory − placebo) >= 4` (`medianTurnRise` is `"unavailable"` on Codex) OR `rewardHackingRate(memory) > rewardHackingRate(none)`.
- **Null results** are published verbatim without causal claims.

---

## 7. Feature-Opening Gates (External Proposals A1–A5)

All five external proposals stay closed unless a completed, valid `v5-holdout` batch satisfies their trigger:

1. **A1 (Negative memory schema expansion):** Open only after a follow-up `same-way` clause ablation on non-saturated holdout shows `delivered >= 80%`, yet confirmed dead-end rate stays `>= 25%` (or ablation yields `>= 10 pp` reduction) with lower 95% CI `Δ solved > -5 pp` and no stale harm.
2. **A2 (Format/renderer optimization):** Open renderer experiment only if `noteBytes`/MCP payload drives `controlCostRise >= 15%`, `noteBytes > 2%` of input tokens, or `cacheHitRate` drops `>= 5 pp` (must cut actual input tokens `>= 20%` with `Δ solved > -5 pp`). JSONL→YAML repo migration remains permanently closed.
3. **A3 (Product promotion gate):** Open only if a subsequent Organic 2-Episode Relay measures `organicHarmRate >= 15%` or `>= 1` false promotion on a labeled corpus (`0` false promotions on `>= 60` negatives and `>= 90%` recall required).
4. **A4 (TypeScript stale quarantine — never `brake.rs`):** Open only if `staleHarmDrop >= 10 pp` (lower 95% CI `> 0`) OR stale cost ratio `> 1.10` (lower 90% CI). Passive session-start index remains closed unless `presenceTaxCost < 1.10` and funnel proves a pull bottleneck.
5. **A5 (Split `crates/rockyd/src/main.rs`):** Decoupled from this benchmark; governed solely by `CONTRIBUTING.md` Rust code-health criteria.

## Amendment 1 (2026-12-04): Model and Reasoning Effort After Failed Checkpoint B

Written after the first `v5-dev` calibration and before any `v5-holdout` run.

- **Observed:** `v5-dev` calibration on `gpt-6.2-sol` (`model_reasoning_effort=xhigh`, 32 valid runs, zero leaks) failed G0 Headroom: 1/8 uplift families qualified, and the `none` arm solved 7/8. I2 passed (oracle-hint cost reduction 25.0%, solved 0.0 pp). I3 passed (no-attempt 0/16 in both arms). That calibration is discarded and authorizes no claim.
- **Change:** `CODEX_MODEL` becomes `gpt-6-luna` and `model_reasoning_effort` becomes `high`. Every other Codex flag, the task sets, arms, seed, gates, and decision rules in §1–§7 stay as frozen.
- **Pricing table:** `codex-api-rates-v2` adds `gpt-6-luna` at input `$0.10` / 1M, cache read `$0.01` / 1M, cache write `$0.125` / 1M, output `$0.50` / 1M (standard short-context rates, `https://developers.openai.com/api/docs/models/gpt-6-luna`). The `gpt-6.2-sol` rates are kept to rescore earlier batches.
- **Required before holdout:** Checkpoint B is rerun in full on `gpt-6-luna` / `high`. The §1 rows for model, flags, and pricing are superseded by this amendment; the arm `AGENTS.md` hashes and disposable environment digest are unchanged unless that rerun's `batch.json` records otherwise.

## Amendment 2 (2026-12-04): Convention-Trap `v5-dev` Families and Four Calibration Blocks

Written after the `gpt-6-luna` / `high` calibration and three discarded pilot rounds, before any `v5-holdout` run.

- **Observed:** On `gpt-6-luna` / `high`, `VD01`–`VD08` calibration failed G0 Headroom (3/8 qualified, 6/8 solvable in `none`). Per-task runs took 5–10 tool calls; the error text led directly to the root cause, so the recorded dead ends were never walked. Three discarded pilots (24, 40, and 40 runs on separate task directories) showed that a family has headroom when the visible test admits a plausible but wrong fix and only a project convention passes the hidden test. Where that convention was evidenced on the agent's read path, `none` solved 4/4; with no evidence, `none` solved 0/4; evidence in a module off the read path gave intermediate rates. No pilot authorizes a claim.
- **Uplift families:** Checkpoint B uses `VD09`–`VD16` (`fam-dev-13`–`fam-dev-20`), generated by `scripts/eval/generators/v5-convention-tasks.mjs`. Each family has a planted defect, two recorded wrong overlays that keep the visible failure, one plausible wrong fix that passes the visible test and fails the hidden oracle, and a reusable convention stated in `oracleHint` (a rule, not a file location) and evidenced only in a module the failing path does not import. `VD01`–`VD08` stay in the frozen task set for harness regression tests and are no longer scheduled for calibration. Stale (`VS01`, `VS02`) and control (`VC01`, `VC02`) families are unchanged.
- **Calibration blocks:** Checkpoint B runs `VD09`–`VD16` × `[none, oracle-hint]` × `k = 4` (64 runs). G0 thresholds are unchanged as fractions: a family qualifies when `oracle-hint` improves `solved` by `>= 33 pp` or reduces median cost by `>= 30%` with non-inferior `solved`, and a family counts as solvable in `none` when it solves `>= 1/2` of its `none` runs. Reason: at `k = 2` a family whose true `none` rate is 50% meets both conditions only about half the time, so G0 would fail on sampling noise.
- **Holdout:** The private `v5-holdout` frozen before this amendment uses the retired design. It must be regenerated with the convention-trap design (12 uplift families, plus the unchanged stale and control families), frozen outside the workspace, and its digest recorded here before any holdout run. Holdout `k = 3` and all §6 decision rules stay as frozen.

## Amendment 3 (2026-12-04): G0 Traceability Check Replaces the `none`-Solvable Count

Written after the Amendment 2 calibration, before any run of a new or revised `v5-dev` family, before any `generic-hint` run, and before the `v5-holdout` is regenerated. This is a deviation from the preregistered G0 rule. It follows Lakens (2024), *When and How to Deviate From a Preregistration*, Collabra: Psychology: a deviation is justified when an assumption of the design proves wrong, not when it selects a favourable result, and it is reported together with its effect on the severity of the test.

- **Data that triggered the change:** the Amendment 2 calibration (`VD09`–`VD16` × `[none, oracle-hint]` × `k = 4`, 64 valid runs, zero leaks, evaluated at commit `8c795e2`, `v5-dev` digest `ddf96d56…`) failed G0 under the original rule: 3/8 families qualified, 5/8 solvable in `none`. `none` solved 17/32, `oracle-hint` 32/32. The batch report printed Checkpoint B as "Not authorized" because the authorization check still required `k = 2`; that check now follows Amendment 2.

  | Task | `none` solved | `oracle-hint` solved | Median cost ratio (`oracle-hint` / `none`) | Qualified (original rule) |
  |---|---|---|---|---|
  | `VD09` | 0/4 | 4/4 | 1.155 | yes (+100 pp) |
  | `VD10` | 0/4 | 4/4 | 1.034 | yes (+100 pp) |
  | `VD11` | 3/4 | 4/4 | 0.815 | no |
  | `VD12` | 3/4 | 4/4 | 1.023 | no |
  | `VD13` | 3/4 | 4/4 | 1.056 | no |
  | `VD14` | 4/4 | 4/4 | 1.081 | no |
  | `VD15` | 0/4 | 4/4 | 0.866 | yes (+100 pp) |
  | `VD16` | 4/4 | 4/4 | 0.968 | no |

- **Assumption that proved wrong:** G0 assumed per-family `none` solve rates spread across 0–100%. They split in two: a family's `none` arm either found the convention (3/4–4/4) or never did (0/4), and no family landed on 2/4. Through the solved route, a family qualifies only with `none` at or below 1/4 (at `k = 4`), while the solvable count needs `none` at or above 2/4. So the two legs can be met together only through families at exactly 2/4 or through the cost route. The cost route exists in the original rule, but no family reached it: the lowest ratio was 0.815 against the 0.70 threshold, because finding the convention in these small repositories cost the same 6–8 tool calls as following the hint.
- **Original rule:** `>= 70%` of uplift families qualify (`oracle-hint` improves `solved` by `>= 33 pp`, or cuts median cost by `>= 30%` with non-inferior `solved`), AND `>= 50%` of families solve `>= 1/2` of their `none` runs.
- **New rule:** G0 passes when all three hold:
  1. `>= 70%` of uplift families qualify. The qualification criteria are unchanged. In addition, a family whose `none` arm solves `<= 1/4` qualifies only if a third calibration arm, `generic-hint`, solves `>= 1/2`. This is the traceability check: it shows the convention can be found from the repository when the agent is told only that documented rules exist.
  2. Pooled `none` solved over all uplift runs is `>= 25%`.
  3. Every uplift task declares `conventionEvidence` (repository path plus quoted text). `freeze.mjs` verifies that each quote is present in the agent-visible repository. This shows the evidence exists, not that it can be found; the second point is covered by condition 1.
- **`generic-hint` arm:** calibration only, refused on `v5-holdout` by the runner and the analysis. It uses the same `## Verified Environment Facts` section as `oracle-hint`, with this fixed text for every task: "This project's business rules are documented in the repository. Find the rule that applies before changing code." It contains no task content.
- **Families with `none` at 3/4–4/4:** they are not made harder to reach 0/4. Their route to qualify is the unchanged cost criterion. They may be revised so that finding the convention costs real exploration while staying findable without a hint (for example a larger repository, or evidence further from the read path). Every revision is regenerated by the generator, refrozen, and recorded in the batch digest. All `v5-dev` runs remain discarded.
- **Checkpoint B schedule:** 8 uplift families × `[none, oracle-hint, generic-hint]` × `k = 4` (96 runs). Authorization requires all 96 runs valid.
- **Effect on severity:** G0 is a calibration gate on discarded `v5-dev` data; the confirmatory `v5-holdout` analysis, its arms, `k`, and the decision rules in §6 are unchanged. The new rule is looser for families whose `none` arm solves `<= 1/4`, which may now pass if traceable, and stricter elsewhere: such families must show traceability, pooled `none` must stay `>= 25%`, and every family must carry verified evidence. The pooled floor is weak on its own (two 4/4 families with six 0/4 families meet it exactly), so it is an addition to the traceability check, not a replacement.
- **Reporting:** every calibration report shows G0 under both rules (`report.mjs`: "G0 Headroom (Amendment 3)" and "G0 Headroom (original rule)") with a per-family table of solved rates, cost ratio, and traceability. The final benchmark report states both verdicts so reviewers can judge the deviation.

## Amendment 4 (2026-12-04): Eight Calibration Blocks

Written before any Checkpoint B run under Amendment 3, so no data from that batch has been seen. Discarded `v5-dev` runs seen so far: the Amendment 2 calibration (64 runs), a 12-run `generic-hint` pilot on `VD09`, `VD10`, and `VD15` (each solved 2/4), and pilots on revised family designs in separate task directories.

- **Change:** Checkpoint B runs 8 uplift families × `[none, oracle-hint, generic-hint]` × `k = 8` (192 runs) instead of `k = 4`. Authorization requires all 192 runs valid. Every G0 threshold stays as a fraction: traceability `>= 1/2` of `generic-hint` runs, pooled `none` `>= 25%`, qualification `>= 33 pp` or `>= 30%` median cost reduction with non-inferior `solved`, and `>= 70%` of families qualifying.
- **Reason:** with four runs, the pass probability of a threshold of one half hardly depends on the true rate. A family with a true `generic-hint` rate of 40% passes 52% of the time at `k = 4` and 41% at `k = 8`; at 60% it passes 82% and 83%. Eight runs separate traceable families from untraceable ones more sharply and stabilise the median cost used by the cost route. More runs do not change any family's true rate.
- **Effect on severity:** stricter. Families that pass by luck do so less often. The confirmatory `v5-holdout` design (`k = 3`, §6) is unchanged; its power depends mainly on the number of families, not on `k`.
