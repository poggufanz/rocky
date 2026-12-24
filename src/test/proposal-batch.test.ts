import {disabledRecallWithAi} from "../ai/port.js";
import test,{type TestContext} from "node:test";
import assert from "node:assert/strict";
import {existsSync,mkdtempSync,mkdirSync,readFileSync,realpathSync,rmSync,writeFileSync} from "node:fs";
import {tmpdir} from "node:os";
import {join} from "node:path";
import {fileURLToPath} from "node:url";
import {spawn} from "node:child_process";
import {createInterface} from "node:readline";
import {explainContentHash} from "../core/memory.js";
import {proposeRuleHook} from "../commands/propose-rule.js";
import {createToolRegistry} from "../mcp/tools.js";
import {createMemoryQueries} from "../core/memory-query.js";
import {createProposeRuleBroker} from "../mcp/expectation-broker.js";

const entry=fileURLToPath(new URL("../../dist/index.js",import.meta.url));
function fixture(t:TestContext) {
  const cwd=realpathSync.native(mkdtempSync(join(tmpdir(),"proposal-"))), home=join(cwd,"store");
  mkdirSync(join(cwd,".git"));
  t.after(()=>rmSync(cwd,{recursive:true,force:true}));
  const env={...process.env,ROCKY_HOME:home,ROCKY_MCP_WRITE:"1",ROCKY_PROPOSE_RULE:"1",ROCKY_MCP_WIRE_STRUCTURED_CONTENT:"1"};
  const rule=(name:string)=>{
    const path=name+".js",text="export function "+name+"(units) { return units % 3 === 0 }";
    writeFileSync(join(cwd,path),"// extra context\n\n"+text+"\n");
    return {claim:name+" checks bundle sizes before scheduling deliveries.",files:[path],quotes:[{path,text,digest:explainContentHash(text),lineStart:1}]};
  };
  const submit=(payload:unknown)=>JSON.parse(proposeRuleHook(Buffer.from(JSON.stringify(payload)),{cwd,env,now:Date.now()}));
  const memory=join(home,"memory.jsonl");
  const rows=()=>existsSync(memory)?readFileSync(memory,"utf8").trim().split("\n").map(x=>JSON.parse(x)):[];
  return {cwd,env,home,rule,submit,rows};
}
test("a bad digest or ambiguous span is rejected while mixed batches evaluate per item",t=>{
  const {cwd,rule,submit,rows}=fixture(t);
  const a=rule("readyForPickup"),b=rule("batchOrders"),q=b.quotes[0]!;
  assert.equal(submit({...b,quotes:[{...q,digest:"0".repeat(32)}]}).recorded,false);
  const mixed=submit({rules:[a,{...b,files:["../invalid.js"]}]});
  assert.equal(Array.isArray(mixed.results),true);
  assert.equal(mixed.results.length,2);
  assert.equal(mixed.results[0].index,0);
  assert.equal(mixed.results[0].recorded,true);
  assert.equal(mixed.results[1].index,1);
  assert.equal(mixed.results[1].recorded,false);
  assert.equal(mixed.results[1].reason,"invalid_files");
  writeFileSync(join(cwd,q.path),q.text+"\n"+q.text);
  const repeated=submit(b);
  assert.equal(repeated.recorded,false);
  assert.match(repeated.detail,/more than once/);
  assert.equal(rows().length,1);
  assert.equal(rows()[0].id,mixed.results[0].id);
});
test("the advertised schema has no top-level union and lists both call shapes",()=>{
  const tools=createToolRegistry({memory:createMemoryQueries(),recallWithAi:disabledRecallWithAi,exposure:"sanitized",writeToolsEnabled:true,proposeRuleEnabled:true,
    proposeRuleBroker:createProposeRuleBroker({execPath:process.execPath,entry,cwd:process.cwd(),env:process.env,timeoutMs:10000})});
  const input=tools.list().find(x=>x.name==="propose_rule")!.inputSchema as Record<string,unknown>;
  for(const key of ["oneOf","anyOf","allOf"])assert.equal(key in input,false);
  assert.deepEqual(Object.keys(input.properties as object).sort(),["claim","files","quotes","rules","supersedes"]);
});
test("a batch checks every rule before it writes the first one",t=>{
  const {rule,submit,rows,home}=fixture(t);
  const a=rule("readyForPickup"),b=rule("batchOrders");
  const memory=join(home,"memory.jsonl"),seen:boolean[]=[];
  // The gate reads `claim` when it checks a rule; the store must still be empty then.
  const parse=JSON.parse;
  t.mock.method(JSON,"parse",(text:string,reviver?:Parameters<typeof JSON.parse>[1])=>{
    const value=parse(text,reviver);
    if (value?.rules?.length===2) Object.defineProperty(value.rules[1],"claim",{enumerable:true,get:()=>{
      seen.push(existsSync(memory)&&readFileSync(memory,"utf8").includes("readyForPickup"));return b.claim;}});
    return value;
  });
  assert.equal(submit({rules:[a,b]}).results.every((x:{recorded:boolean})=>x.recorded),true);
  assert.equal(seen.length>0&&!seen.includes(true),true);
  assert.equal(rows().length,2);
});
test("batch reserves actual session budget and reports per-item duplicates without extra rows",async t=>{
  const {cwd,env,rule,rows}=fixture(t);
  const tools=createToolRegistry({memory:createMemoryQueries(),recallWithAi:disabledRecallWithAi,exposure:"sanitized",writeToolsEnabled:true,proposeRuleEnabled:true,
    proposeRuleBroker:createProposeRuleBroker({execPath:process.execPath,entry,cwd,env,timeoutMs:10000})});
  const send=async(rules:unknown[])=>(await tools.call("propose_rule",{rules},new AbortController().signal)).structuredContent;
  const inputs=["firstPack","secondPack","thirdPack"].map(rule);
  const [yes,no]=await Promise.all([send(inputs),send(inputs)]);
  assert.equal((yes.results as unknown[]).length,3);
  assert.equal(no.reason,"rate_limited");
  const dup=await send(inputs.slice(0,2));
  const dupResults=dup.results as Array<{index:number;recorded:boolean;reason:string;existingId?:string}>;
  assert.equal(Array.isArray(dupResults),true);
  assert.equal(dupResults.length,2);
  assert.deepEqual(dupResults.map(r=>[r.index,r.recorded,r.reason]),[[0,false,"duplicate"],[1,false,"duplicate"]]);
  assert.equal(rows().length,3);
  for(const record of rows())assert.equal(record.citations[0].lineStart,3);
});
test("a batch over the session budget says how many places are left",async t=>{
  const {cwd,env,rule,rows}=fixture(t);
  const tools=createToolRegistry({memory:createMemoryQueries(),recallWithAi:disabledRecallWithAi,exposure:"sanitized",writeToolsEnabled:true,proposeRuleEnabled:true,
    proposeRuleBroker:createProposeRuleBroker({execPath:process.execPath,entry,cwd,env,timeoutMs:10000})});
  const send=async(rules:unknown[])=>(await tools.call("propose_rule",{rules},new AbortController().signal)).structuredContent;
  await send(["firstPack","secondPack"].map(rule));
  await send(["thirdPack","fourthPack"].map(rule));
  const over=await send(["fifthPack","sixthPack"].map(rule));
  assert.equal(over.reason,"rate_limited");
  assert.match(String(over.detail),/1 of 5/);
  assert.equal(((await send([rule("fifthPack")])).results as {recorded:boolean}[])[0]!.recorded,true);
  assert.equal(rows().length,5);
});
test("a batch with very long paths is not reported as failed after it was written",async t=>{
  const {cwd,env,rows}=fixture(t);
  const broker=createProposeRuleBroker({execPath:process.execPath,entry,cwd,env,timeoutMs:10000});
  const dir=["d","e"].map(c=>c.repeat(225)).join("/");
  mkdirSync(join(cwd,dir),{recursive:true});
  const names=["firstPack","secondPack","thirdPack"];
  const rules=names.map((name,i)=>{
    const files=[0,1,2].map(n=>`${dir}/file${i}${n}.js`);
    const text="export function "+name+"(units) { return units % 3 === 0 }";
    for(const file of files)writeFileSync(join(cwd,file),text+"\n");
    return {claim:name+" checks bundle sizes before scheduling deliveries.",files,quotes:[{path:files[0]!,text}]};
  });
  const results=await broker.proposeBatch!(rules,new AbortController().signal);
  assert.equal(rows().length,3);
  assert.ok(Array.isArray(results),JSON.stringify(results));
  assert.equal(results.length,3);
});
test("compiled stdio MCP forwards a single batch to the hook and updates the index",{timeout:20000},async t=>{
  const {cwd,env,rule,home,rows}=fixture(t);
  const child=spawn(process.execPath,[entry,"mcp"],{cwd,env,timeout:15_000});
  // Windows cannot remove the working directory of a running process, so stop the server before cleanup.
  const closed=new Promise(resolve=>child.once("close",resolve));
  try {
    const lines=createInterface({input:child.stdout})[Symbol.asyncIterator]();
    const send=(method:string,params:object,id?:number)=>child.stdin.write(JSON.stringify({jsonrpc:"2.0",method,params,id})+"\n");
    send("initialize",{protocolVersion:"2025-11-25",capabilities:{},clientInfo:{name:"lab",version:"1"}},1);
    assert.equal(JSON.parse((await lines.next()).value).id,1);
    send("notifications/initialized",{});
    send("tools/call",{name:"propose_rule",arguments:{rules:["packShipments","combinePallets"].map(rule)}},2);
    const response=JSON.parse((await lines.next()).value);
    assert.deepEqual(response.result.structuredContent.results.map((r:{recorded:boolean})=>r.recorded),[true,true]);
    assert.equal(rows().length,2);
    assert.equal(JSON.parse(readFileSync(join(home,"memory.idx.jsonl"),"utf8").split("\n")[0]!).scanned,2);
  } finally {
    child.kill();
    await closed;
  }
});

test("concurrent processes share the fifteen-rule repository cap", async t=>{
  const {cwd,rule,rows,submit,env}=fixture(t);
  for(let i=0;i<14;i++)assert.equal(submit(rule("schedulePackage"+i)).recorded,true);
  const write=(name:string)=>new Promise<boolean>((resolve,reject)=>{
    const child=spawn(process.execPath,[entry,"hook","propose-rule"],{cwd,env});
    let output="";
    child.stdout.on("data",chunk=>{output+=chunk;});
    child.once("error",reject);
    child.once("close",()=>{try{resolve(JSON.parse(output).recorded);}catch(error){reject(error);}});
    child.stdin.end(JSON.stringify(rule(name)));
  });
  assert.equal((await Promise.all([write("packageReady"),write("packageDelayed")])).filter(Boolean).length,1);
  assert.equal(rows().length,15);
});
