import assert from "node:assert/strict";
import test from "node:test";
import {
  consumeQueryFilterOption,
  createQueryFilterMatcher,
  matchesQueryFilters,
  normalizeCwdForFilter,
  parseTimeFilter,
  validateQueryFilters,
  type QueryFilters,
} from "../commands/query-filters.js";

test("parseTimeFilter parses relative durations and strict ISO timestamps", () => {
  const now = Date.UTC(2026, 4, 15, 12, 0, 0);

  assert.equal(parseTimeFilter("30s", now), now - 30_000);
  assert.equal(parseTimeFilter("15m", now), now - 15 * 60_000);
  assert.equal(parseTimeFilter("24h", now), now - 24 * 3_600_000);
  assert.equal(parseTimeFilter("7d", now), now - 7 * 86_400_000);
  assert.equal(parseTimeFilter("2W", now), now - 14 * 86_400_000);

  assert.equal(parseTimeFilter("2026-05-01", now), Date.UTC(2026, 4, 1, 0, 0, 0));
  assert.equal(parseTimeFilter("2026-05-01T08:30:15Z", now), Date.UTC(2026, 4, 1, 8, 30, 15));
  assert.equal(parseTimeFilter("2026-05-01T10:30:00+02:00", now), Date.UTC(2026, 4, 1, 8, 30, 0));

  for (const invalid of [
    "",
    "   ",
    "0d",
    "-5d",
    "not-a-date",
    "12345",
    "2026-13-01",
    "2026-02-30",
    "2026-05-01T25:00:00Z",
    "2026-05-01T12:60:00Z",
    "2026-05-01 12:00:00",
  ]) {
    assert.equal(parseTimeFilter(invalid, now), undefined, `expected invalid: ${invalid}`);
  }
});

test("normalizeCwdForFilter normalizes paths cleanly across Windows, macOS, and Linux", () => {
  // Windows: slash direction, case, trailing separators, dot segments, UNC
  assert.equal(
    normalizeCwdForFilter("C:\\Users\\Dev\\Project\\", { platform: "win32" }),
    "c:/users/dev/project",
  );
  assert.equal(
    normalizeCwdForFilter("c:/users/dev/other/../project", { platform: "win32" }),
    "c:/users/dev/project",
  );
  assert.equal(
    normalizeCwdForFilter("C:\\", { platform: "win32" }),
    "c:/",
  );
  assert.equal(
    normalizeCwdForFilter("\\\\Server\\Share\\Repo\\", { platform: "win32" }),
    "//server/share/repo",
  );

  // macOS: /var vs /private/var, /tmp vs /private/tmp, /etc vs /private/etc
  assert.equal(
    normalizeCwdForFilter("/var/folders/ab/work/", { platform: "darwin" }),
    "/private/var/folders/ab/work",
  );
  assert.equal(
    normalizeCwdForFilter("/private/var/folders/ab/work", { platform: "darwin" }),
    "/private/var/folders/ab/work",
  );
  assert.equal(
    normalizeCwdForFilter("/tmp/repo/sub/..", { platform: "darwin" }),
    "/private/tmp/repo",
  );
  assert.equal(
    normalizeCwdForFilter("/private/tmp/repo", { platform: "darwin" }),
    "/private/tmp/repo",
  );

  // Linux: collapse slashes, resolve dot segments, preserve case, support realpath
  assert.equal(
    normalizeCwdForFilter("/home/user/a/../project/", { platform: "linux" }),
    "/home/user/project",
  );
  assert.notEqual(
    normalizeCwdForFilter("/home/User/project", { platform: "linux" }),
    normalizeCwdForFilter("/home/user/project", { platform: "linux" }),
  );
  assert.equal(
    normalizeCwdForFilter("/symlink/project", {
      platform: "linux",
      resolveRealpath: (p) => (p === "/symlink/project" ? "/real/project" : p),
    }),
    "/real/project",
  );
});

test("matchesQueryFilters excludes records without exitCode when --exit is specified", () => {
  const now = 1_750_000_000_000;
  const failure = { ts: now - 10_000, cwd: "/private/var/app", exitCode: 2 };
  const rationale = { ts: now - 10_000, cwd: "/private/var/app" };

  assert.equal(matchesQueryFilters(failure, { exit: 2 }), true);
  assert.equal(matchesQueryFilters(failure, { exit: 1 }), false);
  assert.equal(matchesQueryFilters(rationale, { exit: 2 }), false);
  assert.equal(matchesQueryFilters(rationale, { exit: 0 }), false);

  // macOS /var matches /private/var
  const matcher = createQueryFilterMatcher(
    { cwd: "/var/app/", after: now - 20_000, before: now },
    { platform: "darwin" },
  );
  assert.equal(matcher(failure), true);
  assert.equal(matcher({ ts: now - 30_000, cwd: "/private/var/app", exitCode: 2 }), false);
  assert.equal(matcher({ ts: now + 5_000, cwd: "/private/var/app", exitCode: 2 }), false);
});

test("consumeQueryFilterOption and validateQueryFilters reject invalid inputs", () => {
  const now = Date.UTC(2026, 4, 15, 12, 0, 0);
  const opts = { minLimit: 1, maxLimit: 20, now };

  const ok: QueryFilters = {};
  assert.equal(consumeQueryFilterOption(["--cwd", "/repo"], 0, ok, opts), 2);
  assert.equal(consumeQueryFilterOption(["--exit", "127"], 0, ok, opts), 2);
  assert.equal(consumeQueryFilterOption(["--since", "2d"], 0, ok, opts), 2);
  assert.equal(consumeQueryFilterOption(["--before", "1d"], 0, ok, opts), 2);
  assert.equal(consumeQueryFilterOption(["--limit", "5"], 0, ok, opts), 2);
  assert.equal(consumeQueryFilterOption(["--json"], 0, ok, opts), 1);
  validateQueryFilters(ok);
  assert.deepEqual(ok, {
    cwd: "/repo",
    exit: 127,
    after: now - 2 * 86_400_000,
    before: now - 86_400_000,
    limit: 5,
    json: true,
  });

  // Inverted range
  assert.throws(
    () => validateQueryFilters({ after: now, before: now - 1_000 }),
    /must not be later than --before/,
  );

  // Invalid values
  for (const bad of [
    ["--cwd"],
    ["--cwd", "   "],
    ["--exit"],
    ["--exit", "abc"],
    ["--exit", "1.5"],
    ["--since", "not-a-date"],
    ["--after", "2026-02-30"],
    ["--before", "0h"],
    ["--limit", "-1"],
    ["--limit", "0"],
    ["--limit", "21"],
  ]) {
    assert.throws(() => consumeQueryFilterOption(bad, 0, {}, opts), bad.join(" "));
  }
});
