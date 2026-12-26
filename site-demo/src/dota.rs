//! Fictional, deterministic Dota replay for the public Buddy demo.
//! Uses the production dashboard, timeline, statistics and map renderer.
//! No account names, match IDs, files, API requests or live game data.
use dk2b_report_types::{ArchiveTimeline, LocalCombatEvent, LocalCombatKind, TavernInterval};
use dota_review::{
    GraphSample,
    activity::{ActivityAnalytics, ActivityState, ZoneSlice, ZoneTime},
    dashboard::{self, Analytics, Overview},
    icons::{Catalog, Icons},
    offline_stats::{
        self, CombatEvent, EventKind, ObjectiveKind, OfflineStats, OfflineStatsCollector, Tab,
    },
    recommendations::{PurchaseOption, RecommendationHistory, RecommendationRevision},
    replay_tracks::{self, Tracks},
    review_map::MapBackground,
    scoreboard::{Combat, HeroKill},
    timeline_analytics,
    vision_actions::{ActionPlayer, VisionActions, Ward},
};
use egui::{Color32, ColorImage, TextureHandle, TextureOptions, Ui};
use serde_json::{Value, json};
use std::collections::{BTreeMap, HashMap};
use std::io::Read;
mod assets { include!(concat!(env!("OUT_DIR"), "/assets.rs")); }

const END: f64 = 1920.;
const HEROES: [&str; 10] = [
    "juggernaut",
    "earthshaker",
    "crystal_maiden",
    "storm_spirit",
    "axe",
    "phantom_assassin",
    "invoker",
    "pudge",
    "lion",
    "witch_doctor",
];
const SPELLS: [&[&str]; 10] = [
    &[
        "juggernaut_blade_fury",
        "juggernaut_healing_ward",
        "juggernaut_blade_dance",
        "juggernaut_omni_slash",
    ],
    &[
        "earthshaker_fissure",
        "earthshaker_enchant_totem",
        "earthshaker_aftershock",
        "earthshaker_echo_slam",
    ],
    &[
        "crystal_maiden_crystal_nova",
        "crystal_maiden_frostbite",
        "crystal_maiden_brilliance_aura",
        "crystal_maiden_freezing_field",
    ],
    &[
        "storm_spirit_static_remnant",
        "storm_spirit_electric_vortex",
        "storm_spirit_overload",
        "storm_spirit_ball_lightning",
    ],
    &[
        "axe_berserkers_call",
        "axe_battle_hunger",
        "axe_counter_helix",
        "axe_culling_blade",
    ],
    &[
        "phantom_assassin_stifling_dagger",
        "phantom_assassin_phantom_strike",
        "phantom_assassin_blur",
        "phantom_assassin_coup_de_grace",
    ],
    &[
        "invoker_chaos_meteor",
        "invoker_tornado",
        "invoker_cold_snap",
        "invoker_sun_strike",
    ],
    &[
        "pudge_meat_hook",
        "pudge_rot",
        "pudge_flesh_heap",
        "pudge_dismember",
    ],
    &[
        "lion_impale",
        "lion_voodoo",
        "lion_mana_drain",
        "lion_finger_of_death",
    ],
    &[
        "witch_doctor_paralyzing_cask",
        "witch_doctor_voodoo_restoration",
        "witch_doctor_maledict",
        "witch_doctor_death_ward",
    ],
];
const ITEMS: [(f64, &str); 7] = [
    (110., "magic_wand"),
    (245., "boots"),
    (440., "phase_boots"),
    (650., "maelstrom"),
    (1060., "manta"),
    (1480., "butterfly"),
    (1775., "abyssal_blade"),
];

