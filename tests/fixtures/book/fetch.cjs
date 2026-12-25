// SPDX-License-Identifier: BSD-3-Clause
const {run,plan}=require("../../../tools/book-fetch");
const assert=require("node:assert/strict");
const {createHash}=require("node:crypto");
const fs=require("node:fs");
const path=require("node:path");
const root=fs.mkdtempSync(path.join(require("node:os").tmpdir(),"book-test-"));
const fixture=fs.readFileSync(path.join(__dirname,"source.json"));
const sha=createHash("sha256").update(fixture).digest("hex");
const s={id:"toy",version:"r1",licence:"LICENSE",licence_sha256:sha,files:{"items.jsonl":sha},
 urls:{LICENSE:"https://example.invalid/r1/LICENSE","items.jsonl":"https://example.invalid/r1/items.jsonl"}};
const registry={hosts:["example.invalid"],sources:[s]};
for(const ids of [[],["unknown"],["toy","toy"]])assert.throws(()=>plan(ids,registry,{}));
assert.throws(()=>plan(["toy"],registry,{toy:"reject"}));
assert.throws(()=>plan(["toy"],{...registry,hosts:[]},{}));
assert.throws(()=>plan(["toy"],{...registry,sources:[{...s,version:null}]},{}));
(async()=>{
 try {
 await assert.rejects(run(["toy"],registry,{},async()=>Buffer.from("wrong"),root),/sha256/);
 await run(["toy"],registry,{},async()=>fixture,root);
 assert.deepEqual(fs.readFileSync(path.join(root,"toy","LICENSE")),fixture);
 assert.equal(JSON.parse(fs.readFileSync(path.join(root,"FETCHED.json")))[0].id,"toy");
 }finally{fs.rmSync(root,{recursive:true})}
})();
