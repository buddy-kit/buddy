//! Portable data only. Plugins own validation and activation of game-specific goals.
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::{collections::BTreeSet, io::Read, path::Path};
pub const FORMAT: &str = "buddybuild-v1";
pub const MAX: usize = 65536;

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Build {
    pub format: String,
    pub version: u32,
    pub plugin: String,
    pub build_version: i32,
    pub name: String,
    pub build: Value,
}

// Check keys before serde_json can collapse duplicates.
struct Check(u8);
impl<'de> serde::de::DeserializeSeed<'de> for Check {
    type Value = ();
    fn deserialize<D: serde::Deserializer<'de>>(self, d: D) -> Result<(), D::Error> {
        d.deserialize_any(self)
    }
}
impl<'de> serde::de::Visitor<'de> for Check {
    type Value = ();
    fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str("JSON")
    }
    fn visit_map<A: serde::de::MapAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
        if self.0 >= 16 {
            return Err(serde::de::Error::custom("Too deep"));
        }
        let mut keys = BTreeSet::new();
        while let Some(k) = a.next_key::<String>()? {
            if !keys.insert(k) {
                return Err(serde::de::Error::custom("Duplicate field"));
            }
            a.next_value_seed(Check(self.0 + 1))?;
        }
        Ok(())
    }
    fn visit_seq<A: serde::de::SeqAccess<'de>>(self, mut a: A) -> Result<(), A::Error> {
        if self.0 >= 16 {
            return Err(serde::de::Error::custom("Too deep"));
        }
        while a.next_element_seed(Check(self.0 + 1))?.is_some() {}
        Ok(())
    }
    fn visit_str<E>(self, _: &str) -> Result<(), E> {
        Ok(())
    }
    fn visit_bool<E>(self, _: bool) -> Result<(), E> {
        Ok(())
    }
    fn visit_u64<E>(self, _: u64) -> Result<(), E> {
        Ok(())
    }
    fn visit_i64<E>(self, _: i64) -> Result<(), E> {
        Ok(())
    }
    fn visit_f64<E>(self, _: f64) -> Result<(), E> {
        Ok(())
    }
    fn visit_unit<E>(self) -> Result<(), E> {
        Ok(())
    }
}
impl Build {
    pub fn parse(bytes: &[u8], plugin: &str) -> Result<Self, String> {
        use serde::de::DeserializeSeed;
        if bytes.len() > MAX {
            return Err("Build exceeds 64 KiB".into());
        }
        Check(0)
            .deserialize(&mut serde_json::Deserializer::from_slice(bytes))
            .map_err(|e| e.to_string())?;
        let b: Self = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
        if b.format != "buddy.build"
            || b.version != 1
            || b.build_version < 1
            || b.plugin != plugin
            || plugin.len() > 63
            || !plugin
                .as_bytes()
                .first()
                .is_some_and(u8::is_ascii_lowercase)
            || !plugin
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-')
            || b.name.trim().is_empty()
            || b.name.chars().count() > 80
            || b.name.chars().any(char::is_control)
            || !b.build.as_object().is_some_and(|o| !o.is_empty())
        {
            return Err("Invalid or incompatible Buddy build".into());
        }
        Ok(b)
    }
    pub fn read(path: &Path, plugin: &str) -> Result<Self, String> {
        if !path
            .symlink_metadata()
            .is_ok_and(|m| m.is_file() && m.len() <= MAX as u64)
        {
            return Err("Invalid build file".into());
        }
        let mut bytes = vec![];
        std::fs::File::open(path)
            .and_then(|f| f.take(MAX as u64 + 1).read_to_end(&mut bytes))
            .map_err(|e| e.to_string())?;
        Self::parse(&bytes, plugin)
    }
}
#[test]
fn one_bounded_plan() {
    let s = r#"{"format":"buddy.build","version":1,"plugin":"demo","build_version":1,"name":"Élan","build":{"a":[2,1]}}"#;
    let parse = |s: &str| Build::parse(s.as_bytes(), "demo");
    assert_eq!(parse(s).unwrap().build["a"][0], 2);
    for invalid in [
        s.replace("demo", "other"),
        s.replace("version\":1", "version\":2"),
        s.replace("[2,1]", "1,\"a\":2"),
        s.replace("[2,1]", &format!("{}0{}", "[".repeat(15), "]".repeat(15))),
        format!("{s}[]"),
        " ".repeat(MAX + 1),
    ] {
        assert!(parse(&invalid).is_err())
    }
}
