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
  const defaultRepository = 'buddy-kit/buddy';
  // The project Pages site is a compatibility mirror. Production links on
  // either path fetch the one canonical organization catalog. Local preview
  // still uses its own fixture/index.json without contacting live services.
  const catalogIndex = location.hostname.toLowerCase() === 'buddy-kit.github.io'
    ? 'https://buddy-kit.github.io/index.json' : 'index.json';
  $$('a[href="index.json"]').forEach(a => { a.href = catalogIndex; });
  repoURLs(defaultRepository);
  const repositoryReady = fetch('site-config.json', {cache:'no-store'}).then(response => response.ok ? response.json() : null)
    .then(config => {
      const repository = config && typeof config.repository === 'string' && /^[\w.-]+\/[\w.-]+$/.test(config.repository) ? config.repository : defaultRepository;
      repoURLs(repository);
      return repository;
    }).catch(() => defaultRepository);

  const downloadPanel = $('#download-panel');
  if (downloadPanel) {
    const select = $('#download-os'), list = $('#download-assets'), releaseVersion = $('#download-version');
    const options = {
      windows: [['Windows installer', /^buddy-setup-.+-x86_64\.exe$/], ['Portable ZIP', /^buddy-.+-x86_64-pc-windows-msvc\.zip$/]],
      'mac-arm': [['Apple Silicon disk image', /^buddy-.+-aarch64-apple-darwin\.dmg$/], ['Portable ZIP', /^buddy-.+-aarch64-apple-darwin\.zip$/]],
      'mac-intel': [['Intel Mac disk image', /^buddy-.+-x86_64-apple-darwin\.dmg$/], ['Portable ZIP', /^buddy-.+-x86_64-apple-darwin\.zip$/]],
      linux: [['Linux ZIP', /^buddy-.+-x86_64-unknown-linux-gnu\.zip$/]],
      arch: [['Arch package', /^dk2b-platform-(?!debug-).+-x86_64\.pkg\.tar\.zst$/], ['Portable Linux ZIP', /^buddy-.+-x86_64-unknown-linux-gnu\.zip$/]],
    };
    let active = null, repository = defaultRepository, touched = false;
    const platform = navigator.userAgentData?.platform || navigator.platform || '';
    if (/mac/i.test(platform)) select.value = 'mac-arm';
    else if (/steamos|steam deck/i.test(navigator.userAgent)) select.value = 'arch';
    else if (/linux/i.test(platform) && !/android/i.test(navigator.userAgent)) select.value = 'linux';
    if (/mac/i.test(platform) && navigator.userAgentData?.getHighEntropyValues) {
      navigator.userAgentData.getHighEntropyValues(['architecture']).then(info=>{
        if (!touched && info.architecture === 'x86') { select.value='mac-intel'; renderDownloads(); }
      }).catch(()=>{});
    }
    function validateRelease(data, repo) {
      if (!data || data.draft || data.prerelease || typeof data.tag_name !== 'string' || !/^v\d+\.\d+\.\d+$/.test(data.tag_name) || !Array.isArray(data.assets)) return null;
      const prefix = '/' + repo.toLowerCase() + '/releases/download/' + data.tag_name + '/';
      const assets = data.assets.filter(asset => {
        if (!asset || typeof asset.name !== 'string' || !safeURL(asset.browser_download_url)) return false;
        const url = new URL(asset.browser_download_url);
        return url.hostname === 'github.com' && url.pathname.toLowerCase().startsWith(prefix.toLowerCase()) && decodeURIComponent(url.pathname.split('/').pop()) === asset.name && !url.search && !url.hash;
      });
      // A complete native release must include one verified package for every supported OS.
      if (!Object.values(options).every(group => assets.some(a => group[0][1].test(a.name)))) return null;
      return {tag_name: data.tag_name, assets};
    }
    function renderDownloads() {
      if (!active) return;
      const assets = options[select.value].map(([label, pattern]) => ({label, asset: active.assets.find(a => pattern.test(a.name))})).filter(x=>x.asset);
      releaseVersion.textContent = active.tag_name;
      const nodes = [];
      for (const [index, {label, asset}] of assets.entries()) {
        if (index === 0) {
          const button = link('Download ' + label, asset.browser_download_url, 'button primary direct-download');
          if (button) nodes.push(button);
        }
        // Display the exact clickable asset name, not a generic release landing URL.
        const file = link(asset.name, asset.browser_download_url, 'download-file');
        if (file) {
          file.title=asset.browser_download_url;
          if (Number.isFinite(asset.size) && asset.size > 0) file.append(el('small', null, `  (${(asset.size / 1024 / 1024).toFixed(1)} MB)`));
          nodes.push(file);
        }
      }
      list.replaceChildren(...nodes);
    }
    select.addEventListener('change', ()=>{ touched=true;renderDownloads(); });
    repositoryReady.then(async repo => {
      repository = repo;
      try {
        const fallback = await fetch('buddy-release.json', {cache:'no-cache'});
        if (fallback.ok) active=validateRelease(await fallback.json(), repository);
        renderDownloads();
      } catch (_) { /* The original verified Windows links remain visible. */ }
      // Public, read-only release metadata. The checked-in snapshot keeps downloads
      // functional offline or when GitHub's unauthenticated request limit is reached.
      try {
        const current = await fetch(`https://api.github.com/repos/${repository}/releases/latest`, {headers:{Accept:'application/vnd.github+json'},cache:'no-cache'});
        const release = current.ok && validateRelease(await current.json(), repository);
        if (release) { active=release; renderDownloads(); }
      } catch (_) { /* Keep last verified release. */ }
    });
  }

  const frame = $('#demo-iframe');
  if (frame) {
    const stage = $('#demo-frame'), fallback = $('#demo-fallback'), reason = $('#fallback-reason'), status = $('#demo-status');
    let failed = false, readyWithoutGameAt = null;
    function showFallback(message) {
      if (failed) return;
      failed = true;
      stage.hidden = true;
      frame.removeAttribute('src');
      fallback.hidden = false;
      status.textContent = 'Recorded preview';
      reason.textContent = message;
    }
    // The real game review loads eagerly. Only an absent verified deployment
    // or an explicit renderer failure can replace it with a genuine capture.
    fetch('demo/ready.json', {cache:'no-store'}).then(r => r.ok ? r.json() : null)
      .then(marker => {
        if (!marker || marker.schema !== 1 || marker.demo !== true) showFallback('The interactive demo is not available in this deployment yet.');
      }).catch(() => showFallback('Unable to reach the interactive demo.'));
    const watcher = setInterval(() => {
      if (failed) { clearInterval(watcher); return; }
      try {
        const doc = frame.contentDocument;
        const loader = doc && doc.getElementById('startup');
        const state = doc && doc.getElementById('status');
        if (loader && loader.hidden) {
          // A hidden startup overlay alone does not prove that the first egui
          // frame was actually rendered. The renderer publishes its current game.
          const game = doc.getElementById('demo')?.dataset.game;
          if (game === 'dota2' || game === 'ravenswatch') {
            readyWithoutGameAt = null;
            if (status.textContent !== 'Live game review') status.textContent = 'Live game review';
            const link = $('#full-demo');
            if (!link.href.endsWith('?game=' + game)) link.href = 'demo/index.html?game=' + game;
          } else {
            readyWithoutGameAt ??= performance.now();
            if (performance.now() - readyWithoutGameAt > 7000) showFallback('The renderer did not finish its first frame. Try the full-screen viewer.');
          }
        } else if (doc && doc.readyState === 'complete' && doc.URL !== 'about:blank' && !loader) {
          showFallback('The interactive viewer could not be loaded from this deployment.');
        } else if (state && /could not start/i.test(state.textContent)) {
          showFallback('WebGL could not start in this browser. You can try opening the viewer on its own.');
        }
      } catch (_) { /* The full-screen link remains available. */ }
    }, 350);
    window.addEventListener('pagehide', () => clearInterval(watcher), {once:true});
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
    if(!releases.length) empty('Supported games are on the way.','Supported games will appear here as soon as the first verified releases are published.','Refresh',load);
    else if(!pre.checked&&hasPrereleases) empty('No stable releases match.','Try including prereleases to see RC builds, or clear your filters.','Show prereleases',()=>{pre.checked=true;render();});
    else empty('No matching games.','Try another game, author or platform.','Clear filters',()=>{search.value='';platform.value='';pre.checked=true;render();});
  }
  async function load() {
    reload.disabled=true; status.textContent='Refreshing plugin catalog…';
    try {
      const response=await fetch(catalogIndex,{cache:'no-store'});
      if(!response.ok) throw new Error(`HTTP ${response.status}`);
      const data=await response.json();
      if(!data||data.schema!==1||!Array.isArray(data.plugins)||!data.plugins.every(validRelease))throw new Error('Unsupported or invalid catalog');
      releases=data.plugins;generatedAt=data.generated_at;loaded=true;render();
    } catch (error) {
      if(loaded){status.textContent='Refresh failed · showing last loaded catalog';}
      else {status.textContent='Game catalog unavailable';empty('Couldn’t load the catalog.','The release index is not available right now. Try again later.','Retry',load);}
    } finally {reload.disabled=false;}
  }
  search.addEventListener('input',render); platform.addEventListener('change',render); pre.addEventListener('change',render); reload.addEventListener('click',load); load();
})();