fn team(i: usize) -> u8 {
    2 + (i / 5) as u8
}
fn death_duration(t: f64) -> f64 {
    (14. + t / 65.).min(44.)
}
fn sample_kills() -> Vec<HeroKill> {
    let mut out = Vec::with_capacity(64);
    let mut count = [0usize; 2];
    for n in 0..64 {
        let side = if n % 8 < 5 { 0 } else { 1 };
        let k = count[side];
        count[side] += 1;
        let killer = if side == 0 {
            [0, 3, 0, 4, 2, 1, 3, 0, 4, 1][k % 10]
        } else {
            5 + [0, 1, 2, 0, 4, 3, 1, 0][k % 8]
        };
        let victim = if side == 0 {
            5 + (k * 3 + 1) % 5
        } else {
            [1, 3, 4, 0, 2, 1, 3, 4, 2, 0][k % 10]
        };
        let clock = 74. + n as f64 * 28.2 + ((n * 17) % 11) as f64;
        out.push(HeroKill {
            clock,
            killer: Some(killer as u8),
            victim: Some(victim as u8),
        });
    }
    out
}
fn counts(kills: &[HeroKill], i: usize, clock: f64) -> [u64; 3] {
    let mut out = [0, 0, 0];
    for event in kills.iter().take_while(|k| k.clock <= clock) {
        if event.killer == Some(i as u8) {
            out[0] += 1;
        } else if let Some(k) = event.killer.filter(|k| usize::from(*k) / 5 == i / 5) {
            if (usize::from(k) + i + (event.clock as usize / 11)) % 3 != 0 {
                out[2] += 1;
            }
        }
        if event.victim == Some(i as u8) {
            out[1] += 1;
        }
    }
    out
}
fn alive(kills: &[HeroKill], i: usize, clock: f64) -> bool {
    !kills.iter().any(|k| {
        k.victim == Some(i as u8) && k.clock <= clock && clock < k.clock + death_duration(k.clock)
    })
}
fn position(i: usize, t: f64) -> [f64; 2] {
    // A fictional bottom-lane carry who groups around the river after laning.
    let way = [
        (0., -6800., -6200.),
        (75., -3500., -6600.),
        (170., 2500., -6600.),
        (350., 5100., -5900.),
        (500., 3100., -4300.),
        (625., 1600., -2500.),
        (760., -700., -450.),
        (900., 2600., 1800.),
        (1060., -2300., -1000.),
        (1190., -4200., 2250.),
        (1320., 400., 900.),
        (1460., 2800., 4300.),
        (1640., 4600., 5200.),
        (END, 6900., 6750.),
    ];
    let index = way.partition_point(|w| w.0 <= t).clamp(1, way.len() - 1);
    let (a, ax, ay) = way[index - 1];
    let (b, bx, by) = way[index];
    let p = ((t - a) / (b - a)).clamp(0., 1.);
    let phase = t / 17. + i as f64 * 1.4;
    let mut x = ax + (bx - ax) * p + phase.sin() * 430.;
    let mut y = ay + (by - ay) * p + (phase * 0.69).cos() * 380.;
    if i % 5 == 1 || i % 5 == 4 {
        if t < 600. {
            std::mem::swap(&mut x, &mut y);
        }
        x += 850. * (t / 90. + i as f64).sin();
        y += 750.;
    } else if i % 5 == 3 && t < 600. {
        let mid = -5600. + (t / 600.).min(1.) * 7100.;
        x = mid + phase.sin() * 650.;
        y = mid + phase.cos() * 620.;
    } else if i % 5 == 2 {
        x -= 730.;
        y += 620.;
    }
    if i >= 5 {
        if t < 600. {
            x = -x;
            y = -y;
        } else {
            x += 1000. + 900. * phase.sin();
            y += 1400. + 850. * phase.cos();
        }
    }
    [x.clamp(-7900., 7900.), y.clamp(-7900., 7900.)]
}
fn ability_states(i: usize, t: f64) -> Value {
    let mut v = json!({});
    for (s, name) in SPELLS[i].iter().enumerate() {
        let level = if s == 3 {
            (t / 430.).floor().clamp(0., 3.) as u64
        } else {
            (1. + (t / (165. + s as f64 * 65.)).floor()).clamp(1., 4.) as u64
        };
        let cd = if s == 3 {
            (90. - t % 118.).max(0.)
        } else {
            (14. - (t + s as f64 * 7.) % 27.).max(0.)
        };
        let passive = (i == 0 && s == 2)
            || (i == 1 && s == 2)
            || (i == 2 && s == 2)
            || (i == 3 && s == 2)
            || (i == 4 && s == 2)
            || (i == 5 && s == 3)
            || (i == 7 && s == 2);
        v[format!("ability{s}")] = json!({"name":name,"level":level,"cooldown":if passive{0.}else{cd},
            "max_cooldown":if s==3{90}else{14},"can_cast":level>0&&(passive||cd==0.),
            "passive":passive,"mana_cost":if s==3{200}else{100}});
    }
    v
}
fn inventory(t: f64) -> Value {
    let owned = ITEMS
        .iter()
        .filter(|(clock, id)| *clock <= t && !(*id == "boots" && t >= 440.))
        .map(|(_, id)| *id)
        .collect::<Vec<_>>();
    let mut v = json!({});
    for slot in 0..6 {
        let name = owned
            .get(slot)
            .map(|s| format!("item_{s}"))
            .unwrap_or("empty".into());
        v[format!("slot{slot}")] = json!({"name":name,"cooldown":if name=="item_manta"{(26.-t%36.).max(0.)}else{0.},
            "can_cast":true,"charges":if name=="item_magic_wand"{(t as u64/9)%20}else{0}});
    }
    v
}
fn raw(kills: &[HeroKill], t: f64) -> Value {
    let mut radiant = 0u64;
    let mut dire = 0u64;
    for e in kills.iter().take_while(|k| k.clock <= t) {
        if e.killer.is_some_and(|k| k < 5) {
            radiant += 1
        } else {
            dire += 1
        }
    }
    let mut raw = json!({"map":{"clock_time":t,"radiant_score":radiant,"dire_score":dire},
        "player":{"team2":{},"team3":{}},"hero":{"team2":{},"team3":{}},
        "dk2b_draft":{},"dk2b_offline_replay":true,"abilities":ability_states(0,t),"items":inventory(t)});
    let rates = [665., 390., 328., 592., 472., 605., 540., 390., 325., 315.];
    let xp = [805., 588., 492., 735., 647., 752., 722., 572., 486., 459.];
    for i in 0..10 {
        let [k, d, a] = counts(kills, i, t);
        let side = if i < 5 { "radiant" } else { "dire" };
        let [x, y] = position(i, t);
        let living = alive(kills, i, t);
        let form = (t / 55. + i as f64).sin() * 45.;
        let gpm = (rates[i] + form - 80. * (1. - t / END)).max(150.) as u64;
        let xpm = (xp[i] + form * 0.8).max(130.) as u64;
        let total = (600. + t * gpm as f64 / 60.) as u64;
        let gold = (160. + (t * (2.4 + i as f64 * 0.19)) % 2600.) as u64;
        let level = (1. + t * (xpm as f64 / 780.) / 86.).floor().clamp(1., 30.) as u64;
        let max_hp = 650 + level * 72;
        let max_mana = 320 + level * 36;
        let hp = if living {
            (max_hp as f64 * (0.55 + 0.4 * (t / 26. + i as f64).sin().abs())) as u64
        } else {
            0
        };
        let mana = (max_mana as f64 * (0.38 + 0.58 * (t / 72. + i as f64).cos().abs())) as u64;
        let name = format!("npc_dota_hero_{}", HEROES[i]);
        let player = json!({"team_name":side,"team_slot":i%5,"kills":k,"deaths":d,"assists":a,"gold":gold,
            "gpm":gpm,"xpm":xpm,"total_gold":total,"net_worth":total.saturating_sub(150*d),
            "total_xp":(t*xpm as f64/60.) as u64,"last_hits":(t*(gpm as f64/660.)/4.8) as u64,
            "denies":(t/(110.+i as f64*7.)) as u64,"observer_wards":(t/if matches!(i,2|8|9){120.}else{470.}) as u64,
            "sentry_wards":(t/if matches!(i,2|8|9){95.}else{550.}) as u64,"wards_destroyed":(t/(380.+i as f64*19.)) as u64,
            "camps_stacked":(t/(250.+i as f64*60.)) as u64,"rune_pickups":(t/(170.+i as f64*12.)) as u64,
            "tower_kills":(t/(800.+i as f64*85.)) as u64,"roshan_kills":if i==0&&t>1300.{1}else{0}});
        let hero = json!({"name":name,"level":level,"max_health":max_hp,"health":hp,"max_mana":max_mana,
            "mana":mana,"alive":living,"xpos":x,"ypos":y,"buyback_cost":140+level*38,
            "dk2b_abilities":ability_states(i,t)});
        let team_key = format!("team{}", team(i));
        let slot = format!("player{}", i % 5);
        raw["player"][&team_key][&slot] = player.clone();
        raw["hero"][&team_key][&slot] = hero.clone();
        raw["dk2b_draft"][i.to_string()] = json!({"hero":HEROES[i]});
        if i == 0 {
            for (k, v) in player.as_object().unwrap() {
                raw["player"][k] = v.clone();
            }
            for (k, v) in hero.as_object().unwrap() {
                raw["hero"][k] = v.clone();
            }
        }
    }
    raw
}
fn event(
    kind: EventKind,
    source: usize,
    target: Option<usize>,
    name: Option<&str>,
    amount: Option<f64>,
) -> CombatEvent<'_> {
    CombatEvent {
        kind,
        source: Some(HEROES[source]),
        source_team: Some(team(source)),
        target: target.map(|i| HEROES[i]),
        target_team: target.map(team),
        name,
        amount,
        damage_type: Some(if source % 3 == 0 { 1 } else { 2 }),
    }
}
fn recommendations() -> RecommendationHistory {
    let entries = [
        (
            195.,
            "balance",
            "phase_boots",
            "Build movement speed for safe lane pressure.",
        ),
        (
            370.,
            "farm",
            "maelstrom",
            "Clear waves faster and accelerate the first timing.",
        ),
        (
            840.,
            "survival",
            "manta",
            "A dispel gives you a way out of silences.",
        ),
        (
            1190.,
            "damage",
            "butterfly",
            "Use the gold lead to strengthen sustained attacks.",
        ),
        (
            1580.,
            "balance",
            "abyssal_blade",
            "Lock down the enemy carry after Omnislash.",
        ),
    ]
    .into_iter()
    .enumerate()
    .map(
        |(i, (clock, intent, item, reason))| RecommendationRevision {
            id: i as i64,
            packet_id: (clock / 3.) as i64,
            clock: Some(clock),
            intent: intent.into(),
            purchases: vec![PurchaseOption {
                item: item.into(),
                reason: reason.into(),
                ..Default::default()
            }],
        },
    )
    .collect();
    RecommendationHistory {
        entries,
        omitted: 0,
    }
}
fn recorded_examples() -> RecommendationHistory {
    let entries = [
        (420., "save_allies", "glimmer_cape", "Protect a targeted ally or safely channel Death Ward."),
        (840., "mobility", "force_staff", "Reposition allies away from Axe or Pudge."),
        (1260., "protect_channel", "black_king_bar", "Reduce interruption risk while channeling."),
    ].into_iter().enumerate().map(|(i,(clock,intent,item,reason))| RecommendationRevision {
        id:i as i64, packet_id:i as i64, clock:Some(clock), intent:intent.into(),
        purchases: vec![PurchaseOption { item:item.into(), reason:reason.into(), ..Default::default() }],
    }).collect();
    RecommendationHistory { entries, omitted:0 }
}
fn vision() -> VisionActions {
    let mut players = BTreeMap::new();
    let mut wards = Vec::new();
    for i in 0..10 {
        let mut p = ActionPlayer {
            hero: Some(HEROES[i].into()),
            team: Some(team(i)),
            ..Default::default()
        };
        for minute in 0..32 {
            let count = 85 + ((minute * 19 + i * 43) % 135) as u64;
            p.bins.insert(minute as i32, count);
            for (key, n) in [
                (1, count * 6 / 10),
                (4, count * 2 / 10),
                (6, count / 10),
                (16, count - (count * 6 / 10 + count * 2 / 10 + count / 10)),
            ] {
                *p.orders.entry(key).or_default() += n;
            }
        }
        players.insert(i as u8, p);
        for n in 0..if matches!(i, 2 | 8 | 9) { 7 } else { 2 } {
            let placed = 105. + n as f64 * 237. + i as f64 * 19.;
            if placed > END {
                continue;
            }
            let [x, y] = position(i, placed);
            wards.push(Ward {
                team: team(i),
                owner: Some(i as u8),
                sentry: n % 3 == 1,
                x,
                y,
                placed,
                removed: Some((placed + 330.).min(END)),
                killer: None,
            });
        }
    }
    wards.sort_by(|a, b| a.placed.total_cmp(&b.placed));
    VisionActions {
        players,
        wards,
        duration: END,
    }
}
fn zone(x: f64, y: f64) -> &'static str {
    if (x - y).abs() < 1500. {
        "mid"
    } else if y < -3700. || x > 4200. {
        "bot"
    } else if y > 3700. || x < -4200. {
        "top"
    } else {
        "unclassified"
    }
}

