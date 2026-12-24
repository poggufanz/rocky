import test,{type TestContext} from "node:test";
import assert from "node:assert/strict";
import {mkdirSync,mkdtempSync,renameSync,rmSync,symlinkSync,writeFileSync} from "node:fs";
import {join} from "node:path";
import {tmpdir} from "node:os";
import {computeFileAnchor} from "../core/anchor-status.js";
import {searchKnowledgeWithStanding} from "../core/memory-query.js";
import type {RationaleRecord} from "../core/memory-read.js";

function fixture(t:TestContext,ext="ts") {
  const cwd=mkdtempSync(join(tmpdir(),"lex-"));
  mkdirSync(join(cwd,".git"));
  const old=process.cwd(),env=process.env;
  // Windows cannot remove the working directory, so leave it first.
  t.after(()=>{process.chdir(old);process.env=env;rmSync(cwd,{recursive:true,force:true});});
  const path="queue."+ext, target=join(cwd,path), caller=join(cwd,"client."+ext);
  const statement=ext==="rs"?"pub fn checkQueueBacklog(n: i32) -> bool { n < 93 }":ext==="py"?
    "def checkQueueBacklog(n):\n    return n < 93":"export function checkQueueBacklog(n) { return n < 93 }";
  writeFileSync(target,statement);
  const record:RationaleRecord={kind:"rationale",source:"propose",cwd,agent:"codex",v:1,rationale_fidelity:"raw",id:"queue",
    ts:Date.now(),files:[path],anchors:[computeFileAnchor(cwd,path)!],excerpt:"checkQueueBacklog leaves space for recovery tasks."};
  const find=(query:string)=>searchKnowledgeWithStanding([record],{cwd,query,limit:3}).hits;
  return {cwd,target,caller,statement,record,find};
}
for(const ext of ["ts","js","rs","py"]) test(ext+" caller lookup needs a bound use and a real call in its body",t=>{
  const {caller,find}=fixture(t,ext);
  const src=ext==="rs"?"use crate::queue::checkQueueBacklog;\npub fn onboardWorkers(n: i32)->bool { checkQueueBacklog(n) }":
    ext==="py"?"from queue import checkQueueBacklog\ndef onboardWorkers(n):\n    return checkQueueBacklog(n)":
    "import { checkQueueBacklog } from './queue.js';\nexport function onboardWorkers(n) { return checkQueueBacklog(n) }";
  writeFileSync(caller,src);
  assert.equal(find("onboardWorkers")[0]?.id,"queue");
  writeFileSync(caller,src.replace("checkQueueBacklog(n)","unbound(n)"));
  assert.equal(find("onboardWorkers").length,0);
  assert.equal(find("pterodactyl").length,0);
});
test("character overlap tolerates an identifier typo, but a changed predicate is suppressed",t=>{
  const {target,statement,find}=fixture(t);
  assert.equal(find("checkQueuBacklog")[0]?.id,"queue");
  writeFileSync(target,statement.replace("<",">="));
  assert.equal(find("checkQueueBacklog").length,0);
});
test("a move needs a unique exact digest and symlinks are not candidates",t=>{
  const {cwd,target,statement,find}=fixture(t);
  renameSync(target,join(cwd,"next.ts"));
  assert.equal(find("checkQueueBacklog")[0]?.standingPath,"next.ts");
  writeFileSync(join(cwd,"also.ts"),statement);
  assert.equal(find("checkQueueBacklog").length,0);
  rmSync(join(cwd,"next.ts"));
  renameSync(join(cwd,"also.ts"),join(cwd,"archive.txt"));
  symlinkSync("archive.txt",join(cwd,"link.ts"));
  assert.equal(find("checkQueueBacklog").length,0);
});
test("a rename requires a reversible identifier-only change, stays advisory",t=>{
  const {target,statement,find}=fixture(t);
  const renamed=statement.replace("checkQueueBacklog","checkQueueCapacity");
  writeFileSync(target,renamed);
  assert.equal(find("checkQueueCapacity")[0]?.anchorStatus,"drifted");
  writeFileSync(target,renamed.replace("93","120"));
  assert.equal(find("checkQueueCapacity").length,0);
});

test("complete search replies keep one coverage witness and fit a compact wire budget",async t=>{
  const {cwd,record}=fixture(t);
  process.chdir(cwd);
  process.env={...process.env,ROCKY_HOME:cwd};
  writeFileSync(join(cwd,"memory.jsonl"),JSON.stringify({...record,id:"a84f4fdc-2de4-477c-b4b2-b32a49154827"})+"\n");
  const {createToolRegistry}=await import("../mcp/tools.js");
  const {createMemoryQueries}=await import("../core/memory-query.js");
  const {disabledRecallWithAi}=await import("../ai/port.js");
  const tools=createToolRegistry({memory:createMemoryQueries(),exposure:"sanitized",recallWithAi:disabledRecallWithAi,writeToolsEnabled:false});
  const reply=await tools.call("search_knowledge",{query:"checkQueueBacklog"},new AbortController().signal);
  assert.equal((reply.structuredContent.items as unknown[]).length,1);
  assert.equal((reply.structuredContent.memoryCoverage as {complete:boolean}).complete,true);
  assert.ok(Buffer.byteLength(JSON.stringify(reply))<=1536);
});
