(() => {
  'use strict';
  const $ = (selector, root = document) => root.querySelector(selector);
  const $$ = (selector, root = document) => Array.from(root.querySelectorAll(selector));
  const el = (tag, cls, text) => { const node = document.createElement(tag); if (cls) node.className = cls; if (text !== undefined) node.textContent = text; return node; };
  const nativeTargets = {
    'x86_64-pc-windows-msvc': ['Windows · x64', 'Windows'],
    'x86_64-unknown-linux-gnu': ['Linux · x64', 'Linux'],
    'aarch64-apple-darwin': ['macOS · Apple Silicon', 'Mac ARM'],
    'x86_64-apple-darwin': ['macOS · Intel', 'Mac Intel'],
  };
  const safeURL = value => {
    try { const url = new URL(value); return url.protocol === 'https:' && !url.username && !url.password ? url.href : null; }
    catch (_) { return null; }
  };
  function link(label, href, cls) {
    const valid = safeURL(href);
    if (!valid) return null;
    const a = el('a', cls, label); a.href = valid; a.rel = 'noopener noreferrer'; return a;
  }
  function repoURLs(repository) {
    if (typeof repository !== 'string' || !/^[\w.-]+\/[\w.-]+$/.test(repository)) return;
    const repo = `https://github.com/${repository}`;
    $$('[data-source]').forEach(a => { a.href = repo; a.hidden = false; });
    $$('[data-download]').forEach(a => { a.href = repo + '/releases'; });
    $$('[data-developer-docs]').forEach(a=>{a.href=repo+'/blob/main/docs/Plugin-Releases.md';});
  }
  // Project Pages supplies owner-specific links. The organization is also the
  // checked-in default for opening the landing locally without a Pages build.
  repoURLs('buddy-kit/buddy');
  fetch('site-config.json', {cache:'no-store'}).then(response => response.ok ? response.json() : null)
    .then(config => { if (config) repoURLs(config.repository); }).catch(() => {});

  const animate = !window.matchMedia('(prefers-reduced-motion: reduce)').matches;
  if (animate && 'IntersectionObserver' in window) {
    const observer = new IntersectionObserver(entries => entries.forEach(entry => {
      if (entry.isIntersecting) { entry.target.classList.add('visible'); observer.unobserve(entry.target); }
    }), {threshold:0.12});
    $$('.network .reveal, .games .reveal, .closing.reveal').forEach(node => { node.classList.add('from-scroll'); observer.observe(node); });
  }
  const visual = $('#hero-visual');
  if (visual) {
    const controls=$('#demo-controls'), load=$('#load-demo'), frame=$('#demo-frame'), caption=$('#demo-caption');
    // The Pages job adds this marker only after a successful WASM build. In
    // particular, a generic hosting fallback page cannot impersonate the demo.
    fetch('demo/ready.json',{cache:'no-store'}).then(r=>r.ok?r.json():null).then(marker=>{
      if(!marker||marker.schema!==1||marker.demo!==true)return;
      controls.hidden=false;
      caption.textContent='INTERACTIVE DEMO AVAILABLE';
      let selected='';
      const fullLink=$('a',controls);
      function openDemo(game=''){
        const source='demo/index.html'+(game?'?game='+encodeURIComponent(game):'');
        visual.classList.add('demo-open'); frame.hidden=false;
        if(!frame.firstChild){const iframe=el('iframe');iframe.title='Interactive Buddy egui game review demo (example data)';iframe.src=source;iframe.loading='eager';frame.append(iframe);}
        else if(game!==selected){frame.firstChild.src=source;}
        selected=game; fullLink.href=source; load.textContent='Close interactive demo';
      }
      function closeDemo(){visual.classList.remove('demo-open');frame.hidden=true;frame.replaceChildren();load.textContent='Try interactive demo ↗';}
      load.addEventListener('click',()=>{
        if(visual.classList.contains('demo-open'))closeDemo();
        else openDemo(selected);
        visual.scrollIntoView({block:'center',behavior:animate?'smooth':'instant'});
      });
      $$('[data-demo-game]').forEach(card=>{
        const game=card.dataset.demoGame;
        card.href='demo/index.html?game='+encodeURIComponent(game);
        $('[data-demo-label]',card).textContent=game==='dota2'?'Open example match review ↗':'Open example run history ↗';
        card.addEventListener('click',event=>{
          if(event.ctrlKey||event.metaKey||event.shiftKey||event.altKey||event.button!==0)return;
          event.preventDefault();openDemo(game);visual.scrollIntoView({block:'center',behavior:animate?'smooth':'instant'});load.focus({preventScroll:true});
        });
      });
    }).catch(()=>{});
  }
  if (!$('#catalog-page')) return;
  const list = $('#catalog-list'), status = $('#catalog-status'), search = $('#search'), platform = $('#platform-filter'), pre = $('#pre-filter'), reload = $('#reload');
  const initialQuery = new URLSearchParams(location.search).get('q');
  if (initialQuery) search.value = initialQuery;
  let releases = [], generatedAt = null, loaded = false;

  function semver(value) {
    const m = /^(0|[1-9]\d*)\.(0|[1-9]\d*)\.(0|[1-9]\d*)(?:-([\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*))?(?:\+([\da-zA-Z-]+(?:\.[\da-zA-Z-]+)*))?$/.exec(value);
    if (!m) return null;
    const parts = m[4] ? m[4].split('.') : null;
    if (parts && parts.some(p => /^\d+$/.test(p) && p.length > 1 && p[0] === '0')) return null;
    return {core:m.slice(1,4).map(BigInt), pre:parts};
  }
  function compare(a, b) { // ascending SemVer precedence; build metadata is ignored
    const x = semver(a), y = semver(b);
    if (!x || !y) return a.localeCompare(b);
    for (let i=0;i<3;i++) if (x.core[i] !== y.core[i]) return x.core[i] > y.core[i] ? 1 : -1;
    if (!x.pre || !y.pre) return x.pre === y.pre ? 0 : x.pre ? -1 : 1;
    for (let i=0;i<Math.max(x.pre.length,y.pre.length);i++) {
      if (i>=x.pre.length) return -1;
      if (i>=y.pre.length) return 1;
      const p=x.pre[i], q=y.pre[i]; if(p===q) continue;
      const pi=/^\d+$/.test(p), qi=/^\d+$/.test(q);
      if(pi&&qi) return BigInt(p)>BigInt(q)?1:-1;
      if(pi!==qi) return pi?-1:1;
      return p>q?1:-1;
    }
    return 0;
  }
  function validRelease(r) {
    return r && typeof r.id === 'string' && /^[a-z][a-z0-9-]{0,62}$/.test(r.id) &&
      typeof r.version === 'string' && semver(r.version) && Number.isInteger(r.api) && r.api >= 1 &&
      ['name','description','author','homepage'].every(k => typeof r[k] === 'string') &&
      typeof r.prerelease === 'boolean' && r.prerelease === !!semver(r.version).pre &&
      Array.isArray(r.packages) && r.packages.length > 0 && r.packages.every(p => p && nativeTargets[p.target] && safeURL(p.url) && /^[a-f0-9]{64}$/.test(p.sha256) && typeof p.entrypoint === 'string');
  }
  function selectedPackages(r) { return r.packages.filter(p => !platform.value || p.target === platform.value); }
  function packageLink(p, short=false) {
    const a=link(nativeTargets[p.target][short?1:0], p.url, short ? null : 'package-link');
    if (!a) return null;
    a.title=`SHA-256: ${p.sha256}`;
    if (!short) a.append(el('span', null, '↓'));
    return a;
  }
  function renderReleaseHistory(older) {
    const details=el('details','plugin-history');
    details.append(el('summary',null,`${older.length} other release${older.length===1?'':'s'}`));
    older.forEach(release=>{
      const row=el('div','history-row'); row.append(el('b',null,`v${release.version}`));
      row.append(el('span','history-meta',`API ${release.api} · ${release.prerelease?'prerelease':'stable'}`));
      const releaseLink=link('Release ↗',release.release_url); if (releaseLink) row.append(releaseLink);
      const assets=el('div','history-assets'); selectedPackages(release).forEach(p=>{const a=packageLink(p,true); if(a) assets.append(a);}); row.append(assets); details.append(row);
    });
    return details;
  }
  function renderPlugin(group) {
    const r=group[0], card=el('article','plugin-card'), header=el('div','plugin-card-header');
    const icon=el('div','catalog-game-icon',r.id==='dota2'?'D':r.id==='ravenswatch'?'R':r.name.charAt(0).toUpperCase()); icon.dataset.game=r.id; icon.setAttribute('aria-hidden','true'); header.append(icon);
    const heading=el('div','plugin-heading'); heading.append(el('h2',null,r.name),el('small',null,`by ${r.author}`)); header.append(heading);
    const tag=el('div','plugin-version',`v${r.version}`); tag.append(el('span',`tag-pill${r.prerelease?' pre':''}`,r.prerelease?'PRERELEASE':'STABLE')); header.append(tag); card.append(header);
    card.append(el('p','plugin-description',r.description));
    const api=el('div','plugin-api'); api.append(el('span','tag-pill',`BUDDY API ${r.api}`), el('span',null,r.api===1?'Current platform API':'Requires matching API')); card.append(api);
    const grid=el('div','package-grid'); selectedPackages(r).forEach(p=>{const a=packageLink(p); if(a)grid.append(a);}); card.append(grid);
    const links=el('div','plugin-links'); [['Homepage ↗',r.homepage],['Release ↗',r.release_url],['Repository ↗',r.repository?`https://github.com/${r.repository}`:null]].forEach(([name,href])=>{const a=link(name,href); if(a)links.append(a);}); card.append(links);
    if(group.length>1)card.append(renderReleaseHistory(group.slice(1)));
    return card;
  }
  function empty(title,message,actionLabel,action) {
    const node=el('div','empty'); node.append(el('strong',null,title),el('p',null,message));
    if (action) { const button=el('button','button secondary',actionLabel); button.type='button'; button.addEventListener('click',action); node.append(button); }
    list.replaceChildren(node);
  }
  function render() {
    if (!loaded) return;
    const q=search.value.trim().toLowerCase();
    const matches=releases.filter(r=>(pre.checked||!r.prerelease)&&selectedPackages(r).length&&(!q||[r.id,r.name,r.author,r.description,r.version].some(s=>s.toLowerCase().includes(q))));
    const grouped=new Map(); matches.forEach(r=>{if(!grouped.has(r.id))grouped.set(r.id,[]);grouped.get(r.id).push(r);});
    const ordered=Array.from(grouped.values()).map(group=>group.sort((a,b)=>compare(b.version,a.version))).sort((a,b)=>a[0].name.localeCompare(b[0].name));
    list.replaceChildren(...ordered.map(renderPlugin));
    const updated=generatedAt ? new Date(generatedAt) : null;
    const stamp=updated && !isNaN(updated.getTime()) ? ` · Updated ${updated.toLocaleDateString()}` : '';
    const hiddenPreviews=pre.checked?0:releases.filter(r=>r.prerelease&&selectedPackages(r).length).length;
    status.textContent=`${ordered.length} game${ordered.length===1?'':'s'} · ${matches.length} release${matches.length===1?'':'s'}${hiddenPreviews?` · ${hiddenPreviews} preview${hiddenPreviews===1?'':'s'} hidden`:''}${stamp}`;
    if(ordered.length) return;
    const hasPrereleases=releases.some(r=>r.prerelease);
    if(!releases.length) empty('The catalog is getting ready.','Game plugins will appear here as soon as the first verified releases are published.','Refresh',load);
    else if(!pre.checked&&hasPrereleases) empty('No stable releases match.','Try including prereleases to see RC builds, or clear your filters.','Show prereleases',()=>{pre.checked=true;render();});
    else empty('No matching plugins.','Try another game, author or platform.','Clear filters',()=>{search.value='';platform.value='';pre.checked=false;render();});
  }
  async function load() {
    reload.disabled=true; status.textContent='Refreshing plugin catalog…';
    try {
      const response=await fetch('index.json',{cache:'no-store'});
      if(!response.ok) throw new Error(`HTTP ${response.status}`);
      const data=await response.json();
      if(!data||data.schema!==1||!Array.isArray(data.plugins)||!data.plugins.every(validRelease))throw new Error('Unsupported or invalid catalog');
      releases=data.plugins;generatedAt=data.generated_at;loaded=true;render();
    } catch (error) {
      if(loaded){status.textContent='Refresh failed · showing last loaded catalog';}
      else {status.textContent='Catalog unavailable';empty('Couldn’t load the catalog.','The release index is not available right now. Try again later.','Retry',load);}
    } finally {reload.disabled=false;}
  }
  search.addEventListener('input',render); platform.addEventListener('change',render); pre.addEventListener('change',render); reload.addEventListener('click',load); load();
})();
