// No database, user report, downloads or Internet access needed. The actual
// generated WASM browser client consumes a deterministic in-memory report.
import http from "node:http";
import { readFile } from "node:fs/promises";
import { spawn } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";
import assert from "node:assert/strict";

const root=path.resolve(process.argv[2] || "target/recovery-web");
const id="00000000-0000-4000-8000-000000000001";
const packets=[{id:17,session_id:1,clock:90,received_ms:0,raw:null},
               {id:18,session_id:1,clock:100,received_ms:1,raw:null},
               {id:20,session_id:1,clock:120,received_ms:2,raw:null}];
const report={version:1,game_id:"dota2",agent_version:"test",id,comment:"Synthetic recovery test",nickname:"Test",
  created_ms:0,summary:{dota_match_id:"42",hero:"weaver",mode:"",result:"",first_seen:0,last_seen:0},
  cursor:{packet_id:18,requested_clock:100},packets,plans:[],teammates:[],chat:null,timeline:{}};
const index={version:1,activity:{route:[],mobility:[],zones:[],zone_history:[],items:[],presence:[],presence_truncated:false},
  deaths:{deaths:[]},graphs:[],recommendations:{entries:[],omitted:0}};
const send=(res,value,status=200)=>{res.writeHead(status,{"Content-Type":"application/json","Cache-Control":"no-store"});res.end(JSON.stringify(value));};
const server=http.createServer(async(req,res)=>{
    const target=new URL(req.url,"http://127.0.0.1");
    const route=target.pathname;
    if(route==="/api/reports") return send(res,[{id,game_id:"dota2",hero:"weaver",comment:"Synthetic recovery test",nickname:"Test",requested_clock:100,status:"ready"}]);
    if(route==="/api/status") return send(res,{endpoint_id:"a".repeat(64)});
    if(route==="/api/ai/defaults") return send(res,{});
    if(route==="/api/reference") return send(res,{});
    if(route===`/api/reports/${id}`) return send(res,report);
    if(route===`/api/reports/${id}/review`) return send(res,index);
    if(route===`/api/reports/${id}/chat`) return send(res,[]);
    const packet=packets.find(p=>route===`/api/reports/${id}/packets/${p.id}`);
    if(packet) return send(res,{...packet,raw:{map:{clock_time:packet.clock,game_time:packet.clock},hero:{name:"npc_dota_hero_weaver",alive:true,level:6,health:600,max_health:900,mana:300,max_mana:400},player:{team_name:"radiant",kills:1,deaths:0,assists:2},items:{},abilities:{}},teammates:[]});
    const names={"/":"index.html","/reports.js":"reports.js","/reports_bg.wasm":"reports_bg.wasm"};
    if(Object.hasOwn(names,route)){
        try {
            const file=await readFile(path.join(root,names[route]));
            const type=route==="/"?"text/html; charset=utf-8":route.endsWith(".js")?"text/javascript":"application/wasm";
            res.writeHead(200,{"Content-Type":type,"Content-Length":file.length}); res.end(file);
        } catch { send(res,{error:"build files missing"},404); }
    } else send(res,{error:"fixture resource absent"},404);
});
await new Promise(resolve=>server.listen(0,"127.0.0.1",resolve));
try {
    const address=`http://127.0.0.1:${server.address().port}/#${id}`;
    const child=spawn(process.execPath,[fileURLToPath(new URL("./browser_smoke.mjs",import.meta.url)),"--url",address,"--packet-id","18","--clock","100","--hero","weaver","--inject-frame-failures","yes"],{stdio:"inherit",windowsHide:true});
    const code=await new Promise((resolve,reject)=>{child.once("exit",resolve);child.once("error",reject);});
    assert.equal(code,0,"Recovery browser smoke failed");
} finally { await new Promise(resolve=>server.close(resolve)); }