#[derive(Default)]
struct DemoIcons {
    cache: HashMap<String, TextureHandle>,
}
fn hash(s: &str) -> u32 {
    s.bytes()
        .fold(2166136261, |h, b| (h ^ b as u32).wrapping_mul(16777619))
}
fn color_mix(a: [u8; 3], b: [u8; 3], t: f32) -> Color32 {
    let t = t.clamp(0., 1.);
    let x = |i: usize| (a[i] as f32 + (b[i] as f32 - a[i] as f32) * t) as u8;
    Color32::from_rgb(x(0), x(1), x(2))
}
fn icon_image(kind: &str, name: &str) -> ColorImage {
    let h = hash(name);
    let palette = [
        [196, 75, 52],
        [75, 151, 201],
        [124, 180, 114],
        [217, 172, 77],
        [168, 111, 200],
        [81, 193, 183],
    ];
    let base = palette[(h % 6) as usize];
    let (w, ht) = if kind == "heroes" {
        (80, 48)
    } else if kind == "items" {
        (64, 44)
    } else {
        (48, 48)
    };
    let mut pixels = Vec::with_capacity(w * ht);
    for y in 0..ht {
        for x in 0..w {
            let u = (x as f32 + 0.5) / w as f32 * 2. - 1.;
            let v = (y as f32 + 0.5) / ht as f32 * 2. - 1.;
            let d = (u * u + v * v).sqrt();
            let grain = ((x * 73 + y * 151 + (h as usize & 255)) % 17) as f32 / 140.;
            let mut c = color_mix([21, 23, 27], base, (1. - d).max(0.) * 0.75 + grain);
            // Abstract game-colored art, not copied or fetched hero portraits.
            let mark = if kind == "heroes" {
                let mask = (u.abs() * 0.76 + (v + 0.08).abs() * 0.6) < 0.57;
                mask && (v > -0.7) && !(u.abs() < 0.10 && v > 0.2)
            } else if h % 3 == 0 {
                (u.abs() + v.abs()) > 0.33 && (u.abs() + v.abs()) < 0.68
            } else if h % 3 == 1 {
                (u + v * 0.6).abs() < 0.11 && v.abs() < 0.73
                    || (v - u * 0.3).abs() < 0.10 && u.abs() < 0.42
            } else {
                (d - 0.48).abs() < 0.13 || (u * v).abs() < 0.045 && d < 0.46
            };
            if mark {
                c = color_mix(base, [250, 231, 188], (1. - v) * 0.34 + grain);
            }
            if kind == "heroes" && v > -0.07 && v < 0.08 && (u.abs() > 0.12 && u.abs() < 0.37) {
                c = Color32::from_rgb(248, 226, 163);
            }
            if x <= 1 || y <= 1 || x + 2 >= w || y + 2 >= ht {
                c = color_mix(base, [23, 20, 20], 0.45);
            }
            pixels.push(c);
        }
    }
    ColorImage::new([w, ht], pixels)
}
impl Icons for DemoIcons {
    fn get(&mut self, ctx: &egui::Context, kind: &str, name: &str) -> Option<TextureHandle> {
        if name.is_empty() || name == "empty" {
            return None;
        }
        let id = format!("{kind}/{name}");
        Some(
            self.cache
                .entry(id.clone())
                .or_insert_with(|| {
                    ctx.load_texture(
                        format!("dota-demo-{id}"),
                        assets::icon(kind, name.trim_start_matches("item_").trim_start_matches("npc_dota_hero_"))
                            .and_then(|b| image::load_from_memory(b).ok())
                            .map(|im| { let rgba=im.thumbnail(128,96).to_rgba8(); ColorImage::from_rgba_unmultiplied([rgba.width() as usize,rgba.height() as usize],rgba.as_raw()) })
                            .unwrap_or_else(|| icon_image(kind, name)),
                        TextureOptions::LINEAR,
                    )
                })
                .clone(),
        )
    }
}
struct DemoCatalog;
impl Catalog for DemoCatalog {
    fn definition(&self, _kind: &str, _name: &str) -> Option<Value> {
        None
    }
    fn attach_tooltip(
        &self,
        response: &egui::Response,
        _painted: egui::Rect,
        kind: &str,
        name: &str,
        status: Option<(String, Color32)>,
    ) -> bool {
        let title = dota_review::hero_title(name.trim_start_matches("item_"));
        let hint = status
            .map(|(s, _)| format!("{title}\n{s}"))
            .unwrap_or_else(|| format!("{title} ({kind})"));
        response.clone().on_hover_text(hint);
        true
    }
}
fn segment(p: [f32; 2], a: [f32; 2], b: [f32; 2]) -> f32 {
    let vx = b[0] - a[0];
    let vy = b[1] - a[1];
    let t = ((p[0] - a[0]) * vx + (p[1] - a[1]) * vy) / (vx * vx + vy * vy);
    let t = t.clamp(0., 1.);
    ((p[0] - a[0] - t * vx).powi(2) + (p[1] - a[1] - t * vy).powi(2)).sqrt()
}
fn terrain() -> ColorImage {
    const N: usize = 384;
    let mut pixels = Vec::with_capacity(N * N);
    let lanes = [
        ([0.12, 0.88], [0.15, 0.17]),
        ([0.15, 0.17], [0.88, 0.12]),
        ([0.12, 0.88], [0.83, 0.85]),
        ([0.83, 0.85], [0.88, 0.12]),
        ([0.12, 0.88], [0.88, 0.12]),
    ];
    for y in 0..N {
        for x in 0..N {
            let p = [x as f32 / N as f32, y as f32 / N as f32];
            let [u, v] = p;
            let noise = ((x.wrapping_mul(73856093) ^ y.wrapping_mul(19349663)) % 97) as f32 / 97.;
            let grove = ((u * 53.).sin() * (v * 51.).cos() + 1.) * 0.5;
            let radiant = v > u;
            let mut c = if radiant {
                color_mix([18, 39, 31], [64, 88, 48], grove * 0.55 + noise * 0.22)
            } else {
                color_mix([38, 29, 30], [85, 58, 44], grove * 0.53 + noise * 0.23)
            };
            let river = (v - u + 0.035 * (u * 15.).sin()).abs();
            if river < 0.047 {
                c = color_mix(
                    [24, 45, 55],
                    [73, 100, 112],
                    noise * 0.22 + (1. - river / 0.047) * 0.5,
                );
            }
            let lane = lanes
                .iter()
                .map(|(a, b)| segment(p, *a, *b))
                .fold(10., f32::min);
            if lane < 0.018 {
                c = color_mix([99, 84, 61], [139, 115, 81], noise * 0.55);
            }
            for (bx, by, base) in [(0.12, 0.88, [57, 103, 75]), (0.88, 0.12, [121, 61, 52])] {
                let d = (u - bx).hypot(v - by);
                if d < 0.07 {
                    c = color_mix(base, [148, 139, 102], (1. - d / 0.07) * 0.6 + noise * 0.16);
                }
                if (u - bx).abs() < 0.023 && (v - by).abs() < 0.023 {
                    c = color_mix(base, [229, 204, 139], 0.7);
                }
            }
            // Jungle texture and subtle contour grain; authored schematic, not Valve terrain.
            if lane >= 0.021 && river >= 0.052 && grove > 0.7 && noise > 0.58 {
                c = c.gamma_multiply(0.74);
            }
            pixels.push(c);
        }
    }
    ColorImage::new([N, N], pixels)
}

