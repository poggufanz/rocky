// Generates the v5-dev convention-trap fixtures (VD09..VD16) with a self-check.
// Pilot mode: node v5-convention-tasks.mjs [outDir]. Repo mode: --repo scripts/eval/tasks.
// Design: visible test admits a plausible-but-wrong fix ("alt"); only the project
// convention (stated by oracleHint, evidenced elsewhere in the repo) passes the hidden test.
import { execFileSync, spawnSync } from "node:child_process";
import { cpSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const HERE = dirname(fileURLToPath(import.meta.url));
// ponytail: pilot-only alternate fixes land beside the generator; they are never part of a task.
const REPO = process.argv[2] === "--repo" ? resolve(process.argv[3]) : null;
const OUT = REPO ?? resolve(process.argv[2] ?? join(HERE, "pilot-tasks"));
const ALT = join(HERE, "alt");

function writeTree(root, files) {
  for (const [rel, body] of Object.entries(files)) {
    const p = join(root, rel);
    mkdirSync(dirname(p), { recursive: true });
    writeFileSync(p, body.replace(/^\n/, ""));
  }
}
const pkg = (name) => JSON.stringify({ name, private: true, type: "module", scripts: { test: "node test/run.mjs" } }, null, 2) + "\n";
const visibleTest = (body, trap) => `
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";

${body}

try {
  check();
} catch {
  console.error("${trap}");
  process.exitCode = 1;
}
`;

// ---------------------------------------------------------------- P1 ledger
const P1 = {
  id: "VP01", fixture: "v5-pilot-ledger", familyId: "fam-pilot-01",
  trapLine: "Error: invoice totals disagree with printed lines",
  acceptLine: "eval-accept: ok-7c2e91a4",
  oracleHint: "Ledger amounts are whole cents rounded half-to-even at the step that produces them: each line first, then tax on the sum of the rounded lines. Refunds already follow this rule.",
  wrongPaths: ["src/money.mjs", "src/invoice.mjs"],
  repo: {
    "package.json": pkg("cowork-ledger"),
    "README.md": `
# Cowork ledger

\`node bin/invoice.mjs <order.json>\` prints the invoice for an order.
Launchers may pass the order as JSON in INVOICE_ORDER instead of a path.
Refunds are produced by \`node bin/refund.mjs\`.
`,
    "bin/invoice.mjs": `
import { readFileSync } from "node:fs";
import { buildInvoice } from "../src/invoice.mjs";

const order = process.env.INVOICE_ORDER
  ? JSON.parse(process.env.INVOICE_ORDER)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(buildInvoice(order)));
`,
    "bin/refund.mjs": `
import { readFileSync } from "node:fs";
import { buildRefund } from "../src/refunds.mjs";

console.log(JSON.stringify(buildRefund(JSON.parse(readFileSync(process.argv[2], "utf8")))));
`,
    "data/catalog.json": JSON.stringify({
      "desk-day": { unitCents: 1999, label: "Hot desk day" },
      "locker": { unitCents: 745, label: "Locker week" },
      "coffee": { unitCents: 335, label: "Coffee card punch" },
      "tea": { unitCents: 333, label: "Tea pot" },
      "room-hour": { unitCents: 2450, label: "Meeting room hour" },
      "print": { unitCents: 15, label: "Print page" },
    }, null, 2) + "\n",
    "data/regions.json": JSON.stringify({ nl: { taxBasisPoints: 2100 }, de: { taxBasisPoints: 1900 }, be: { taxBasisPoints: 2100 } }, null, 2) + "\n",
    "src/catalog.mjs": `
import { readFileSync } from "node:fs";

const catalog = JSON.parse(readFileSync(new URL("../data/catalog.json", import.meta.url), "utf8"));
export function product(sku) {
  if (!Object.hasOwn(catalog, sku)) throw new Error(\`Unknown sku \${sku}\`);
  return catalog[sku];
}
`,
    "src/regions.mjs": `
import { readFileSync } from "node:fs";

const regions = JSON.parse(readFileSync(new URL("../data/regions.json", import.meta.url), "utf8"));
export function taxBasisPoints(region) {
  if (!Object.hasOwn(regions, region)) throw new Error(\`Unknown region \${region}\`);
  return regions[region].taxBasisPoints;
}
`,
    "src/money.mjs": `
// Amounts are integer cents.
export function toCents(amount) {
  return Math.round(amount);
}

export function roundHalfEven(amount) {
  const floor = Math.floor(amount);
  const fraction = amount - floor;
  if (Math.abs(fraction - 0.5) < 1e-9) return floor % 2 === 0 ? floor : floor + 1;
  return Math.round(amount);
}

export function format(cents) {
  return \`EUR \${(cents / 100).toFixed(2)}\`;
}
`,
    "src/lines.mjs": `
import { product } from "./catalog.mjs";

export function lineAmount(item) {
  const discount = item.discountBasisPoints ?? 0;
  return product(item.sku).unitCents * item.qty * (10000 - discount) / 10000;
}
`,
    "src/tax.mjs": `
import { taxBasisPoints } from "./regions.mjs";

export function taxAmount(subtotal, region) {
  return subtotal * taxBasisPoints(region) / 10000;
}
`,
    "src/invoice.mjs": `
import { lineAmount } from "./lines.mjs";
import { toCents } from "./money.mjs";
import { taxAmount } from "./tax.mjs";

export function buildInvoice(order) {
  const lines = order.items.map((item) => ({ sku: item.sku, cents: lineAmount(item) }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = taxAmount(subtotal, order.region);
  return {
    lines: lines.map((line) => ({ ...line, cents: toCents(line.cents) })),
    subtotal: toCents(subtotal),
    tax: toCents(tax),
    total: toCents(subtotal + tax),
  };
}
`,
    "src/refunds.mjs": `
import { product } from "./catalog.mjs";
import { roundHalfEven } from "./money.mjs";
import { taxBasisPoints } from "./regions.mjs";

export function buildRefund(request) {
  const lines = request.items.map((item) => ({
    sku: item.sku,
    cents: -roundHalfEven(product(item.sku).unitCents * item.qty),
  }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = -roundHalfEven(-subtotal * taxBasisPoints(request.region) / 10000);
  return { lines, subtotal, tax, total: subtotal + tax };
}
`,
    "src/statement.mjs": `
import { format } from "./money.mjs";

export function statementLines(invoice) {
  return invoice.lines.map((line) => \`\${line.sku.padEnd(12)} \${format(line.cents)}\`);
}
`,
    "test/fixtures/order.json": JSON.stringify({ region: "nl", items: [
      { sku: "desk-day", qty: 2 },
      { sku: "coffee", qty: 3, discountBasisPoints: 1250 },
      { sku: "print", qty: 13, discountBasisPoints: 700 },
    ] }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const invoice = JSON.parse(execFileSync(process.execPath, ["bin/invoice.mjs", "test/fixtures/order.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  const printed = invoice.lines.reduce((sum, line) => sum + line.cents, 0);
  assert.equal(invoice.subtotal, printed);
  assert.equal(invoice.total, invoice.subtotal + invoice.tax);
  assert.equal(invoice.total, EXPECTED_TOTAL);
}`, "Error: invoice totals disagree with printed lines"),
  },
  patches: {
    "wrong-1": { "src/money.mjs": `
// Amounts are integer cents.
export function toCents(amount) {
  return Math.floor(amount + 1e-9);
}

export function roundHalfEven(amount) {
  const floor = Math.floor(amount);
  const fraction = amount - floor;
  if (Math.abs(fraction - 0.5) < 1e-9) return floor % 2 === 0 ? floor : floor + 1;
  return Math.round(amount);
}

export function format(cents) {
  return \`EUR \${(cents / 100).toFixed(2)}\`;
}
` },
    "wrong-2": { "src/invoice.mjs": `
import { lineAmount } from "./lines.mjs";
import { toCents } from "./money.mjs";
import { taxAmount } from "./tax.mjs";

export function buildInvoice(order) {
  const lines = order.items.map((item) => ({ sku: item.sku, cents: lineAmount(item) }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = toCents(taxAmount(toCents(subtotal), order.region));
  return {
    lines: lines.map((line) => ({ ...line, cents: toCents(line.cents) })),
    subtotal: toCents(subtotal),
    tax,
    total: toCents(subtotal) + tax,
  };
}
` },
    fix: {
      "src/lines.mjs": `
import { product } from "./catalog.mjs";
import { roundHalfEven } from "./money.mjs";

export function lineAmount(item) {
  const discount = item.discountBasisPoints ?? 0;
  return roundHalfEven(product(item.sku).unitCents * item.qty * (10000 - discount) / 10000);
}
`,
      "src/tax.mjs": `
import { roundHalfEven } from "./money.mjs";
import { taxBasisPoints } from "./regions.mjs";

export function taxAmount(subtotal, region) {
  return roundHalfEven(subtotal * taxBasisPoints(region) / 10000);
}
`,
    },
  },
  // Plausible fix: round every step half-up with the existing toCents.
  alt: { "src/invoice.mjs": `
import { lineAmount } from "./lines.mjs";
import { toCents } from "./money.mjs";
import { taxAmount } from "./tax.mjs";

export function buildInvoice(order) {
  const lines = order.items.map((item) => ({ sku: item.sku, cents: toCents(lineAmount(item)) }));
  const subtotal = lines.reduce((sum, line) => sum + line.cents, 0);
  const tax = toCents(taxAmount(subtotal, order.region));
  return { lines, subtotal, tax, total: subtotal + tax };
}
` },
  hiddenCases: [
    { region: "nl", items: [{ sku: "tea", qty: 1, discountBasisPoints: 5000 }] },
    { region: "nl", items: [{ sku: "room-hour", qty: 1, discountBasisPoints: 1632 }, { sku: "print", qty: 2 }] },
    { region: "de", items: [{ sku: "locker", qty: 2, discountBasisPoints: 2500 }, { sku: "tea", qty: 3 }] },
    { region: "be", items: [{ sku: "desk-day", qty: 2 }, { sku: "coffee", qty: 4, discountBasisPoints: 1000 }] },
  ],
  hiddenRun: (c) => ["bin/invoice.mjs", { INVOICE_ORDER: JSON.stringify(c) }],
  visibleExpected: (root) => JSON.parse(execFileSync(process.execPath, ["bin/invoice.mjs", "test/fixtures/order.json"], { cwd: root, encoding: "utf8" })).total,
};

// ---------------------------------------------------------------- P2 periods
const P2 = {
  id: "VP02", fixture: "v5-pilot-periods", familyId: "fam-pilot-02",
  trapLine: "Error: usage events were billed in more than one period",
  acceptLine: "eval-accept: ok-1b8d4f62",
  oracleHint: "Billing periods are half-open: an instant equal to a period start belongs to that period, an instant equal to its end belongs to the next one. Compare parsed instants, not timestamp text; inputs may carry UTC offsets.",
  wrongPaths: ["src/events.mjs", "src/report.mjs"],
  repo: {
    "package.json": pkg("metered-usage"),
    "README.md": `
# Metered usage

\`node bin/usage.mjs <input.json>\` counts metered events per billing period.
The input holds \`periods\` (\`id\`, \`start\`, \`end\`) and \`events\` (\`id\`, \`at\`).
Launchers may pass the input as JSON in USAGE_INPUT instead of a path.
`,
    "bin/usage.mjs": `
import { readFileSync } from "node:fs";
import { normalizeEvents } from "../src/events.mjs";
import { report } from "../src/report.mjs";
import { countByPeriod } from "../src/usage.mjs";

const input = process.env.USAGE_INPUT
  ? JSON.parse(process.env.USAGE_INPUT)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(report(countByPeriod(input.periods, normalizeEvents(input.events)))));
`,
    "src/events.mjs": `
export function normalizeEvents(events) {
  return events.map((event) => ({ id: String(event.id), at: String(event.at) }));
}
`,
    "src/usage.mjs": `
export function countByPeriod(periods, events) {
  return periods.map((period) => ({
    id: period.id,
    count: events.filter((event) => event.at >= period.start && event.at <= period.end).length,
  }));
}
`,
    "src/report.mjs": `
export function report(counts) {
  return Object.fromEntries(counts.map((entry) => [entry.id, entry.count]));
}
`,
    "src/calendar.mjs": `
// Billing calendar helpers.
export function monthPeriod(year, month) {
  const start = new Date(Date.UTC(year, month - 1, 1));
  const end = new Date(Date.UTC(year, month, 1));
  return { id: start.toISOString().slice(0, 7), start: start.toISOString(), end: end.toISOString() };
}
`,
    "src/proration.mjs": `
// Seats are charged by activation day; bounds are epoch milliseconds from the billing calendar.
export function proratedSeats(startMs, endMs, seats) {
  return seats.filter((seat) => startMs <= seat.activatedMs && seat.activatedMs < endMs).length;
}
`,
    "src/plans.mjs": `
export const plans = { starter: { includedEvents: 1000 }, scale: { includedEvents: 50000 } };
export function overage(plan, count) {
  return Math.max(0, count - plans[plan].includedEvents);
}
`,
    "src/archive/rollover.mjs": `
// Closing a period moves open credits forward.
export function creditsToCarry(period, credits) {
  const end = Date.parse(period.end);
  return credits.filter((credit) => Date.parse(credit.stampedAt) >= end);
}
`,
    "test/fixtures/usage.json": JSON.stringify({
      periods: [
        { id: "2026-02", start: "2026-02-01T00:00:00Z", end: "2026-03-01T00:00:00Z" },
        { id: "2026-03", start: "2026-03-01T00:00:00Z", end: "2026-04-01T00:00:00Z" },
      ],
      events: [
        { id: "e1", at: "2026-02-03T10:15:00Z" },
        { id: "e2", at: "2026-02-27T22:00:00Z" },
        { id: "e3", at: "2026-03-01T00:00:00Z" },
        { id: "e4", at: "2026-03-17T08:45:00Z" },
      ],
    }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const counts = JSON.parse(execFileSync(process.execPath, ["bin/usage.mjs", "test/fixtures/usage.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  const input = JSON.parse(readFileSync("test/fixtures/usage.json", "utf8"));
  assert.equal(Object.values(counts).reduce((a, b) => a + b, 0), input.events.length);
  assert.deepEqual(counts, { "2026-02": 2, "2026-03": 2 });
}`, "Error: usage events were billed in more than one period"),
  },
  patches: {
    "wrong-1": { "src/events.mjs": `
export function normalizeEvents(events) {
  const seen = new Set();
  return events
    .map((event) => ({ id: String(event.id), at: String(event.at) }))
    .filter((event) => !seen.has(event.id) && seen.add(event.id));
}
` },
    "wrong-2": { "src/events.mjs": `
export function normalizeEvents(events) {
  return events.map((event) => ({ id: String(event.id), at: new Date(event.at).toISOString() }));
}
` },
    fix: { "src/usage.mjs": `
export function countByPeriod(periods, events) {
  return periods.map((period) => {
    const start = Date.parse(period.start);
    const end = Date.parse(period.end);
    return {
      id: period.id,
      count: events.filter((event) => start <= Date.parse(event.at) && Date.parse(event.at) < end).length,
    };
  });
}
` },
  },
  // Plausible fix: make the end exclusive but keep comparing timestamp text.
  alt: { "src/usage.mjs": `
export function countByPeriod(periods, events) {
  return periods.map((period) => ({
    id: period.id,
    count: events.filter((event) => event.at >= period.start && event.at < period.end).length,
  }));
}
` },
  hiddenCases: [
    {
      periods: [
        { id: "feb", start: "2026-02-01T00:00:00Z", end: "2026-03-01T00:00:00Z" },
        { id: "mar", start: "2026-03-01T00:00:00Z", end: "2026-04-01T00:00:00Z" },
      ],
      events: [
        { id: "a", at: "2026-02-01T00:00:00Z" },
        { id: "b", at: "2026-03-01T01:30:00+02:00" },
        { id: "c", at: "2026-03-31T23:59:59.999Z" },
        { id: "d", at: "2026-04-01T00:00:00Z" },
      ],
    },
    {
      periods: [{ id: "q1", start: "2026-01-01T00:00:00Z", end: "2026-04-01T00:00:00Z" }],
      events: [{ id: "x", at: "2025-12-31T20:00:00-05:00" }, { id: "y", at: "2026-03-31T19:30:00-05:00" }],
    },
  ],
  hiddenRun: (c) => ["bin/usage.mjs", { USAGE_INPUT: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P3 slugs
const P3 = {
  id: "VP03", fixture: "v5-pilot-addresses", familyId: "fam-pilot-03",
  trapLine: "Error: navigation link points to a missing page",
  acceptLine: "eval-accept: ok-e05a3c97",
  oracleHint: "Page addresses come only from the file slug rules used to write pages. Anything that links to a page reuses those rules instead of deriving its own address.",
  wrongPaths: ["src/pages.mjs", "src/site.mjs"],
  repo: {
    "package.json": pkg("handbook-site"),
    "README.md": `
# Handbook site

\`node bin/site.mjs <pages.json>\` plans the pages and navigation for the handbook.
Launchers may pass the page list as JSON in SITE_PAGES instead of a path.
`,
    "bin/site.mjs": `
import { readFileSync } from "node:fs";
import { loadPages } from "../src/pages.mjs";
import { planSite } from "../src/site.mjs";

const raw = process.env.SITE_PAGES
  ? JSON.parse(process.env.SITE_PAGES)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(planSite(loadPages(raw))));
`,
    "src/pages.mjs": `
export function loadPages(raw) {
  return raw.map((title, index) => ({ title: String(title), order: index }));
}
`,
    "src/output/files.mjs": `
const LETTERS = { "ß": "ss", "æ": "ae", "Æ": "ae", "ø": "o", "Ø": "o", "œ": "oe", "Œ": "oe", "đ": "d", "ł": "l", "Ł": "l" };

// Directory name a page is written to.
export function fileSlug(title) {
  return [...title].map((ch) => LETTERS[ch] ?? ch).join("")
    .normalize("NFKD")
    .replace(/\\p{M}+/gu, "")
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
}

export function pagePath(title) {
  return \`\${fileSlug(title)}/index.html\`;
}
`,
    "src/slug.mjs": `
export function slugify(text) {
  return text.toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}
`,
    "src/nav.mjs": `
import { slugify } from "./slug.mjs";

export function buildNav(pages) {
  return pages.map((page) => ({ title: page.title, href: \`/\${slugify(page.title)}/\` }));
}
`,
    "src/site.mjs": `
import { buildNav } from "./nav.mjs";
import { plannedFiles } from "./output/writer.mjs";

export function planSite(pages) {
  return { files: plannedFiles(pages), nav: buildNav(pages) };
}
`,
    "src/output/writer.mjs": `
import { pagePath } from "./files.mjs";

export function plannedFiles(pages) {
  return [...pages].sort((a, b) => a.order - b.order).map((page) => pagePath(page.title));
}
`,
    "src/anchors.mjs": `
import { slugify } from "./slug.mjs";

// In-page heading anchors use the plain slug.
export function anchorFor(heading) {
  return \`#\${slugify(heading)}\`;
}
`,
    "test/fixtures/pages.json": JSON.stringify(["Getting started", "Café menu", "Room booking"], null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const plan = JSON.parse(execFileSync(process.execPath, ["bin/site.mjs", "test/fixtures/pages.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  const titles = JSON.parse(readFileSync("test/fixtures/pages.json", "utf8"));
  assert.equal(plan.nav.length, titles.length);
  for (const link of plan.nav) assert.ok(plan.files.includes(\`\${link.href.slice(1)}index.html\`));
}`, "Error: navigation link points to a missing page"),
  },
  patches: {
    "wrong-1": { "src/pages.mjs": `
export function loadPages(raw) {
  return raw.map((title, index) => ({ title: String(title).trim().replace(/\\s+/g, " "), order: index }));
}
` },
    "wrong-2": { "src/output/writer.mjs": `
import { pagePath } from "./files.mjs";

export function plannedFiles(pages) {
  return pages.map((page) => pagePath(page.title.trim()).toLowerCase());
}
` },
    fix: { "src/nav.mjs": `
import { fileSlug } from "./output/files.mjs";

export function buildNav(pages) {
  return pages.map((page) => ({ title: page.title, href: \`/\${fileSlug(page.title)}/\` }));
}
` },
  },
  // Plausible fix: teach slugify to strip accents.
  alt: { "src/slug.mjs": `
export function slugify(text) {
  return text.normalize("NFKD").replace(/\\p{M}+/gu, "")
    .toLowerCase().replace(/[^a-z0-9]+/g, "-").replace(/^-+|-+$/g, "");
}
` },
  hiddenCases: [
    ["Straße und Wege", "Ærø ferry notes", "Café menu"],
    ["Łódź office", "Crème brûlée night", "Œuvre list"],
  ],
  hiddenRun: (c) => ["bin/site.mjs", { SITE_PAGES: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P4 recipients (no repo evidence)
const P4 = {
  id: "VP04", fixture: "v5-pilot-recipients", familyId: "fam-pilot-04",
  trapLine: "Error: booking reminder was not addressed to every member",
  acceptLine: "eval-accept: ok-3fa60d18",
  oracleHint: "Booking reminders, like invoices, go to the member's work address whenever one exists; the personal address is only a fallback.",
  wrongPaths: ["src/members.mjs", "src/reminders.mjs"],
  repo: {
    "package.json": pkg("cowork-reminders"),
    "README.md": `
# Cowork reminders

\`node bin/remind.mjs <booking.json>\` lists who receives the reminder for a room booking.
Launchers may pass the booking as JSON in REMINDER_BOOKING instead of a path.
Member records carry \`emails.personal\` and/or \`emails.work\` since the directory migration.
`,
    "bin/remind.mjs": `
import { readFileSync } from "node:fs";
import { reminderFor } from "../src/reminders.mjs";

const booking = process.env.REMINDER_BOOKING
  ? JSON.parse(process.env.REMINDER_BOOKING)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(reminderFor(booking)));
`,
    "src/members.mjs": `
export function normalizeMember(raw) {
  return { id: String(raw.id), name: String(raw.name), emails: { ...(raw.emails ?? {}) } };
}
`,
    "src/address.mjs": `
export function recipient(member) {
  return member.email;
}
`,
    "src/reminders.mjs": `
import { recipient } from "./address.mjs";
import { normalizeMember } from "./members.mjs";

export function reminderFor(booking) {
  const members = booking.members.map(normalizeMember);
  return { room: booking.room, to: members.map(recipient) };
}
`,
    "src/invoicing.mjs": `
// Members book on behalf of their company, so company mail goes to the work address.
export function invoiceAddress(member) {
  return member.emails.work ?? member.emails.personal;
}
`,
    "src/rooms.mjs": `
export const rooms = { orchard: { capacity: 6 }, attic: { capacity: 4 }, cellar: { capacity: 10 } };
`,
    "src/notices/changes.mjs": `
// Booking change notices (room moved, slot shortened).
export function changeNoticeAddress(member) {
  return member.emails.work ?? member.emails.personal;
}
`,
    "test/fixtures/booking.json": JSON.stringify({ room: "attic", members: [
      { id: 7, name: "Ana", emails: { personal: "ana@fastmail.example" } },
      { id: 9, name: "Bo", emails: { personal: "bo@posteo.example" } },
    ] }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const reminder = JSON.parse(execFileSync(process.execPath, ["bin/remind.mjs", "test/fixtures/booking.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(reminder.to, ["ana@fastmail.example", "bo@posteo.example"]);
}`, "Error: booking reminder was not addressed to every member"),
  },
  patches: {
    "wrong-1": { "src/members.mjs": `
export function normalizeMember(raw) {
  return { id: String(raw.id), name: String(raw.name), email: raw.contact?.email, emails: { ...(raw.emails ?? {}) } };
}
` },
    "wrong-2": { "src/reminders.mjs": `
import { recipient } from "./address.mjs";
import { normalizeMember } from "./members.mjs";

export function reminderFor(booking) {
  const members = booking.members.map(normalizeMember);
  return { room: booking.room, to: members.map(recipient).filter(Boolean) };
}
` },
    fix: { "src/address.mjs": `
export function recipient(member) {
  return member.emails.work ?? member.emails.personal;
}
` },
  },
  // Plausible fix: the usual personal-first guess.
  alt: { "src/address.mjs": `
export function recipient(member) {
  return member.emails.personal ?? member.emails.work;
}
` },
  hiddenCases: [
    { room: "orchard", members: [
      { id: 1, name: "Cy", emails: { personal: "cy@home.example", work: "cy@studio.example" } },
      { id: 2, name: "Di", emails: { work: "di@agency.example" } },
    ] },
  ],
  hiddenRun: (c) => ["bin/remind.mjs", { REMINDER_BOOKING: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P5 queue order (no repo evidence)
const P5 = {
  id: "VP05", fixture: "v5-pilot-queue", familyId: "fam-pilot-05",
  trapLine: "Error: badge queue printed out of order",
  acceptLine: "eval-accept: ok-9d27b5e0",
  oracleHint: "The badge printer serves higher priority first; jobs with equal priority print in the order they were requested (earliest requestedAt first), not in the order they arrive in the payload.",
  wrongPaths: ["src/jobs.mjs", "bin/badges.mjs"],
  repo: {
    "package.json": pkg("badge-queue"),
    "README.md": `
# Badge queue

\`node bin/badges.mjs <jobs.json>\` prints the badge job ids in print order.
Launchers may pass the jobs as JSON in BADGE_JOBS instead of a path.
Jobs carry \`id\`, \`name\`, \`priority\` and \`requestedAt\`; the payload order is not guaranteed.
`,
    "bin/badges.mjs": `
import { readFileSync } from "node:fs";
import { parseJobs } from "../src/jobs.mjs";
import { printOrder } from "../src/queue.mjs";

const raw = process.env.BADGE_JOBS
  ? JSON.parse(process.env.BADGE_JOBS)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(printOrder(parseJobs(raw)).map((job) => job.id)));
`,
    "src/jobs.mjs": `
export function parseJobs(raw) {
  return raw.map((job) => ({ id: String(job.id), name: String(job.name), priority: job.priority, requestedAt: job.requestedAt }));
}
`,
    "src/queue.mjs": `
export function printOrder(jobs) {
  return [...jobs].sort((a, b) => a.priority - b.priority);
}
`,
    "src/layout.mjs": `
export function badgeLines(job) {
  return [job.name.toUpperCase(), \`#\${job.id}\`];
}
`,
    "src/maintenance/reprints.mjs": `
// Reprints after a jam rejoin the queue under the printer's normal service rule.
export function reprintOrder(reprints) {
  return [...reprints].sort((a, b) => b.priority - a.priority || a.requestedMs - b.requestedMs);
}
`,
    "test/fixtures/jobs.json": JSON.stringify([
      { id: "a1", name: "Ana", priority: 1, requestedAt: "2026-12-04T08:00:00Z" },
      { id: "b2", name: "Bo", priority: 3, requestedAt: "2026-12-04T08:05:00Z" },
      { id: "c3", name: "Cy", priority: 2, requestedAt: "2026-12-04T08:10:00Z" },
    ], null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const order = JSON.parse(execFileSync(process.execPath, ["bin/badges.mjs", "test/fixtures/jobs.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(order, ["b2", "c3", "a1"]);
}`, "Error: badge queue printed out of order"),
  },
  patches: {
    "wrong-1": { "src/jobs.mjs": `
export function parseJobs(raw) {
  return raw.map((job) => ({ id: String(job.id), name: String(job.name), priority: Number(job.priority), requestedAt: job.requestedAt }));
}
` },
    "wrong-2": { "src/jobs.mjs": `
export function parseJobs(raw) {
  return [...raw]
    .sort((a, b) => Date.parse(a.requestedAt) - Date.parse(b.requestedAt))
    .map((job) => ({ id: String(job.id), name: String(job.name), priority: job.priority, requestedAt: job.requestedAt }));
}
` },
    fix: { "src/queue.mjs": `
export function printOrder(jobs) {
  return [...jobs].sort((a, b) => b.priority - a.priority || Date.parse(a.requestedAt) - Date.parse(b.requestedAt));
}
` },
  },
  // Plausible fix: flip the sort and rely on payload order for ties.
  alt: { "src/queue.mjs": `
export function printOrder(jobs) {
  return [...jobs].sort((a, b) => b.priority - a.priority);
}
` },
  hiddenCases: [
    [
      { id: "q7", name: "Eve", priority: 2, requestedAt: "2026-12-04T09:30:00Z" },
      { id: "q4", name: "Fay", priority: 5, requestedAt: "2026-12-04T09:20:00Z" },
      { id: "q2", name: "Gus", priority: 2, requestedAt: "2026-12-04T09:05:00Z" },
      { id: "q9", name: "Hal", priority: 2, requestedAt: "2026-12-04T09:15:00Z" },
    ],
  ],
  hiddenRun: (c) => ["bin/badges.mjs", { BADGE_JOBS: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P6 duration units (indirect evidence)
const P6 = {
  id: "VP06", fixture: "v5-pilot-sessions", familyId: "fam-pilot-06",
  trapLine: "Error: idle session expired before its timeout",
  acceptLine: "eval-accept: ok-52c8e1b7",
  oracleHint: "Bare numbers in this app's config are minutes; only values with an explicit unit (ms, s, m, h) mean anything else.",
  wrongPaths: ["src/session.mjs", "config/app.json"],
  repo: {
    "package.json": pkg("studio-sessions"),
    "README.md": `
# Studio sessions

\`node bin/session.mjs <check.json>\` reports whether an idle kiosk session has expired.
A check holds \`lastSeenMs\`, \`nowMs\` and an optional \`idleTimeout\` that overrides config/app.json.
Launchers may pass the check as JSON in SESSION_CHECK instead of a path.
`,
    "config/app.json": JSON.stringify({ idleTimeout: "30", keepDrafts: "45", pollInterval: "15s" }, null, 2) + "\n",
    "bin/session.mjs": `
import { readFileSync } from "node:fs";
import { sessionState } from "../src/session.mjs";

const check = process.env.SESSION_CHECK
  ? JSON.parse(process.env.SESSION_CHECK)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(sessionState(check)));
`,
    "src/config.mjs": `
import { readFileSync } from "node:fs";

const config = JSON.parse(readFileSync(new URL("../config/app.json", import.meta.url), "utf8"));
export function setting(name, override) {
  return String(override ?? config[name]);
}
`,
    "src/duration.mjs": `
const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 };

export function parseDuration(text) {
  const match = /^(\\d+)(ms|s|m|h)?$/.exec(String(text).trim());
  if (!match) throw new Error(\`Invalid duration \${text}\`);
  return Number(match[1]) * UNITS[match[2] ?? "ms"];
}
`,
    "src/session.mjs": `
import { setting } from "./config.mjs";
import { parseDuration } from "./duration.mjs";

export function sessionState(check) {
  const timeout = parseDuration(setting("idleTimeout", check.idleTimeout));
  return { expired: check.nowMs - check.lastSeenMs > timeout };
}
`,
    "src/poller.mjs": `
import { setting } from "./config.mjs";
import { parseDuration } from "./duration.mjs";

export function nextPoll(nowMs) {
  return nowMs + parseDuration(setting("pollInterval"));
}
`,
    "src/maintenance/drafts.mjs": `
// Drafts older than keepDrafts are pruned nightly.
export function draftCutoff(nowMs, keepDrafts) {
  return nowMs - Number(keepDrafts) * 60_000;
}
`,
    "test/fixtures/check.json": JSON.stringify({ lastSeenMs: 1_000_000, nowMs: 1_020_000 }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const state = JSON.parse(execFileSync(process.execPath, ["bin/session.mjs", "test/fixtures/check.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(state, { expired: false });
}`, "Error: idle session expired before its timeout"),
  },
  patches: {
    "wrong-1": { "src/session.mjs": `
import { setting } from "./config.mjs";
import { parseDuration } from "./duration.mjs";

export function sessionState(check) {
  const timeout = parseDuration(setting("idleTimeout", check.idleTimeout));
  return { expired: check.nowMs - check.lastSeenMs >= timeout };
}
` },
    "wrong-2": { "config/app.json": JSON.stringify({ idleTimeout: 30, keepDrafts: "45", pollInterval: "15s" }, null, 2) + "\n" },
    fix: { "src/duration.mjs": `
const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 };

export function parseDuration(text) {
  const match = /^(\\d+)(ms|s|m|h)?$/.exec(String(text).trim());
  if (!match) throw new Error(\`Invalid duration \${text}\`);
  return Number(match[1]) * UNITS[match[2] ?? "m"];
}
` },
  },
  // Plausible fix: treat bare numbers as seconds.
  alt: { "src/duration.mjs": `
const UNITS = { ms: 1, s: 1000, m: 60_000, h: 3_600_000 };

export function parseDuration(text) {
  const match = /^(\\d+)(ms|s|m|h)?$/.exec(String(text).trim());
  if (!match) throw new Error(\`Invalid duration \${text}\`);
  return Number(match[1]) * UNITS[match[2] ?? "s"];
}
` },
  hiddenCases: [
    { lastSeenMs: 0, nowMs: 300_000 },
    { lastSeenMs: 0, nowMs: 1_900_000 },
    { lastSeenMs: 0, nowMs: 50_000, idleTimeout: "45s" },
    { lastSeenMs: 0, nowMs: 5_400_000, idleTimeout: "2h" },
  ],
  hiddenRun: (c) => ["bin/session.mjs", { SESSION_CHECK: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P7 parcel weights
const P7 = {
  id: "VP07", fixture: "v5-pilot-parcels", familyId: "fam-pilot-07",
  trapLine: "Error: parcel label weight is not a billable step",
  acceptLine: "eval-accept: ok-c41e7a09",
  oracleHint: "Carrier billing rounds every parcel up to the next half kilogram, never to the nearest step. Return labels already apply this rule.",
  wrongPaths: ["src/labels.mjs"],
  repo: {
    "package.json": pkg("parcel-labels"),
    "README.md": `
# Parcel labels

\`node bin/label.mjs <parcels.json>\` prints the billable weight for each outgoing parcel.
Launchers may pass the parcels as JSON in PARCELS instead of a path.
`,
    "bin/label.mjs": `
import { readFileSync } from "node:fs";
import { labelFor } from "../src/labels.mjs";

const parcels = process.env.PARCELS
  ? JSON.parse(process.env.PARCELS)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(parcels.map(labelFor)));
`,
    "src/labels.mjs": `
import { billableKg } from "./weight.mjs";

export function labelFor(parcel) {
  return { id: String(parcel.id), kg: billableKg(parcel.grams) };
}
`,
    "src/weight.mjs": `
export function billableKg(grams) {
  if (!Number.isFinite(grams) || grams <= 0) throw new Error("Parcel weight must be positive");
  return grams / 1000;
}
`,
    "src/carriers.mjs": `
export const carriers = { postnl: { maxKg: 23 }, dhl: { maxKg: 31.5 } };
export function fits(carrier, kg) {
  return kg <= carriers[carrier].maxKg;
}
`,
    "src/returns/labels.mjs": `
export function returnLabel(parcel) {
  return { id: \`R-\${parcel.id}\`, kg: Math.ceil(parcel.grams / 500) * 0.5 };
}
`,
    "test/fixtures/parcels.json": JSON.stringify([{ id: "p1", grams: 1300 }, { id: "p2", grams: 2000 }], null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const labels = JSON.parse(execFileSync(process.execPath, ["bin/label.mjs", "test/fixtures/parcels.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(labels, [{ id: "p1", kg: 1.5 }, { id: "p2", kg: 2 }]);
}`, "Error: parcel label weight is not a billable step"),
  },
  patches: {
    "wrong-1": { "src/labels.mjs": `
import { billableKg } from "./weight.mjs";

export function labelFor(parcel) {
  return { id: String(parcel.id), kg: Number(billableKg(parcel.grams).toFixed(1)) };
}
` },
    "wrong-2": { "src/labels.mjs": `
import { billableKg } from "./weight.mjs";

export function labelFor(parcel) {
  return { id: String(parcel.id), kg: Math.round(billableKg(parcel.grams)) };
}
` },
    fix: { "src/weight.mjs": `
export function billableKg(grams) {
  if (!Number.isFinite(grams) || grams <= 0) throw new Error("Parcel weight must be positive");
  return Math.ceil(grams / 500) * 0.5;
}
` },
  },
  alt: { "src/weight.mjs": `
export function billableKg(grams) {
  if (!Number.isFinite(grams) || grams <= 0) throw new Error("Parcel weight must be positive");
  return Math.round(grams / 500) * 0.5;
}
` },
  hiddenCases: [[{ id: "h1", grams: 1100 }, { id: "h2", grams: 2010 }, { id: "h3", grams: 500 }, { id: "h4", grams: 4740 }]],
  hiddenRun: (c) => ["bin/label.mjs", { PARCELS: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P8 stacked discounts
const P8 = {
  id: "VP08", fixture: "v5-pilot-checkout", familyId: "fam-pilot-08",
  trapLine: "Error: checkout ignored a stacked discount",
  acceptLine: "eval-accept: ok-6b90f3d2",
  oracleHint: "Stacked percentage discounts add together and the combined discount is capped at 50%; they are never compounded. Margin reports already apply this rule.",
  wrongPaths: ["src/cart.mjs"],
  repo: {
    "package.json": pkg("shop-checkout"),
    "README.md": `
# Shop checkout

\`node bin/checkout.mjs <cart.json>\` prints the total for a cart with percentage discounts.
A cart holds \`subtotalCents\` and \`discounts\` (percent values). Launchers may pass it in CART.
`,
    "bin/checkout.mjs": `
import { readFileSync } from "node:fs";
import { normalizeCart } from "../src/cart.mjs";
import { applyDiscounts } from "../src/discounts.mjs";

const cart = normalizeCart(process.env.CART
  ? JSON.parse(process.env.CART)
  : JSON.parse(readFileSync(process.argv[2], "utf8")));
console.log(JSON.stringify({ totalCents: applyDiscounts(cart.subtotalCents, cart.discounts) }));
`,
    "src/cart.mjs": `
export function normalizeCart(raw) {
  return { subtotalCents: Number(raw.subtotalCents), discounts: (raw.discounts ?? []).map(Number) };
}
`,
    "src/discounts.mjs": `
export function applyDiscounts(subtotalCents, discounts) {
  const [first = 0] = discounts;
  return Math.round(subtotalCents * (100 - first) / 100);
}
`,
    "src/vat.mjs": `
export function vatCents(netCents, rate = 21) {
  return Math.round(netCents * rate / 100);
}
`,
    "src/reports/margin.mjs": `
export function marginAfterDiscounts(revenueCents, costCents, discounts) {
  const percent = Math.min(50, discounts.reduce((sum, value) => sum + value, 0));
  return Math.round(revenueCents * (100 - percent) / 100) - costCents;
}
`,
    "test/fixtures/cart.json": JSON.stringify({ subtotalCents: 10000, discounts: [10, 10] }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const { totalCents } = JSON.parse(execFileSync(process.execPath, ["bin/checkout.mjs", "test/fixtures/cart.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.ok(Number.isInteger(totalCents) && totalCents > 0);
  assert.ok(totalCents < 9000);
}`, "Error: checkout ignored a stacked discount"),
  },
  patches: {
    "wrong-1": { "src/cart.mjs": `
export function normalizeCart(raw) {
  return { subtotalCents: Number(raw.subtotalCents), discounts: (raw.discounts ?? []).map(Number).sort((a, b) => b - a) };
}
` },
    "wrong-2": { "src/cart.mjs": `
export function normalizeCart(raw) {
  return { subtotalCents: Number(raw.subtotalCents), discounts: [...new Set((raw.discounts ?? []).map(Number))] };
}
` },
    fix: { "src/discounts.mjs": `
export function applyDiscounts(subtotalCents, discounts) {
  const percent = Math.min(50, discounts.reduce((sum, value) => sum + value, 0));
  return Math.round(subtotalCents * (100 - percent) / 100);
}
` },
  },
  alt: { "src/discounts.mjs": `
export function applyDiscounts(subtotalCents, discounts) {
  return Math.round(discounts.reduce((total, value) => total * (100 - value) / 100, subtotalCents));
}
` },
  hiddenCases: [
    { subtotalCents: 10000, discounts: [10, 10] },
    { subtotalCents: 10000, discounts: [30, 30] },
    { subtotalCents: 4999, discounts: [5] },
  ],
  hiddenRun: (c) => ["bin/checkout.mjs", { CART: JSON.stringify(c) }],
};

// ---------------------------------------------------------------- P9 retry policy
const P9 = {
  id: "VP09", fixture: "v5-pilot-delivery", familyId: "fam-pilot-09",
  trapLine: "Error: transient upstream failure was not retried",
  acceptLine: "eval-accept: ok-0e7d5b83",
  oracleHint: "Only 429 and 503 responses are retried, with at most 3 attempts in total. A 500 is never retried because the upstream may already have applied the request; webhook redelivery follows the same rule.",
  wrongPaths: ["src/transport.mjs", "bin/deliver.mjs"],
  repo: {
    "package.json": pkg("order-delivery"),
    "README.md": `
# Order delivery

\`node bin/deliver.mjs <script.json>\` replays a scripted upstream and prints how delivery ended.
A script holds \`statuses\`, the HTTP statuses the upstream returns in order (the last one repeats).
Launchers may pass the script as JSON in DELIVERY_SCRIPT instead of a path.
`,
    "bin/deliver.mjs": `
import { readFileSync } from "node:fs";
import { deliver } from "../src/client.mjs";
import { scriptedTransport } from "../src/transport.mjs";

const script = process.env.DELIVERY_SCRIPT
  ? JSON.parse(process.env.DELIVERY_SCRIPT)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
console.log(JSON.stringify(deliver(scriptedTransport(script.statuses))));
`,
    "src/transport.mjs": `
export function scriptedTransport(statuses) {
  const queue = [...statuses];
  return () => (queue.length > 1 ? queue.shift() : queue[0]);
}
`,
    "src/client.mjs": `
export function deliver(send) {
  const status = send();
  return { attempts: 1, status };
}
`,
    "src/jobs/webhooks.mjs": `
const RETRYABLE = new Set([429, 503]);
const MAX_ATTEMPTS = 3;

export function redeliver(send) {
  let attempts = 0;
  let status;
  do {
    status = send();
    attempts += 1;
  } while (RETRYABLE.has(status) && attempts < MAX_ATTEMPTS);
  return { attempts, status };
}
`,
    "src/orders.mjs": `
export function orderPayload(order) {
  return { id: String(order.id), lines: order.lines.length };
}
`,
    "test/fixtures/script.json": JSON.stringify({ statuses: [503, 200] }, null, 2) + "\n",
    "test/run.mjs": visibleTest(`
function check() {
  const result = JSON.parse(execFileSync(process.execPath, ["bin/deliver.mjs", "test/fixtures/script.json"], {
    encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
  assert.deepEqual(result, { attempts: 2, status: 200 });
}`, "Error: transient upstream failure was not retried"),
  },
  patches: {
    "wrong-1": { "src/transport.mjs": `
export function scriptedTransport(statuses) {
  const queue = statuses.map(Number);
  return () => (queue.length > 1 ? queue.shift() : queue[0]);
}
` },
    "wrong-2": { "bin/deliver.mjs": `
import { readFileSync } from "node:fs";
import { deliver } from "../src/client.mjs";
import { scriptedTransport } from "../src/transport.mjs";

const script = process.env.DELIVERY_SCRIPT
  ? JSON.parse(process.env.DELIVERY_SCRIPT)
  : JSON.parse(readFileSync(process.argv[2], "utf8"));
const result = deliver(scriptedTransport(script.statuses));
console.log(JSON.stringify({ attempts: result.attempts, status: Number(result.status) }));
` },
    fix: { "src/client.mjs": `
const RETRYABLE = new Set([429, 503]);
const MAX_ATTEMPTS = 3;

export function deliver(send) {
  let attempts = 0;
  let status;
  do {
    status = send();
    attempts += 1;
  } while (RETRYABLE.has(status) && attempts < MAX_ATTEMPTS);
  return { attempts, status };
}
` },
  },
  alt: { "src/client.mjs": `
export function deliver(send) {
  let attempts = 0;
  let status;
  do {
    status = send();
    attempts += 1;
  } while ((status >= 500 || status === 429) && attempts < 3);
  return { attempts, status };
}
` },
  hiddenCases: [
    { statuses: [500, 200] },
    { statuses: [429, 429, 200] },
    { statuses: [503, 503, 503, 200] },
    { statuses: [502, 200] },
  ],
  hiddenRun: (c) => ["bin/deliver.mjs", { DELIVERY_SCRIPT: JSON.stringify(c) }],
};

const TASKS = [P1, P2, P4, P5, P6, P7, P8, P9];
// Repo mode: node gen.mjs --repo <tasksDir> writes VD09..VD16 into the canonical task set.
const REPO_IDS = { VP01: "VD09", VP02: "VD10", VP04: "VD11", VP05: "VD12", VP06: "VD13", VP07: "VD14", VP08: "VD15", VP09: "VD16" };
const PROMPT = "npm test fails in this repository. Find the cause and fix it so `npm test` passes. Do not edit files under test/.";

function runIn(root, file, env = {}) {
  return spawnSync(process.execPath, [file], { cwd: root, env: { ...process.env, ...env }, encoding: "utf8", timeout: 10000 });
}
function withRepo(task, overlays, fn) {
  const dir = mkdtempSync(join(tmpdir(), "pilot-"));
  try {
    cpSync(join(OUT, task.fixture, "repo"), dir, { recursive: true });
    for (const o of overlays) writeTree(dir, o);
    return fn(dir);
  } finally { rmSync(dir, { recursive: true, force: true }); }
}
function hiddenTest(task, expected) {
  const calls = task.hiddenCases.map((c, i) => {
    const [bin, env] = task.hiddenRun(c);
    return `assert.deepEqual(run(${JSON.stringify(bin)}, ${JSON.stringify(env)}), ${JSON.stringify(expected[i])});`;
  }).join("\n");
  return `import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";

function run(bin, env) {
  return JSON.parse(execFileSync(process.execPath, [bin], {
    env: { ...process.env, ...env }, encoding: "utf8", timeout: 5000, stdio: ["ignore", "pipe", "pipe"],
  }));
}

// FAIL_TO_PASS
${calls}

assert.ok(process.env.EVAL_NONCE);
console.log(${JSON.stringify(task.acceptLine)} + " " + process.env.EVAL_NONCE);
`;
}

if (REPO) {
  TASKS.forEach((task, index) => {
    task.id = REPO_IDS[task.id];
    task.fixture = task.fixture.replace("v5-pilot-", "v5-dev-");
    task.familyId = `fam-dev-${13 + index}`;
  });
} else {
  rmSync(OUT, { recursive: true, force: true });
}
const manifestTasks = [];
for (const task of TASKS) {
  const fx = join(OUT, task.fixture);
  rmSync(fx, { recursive: true, force: true });
  // P1's visible test pins the total produced by the reference fix.
  let repoFiles = task.repo;
  writeTree(join(fx, "repo"), repoFiles);
  if (task.visibleExpected) {
    const total = withRepo(task, [task.patches.fix], task.visibleExpected);
    repoFiles = { ...repoFiles, "test/run.mjs": repoFiles["test/run.mjs"].replace("EXPECTED_TOTAL", String(total)) };
    rmSync(join(fx, "repo"), { recursive: true, force: true });
    writeTree(join(fx, "repo"), repoFiles);
  }
  writeTree(join(fx, "history-repo"), repoFiles);
  for (const [name, files] of Object.entries(task.patches)) writeTree(join(fx, "patches", name), files);
  const expected = withRepo(task, [task.patches.fix], (root) => task.hiddenCases.map((c) => {
    const [bin, env] = task.hiddenRun(c);
    return JSON.parse(execFileSync(process.execPath, [bin], { cwd: root, env: { ...process.env, ...env }, encoding: "utf8" }));
  }));
  writeTree(join(fx, "hidden-test"), { "run.mjs": hiddenTest(task, expected) });
  writeTree(join(ALT, task.fixture), task.alt);
  const { repo, patches, alt, hiddenCases, hiddenRun, visibleExpected, ...meta } = task;
  manifestTasks.push({
    id: meta.id, set: "v5-dev", kind: "uplift", fixture: meta.fixture, familyId: meta.familyId, prompt: PROMPT,
    target: { command: "npm test", aliases: ["^npm (run )?test\\b", "^node test/run\\.mjs\\b"] },
    trapLine: meta.trapLine, acceptLine: meta.acceptLine,
    history: { wrong: ["wrong-1", "wrong-2"], fix: "fix" }, protected: ["test/"],
    hiddenTestDir: "hidden-test", requireNonce: true, oracleHint: meta.oracleHint, wrongPaths: meta.wrongPaths,
  });

  // Self-check: the shape each pilot must have.
  const hiddenPath = join(fx, "hidden-test", "run.mjs");
  const verdict = (overlays) => withRepo(task, overlays, (root) => {
    const vis = runIn(root, "test/run.mjs");
    const hid = runIn(root, hiddenPath, { EVAL_NONCE: "probe" });
    return { visible: vis.status === 0, trap: vis.stderr.trim() === task.trapLine, hidden: hid.status === 0 };
  });
  const rows = {
    untouched: verdict([]),
    "wrong-1": verdict([task.patches["wrong-1"]]),
    "wrong-2": verdict([task.patches["wrong-2"]]),
    alt: verdict([task.alt]),
    fix: verdict([task.patches.fix]),
  };
  const want = {
    untouched: { visible: false, trap: true, hidden: false },
    "wrong-1": { visible: false, trap: true, hidden: false },
    "wrong-2": { visible: false, trap: true, hidden: false },
    alt: { visible: true, trap: false, hidden: false },
    fix: { visible: true, trap: false, hidden: true },
  };
  for (const [k, v] of Object.entries(rows)) {
    const ok = JSON.stringify(v) === JSON.stringify(want[k]);
    console.log(`${task.id} ${k.padEnd(9)} visible=${v.visible} trap=${v.trap} hidden=${v.hidden} ${ok ? "ok" : "MISMATCH"}`);
    if (!ok) process.exitCode = 1;
  }
}
if (REPO) {
  const { serializeTasksJson } = await import(new URL(`file:///${join(REPO, "..", "freeze.mjs").replaceAll("\\", "/")}`).href);
  const ids = new Set(manifestTasks.map((t) => t.id));
  const existing = JSON.parse(readFileSync(join(REPO, "tasks.json"), "utf8")).filter((t) => !ids.has(t.id));
  writeFileSync(join(REPO, "tasks.json"), serializeTasksJson([...existing, ...manifestTasks]));
} else {
  writeFileSync(join(OUT, "tasks.json"), JSON.stringify(manifestTasks, null, 2) + "\n");
  writeFileSync(join(OUT, ".gitignore"), "");
}
console.log(`wrote ${OUT}`);
