//! Opt-in export of one authorized archive: only game statistics and official
//! catalog names leave the temporary local parse. No raw telemetry is emitted.
use ravenswatch_buddy::plugin;
use serde_json::{Map, Value, json};
use std::{
    collections::{BTreeMap, BTreeSet},
    path::PathBuf,
};

const STATS: &[&str] = &[
    "chapter",
    "level",
    "hero_rank",
    "hp",
    "max_hp",
    "armor",
    "attack_power",
    "crit_chance",
    "crit_damage",
    "shards",
    "rerolls",
    "revives",
    "hero_deaths",
    "hero_revives",
    "token_revives",
    "altar_revives",
    "hero_count",
    "deathdoor_hero_count",
    "game_difficulty",
    "game_session_size",
    "reported_players",
    "damage",
    "enemy_hits",
    "enemy_kills",
    "unknown_target_damage",
    "scenery_damage",
    "hits_taken",
    "damage_taken",
    "attack_power_basic",
    "attack_power_primary",
    "attack_power_secondary",
    "attack_power_defensive",
    "crit_chance_basic",
    "crit_chance_primary",
    "crit_chance_secondary",
    "crit_chance_defensive",
];
const KINDS: &[&str] = &[
    "attack", "power", "special", "defense", "trait", "ultimate", "dash", "other",
];
fn normalize(raw: &str) -> String {
    let raw = raw.strip_prefix("Skill_").unwrap_or(raw);
    let compact: String = raw.chars().filter(char::is_ascii_alphanumeric).collect();
    let raw = compact.strip_prefix("SkillController").unwrap_or(&compact);
    if raw.eq_ignore_ascii_case("DefenseMoreShot") {
        return "defensemoreshots".into();
    }
    for (prefix, ability) in [
        ("Primary", "Power"),
        ("Secondary", "Special"),
        ("Defensive", "Defense"),
        ("Basic", "Attack"),
        ("AttackController", "Attack"),
    ] {
        if let Some(tail) = raw.strip_prefix(prefix) {
            return format!("{ability}{tail}").to_ascii_lowercase();
        }
    }
    raw.to_ascii_lowercase()
}
struct Catalog {
    heroes: BTreeSet<String>,
    items: BTreeMap<String, String>,
    talents: BTreeMap<String, BTreeMap<String, (String, String)>>,
    labels: Vec<String>,
}
impl Catalog {
    fn load() -> Result<Self, Box<dyn std::error::Error>> {
        let root =
            PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../../mod-ravenswatch/data");
        let read = |name| -> Result<Value, Box<dyn std::error::Error>> {
            Ok(serde_json::from_slice(&std::fs::read(root.join(name))?)?)
        };
        let heroes = read("heroes.json")?
            .as_object()
            .ok_or("Invalid hero catalog")?
            .values()
            .filter_map(Value::as_str)
            .map(str::to_owned)
            .collect::<BTreeSet<_>>();
        let items = read("items.json")?
            .as_object()
            .ok_or("Invalid item catalog")?
            .values()
            .filter(|x| x["rarity"] != "Powerups")
            .filter_map(|x| Some((x["id"].as_str()?.into(), x["name"].as_str()?.into())))
            .collect::<BTreeMap<String, String>>();
        let mut talents = BTreeMap::new();
        let raw = read("talents.json")?;
        for (hero, entries) in raw.as_object().ok_or("Invalid talents")? {
            let mut map = BTreeMap::new();
            for t in entries.as_array().into_iter().flatten() {
                if let (Some(key), Some(name)) = (t["key"].as_str(), t["name"].as_str()) {
                    map.insert(normalize(key), (key.to_owned(), name.to_owned()));
                }
            }
            talents.insert(hero.clone(), map);
        }
        let mut labels = items.values().cloned().collect::<Vec<_>>();
        labels.extend(
            talents
                .values()
                .flat_map(|map| map.values().map(|(_, name)| name.clone())),
        );
        labels.sort_by_key(|name| std::cmp::Reverse(name.len()));
        labels.dedup();
        Ok(Self {
            heroes,
            items,
            talents,
            labels,
        })
    }
}
fn numeric(row: &Value, key: &str, out: &mut Map<String, Value>) {
    let v = &row[key];
    if v.as_f64().is_some_and(|n| n.is_finite() && n.abs() <= 1e12) {
        out.insert(key.to_owned(), v.clone());
    }
}
fn clean_row(row: &Value, i: usize, catalog: &Catalog) -> Value {
    let mut out = Map::new();
    let hero = row["hero_name"]
        .as_str()
        .filter(|name| catalog.heroes.contains(*name))
        .map(str::to_owned)
        .unwrap_or_else(|| {
            if i == 0 {
                "Unknown hero".into()
            } else {
                format!("Ally {i}")
            }
        });
    out.insert("hero_name".into(), json!(hero));
    for key in STATS {
        numeric(row, key, &mut out);
    }
    for kind in KINDS {
        for prefix in ["dealt_", "enemy_damage_", "enemy_hits_", "enemy_kills_"] {
            numeric(row, &format!("{prefix}{kind}"), &mut out);
        }
    }
    for key in ["peer_partial", "local_confirmed", "is_session_host"] {
        if row[key].is_boolean() {
            out.insert(key.into(), row[key].clone());
        }
    }
    if i > 0 {
        out.insert("slot".into(), json!(i));
    }
    if row["bridge_provider"] == "native" {
        out.insert("bridge_provider".into(), json!("native"));
    }
    if let Some(saved) = row["saved_damage"].as_object() {
        let safe = saved
            .iter()
            .filter(|(k, v)| {
                (KINDS.contains(&k.as_str()) || k.as_str() == "total")
                    && v.as_f64().is_some_and(|n| n >= 0. && n <= 1e12)
            })
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect::<Map<_, _>>();
        out.insert("saved_damage".into(), Value::Object(safe));
    }
    let mut stacks = Map::new();
    if let Some(raw) = row["review_stacks"]
        .as_object()
        .or_else(|| row["item_stacks"].as_object())
    {
        for (id, count) in raw {
            if catalog.items.contains_key(id) && count.as_u64().is_some_and(|n| n <= 1000) {
                stacks.insert(id.clone(), count.clone());
            }
        }
    } else if let Some(grants) = row["grant_totals"].as_str() {
        for s in grants.split('|') {
            if let Some((id, n)) = s.trim().split_once('=')
                && catalog.items.contains_key(id)
                && let Ok(n) = n.parse::<u64>()
                && n <= 1000
            {
                stacks.insert(id.into(), json!(n));
            }
        }
    } else if let Some(active) = row["active_items"].as_str() {
        let mut counts = BTreeMap::<&str, u64>::new();
        for id in active.split('|').map(str::trim) {
            if catalog.items.contains_key(id) {
                *counts.entry(id).or_default() += 1;
            }
        }
        for (id, n) in counts {
            if n <= 1000 {
                stacks.insert(id.into(), json!(n));
            }
        }
    }
    if !stacks.is_empty() {
        out.insert("item_stacks".into(), Value::Object(stacks));
    }
    if let Some(canonical) = catalog.talents.get(&hero) {
        if let Some(saved) = row["saved_talents"].as_array() {
            let safe = saved
                .iter()
                .filter_map(|t| {
                    let name = t["name"].as_str()?;
                    let tier = t["tier"].as_u64().filter(|n| *n <= 4)?;
                    canonical
                        .values()
                        .find(|(_, known)| known == name)
                        .map(|(_, known)| json!({"name":known,"tier":tier}))
                })
                .collect::<Vec<_>>();
            if !safe.is_empty() {
                out.insert("saved_talents".into(), json!(safe));
            }
        } else {
            let held = row["held_talents"]
                .as_str()
                .unwrap_or_default()
                .split('|')
                .map(str::trim)
                .filter_map(|raw| canonical.get(&normalize(raw)).map(|(k, _)| k.as_str()))
                .collect::<Vec<_>>();
            if !held.is_empty() {
                out.insert("held_talents".into(), json!(held.join("|")));
            }
            let tiers = row["talent_tiers"]
                .as_str()
                .unwrap_or_default()
                .split('|')
                .filter_map(|raw| {
                    let (id, n) = raw.trim().split_once('=')?;
                    let n = n.parse::<u64>().ok().filter(|n| *n <= 4)?;
                    let (key, _) = canonical.get(&normalize(id))?;
                    Some(format!("{key}={n}"))
                })
                .collect::<Vec<_>>();
            if !tiers.is_empty() {
                out.insert("talent_tiers".into(), json!(tiers.join("|")));
            }
        }
    }
    Value::Object(out)
}
fn sanitize(run: &Value, catalog: &Catalog) -> Result<Value, Box<dyn std::error::Error>> {
    let source = run["frames"]
        .as_array()
        .filter(|v| !v.is_empty())
        .ok_or("Empty recording")?;
    let ms = |f: &Value| f["ms"].as_u64().unwrap_or(0);
    let end = ms(source.last().unwrap());
    let mut indices = BTreeSet::from([0, source.len() - 1]);
    let mut last = 0;
    for (i, f) in source.iter().enumerate() {
        let t = ms(f);
        if t >= last + 5000 || f["gap"] == true {
            indices.insert(i);
            last = t;
        }
    }
    let result = run["result"]
        .as_str()
        .filter(|s| ["Victory", "Defeat", "Finished", "Recorded"].contains(s))
        .unwrap_or("Recorded");
    let marks = run["marks"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let at = m["ms"].as_u64().filter(|t| *t <= end)?;
            let kind = m["kind"].as_str().filter(|k| {
                [
                    "Chapter", "Talent", "Item", "Choice", "Loss", "Gap", "Result", "Level", "Boss",
                ]
                .contains(k)
            })?;
            indices.insert(source.partition_point(|f| ms(f) <= at).saturating_sub(1));
            let raw = m["label"].as_str().unwrap_or_default();
            // Never retain the original free-form label. Copy only a canonical catalog
            // value or one of the fixed public event descriptions.
            let label = match kind {
                "Result" => result.to_owned(),
                "Chapter" => [
                    "Chapter 1",
                    "Chapter 2",
                    "Chapter 3",
                    "Epilogue",
                    "Chapter closed",
                    "Chapter opened",
                ]
                .iter()
                .find(|v| raw == **v)
                .copied()
                .unwrap_or("Chapter transition")
                .into(),
                "Item" | "Talent" | "Loss" => catalog
                    .labels
                    .iter()
                    .find(|name| raw.contains(name.as_str()))
                    .map(|n| {
                        if kind == "Loss" {
                            format!("Lost {n}")
                        } else {
                            n.clone()
                        }
                    })
                    .unwrap_or_else(|| {
                        match kind {
                            "Item" => "Item acquired",
                            "Talent" => "Talent selected",
                            _ => "Item lost",
                        }
                        .into()
                    }),
                "Boss" => "Boss encounter".into(),
                "Choice" => "Choice offered".into(),
                "Gap" => "Recording gap".into(),
                "Level" => "Level increased".into(),
                _ => "Run event".into(),
            };
            Some(json!({"ms":at,"kind":kind,"label":label}))
        })
        .collect::<Vec<_>>();
    let frames = indices
        .into_iter()
        .map(|i| {
            let f = &source[i];
            let rows = f["party"]
                .as_array()
                .into_iter()
                .flatten()
                .take(4)
                .enumerate()
                .map(|(i, row)| clean_row(row, i, catalog))
                .collect::<Vec<_>>();
            json!({"ms":ms(f),"party":rows,"gap":f["gap"]==true,"offers":"","advice":""})
        })
        .filter(|f| f["party"].as_array().is_some_and(|p| !p.is_empty()))
        .collect::<Vec<_>>();
    let timing = run["timing"]
        .as_str()
        .filter(|s| ["Game", "Estimated", "Recorded"].contains(s))
        .unwrap_or("Recorded");
    Ok(
        json!({"id":"public-demo-run","parts":["public-demo-run"],"archived":true,"when":"2000-01-01T12:00:00+00:00","result":result,"frames":frames,"marks":marks,"save":null,"offset":0,"timing":timing,"wall_ms":run["wall_ms"].as_u64().unwrap_or(end)}),
    )
}
fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args_os().skip(1);
    let src = PathBuf::from(args.next().ok_or("Usage: raven-export ARCHIVE OUTPUT")?);
    let out = PathBuf::from(args.next().ok_or("Output path required")?);
    if args.next().is_some() {
        return Err("Unexpected argument".into());
    }
    let name = src
        .file_name()
        .and_then(|s| s.to_str())
        .filter(|s| plugin::archive_name(s))
        .ok_or("Expected finalized original archive")?;
    let id = name.strip_suffix(".jsonl.zst").unwrap();
    let isolated = tempfile::tempdir()?;
    let recordings = isolated.path().join("recordings");
    std::fs::create_dir(&recordings)?;
    plugin::verify_archive(&mut std::fs::File::open(&src)?)?;
    std::fs::copy(&src, recordings.join(name))?;
    let run = plugin::index_report(isolated.path(), id, 0)?;
    let safe = sanitize(&run, &Catalog::load()?)?;
    let mut output = serde_json::to_vec(&safe)?;
    output.push(b'\n');
    std::fs::write(&out, output)?;
    println!(
        "Anonymized public demo: {} sampled frames, {} events",
        safe["frames"].as_array().unwrap().len(),
        safe["marks"].as_array().unwrap().len()
    );
    Ok(())
}
