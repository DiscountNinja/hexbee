//! Room presence numbering — shared by tavern and citadel hexes.
//!
//! When a room lists the same archetype more than once, the program expands
//! instance keys (`Ogre#1`) and numbers display labels (`Ogre Soldier 1`).

use std::collections::HashMap;

/// Expand repeated archetype ids into stable instance keys.
///
/// `["Ogre", "Ogre", "queen"]` → `[("Ogre#1","Ogre"), ("Ogre#2","Ogre"), ("queen","queen")]`
/// A type that appears only once stays unadorned.
pub fn expand_occupant_instances(ids: &[String]) -> Vec<(String, String)> {
    let mut counts: HashMap<&str, usize> = HashMap::new();
    for id in ids {
        *counts.entry(id.as_str()).or_insert(0) += 1;
    }
    let mut seen: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::with_capacity(ids.len());
    for id in ids {
        let total = counts.get(id.as_str()).copied().unwrap_or(1);
        let n = seen.entry(id.as_str()).or_insert(0);
        *n += 1;
        let instance = if total > 1 {
            format!("{id}#{}", *n)
        } else {
            id.clone()
        };
        out.push((instance, id.clone()));
    }
    out
}

/// Strip a trailing `#n` instance suffix for archetype / sheet lookup.
pub fn archetype_id(instance_or_id: &str) -> &str {
    match instance_or_id.rsplit_once('#') {
        Some((base, rest)) if !base.is_empty() && rest.chars().all(|c| c.is_ascii_digit()) => base,
        _ => instance_or_id,
    }
}

/// Number display labels when the same base name appears more than once in this roster.
///
/// Order is preserved. Unique names stay unnumbered.
pub fn number_display_labels(entries: &[(String, String)]) -> Vec<(String, String)> {
    let mut name_counts: HashMap<&str, usize> = HashMap::new();
    for (_, name) in entries {
        *name_counts.entry(name.as_str()).or_insert(0) += 1;
    }
    let mut name_seen: HashMap<&str, usize> = HashMap::new();
    let mut out = Vec::with_capacity(entries.len());
    for (id, name) in entries {
        let total = name_counts.get(name.as_str()).copied().unwrap_or(1);
        let label = if total > 1 {
            let n = name_seen.entry(name.as_str()).or_insert(0);
            *n += 1;
            format!("{name} {}", *n)
        } else {
            name.clone()
        };
        out.push((id.clone(), label));
    }
    out
}

/// Convenience: number a flat list of base names (combat waves, etc.).
pub fn number_names(base_names: &[String]) -> Vec<String> {
    let entries: Vec<(String, String)> = base_names
        .iter()
        .enumerate()
        .map(|(i, n)| (format!("_{i}"), n.clone()))
        .collect();
    number_display_labels(&entries)
        .into_iter()
        .map(|(_, label)| label)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn expand_repeats_only() {
        let ids = vec![
            "Ogre".into(),
            "Ogre".into(),
            "queen".into(),
        ];
        let got = expand_occupant_instances(&ids);
        assert_eq!(
            got,
            vec![
                ("Ogre#1".into(), "Ogre".into()),
                ("Ogre#2".into(), "Ogre".into()),
                ("queen".into(), "queen".into()),
            ]
        );
    }

    #[test]
    fn number_three_same_name() {
        let entries = vec![
            ("a".into(), "Ogre Soldier".into()),
            ("b".into(), "Ogre Soldier".into()),
            ("c".into(), "Ogre Soldier".into()),
        ];
        let labels: Vec<_> = number_display_labels(&entries)
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Ogre Soldier 1".to_string(),
                "Ogre Soldier 2".to_string(),
                "Ogre Soldier 3".to_string(),
            ]
        );
    }

    #[test]
    fn number_only_duplicates_mixed_with_unique() {
        let entries = vec![
            ("o1".into(), "Ogre Soldier".into()),
            ("q".into(), "Seraphine".into()),
            ("o2".into(), "Ogre Soldier".into()),
        ];
        let labels: Vec<_> = number_display_labels(&entries)
            .into_iter()
            .map(|(_, l)| l)
            .collect();
        assert_eq!(
            labels,
            vec![
                "Ogre Soldier 1".to_string(),
                "Seraphine".to_string(),
                "Ogre Soldier 2".to_string(),
            ]
        );
    }

    #[test]
    fn single_ogre_unnumbered() {
        let entries = vec![("o".into(), "Ogre Soldier".into())];
        let labels = number_display_labels(&entries);
        assert_eq!(labels[0].1, "Ogre Soldier");
    }

    #[test]
    fn archetype_id_strips_hash() {
        assert_eq!(archetype_id("Ogre#2"), "Ogre");
        assert_eq!(archetype_id("queen"), "queen");
        assert_eq!(archetype_id("Ogre_patrol"), "Ogre_patrol");
    }

    #[test]
    fn number_names_goblin_wave() {
        let bases = vec!["Goblin".into(); 3];
        assert_eq!(
            number_names(&bases),
            vec![
                "Goblin 1".to_string(),
                "Goblin 2".to_string(),
                "Goblin 3".to_string(),
            ]
        );
    }
}
