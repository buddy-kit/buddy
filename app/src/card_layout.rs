//! Optional data-only presentation hints. Unknown hints stay out of labels.
use super::ShareCard;

pub(super) fn hint<'a>(card: &'a ShareCard, key: &str) -> Option<&'a str> {
    card.stats
        .iter()
        .find(|(k, _)| k == key)
        .map(|(_, v)| v.as_str())
}

pub(super) fn metrics(card: &ShareCard) -> impl Iterator<Item = &(String, String)> {
    card.stats.iter().filter(|(k, _)| !k.starts_with('@'))
}

pub(super) fn slots(card: &ShareCard) -> Option<usize> {
    hint(card, "@slots")
        .and_then(|v| v.parse().ok())
        .filter(|n| (1..=6).contains(n))
        .or_else(|| {
            card.cells
                .iter()
                .any(|c| {
                    c.label.eq_ignore_ascii_case("item")
                        || c.tooltip.as_deref().is_some_and(|s| s.contains(" | Slot "))
                })
                .then_some(6)
        })
}

#[derive(Default)]
pub(super) struct Layout<'a> {
    pub groups: Vec<(&'a str, &'a str)>,
    pub scope: Option<&'a str>,
    pub subtitle: Option<(&'a str, &'a str)>,
}

impl<'a> Layout<'a> {
    pub fn from_card(card: &'a ShareCard) -> Self {
        let groups: Vec<_> = card
            .stats
            .iter()
            .filter_map(|(k, v)| Some((k.strip_prefix("@group:")?, v.as_str())))
            .collect();
        if groups.is_empty() && hint(card, "@scope").is_none() {
            return legacy(&card.plugin_id);
        }
        Self {
            groups,
            scope: hint(card, "@scope"),
            subtitle: None,
        }
    }

    pub fn total(&self, card: &ShareCard) -> usize {
        metrics(card)
            .filter(|(key, _)| {
                self.groups
                    .iter()
                    .any(|(field, _)| key.eq_ignore_ascii_case(field))
            })
            .filter_map(|(_, n)| n.parse::<u16>().ok())
            .map(usize::from)
            .sum()
    }
    pub fn summary(&self, card: &ShareCard) -> String {
        metrics(card)
            .map(|(key, value)| {
                if let Some((field, prefix)) = self.subtitle
                    && key.eq_ignore_ascii_case(field)
                {
                    return format!("{prefix}{value}");
                }
                let name = self
                    .groups
                    .iter()
                    .find(|(field, _)| key.eq_ignore_ascii_case(field))
                    .map_or_else(|| key.clone(), |(_, title)| title.to_lowercase());
                format!("{value} {name}")
            })
            .collect::<Vec<_>>()
            .join("  ·  ")
    }
}

// Read cards sent before the optional hints existed.
fn legacy(plugin: &str) -> Layout<'static> {
    match plugin {
        "ravenswatch" => Layout {
            groups: vec![("talents", "Talents"), ("items", "Magical objects")],
            scope: Some("hero"),
            subtitle: None,
        },
        "hades2" => Layout {
            groups: vec![("boons", "Boons"), ("hammers", "Hammers")],
            scope: None,
            subtitle: Some(("aspect", "Aspect of ")),
        },
        _ => Layout::default(),
    }
}
