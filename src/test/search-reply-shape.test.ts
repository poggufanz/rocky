import test, {type TestContext} from "node:test";
import assert from "node:assert/strict";
import {mkdirSync, mkdtempSync, realpathSync, rmSync, writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {recordRationale} from "../core/memory.js";
import {computeFileAnchor} from "../core/anchor-status.js";
import {createMemoryQueries} from "../core/memory-query.js";
import {createToolRegistry} from "../mcp/tools.js";
import {disabledRecallWithAi} from "../ai/port.js";

function fixture(t:TestContext) {
  const prior = process.cwd(), env = process.env;
  const root = realpathSync.native(mkdtempSync(join(tmpdir(), "segment-evidence-")));
  mkdirSync(join(root, ".git"));
  process.chdir(root);
  process.env = {...env, ROCKY_HOME:join(root, "store")};
  mkdirSync(process.env.ROCKY_HOME!);
  t.after(() => { process.env = env; process.chdir(prior); rmSync(root, {recursive:true, force:true}); });
  return root;
}

test("sanitized durable replies omit empty truncation metadata and preserve facts, scores and stale filtering",async t => {
  const cwd = fixture(t), path = "billing.ts";
  const src = "export function validateInvoice(amount:number) { return amount > 0 }";
  writeFileSync(path,src);
  const reason = recordRationale({cwd,source:"propose",agent:"codex",rationale_fidelity:"raw",files:[path],
    anchors:[computeFileAnchor(cwd,path)!],text:"validateInvoice requires a positive quantity before posting a receipt."});
  const tools = createToolRegistry({memory:createMemoryQueries(),exposure:"sanitized",recallWithAi:disabledRecallWithAi,writeToolsEnabled:false});
  const search = async () => (await tools.call("search_knowledge",{query:"validateInvoice"},new AbortController().signal)).structuredContent;
  const result = await search();
  const [hit] = result.items as Record<string,unknown>[];
  assert.equal(hit.id,reason.id);
  assert.equal(hit.anchorStatus,"fresh");
  assert.equal(hit.snippet,reason.excerpt+" — "+path);
  assert.ok(hit.attribution && Number.isFinite(hit.score));
  assert.equal(result.memoryCoverageIncomplete,false);
  assert.equal(result.truncated,false);
  assert.equal("truncatedFields" in hit,false);
  writeFileSync(path,src.replace(">","<"));
  assert.deepEqual((await search()).items,[]);
});
