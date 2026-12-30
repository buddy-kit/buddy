"""Loopback-only synthetic report UI smoke. No DB, credentials, or user report."""
import argparse
import json
from functools import partial
from http.server import ThreadingHTTPServer, SimpleHTTPRequestHandler
from pathlib import Path
import subprocess
import threading
from urllib.parse import urlparse

ID = "00000000-0000-0000-0000-000000000042"
HEROES = ["sniper", "axe", "lina", "pudge", "crystal_maiden", "juggernaut", "rubick", "anti_mage", "warlock", "jakiro"]
CLOCKS = [30., 60., 120.]


def frame(clock):
    t = int(clock)
    teams_h, teams_p = {}, {}
    for side in range(2):
        team = "radiant" if side == 0 else "dire"
        key = f"team{side + 2}"
        teams_h[key], teams_p[key] = {}, {}
        for i in range(5):
            j = side * 5 + i
            teams_h[key][f"player{i}"] = {"name": "npc_dota_hero_" + HEROES[j], "level": 4 + t // 40, "alive": True, "xpos": -3000 + j * 650, "ypos": -3000 + j * 650 + t, "health": 600, "max_health": 900, "mana": 260, "max_mana": 400}
            teams_p[key][f"player{i}"] = {"team_name": team, "team_slot": i, "kills": t // 60 if i == 0 else 0, "deaths": 0, "assists": i, "gold": 450 + t * 2, "net_worth": 800 + t * (8 + j), "total_gold": 800 + t * 5, "total_xp": 700 + t * 8, "gpm": 400 + j * 15, "xpm": 450 + j * 15, "last_hits": t // 4, "denies": i}
    return {"map": {"clock_time": clock, "game_time": clock, "matchid": "424242", "game_state": "DOTA_GAMERULES_STATE_GAME_IN_PROGRESS", "name": "dota", "radiant_score": t // 60, "dire_score": 1}, "hero": {**teams_h["team2"]["player0"], **teams_h}, "player": {**teams_p["team2"]["player0"], **teams_p}, "items": {"slot0": {"name": "item_boots"}, "slot1": {"name": "item_magic_wand"}}, "abilities": {"ability0": {"name": "sniper_shrapnel", "level": 2, "cooldown": 0}}, "auth": {"token": "synthetic-redaction-marker"}}


def pick(item):
    return {"item": item, "reason": "Synthetic recorded recommendation", "reason_ru": "", "cost": 500}


PACKETS = [{"id": i + 1, "session_id": 1, "clock": t, "received_ms": i * 1000, "raw": None} for i, t in enumerate(CLOCKS)]
PLANS = [{"packet_id": 1, "clock": 30., "applied_ms": 0, "plan": {"selected_intent": "", "purchases": [pick("boots")]}}, {"packet_id": 3, "clock": 120., "applied_ms": 2000, "plan": {"selected_intent": "", "purchases": [pick("blink")]}}]
REPORT = {"game_id": "dota2", "version": 1, "id": ID, "agent_version": "synthetic-fixture", "nickname": "Fixture player", "comment": "Synthetic match review", "created_ms": 0, "summary": {"dota_match_id": "424242", "hero": "npc_dota_hero_sniper", "mode": "All Pick", "result": "Win", "first_seen": 0, "last_seen": 2000}, "cursor": {"packet_id": 2, "requested_clock": 60.}, "packets": PACKETS, "plans": PLANS, "teammates": [], "chat": None, "timeline": {"heroes": HEROES, "party_names": ["", "Fixture friend"] + [None] * 8, "kills": [{"clock": 60., "killer": 0, "victim": 5}], "events": [], "notes": [], "tavern": [], "offline_stats": {"first_clock": 30., "last_clock": 120., "players": [{"hero": h, "kills": i, "total_gold": 2000 + i * 100, "total_xp": 3000 + i * 100} for i, h in enumerate(HEROES)]}}}
INDEX = {"version": 2, "activity": {"route": [{"clock": t, "x": -3000 + t * 12, "y": -3000 + t * 10, "alive": True, "death": False, "connected": i > 0} for i, t in enumerate(CLOCKS)], "zones": [{"zone": "mid", "seconds": 45.}]}, "deaths": {"deaths": []}, "graphs": [{"clock": t, "radiant_kills": i, "dire_kills": 1, "radiant_net_worth": 5000 + i * 2000, "dire_net_worth": 6000 + i * 1200, "gpm": 400 + i * 20, "xpm": 450 + i * 15, "gold": 450 + i * 100, "kill_lead": i - 1, "team_gold_lead": -1000 + i * 800} for i, t in enumerate(CLOCKS)], "recommendations": {"entries": [{"id": 1, "packet_id": 1, "clock": 30., "intent": "", "purchases": [pick("boots")]}, {"id": 2, "packet_id": 3, "clock": 120., "intent": "", "purchases": [pick("blink")]}], "omitted": 0}}


class Handler(SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def send_json(self, data):
        body = json.dumps(data).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(body)))
        self.end_headers()
        self.wfile.write(body)

    def do_GET(self):
        route = urlparse(self.path).path
        if route == "/api/status":
            return self.send_json({"endpoint_id": "0" * 64, "server_version": "0.2.0-fixture", "build_revision": "a" * 40, "dota_revision": "b" * 40, "ravenswatch_revision": "c" * 40})
        if route in ["/api/reference", "/api/ai/defaults"]:
            return self.send_json({})
        if route == "/api/reports":
            return self.send_json([{"id": ID, "game_id": "dota2", "hero": REPORT["summary"]["hero"], "nickname": REPORT["nickname"], "comment": REPORT["comment"], "requested_clock": 60., "created_ms": 0, "status": "ready"}])
        if route == f"/api/reports/{ID}":
            return self.send_json(REPORT)
        if route == f"/api/reports/{ID}/review":
            return self.send_json(INDEX)
        if route.startswith(f"/api/reports/{ID}/packets/"):
            packet = int(route.rsplit("/", 1)[1])
            if 1 <= packet <= len(CLOCKS):
                return self.send_json({"id": packet, "raw": frame(CLOCKS[packet - 1]), "teammates": []})
        if route.startswith("/api/"):
            return self.send_error(404)
        return super().do_GET()


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--web", type=Path, required=True, help="Built reports-web artifact directory")
    parser.add_argument("--screenshots", type=Path, required=True)
    parser.add_argument("--browser")
    args = parser.parse_args()
    args.screenshots.mkdir(parents=True, exist_ok=True)
    server = ThreadingHTTPServer(("127.0.0.1", 0), partial(Handler, directory=str(args.web.resolve())))
    worker = threading.Thread(target=server.serve_forever, daemon=True)
    worker.start()
    command = ["node", str(Path(__file__).with_name("browser_smoke.mjs")), "--url", f"http://127.0.0.1:{server.server_port}/#{ID}", "--packet-id", "2", "--clock", "60", "--hero", "sniper", "--fixture-recommendations", "true", "--screenshots", str(args.screenshots.resolve())]
    if args.browser:
        command += ["--browser", args.browser]
    try:
        subprocess.run(command, check=True)
    finally:
        server.shutdown()
        server.server_close()
        worker.join()


if __name__ == "__main__":
    main()