struct RecordedFrame {
    clock: f64,
    state: Value,
}
pub struct DotaDemo {
    recorded_frames: Option<Vec<RecordedFrame>>,
    bounds: [f64; 2],
    local_hero: String,
    map_metadata: Option<(Value, String)>,
    result: String,
    clock: f64,
    playing: bool,
    last_time: Option<f64>,
    combat: Combat,
    timeline: ArchiveTimeline,
    activity: ActivityAnalytics,
    graphs: Vec<GraphSample>,
    recs: RecommendationHistory,
    stats: OfflineStats,
    tracks: Tracks,
    icons: DemoIcons,
    terrain: Option<TextureHandle>,
}
impl Default for DotaDemo {
    fn default() -> Self {
        Self::recorded().unwrap_or_else(Self::synthetic)
    }
}
impl DotaDemo {
    fn synthetic() -> Self {
        let kills = sample_kills();
        let mut timeline = ArchiveTimeline::default();
        for k in &kills {
            if k.killer == Some(0) {
                timeline.events.push(LocalCombatEvent {
                    clock: k.clock,
                    kind: LocalCombatKind::Kill,
                    other_slot: k.victim.map(i64::from),
                });
            }
            if k.victim == Some(0) {
                timeline.events.push(LocalCombatEvent {
                    clock: k.clock,
                    kind: LocalCombatKind::Death,
                    other_slot: k.killer.map(i64::from),
                });
                timeline.tavern.push(TavernInterval {
                    start: k.clock,
                    end: k.clock + death_duration(k.clock),
                });
            }
        }
        let mut activity = ActivityState::default();
        let mut collector = OfflineStatsCollector::default();
        let mut tracks = Tracks::default();
        let mut graphs = Vec::new();
        let mut zone_history = Vec::new();
        let mut zones = BTreeMap::<&str, f64>::new();
        let mut kill_at = 0;
        let mut item_at = 0;
        for tick in (0..=END as u32).step_by(3) {
            let t = tick as f64;
            let frame = raw(&kills, t);
            activity.observe(1, t, &frame);
            collector.observe_frame(t, &frame);
            replay_tracks::append(&mut tracks, t, &frame);
            if tick % 15 == 0 {
                graphs.push(dota_review::graph_sample(t, &frame));
            }
            if tick > 0 && alive(&kills, 0, t) && alive(&kills, 0, t - 3.) {
                let [x, y] = position(0, t);
                let z = zone(x, y);
                *zones.entry(z).or_default() += 3.;
                zone_history.push(ZoneSlice {
                    zone: z.into(),
                    until: t,
                    seconds: 3.,
                });
            }
            while let Some(k) = kills.get(kill_at).filter(|k| k.clock <= t) {
                let a = k.killer.unwrap() as usize;
                let b = k.victim.unwrap() as usize;
                collector.observe_event(
                    k.clock,
                    event(
                        EventKind::HeroDamage,
                        a,
                        Some(b),
                        Some(SPELLS[a][0]),
                        Some(450. + ((a + b) * 61) as f64),
                    ),
                );
                collector
                    .observe_event(k.clock, event(EventKind::HeroDeath, a, Some(b), None, None));
                kill_at += 1;
            }
            while let Some((when, item)) = ITEMS.get(item_at).filter(|(when, _)| *when <= t) {
                collector
                    .observe_event(*when, event(EventKind::Purchase, 0, None, Some(item), None));
                item_at += 1;
            }
            if tick > 0 && tick % 15 == 0 {
                for i in 0..10 {
                    let target = if i < 5 {
                        5 + (i + tick as usize / 15) % 5
                    } else {
                        (i + tick as usize / 15) % 5
                    };
                    let amount = 90. + ((i * 37 + tick as usize / 3 * 29) % 430) as f64;
                    collector.observe_event(
                        t,
                        event(
                            EventKind::HeroDamage,
                            i,
                            Some(target),
                            Some(SPELLS[i][(tick as usize / 15 + i) % 4]),
                            Some(amount),
                        ),
                    );
                    if tick % 30 == 0 {
                        let ability = SPELLS[i][(i + tick as usize / 30) % 4];
                        collector.observe_event(
                            t,
                            event(EventKind::AbilityCast, i, None, Some(ability), None),
                        );
                    }
                    if matches!(i, 1 | 4 | 7 | 8 | 9) && tick % 45 == 0 {
                        collector.observe_event(
                            t,
                            event(
                                EventKind::Stun,
                                i,
                                Some(target),
                                Some(SPELLS[i][0]),
                                Some(1.5 + (i % 3) as f64 * 0.5),
                            ),
                        );
                    }
                    if matches!(i, 0 | 2 | 9) && tick % 30 == 0 {
                        collector.observe_event(
                            t,
                            event(
                                EventKind::HeroHealing,
                                i,
                                Some((i / 5) * 5 + (i + 1) % 5),
                                Some(SPELLS[i][1]),
                                Some(amount * 0.45),
                            ),
                        );
                    }
                    if tick % 60 == 0 {
                        collector.observe_event(
                            t,
                            event(
                                EventKind::GoldGain,
                                i,
                                None,
                                Some("Lane creeps"),
                                Some(180. + (i % 4) as f64 * 22.),
                            ),
                        );
                        collector.observe_event(
                            t,
                            event(
                                EventKind::XpGain,
                                i,
                                None,
                                Some("Creeps"),
                                Some(290. + (i % 4) as f64 * 48.),
                            ),
                        );
                        collector.observe_event(
                            t,
                            event(EventKind::ItemUse, i, None, Some("magic_wand"), None),
                        );
                    }
                    if tick % 180 == 0 {
                        collector.observe_event(
                            t,
                            event(
                                EventKind::BuildingDamage,
                                i,
                                None,
                                Some("tower"),
                                Some(200. + (i % 4) as f64 * 85.),
                            ),
                        );
                        if i > 0 {
                            collector.observe_event(
                                t,
                                event(
                                    EventKind::Purchase,
                                    i,
                                    None,
                                    Some(
                                        [
                                            "blink",
                                            "arcane_boots",
                                            "force_staff",
                                            "black_king_bar",
                                            "magic_wand",
                                        ][i % 5],
                                    ),
                                    None,
                                ),
                            );
                        }
                    }
                }
            }
            if [390, 750, 1140, 1590].contains(&tick) {
                collector.observe_event(
                    t,
                    event(
                        EventKind::Objective(ObjectiveKind::Building),
                        0,
                        None,
                        Some("npc_dota_badguys_tower1_bot"),
                        None,
                    ),
                );
            }
            if tick == 1320 {
                collector.observe_event(
                    t,
                    event(
                        EventKind::Objective(ObjectiveKind::Roshan),
                        0,
                        None,
                        Some("npc_dota_roshan"),
                        None,
                    ),
                );
            }
        }
        let mut activity = activity.data;
        activity.items = ITEMS
            .iter()
            .map(|(clock, item)| dota_review::activity::ItemMoment {
                clock: *clock,
                item: (*item).into(),
            })
            .collect();
        activity.zones = zones
            .into_iter()
            .map(|(zone, seconds)| ZoneTime {
                zone: zone.into(),
                seconds,
            })
            .collect();
        activity.zone_history = zone_history;
        let mut stats = collector.finish();
        stats.vision_actions = vision();
        stats.advanced.lane_known = true;
        for i in 0..10 {
            for tick in (3..=600).step_by(3) {
                if alive(&kills, i, tick as f64) {
                    let [x, y] = position(i, tick as f64);
                    let lane = match zone(x, y) {
                        "top" => 0,
                        "mid" => 1,
                        "bot" => 2,
                        _ => 3,
                    };
                    stats.advanced.lane_seconds[i][lane] += 3;
                }
            }
        }
        Self {
            recorded_frames: None,
            bounds: [0., END],
            local_hero: HEROES[0].into(),
            map_metadata: None,
            result: "Win".into(),
            clock: 1458.,
            playing: false,
            last_time: None,
            combat: Combat {
                heroes: std::array::from_fn(|i| Some(HEROES[i].into())),
                party_names: Default::default(),
                kills,
            },
            timeline,
            activity,
            graphs,
            recs: recommendations(),
            stats,
            tracks,
            icons: Default::default(),
            terrain: None,
        }
    }
}
impl DotaDemo {
    fn recorded() -> Option<Self> {
        // This is a prefiltered, public-demo fixture, not a raw report or archive.
        let mut bytes = Vec::new();
        flate2::read::GzDecoder::new(&include_bytes!("../fixtures/dota.json.gz")[..]).take(8*1024*1024).read_to_end(&mut bytes).ok()?;
        let mut j: Value = serde_json::from_slice(&bytes).ok()?;
        if j["version"].as_u64()? != 1 {
            return None;
        }
        let bounds = [j["first"].as_f64()?, j["last"].as_f64()?];
        if !(bounds[0].is_finite() && bounds[1].is_finite() && bounds[1] > bounds[0]) {
            return None;
        }
        let focus = j["focus"].as_u64()? as usize;
        let heroes: [Option<String>; 10] = serde_json::from_value(j["heroes"].take()).ok()?;
        let local_hero = heroes.get(focus)?.as_ref()?.clone();
        let map_metadata=Some((j["game_version"].clone(),j["map_name"].as_str()?.to_owned()));
        let result = j["result"].as_str()?.to_owned();
        let kills: Vec<HeroKill> = serde_json::from_value(j["kills"].take()).ok()?;
        let tracks: Tracks = serde_json::from_value(j["tracks"].take()).ok()?;
        let activity: ActivityAnalytics = serde_json::from_value(j["activity"].take()).ok()?;
        let graphs: Vec<GraphSample> = serde_json::from_value(j["graphs"].take()).ok()?;
        let stats: OfflineStats = serde_json::from_value(j["stats"].take()).ok()?;
        let recorded_frames = j["frames"]
            .take()
            .as_array()?
            .iter()
            .map(|f| {
                Some(RecordedFrame {
                    clock: f["clock"].as_f64()?,
                    state: f["state"].clone(),
                })
            })
            .collect::<Option<Vec<_>>>()?;
        if recorded_frames.len() < 30
            || !stats.has_data()
            || graphs.is_empty()
            || recorded_frames.windows(2).any(|e| e[0].clock >= e[1].clock)
        {
            return None;
        }
        let mut timeline = ArchiveTimeline::default();
        for k in &kills {
            if k.killer == Some(focus as u8) {
                timeline.events.push(LocalCombatEvent {
                    clock: k.clock,
                    kind: LocalCombatKind::Kill,
                    other_slot: k.victim.map(i64::from),
                });
            }
            if k.victim == Some(focus as u8) {
                timeline.events.push(LocalCombatEvent {
                    clock: k.clock,
                    kind: LocalCombatKind::Death,
                    other_slot: k.killer.map(i64::from),
                });
                // Use the observed alive/dead track, not estimates for respawn.
                let end = tracks[focus]
                    .iter()
                    .skip_while(|p| p[0] < k.clock)
                    .skip_while(|p| p[3] > 0.5)
                    .find(|p| p[3] > 0.5)
                    .map(|p| p[0])
                    .unwrap_or(bounds[1]);
                if end > k.clock {
                    timeline.tavern.push(TavernInterval {
                        start: k.clock,
                        end,
                    });
                }
            }
        }
        let clock = bounds[1];
        Some(Self {
            recorded_frames: Some(recorded_frames),
            bounds,
            local_hero,
            map_metadata,
            result,
            clock,
            playing: false,
            last_time: None,
            combat: Combat {
                heroes,
                party_names: Default::default(),
                kills,
            },
            timeline,
            activity,
            graphs,
            recs: recorded_examples(),
            stats,
            tracks,
            icons: Default::default(),
            terrain: None,
        })
    }
    pub fn is_anonymized(&self) -> bool {
        self.recorded_frames.is_some()
    }
    pub fn kda(&self) -> String { dota_review::hud::kda(&self.displayed_raw()) }
    pub fn clock(&self) -> f64 {
        self.clock
    }
    fn displayed_raw(&self) -> Value {
        if let Some(frames) = &self.recorded_frames {
            let i = frames
                .partition_point(|f| f.clock <= self.clock)
                .saturating_sub(1);
            let mut raw = frames[i].state.clone();
            if let Some((version,name))=&self.map_metadata { raw["dk2b_game_version"]=version.clone(); raw["map"]["name"]=name.clone().into(); }
            raw
        } else {
            raw(&self.combat.kills, self.clock)
        }
    }
    pub fn overlay(&mut self, ui: &mut Ui) {
        let raw = self.displayed_raw();
        let hud = &DemoCatalog;
        use dota_review::hud;
        ui.label(egui::RichText::new("LIVE HUD PREVIEW").small().strong().color(dota_review::theme::MINT));
        ui.label(egui::RichText::new(dota_review::clock_label(self.clock)).monospace().small());
        egui::Frame::new().fill(Color32::from_rgba_unmultiplied(35, 29, 29, 205)).corner_radius(6.).inner_margin(6.).show(ui, |ui| {
            ui.horizontal(|ui| {
                hud::portrait(ui, &mut self.icons, hud, &self.local_hero, egui::vec2(48.,32.),1., &raw);
                ui.vertical(|ui| { ui.strong(hud::hero_name(&self.local_hero,hud,dota_review::i18n::lang(ui))); ui.monospace(hud::kda(&raw)); });
            });
            hud::bars(ui, &raw, 1., 12.);
            ui.horizontal(|ui| { ui.label(format!("Gold {}", hud::num(&raw,"/player/gold"))); ui.label(format!("Lv {}", hud::num(&raw,"/hero/level"))); });
            hud::archive_slots(ui, &raw, &mut self.icons, hud, 1., false);
        });

    }
    pub fn draw(&mut self, ui: &mut Ui) {
        let now = ui.input(|i| i.time);
        if self.playing {
            if let Some(old) = self.last_time {
                self.clock = (self.clock + (now - old).clamp(0., 0.25) * 8.).min(self.bounds[1]);
            }
            if self.clock >= self.bounds[1] {
                self.playing = false;
            } else {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(40));
            }
        }
        self.last_time = Some(now);
        let mut seek = None;
        ui.horizontal_wrapped(|ui| {
            ui.heading("Dota 2 · Match review");
            if self.is_anonymized() {
                ui.label(egui::RichText::new("Anonymized real match").color(dota_review::theme::GOLD))
                    .on_hover_text("Real sampled replay metrics; identities removed. Three explicitly labeled example suggestions, not recorded AI advice.");
            } else {
                ui.label(egui::RichText::new("Illustrative replay").color(dota_review::theme::GOLD))
                    .on_hover_text("Synthetic data and schematic map. No real match or account is used.");
            }
            ui.separator();
            if ui
                .button(if self.playing { "Pause" } else { "Play ×8" })
                .clicked()
            {
                if self.clock >= self.bounds[1] {
                    self.clock = self.bounds[0];
                }
                self.playing = !self.playing;
                ui.ctx().request_repaint();
            }
            if ui.small_button("−30s").clicked() {
                seek = Some(self.clock - 30.);
            }
            if ui.small_button("+30s").clicked() {
                seek = Some(self.clock + 30.);
            }
            ui.label(
                egui::RichText::new(dota_review::clock_label(self.clock))
                    .strong()
                    .color(dota_review::theme::MINT)
                    .monospace(),
            );
        });
        let (chosen, _) = dota_review::timeline::rail(
            ui,
            self.bounds,
            self.clock,
            &self.timeline,
            &self.combat.heroes,
            ui.id().with("demo-timeline"),
            Some(timeline_analytics::Analytics {
                items: &self.activity.items,
                deaths: &[],
                icons: &mut self.icons,
                chat: &DemoCatalog,
                local_hero: Some(&self.local_hero),
            }),
        );
        if let Some(t) = chosen.or(seek) {
            self.clock = t.clamp(self.bounds[0], self.bounds[1]);
            self.playing = false;
        }
        let tab = offline_stats::tabs(ui, "dota-demo");
        ui.separator();
        let mut raw = self.displayed_raw();
        replay_tracks::apply_recent(&mut raw, &self.tracks, Some(self.clock));
        let tex = self.terrain.get_or_insert_with(|| {
            ui.ctx().load_texture("Dota terrain", assets::terrain().and_then(|b| dota_review::review_map::decode(b).ok()).unwrap_or_else(terrain), TextureOptions::LINEAR)
        });
        let background = assets::terrain().filter(|b| dota_review::review_map::hash_matches(b)).and_then(|_| dota_review::review_map::background(tex.id(), &raw)).unwrap_or_else(|| MapBackground {
            texture: tex.id(),
            min_x: -9000.,
            max_x: 9000.,
            min_y: -9000.,
            max_y: 9000.,
            label: "Illustrative terrain / schematic map".into(),
            approximate: false,
        });
        let mut chosen = None;
        if tab == Tab::Overview {
            let data = Overview {
                raw: &raw,
                result: &self.result,
                mode: if self.is_anonymized() {
                    "Recorded match"
                } else {
                    "All Pick"
                },
                end_clock: Some(self.bounds[1]),
                clock: Some(self.clock),
                peers: &[],
                combat: Some(&self.combat),
                analytics: Some(Analytics {
                    graphs: &self.graphs,
                    recommendations: &self.recs,
                    activity: &self.activity,
                    background: Some(&background),
                    vision: Some(&self.stats.vision_actions),
                }),
            };
            if ui.available_width() >= 790. && ui.available_height() >= 350. {
                let area = ui.available_rect_before_wrap();
                let fit_id = ui.id().with("dota-demo-dashboard");
                dashboard::fit(ui, area, fit_id, "dota-overview", |ui| {
                    chosen = dashboard::show(ui, &data, false, &mut self.icons, &DemoCatalog);
                });
                ui.advance_cursor_after_rect(area);
            } else {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        chosen = dashboard::show(ui, &data, true, &mut self.icons, &DemoCatalog);
                    });
            }
        } else if tab == Tab::Teamfights {
            chosen = offline_stats::show_teamfights_with_map(
                ui,
                &self.stats,
                &mut self.icons,
                Some(&background),
            );
        } else if tab == Tab::Vision {
            chosen = dota_review::vision_actions::show_with_map(
                ui,
                &self.stats.vision_actions,
                &mut self.icons,
                Some(&background),
            );
        } else {
            chosen = offline_stats::show(ui, tab, &self.stats, &mut self.icons);
        }
        if let Some(t) = chosen {
            self.clock = t.clamp(self.bounds[0], self.bounds[1]);
            self.playing = false;
            ui.ctx().request_repaint();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn anonymized_real_fixture_is_the_primary_demo() {
        let d = DotaDemo::default();
        assert!(
            d.is_anonymized(),
            "Fixture must parse through the production replay analytics types"
        );
        assert_eq!(d.local_hero, "witch_doctor");
        assert_eq!(d.combat.kills.len(), 85);
        assert!(d.recorded_frames.as_ref().unwrap().len() > 200);
        assert_eq!(d.stats.players.len(), 10);
        let raw = d.displayed_raw();
        assert_eq!(raw["hero"]["name"], "npc_dota_hero_witch_doctor");
        assert!(raw["items"].is_object());
        assert_eq!(d.recs.entries.len(), 3);
        assert_eq!(dota_review::hud::kda(&raw), "12/6/20");
        assert_eq!(raw["map"]["radiant_score"], 48);
        assert_eq!(raw["map"]["dire_score"], 37);
        assert_eq!(dota_review::review_map::verified_build(&raw), Some("7052"));
    }
}
