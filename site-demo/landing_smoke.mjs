// Live-first landing browser smoke, using fixture catalog metadata and actual local WASM.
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
const root=path.resolve(process.argv[2] || 'site');
const out=path.resolve(process.argv[3] || 'site-demo/target');
const types=new Map([['.html','text/html; charset=utf-8'],['.js','text/javascript; charset=utf-8'],['.css','text/css; charset=utf-8'],['.svg','image/svg+xml'],['.png','image/png'],['.wasm','application/wasm'],['.json','application/json']]);
const release=(id,name,version)=>({id,name,version,api:1,description:'Test description',author:'Example author',homepage:'https://github.com/buddy-kit/mod-'+id,repository:'buddy-kit/mod-'+id,release_url:'https://github.com/buddy-kit/mod-'+id+'/releases/tag/v'+version,prerelease:version.includes('-'),packages:[{target:'x86_64-pc-windows-msvc',url:'https://github.com/buddy-kit/mod-'+id+'/releases/download/v'+version+'/example.zip',sha256:'a'.repeat(64),entrypoint:'example.exe'}]});
let missingDemo=false;
const server=createServer(async(req,res)=>{
  const file=new URL(req.url,'http://127.0.0.1').pathname.replace(/^\//,'') || 'index.html';
  if(missingDemo && file==='demo/ready.json'){res.writeHead(404);res.end();return;}
  if(file==='index.json'){res.writeHead(200,{'content-type':'application/json'});res.end(JSON.stringify({schema:1,generated_at:'2026-01-01',plugins:[release('dota2','Dota 2','0.1.2-rc2'),release('ravenswatch','Ravenswatch','0.4.1')]}));return;}
  const candidate=path.resolve(root,file);const type=types.get(path.extname(file));
  if(!candidate.startsWith(root+path.sep)||!type){res.writeHead(404);res.end();return;}
  try {const data=await readFile(candidate);res.writeHead(200,{'content-type':type,'content-length':data.length,'cache-control':'no-store'});res.end(data);}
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
  ws.onmessage=e=>{const m=JSON.parse(e.data),p=pending.get(m.id);if(p){pending.delete(m.id);m.error?p.reject(Error(m.error.message)):p.resolve(m.result);}if(m.method==='Runtime.exceptionThrown')errors.push(m.params.exceptionDetails.exception?.description||m.params.exceptionDetails.text);if(m.method==='Network.requestWillBeSent'){const url=m.params.request.url;if(url.startsWith('http')&&!url.startsWith(base)&&url!=='https://api.github.com/repos/buddy-kit/buddy/releases/latest')external.push(url);}};
  function cdp(method,params={}){const id=++sequence;return new Promise((resolve,reject)=>{pending.set(id,{resolve,reject});ws.send(JSON.stringify({id,method,params}));});}
  async function evaluate(expression){const v=await cdp('Runtime.evaluate',{expression,returnByValue:true});if(v.exceptionDetails)throw Error(v.exceptionDetails.text);return v.result.value;}
  await cdp('Runtime.enable');await cdp('Page.enable');await cdp('Network.enable');await cdp('Network.setBlockedURLs',{urls:['https://api.github.com/*']});
  const viewerState=`(()=>{const f=document.querySelector('#demo-iframe'),d=f?.contentDocument,c=d?.getElementById('demo'),r=f?.getBoundingClientRect();return {ready:d?.getElementById('startup')?.hidden,game:c?.dataset.game,clock:c?.dataset.clock,kda:c?.dataset.kda,overlay:c?.dataset.overlayClock,x:r?.x,y:r?.y,width:r?.width,height:r?.height,fallback:!document.querySelector('#demo-fallback')?.hidden,overflow:document.documentElement.scrollWidth>innerWidth}})()`;
  async function waitForViewer(game, name){let state;for(let i=0;i<200;i++){state=await evaluate(viewerState);if(state?.ready&&state.game===game)return state;await delay(100);}throw Error(`${name} renderer not ready: ${JSON.stringify(state)}; ${errors}`);}
  async function shot(name){const screenshot=await cdp('Page.captureScreenshot',{format:'png'});await writeFile(path.join(out,name),Buffer.from(screenshot.data,'base64'));}
  async function click(x,y){await cdp('Input.dispatchMouseEvent',{type:'mouseMoved',x,y});await cdp('Input.dispatchMouseEvent',{type:'mousePressed',x,y,button:'left',clickCount:1});await delay(100);await cdp('Input.dispatchMouseEvent',{type:'mouseReleased',x,y,button:'left',clickCount:1});}
  await cdp('Emulation.setDeviceMetricsOverride',{width:1440,height:900,deviceScaleFactor:1,mobile:false});
  await cdp('Page.navigate',{url:base+'/index.html'});
  const state=await waitForViewer('dota2','Landing desktop');assert(!state.overflow&&!state.fallback&&state.width>950&&state.height>500,'Landing hero did not provide an ample real viewport');
  assert.equal(state.kda,'12/6/20','Default Dota must show actual KDA');
  assert.equal(state.clock,state.overlay,'Default overlay clock must match replay');
  await delay(400);await shot('landing-desktop.png');
  const frameSrc=await evaluate('document.querySelector("#demo-iframe").src');
  for(const [x,y] of [[60,20],[75,20],[95,16],[40,24]]) { const f=await evaluate(viewerState);if(f.game==='ravenswatch')break;await click(f.x+f.width-x,f.y+y);await delay(200); }await waitForViewer('ravenswatch','Built-in game switch');
  assert.equal(await evaluate('document.querySelector("#demo-iframe").src'),frameSrc,'Game switch reloaded the iframe instead of using egui');
  await delay(400);assert((await evaluate('document.querySelector("#full-demo").href')).endsWith('?game=ravenswatch'),'Full screen link should follow live egui tab');await shot('landing-raven-desktop.png');
  // The API is deliberately offline: the checked-in real release metadata must
  // populate each OS and link directly to the actual GitHub release assets.
  for(let i=0;i<80;i++){if(await evaluate('document.getElementById("download-assets").querySelector(".download-file")?.href.includes("/releases/download/v0.1.0/")'))break;await delay(100);}
  const expected={windows:'buddy-setup-0.1.0-x86_64.exe','mac-arm':'buddy-0.1.0-aarch64-apple-darwin.dmg','mac-intel':'buddy-0.1.0-x86_64-apple-darwin.dmg',linux:'buddy-0.1.0-x86_64-unknown-linux-gnu.zip',arch:'dk2b-platform-0.1.0-1-x86_64.pkg.tar.zst'};
  for(const [os,filename] of Object.entries(expected)) {
    const href=await evaluate(`(()=>{const s=document.getElementById('download-os');s.value=${JSON.stringify(os)};s.dispatchEvent(new Event('change'));return document.querySelector('.direct-download')?.href})()`);
    assert(href?.endsWith('/'+filename),`Wrong direct asset for ${os}: ${href}`);
  }
  await evaluate('window.scrollTo(0,document.querySelector("#install").offsetTop)');await delay(400);await shot('downloads-desktop.png');
  await evaluate('window.scrollTo({top:0,behavior:"instant"})');await delay(500);
  await evaluate('window.scrollTo(0,document.querySelector("#platform").offsetTop)');await delay(300);await shot('landing-principles.png');
  await cdp('Page.navigate',{url:base+'/catalog.html'});for(let i=0;i<50;i++){if(await evaluate('document.querySelectorAll(".plugin-card").length===2'))break;await delay(100);}
  assert.equal(await evaluate('document.querySelectorAll(".plugin-card").length'),2,'Catalog did not display stable and prerelease plugins');
  await shot('catalog-desktop.png');
  assert.equal(await evaluate('(()=>{let s=document.getElementById("search");s.value="Ravenswatch";s.dispatchEvent(new Event("input"));return document.querySelectorAll(".plugin-card").length})()'),1,'Search did not filter release metadata');
  await cdp('Emulation.setDeviceMetricsOverride',{width:390,height:844,deviceScaleFactor:1,mobile:true});await cdp('Page.navigate',{url:base+'/index.html'});
  const mobileState=await waitForViewer('dota2','Landing mobile'); assert.equal(mobileState.kda,'12/6/20'); console.log('Mobile live viewer ready');
  assert(!mobileState.overflow,'Mobile landing horizontal page overflow');await shot('landing-mobile.png');
  await cdp('Page.navigate',{url:base+'/catalog.html'});for(let i=0;i<50;i++){if(await evaluate('document.querySelectorAll(".plugin-card").length===2'))break;await delay(100);}
  assert.equal(await evaluate('document.documentElement.scrollWidth<=innerWidth'),true,'Mobile catalog horizontal page overflow');await shot('catalog-mobile.png');
  missingDemo=true;await cdp('Page.navigate',{url:base+'/index.html'});for(let i=0;i<60;i++){if(await evaluate('document.querySelector("#demo-fallback")?.hidden===false'))break;await delay(100);}
  assert.equal(await evaluate('document.querySelector("#demo-fallback").hidden'),false,'Unavailable marker did not activate truthful screenshot fallback');
  assert.equal(await evaluate('document.querySelector("#demo-frame").hidden'),true,'Unavailable renderer still occupies viewport');
  console.log('Desktop: real Dota starts eagerly, internal Ravenswatch tab switches without reload; catalog includes RC and filters; desktop/mobile layout checked.');
  assert.deepEqual(external,[],'Local landing unexpectedly requested external resources');
  assert.deepEqual(errors,[],'Browser reported a runtime exception');
} finally {
  if(ws)ws.close();proc.kill();await Promise.race([exited,delay(1000)]);server.close();
  const tmp=path.resolve(os.tmpdir()),candidate=path.resolve(profile);if(candidate.startsWith(tmp+path.sep)&&path.basename(candidate).startsWith('buddy-public-demo-browser-'))await rm(candidate,{recursive:true,force:true,maxRetries:3,retryDelay:100}).catch(()=>{});
}
