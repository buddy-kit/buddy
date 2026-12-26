"""Prepare official public game art for the non-commercial demonstration.
Only bounded, allowlisted game icons are selected from the anonymized fixture;
no avatars, replay source data, user files, or authentication travel to CI.
The generated cache is not part of the source tree or SDK distribution.
"""
import concurrent.futures, hashlib, json, os, re, shutil, urllib.request
from pathlib import Path

ROOT = Path(__file__).resolve().parent
MAP_URL = "https://raw.githubusercontent.com/whanyu1212/gem-dota/bb923cbba476abe38ae8bcfe49d28074698878f1/assets/maps/Game_map_7.42.jpg"
MAP_SHA = "cbc9590038d44ccb024f20dae10be198750e12b4fd8264aa208835947273d698"
CDN = "https://cdn.cloudflare.steamstatic.com/apps/dota2/images/dota_react"
NAME = re.compile(r"^[a-z][a-z0-9_]{0,119}$")

def prepare(out, offline=False):
    fixture=json.loads((ROOT / "fixtures/dota.json").read_text(encoding="utf-8"))
    heroes={h for h in fixture["heroes"] if isinstance(h,str) and NAME.fullmatch(h)}
    items={"glimmer_cape","force_staff","black_king_bar"}; abilities=set()
    def visit(x):
        if isinstance(x,dict):
            for k,v in x.items(): visit(k);visit(v)
        elif isinstance(x,list):
            for v in x: visit(v)
        elif isinstance(x,str) and NAME.fullmatch(x):
            if x.startswith("item_") and NAME.fullmatch(x[5:]): items.add(x[5:])
            elif any(x.startswith(h+"_") for h in heroes) and not x.startswith("modifier_"): abilities.add(x)
    visit(fixture)
    cache=os.environ.get("BUDDY_DEMO_ICON_CACHE")
    if not cache and os.environ.get("LOCALAPPDATA"):
        cache=str(Path(os.environ["LOCALAPPDATA"]) / "Doka" / "Doka2 Buddy" / "data")
    cache=Path(cache) if cache else None
    out.mkdir(parents=True,exist_ok=True)
    def acquire(url,dst,local=None,expected=None):
        def valid(b):
            return 0<len(b)<=2*1024*1024 and (hashlib.sha256(b).hexdigest()==expected if expected else b.startswith(b"\x89PNG\r\n\x1a\n"))
        if dst.is_file() and valid(dst.read_bytes()): return True
        if local and local.is_file():
            data=local.read_bytes()
            if valid(data): dst.parent.mkdir(parents=True,exist_ok=True); dst.write_bytes(data); return True
        if offline:return False
        try:
            with urllib.request.urlopen(urllib.request.Request(url,headers={"User-Agent":"BuddyKit public match demo"}),timeout=8) as r: data=r.read(2*1024*1024+1)
            if valid(data): dst.parent.mkdir(parents=True,exist_ok=True); dst.write_bytes(data); return True
        except Exception: pass
        return False
    map_ok=acquire(MAP_URL,out/"terrain.jpg",cache/"maps/terrain-742-cbc9590038d4.jpg" if cache else None,MAP_SHA)
    keys=[(k,n) for k,names in (("heroes",heroes),("items",items),("abilities",abilities)) for n in sorted(names)][:600]
    def one(key):
        k,n=key; return acquire(f"{CDN}/{k}/{n}.png",out/k/(n+".png"),cache/"icons"/k/(n+".png") if cache else None)
    with concurrent.futures.ThreadPoolExecutor(max_workers=12) as pool: found=sum(pool.map(one,keys))
    print(f"Demo assets: {found}/{len(keys)} icons; map {'verified' if map_ok else 'schematic fallback'}")
    return out
