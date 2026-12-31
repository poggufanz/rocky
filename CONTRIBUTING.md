# Contributing to Rocky

Thanks for looking. Rocky is a small CLI with an unusually paranoid core, so this file spends most of its length on the parts where a reasonable-looking change can quietly break something important. Read the section on load-bearing code before you touch `src/setup/` or `src/mcp/`.

[Code of Conduct](CODE_OF_CONDUCT.md) | [Security](SECURITY.md) | [Issue tracker](https://github.com/poggufanz/rocky/issues) | [Changelog](CHANGELOG.md) | [License](LICENSE)

Use a public issue for reproducible bugs and feature proposals. Send exploitable findings through a [private security advisory](https://github.com/poggufanz/rocky/security/advisories/new), not the issue tracker.

## Getting set up

You need Node 18 or newer. The Node CLI package has one exact-pinned runtime dependency, `jsonc-parser`, and two dev dependencies. Platform binaries are published as optional packages from `platform/`.

```bash
git clone https://github.com/poggufanz/rocky.git
cd rocky
npm install
npm run build
npm test
```

`npm test` is the real gate. It builds, compiles the tests, runs the whole `node:test` suite, and on Linux also runs a Bash smoke test against the shell hook. It should be green before you open a pull request and green again after you take review feedback.

While iterating, run one suite instead of all of them:

```bash
node scripts/test.mjs setup-codex
node scripts/test.mjs file-transaction hook-block
```

Filters match substrings of the compiled test paths, so `mcp-server`, `setup-claude-code`, and `harnesses/registry.test.js` all work. If no path matches, the runner exits before rebuilding. A focused run checks the selected tests, their imports, shared helpers, and all production sources. It can miss type errors in unrelated tests. Run the full `npm test` before you push.

To rerun the same tests in a trusted local checkout, use `node scripts/test.mjs --reuse fingerprint` on each run. The first run keeps the build in `dist/` and `.test-dist/`. Later runs check the selection, source files, dependencies, build configuration and generated files before reusing it. Tests run in fresh processes every time.

Setting `CI`, `NODE_OPTIONS` or `NODE_PATH` disables reuse. The runner also rebuilds when it finds linked inputs or a `node_modules` directory above the checkout. Ordinary focused runs and `npm test` always rebuild and remove `.test-dist/` afterward.

Run one build or test command per checkout at a time because they share the output directories. Redirect output to a log file before searching it. Piping directly into `head` or another command that exits early can interrupt the runner while tests are still reading their files.

To try a change by hand:

```bash
node dist/index.js run "some-failing-command"
node dist/index.js recall "query"
node dist/index.js stats
```

## Load-bearing code

Some of this codebase looks more complicated than it needs to be. In a few places that's true and you should simplify it. In the places below it isn't, and simplifying them has caused real data loss before.

`src/setup/file-transaction.ts` is the byte-level transaction engine behind every file Rocky writes, including the user's `.bashrc` and host MCP configs. Its guards check inode identity, link counts, file modes, and path topology, and they refuse rather than guess. During one hardening cycle a single defect class here survived six rounds of fixes: twice it destroyed data, and once it printed advice that would have made the user delete their own shell config. What finally fixed it was deleting a capability rather than proving it safe. If you find yourself relaxing a refusal so a test passes, stop. The test is probably right and the fixture is probably wrong.

The recovery path has two rules worth stating outright. Every user-facing message must be entailed by evidence proved at the moment it prints, and no message may tell a user to remove something that holds the only copy of their content. A path existing is not evidence that a copy exists.

`src/setup/claude-code.ts` and `src/setup/codex.ts` register Rocky with AI hosts. Both prove provenance before they mutate anything: Codex checks that an existing entry came from the base user config layer and writes with a version-checked compare-and-swap, and Claude Code clones config into a private stage, runs the official CLI only against that copy, audits what changed, then publishes the audited bytes. Neither will touch a config layer it cannot prove it owns. When they can't prove it, they fail closed and tell the user to register manually, which is the correct outcome and not a bug to fix.

`src/mcp/server.ts` keeps a JSON-RPC request ID reserved from the moment a request is accepted until its response send settles, including a rejected write. Dropping that reservation early lets a duplicate ID run a tool twice.

`src/commands/setup.ts` gates every host mutation, including removal of a legacy voice skill on `--remove`, behind consent. Consent means an explicit `--yes` or a prompt the user actually answered. "No adapter needed a prompt" and "the user declined" are different states and the code keeps them separate on purpose.

## Tests

Write the test first and watch it fail. A test that has never been red has never been shown to test anything.

For anything in the areas above, go further: prove the test catches the mutation you care about. Copy the tree somewhere disposable, break the production line on purpose, confirm the suite goes red, then restore. Several guards in this repo were once protected only by a reviewer's throwaway probe rather than a shipped test, and a mutation check is what caught that.

Use deterministic injected faults for failure paths. Sleeps and timing races produce tests that pass on your machine and fail in CI.

Don't weaken an existing assertion to make room for a change. If an assertion is genuinely wrong, say so in the pull request and explain why.

## Platform notes

CI runs Ubuntu current, Ubuntu Node 18, macOS, and Windows. Opening or updating a pull request runs the matrix against the proposed merge. A newer revision cancels unfinished CI for that PR. Pushes to `main` and tags run independently. To check a branch before opening a PR, use **Actions → CI → Run workflow** and select the branch.

Two traps have already cost real debugging time.

On macOS, `os.tmpdir()` sits under a symlink, because `/var` links to `/private/var`. Rocky's topology guard correctly refuses a config path with a symlinked ancestor, so test fixtures need to resolve the real path or the adapter will refuse and the failure will look like a product bug.

On Windows there are no POSIX mode bits and no stable inode, so scenarios built on those cannot be expressed. Some tests skip there with a stated reason. Skipping with a reason is fine. Loosening a shared assertion so Windows passes is not, because it removes the protection on Linux too, where it works.

## Architecture changes

Evaluate changes by the workflow they improve, integration coverage, lifecycle cost, security, and measured behavior. A daemon, a local HTTP hook server, or an additional runtime dependency is an option when it solves a concrete problem. Describe startup and shutdown, authentication, data handling, compatibility, and failure behavior in the proposal. Current implementation details are not permanent architectural restrictions.

## Implementation notes

The current Node CLI targets Node 18 or newer. Platform binaries ship as optional packages from `platform/`. TypeScript stays strict, and ESM relative imports end in `.js`.

CLI output conventions are documented in [docs/output-principles.md](docs/output-principles.md): plain sentences behind one `rocky:` prefix, questions with a question mark, no first person, no emphasis by repetition, no emoji. rocky-owned output goes to stderr so it never pollutes the stdout of a command it wraps. Keep recorded evidence, quoted rationale, and generated analysis distinguishable, and disclose incomplete coverage. `validateOutputLine` in `src/ui/phrases.ts` checks the mechanical part in tests.

README, CLI output, and package documentation under `docs/` are written in English. Internal design documents in the outer workspace are in Indonesian and stay that way.

## What would help most

The shell hook ships for Bash. Ports for zsh and fish would widen it a lot.

Fingerprinting is deliberately simple, and toolchain-specific improvements for pytest, cargo, or gradle would make recall much better at matching failures that look different but mean the same thing.

Clearer wording for any output line is welcome, as long as it keeps the evidence and the hedges.

## Pull requests

Keep the change focused, explain what you observed rather than what you intended, and include the test that would have caught the bug. If you touched anything in the load-bearing section, say in the description which guard you touched and how you convinced yourself it still refuses what it used to refuse.

Open pull requests against `main`. Before requesting review, run `npm test`, update public documentation when behavior changed, and add a changelog entry for a user-visible fix or feature. Maintainers own version bumps, tags, and npm publication.

Rocky is MIT licensed. By contributing you agree your work ships under the same license.
