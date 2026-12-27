// A local-only real browser smoke test for the static WASM game demo.
import assert from 'node:assert/strict';
import { spawn, spawnSync } from 'node:child_process';
import { readFile, writeFile, access, mkdtemp, rm } from 'node:fs/promises';
import { createServer } from 'node:http';
import path from 'node:path';
import os from 'node:os';
import { setTimeout as delay } from 'node:timers/promises';
if (typeof WebSocket === 'undefined') {
  const child=spawnSync(process.execPath,['--experimental-websocket',...process.argv.slice(1)],{stdio:'inherit'});
  process.exit(child.status ?? 1);
}
const root=path.resolve(process.argv[2] || 'site-demo/target/public-demo');
const allowed=new Map([['index.html','text/html; charset=utf-8'],['demo.js','text/javascript'],['demo_bg.wasm','application/wasm'],['ready.json','application/json']]);
const server=createServer(async(req,res)=>{
  const file=new URL(req.url,'http://127.0.0.1').pathname.replace(/^\//,'') || 'index.html';
  if (!allowed.has(file)){res.writeHead(404);res.end();return;}
  try {const data=await readFile(path.join(root,file));res.writeHead(200,{'content-type':allowed.get(file),'content-length':data.length,'cache-control':'no-store'});res.end(data);}
  catch {res.writeHead(404);res.end();}
});
await new Promise(resolve=>server.listen(0,'127.0.0.1',resolve));
const base=`http://127.0.0.1:${server.address().port}`;
const candidates=[process.env.CHROME_BIN,path.join(process.env.ProgramFiles||'', 'Google/Chrome/Application/chrome.exe'),path.join(process.env['ProgramFiles(x86)']||'', 'Microsoft/Edge/Application/msedge.exe'),'/usr/bin/chromium','/usr/bin/google-chrome','/Applications/Google Chrome.app/Contents/MacOS/Google Chrome'].filter(Boolean);
let browser;for(const c of candidates){try{await access(c);browser=c;break;}catch{}}
if(!browser){server.close();throw Error('Set CHROME_BIN to a local Chrome/Edge/Chromium executable');}
const profile=await mkdtemp(path.join(os.tmpdir(),'buddy-public-demo-browser-'));
const proc=spawn(browser,['--headless=new','--remote-debugging-port=0','--remote-debugging-address=127.0.0.1',`--user-data-dir=${profile}`,'--no-first-run','--no-default-browser-check','--disable-background-networking','--disable-sync','--disable-component-update','--disable-dev-shm-usage','--use-angle=swiftshader','--enable-unsafe-swiftshader','about:blank'],{stdio:'ignore',windowsHide:true});
const exited=new Promise(resolve=>proc.once('exit',resolve));
let ws;
try {
  let endpoint;
  for(let i=0;i<150&&!endpoint;i++){
    try{const [port]=(await readFile(path.join(profile,'DevToolsActivePort'),'utf8')).split(/\r?\n/);const pages=await (await fetch(`http://127.0.0.1:${port}/json/list`)).json();endpoint=pages.find(p=>p.type==='page')?.webSocketDebuggerUrl;}catch{}
    if(!endpoint)await delay(100);
  }
  assert(endpoint,'Local browser test session failed to start');
  ws=new WebSocket(endpoint);await new Promise((resolve,reject)=>{ws.onopen=resolve;ws.onerror=reject;});
  let sequence=0;const pending=new Map(),errors=[],external=[];
  ws.onmessage=e=>{const m=JSON.parse(e.data),p=pending.get(m.id);if(p){pending.delete(m.id);m.error?p.reject(Error(m.error.message)):p.resolve(m.result);}if(m.method==='Runtime.exceptionThrown')errors.push(m.params.exceptionDetails.exception?.description||m.params.exceptionDetails.text);if(m.method==='Network.requestWillBeSent'){const url=m.params.request.url;if(url.startsWith('http')&&!url.startsWith(base))external.push(url);}};
  function cdp(method,params={}){const id=++sequence;return new Promise((resolve,reject)=>{pending.set(id,{resolve,reject});ws.send(JSON.stringify({id,method,params}));});}
  async function evaluate(expression){const v=await cdp('Runtime.evaluate',{expression,returnByValue:true});if(v.exceptionDetails)throw Error(v.exceptionDetails.text);return v.result.value;}
  await cdp('Runtime.enable');await cdp('Page.enable');await cdp('Network.enable');await cdp('Emulation.setDeviceMetricsOverride',{width:1280,height:820,deviceScaleFactor:1,mobile:false});
  for(const game of ['dota2','ravenswatch']){
    await cdp('Page.navigate',{url:`${base}/?game=${game}`});
    let original;
    for(let i=0;i<200;i++){
      const status=await evaluate(`(()=>{const c=document.getElementById('demo');return {ready:document.getElementById('startup')?.hidden,game:c?.dataset.game,clock:c?.dataset.clock,kda:c?.dataset.kda,overlay:c?.dataset.overlayClock}})()`);
      if(status?.ready&&status.game===game&&Number.isFinite(Number(status.clock))){original=Number(status.clock);break;}await delay(100);
    }
    assert(Number.isFinite(original),`The ${game} original renderer did not become interactive: ${errors}`);
    if(game==='dota2') assert.equal(await evaluate(`document.getElementById('demo').dataset.kda`),'12/6/20');
    await delay(250);
    const shot=await cdp('Page.captureScreenshot',{format:'png'});await writeFile(path.join(root,`${game}-smoke.png`),Buffer.from(shot.data,'base64'));
    if(game==='ravenswatch'){
      assert.equal(original,5249.873,'Sun Wukong must open first');
      // Both controls are in the header at the fixed 1280px test viewport.
      for(const [x,end] of [[340,3690.195],[235,5249.873]]){
        await cdp('Input.dispatchMouseEvent',{type:'mouseMoved',x,y:20});
        await cdp('Input.dispatchMouseEvent',{type:'mousePressed',x,y:20,button:'left',clickCount:1});
        await cdp('Input.dispatchMouseEvent',{type:'mouseReleased',x,y:20,button:'left',clickCount:1});
        for(let i=0;i<50;i++){
          const clocks=await evaluate("(()=>{const d=document.getElementById('demo').dataset;return [Number(d.clock),Number(d.overlayClock)]})()");
          if(clocks.every(value=>value===end)) break;
          if(i===49) assert.deepEqual(clocks,[end,end],'Replay and HUD should switch together');
          await delay(100);
        }
      }
    }
    // Real canvas interactions: target the visible upper review timeline.
    let after=original;
    for(const [x,y] of game==='dota2'?[[330,64],[500,110],[680,135],[400,152],[620,175]]:[[500,112],[620,140],[420,160],[700,120],[350,195]]){
      await cdp('Input.dispatchMouseEvent',{type:'mouseMoved',x,y});
      await cdp('Input.dispatchMouseEvent',{type:'mousePressed',x,y,button:'left',clickCount:1});
      await cdp('Input.dispatchMouseEvent',{type:'mouseReleased',x,y,button:'left',clickCount:1});
      await delay(180);after=Number(await evaluate(`document.getElementById('demo').dataset.clock`));
      if(Number.isFinite(after)&&Math.abs(after-original)>0.5)break;
    }
    assert(Number.isFinite(after)&&Math.abs(after-original)>0.5,`${game} timeline did not respond to pointer input`);
    await delay(350);assert.equal(Number(await evaluate(`document.getElementById('demo').dataset.overlayClock`)),after,'HUD must seek with replay');
    console.log(`${game} renders and seeks ${original} → ${after}`);
  }
  assert.deepEqual(external,[],'Public demo attempted an external request');
  assert.deepEqual(errors,[],'Browser reported a runtime error');
  console.log('Both original WASM reviewers passed interactive local browser smoke.');
} finally {
  if(ws)ws.close();proc.kill();await Promise.race([exited,delay(1000)]);server.close();
  const tmp=path.resolve(os.tmpdir()),candidate=path.resolve(profile);if(candidate.startsWith(tmp+path.sep)&&path.basename(candidate).startsWith('buddy-public-demo-browser-'))await rm(candidate,{recursive:true,force:true,maxRetries:3,retryDelay:100}).catch(()=>{});
}
