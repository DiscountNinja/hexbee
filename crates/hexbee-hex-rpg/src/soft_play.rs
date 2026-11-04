//! Soft scene interests, entities, and dispositions for a session save.

use hexbee_provider::{complete_json_with_retry, LlmClient};
use hexbee_store::{
    SoftEntity, SoftInterest, SoftInterestKind, SoftSave, SoftScene, SoftSceneSource,
};
use rand::Rng;
use serde::Deserialize;

use crate::state::Location;

/// Scene id used in save YAML for a location.
pub fn scene_id(loc: Location) -> &'static str {
    match loc {
        Location::Outside => "outside",
        Location::MainHall => "main_hall",
        Location::Kitchen => "kitchen",
        Location::Upstairs => "upstairs",
        Location::StorageRoom => "storage_room",
    }
}

#[allow(dead_code)]
pub fn location_from_scene(id: &str) -> Option<Location> {
    match id {
        "outside" => Some(Location::Outside),
        "main_hall" | "main" | "hall" => Some(Location::MainHall),
        "kitchen" => Some(Location::Kitchen),
        "upstairs" => Some(Location::Upstairs),
        "storage_room" | "storage" => Some(Location::StorageRoom),
        _ => None,
    }
}

/// Ensure the current location has a soft scene file. Seeds from canon hints or invents.
pub async fn ensure_scene(
    soft: &mut SoftSave,
    loc: Location,
    world_md: &str,
    llm: Option<&dyn LlmClient>,
) -> SoftScene {
    let id = scene_id(loc).to_string();
    if let Some(existing) = soft.scenes.get(&id) {
        return existing.clone();
    }
    let seeded = seed_from_canon(&id, world_md);
    let scene = if let Some(scene) = seeded {
        scene
    } else if let Some(llm) = llm {
        invent_scene(llm, &id, loc.display_name(), world_md)
            .await
            .unwrap_or_else(|| fallback_invented(&id, loc))
    } else {
        fallback_invented(&id, loc)
    };
    soft.upsert_scene(scene.clone());
    scene
}

fn seed_from_canon(scene_id: &str, world_md: &str) -> Option<SoftScene> {
    let lower = world_md.to_lowercase();
    if !canon_mentions_place(scene_id, &lower) {
        return None;
    }
    let mut interests = Vec::new();
    match scene_id {
        "main_hall" => {
            if lower.contains("kitty") || lower.contains("cat") {
                interests.push(interest(
                    "kitty",
                    SoftInterestKind::Creature,
                    "sleeping kitty by the fireplace",
                    None,
                ));
            }
            if lower.contains("hum") || lower.contains("sally") {
                interests.push(interest(
                    "sally_hum",
                    SoftInterestKind::Character,
                    "Sally humming while she works",
                    Some("sally"),
                ));
            }
            interests.push(interest(
                "stool_near_hearth",
                SoftInterestKind::Object,
                "stool by the hearth",
                None,
            ));
            interests.push(interest(
                "bar",
                SoftInterestKind::Object,
                "bar",
                None,
            ));
            interests.push(interest(
                "groll",
                SoftInterestKind::Character,
                "cloaked figure sitting apart",
                Some("groll"),
            ));
            interests.push(interest(
                "sally",
                SoftInterestKind::Character,
                "woman working the tables",
                Some("sally"),
            ));
        }
        "kitchen" => {
            if lower.contains("cook") || lower.contains("goblin") {
                interests.push(interest(
                    "cook",
                    SoftInterestKind::Creature,
                    "female goblin cook",
                    None,
                ));
            }
            interests.push(interest(
                "stew_pot",
                SoftInterestKind::Object,
                "stew pot",
                None,
            ));
        }
        "outside" => {
            interests.push(interest(
                "dewr",
                SoftInterestKind::Character,
                "goblin at the door",
                Some("dewr"),
            ));
            interests.push(interest(
                "tavern_door",
                SoftInterestKind::Object,
                "tavern door",
                None,
            ));
        }
        "upstairs" => {
            interests.push(interest(
                "room_doors",
                SoftInterestKind::Object,
                "room doors",
                None,
            ));
            if lower.contains("chambermaid") || lower.contains("maid") {
                interests.push(interest(
                    "chambermaid",
                    SoftInterestKind::Character,
                    "chambermaid",
                    None,
                ));
            }
        }
        "storage_room" => {
            interests.push(interest(
                "crates",
                SoftInterestKind::Object,
                "crates",
                None,
            ));
        }
        _ => {}
    }
    if interests.is_empty() {
        return None;
    }
    Some(SoftScene {
        id: scene_id.to_string(),
        source: SoftSceneSource::Canon,
        interests,
    })
}

fn canon_mentions_place(scene_id: &str, lower: &str) -> bool {
    match scene_id {
        "main_hall" => lower.contains("main hall") || lower.contains("tavern"),
        "kitchen" => lower.contains("kitchen"),
        "outside" => lower.contains("outside") || lower.contains("street"),
        "upstairs" => lower.contains("upstairs") || lower.contains("bedroom"),
        "storage_room" => lower.contains("storage"),
        _ => false,
    }
}

fn interest(
    id: &str,
    kind: SoftInterestKind,
    label: &str,
    r#ref: Option<&str>,
) -> SoftInterest {
    SoftInterest {
        id: id.into(),
        kind,
        label: label.into(),
        r#ref: r#ref.map(str::to_string),
    }
}

fn fallback_invented(id: &str, loc: Location) -> SoftScene {
    SoftScene {
        id: id.to_string(),
        source: SoftSceneSource::Invented,
        interests: vec![interest(
            "fixture",
            SoftInterestKind::Object,
            &format!("something ordinary in the {}", loc.display_name()),
            None,
        )],
    }
}

async fn invent_scene(
    llm: &dyn LlmClient,
    id: &str,
    place: &str,
    world_md: &str,
) -> Option<SoftScene> {
    let system = "Invent atmosphere for a TTRPG room. Return ONLY JSON:\n\
{\"interests\":[{\"id\":\"slug\",\"kind\":\"character|creature|object\",\"label\":\"short phrase\"}]}\n\
2 to 5 interests. No amulet, password, gold reward, or quest finish. Fit the place.";
    let blurb: String = world_md.chars().take(400).collect();
    let user = format!("Place id: {id}\nPlace name: {place}\nCanon blurb:\n{blurb}");
    let id = id.to_string();
    complete_json_with_retry(llm, system, &user, 2, move |raw| {
        parse_invented(&id, raw)
    })
    .await
}

#[derive(Deserialize)]
struct InventJson {
    interests: Vec<InventInterest>,
}

#[derive(Deserialize)]
struct InventInterest {
    id: String,
    kind: String,
    label: String,
}

fn parse_invented(scene_id: &str, raw: &str) -> Option<SoftScene> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    let parsed: InventJson = serde_json::from_str(&raw[start..=end]).ok()?;
    let mut interests = Vec::new();
    for item in parsed.interests.into_iter().take(5) {
        if leaks_plot(&item.label) || leaks_plot(&item.id) {
            continue;
        }
        let kind = match item.kind.to_lowercase().as_str() {
            "character" | "person" | "npc" => SoftInterestKind::Character,
            "creature" | "animal" | "monster" => SoftInterestKind::Creature,
            "object" | "item" | "thing" => SoftInterestKind::Object,
            "place" => SoftInterestKind::Place,
            _ => continue,
        };
        let id = sanitize_id(&item.id);
        if id.is_empty() {
            continue;
        }
        interests.push(SoftInterest {
            id,
            kind,
            label: item.label.trim().chars().take(80).collect(),
            r#ref: None,
        });
    }
    if interests.is_empty() {
        return None;
    }
    Some(SoftScene {
        id: scene_id.to_string(),
        source: SoftSceneSource::Invented,
        interests,
    })
}

fn leaks_plot(text: &str) -> bool {
    let lower = text.to_lowercase();
    ["amulet", "password", "quest", "reward gold"]
        .iter()
        .any(|w| lower.contains(w))
}

fn sanitize_id(raw: &str) -> String {
    raw.chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect::<String>()
        .trim_matches('_')
        .chars()
        .take(32)
        .collect()
}

/// Find an interest in this scene by subject word (kitty, stool, …).
pub fn find_interest<'a>(scene: &'a SoftScene, subject: &str) -> Option<&'a SoftInterest> {
    find_interest_in(&scene.interests, subject)
}

/// Match a subject against a flat interest list (epithets, ids, refs).
pub fn find_interest_in<'a>(interests: &'a [SoftInterest], subject: &str) -> Option<&'a SoftInterest> {
    let subject = subject.trim().to_lowercase();
    if subject.is_empty() {
        return None;
    }
    // Exact id / ref first.
    if let Some(hit) = interests.iter().find(|i| {
        i.id == subject || i.r#ref.as_deref() == Some(subject.as_str())
    }) {
        return Some(hit);
    }
    // Phrase match — require 3+ chars so short tokens like "in"/"at" do not hit "sitting".
    if subject.chars().count() < 3 {
        return None;
    }
    interests.iter().find(|i| {
        let label = i.label.to_lowercase();
        label_contains_phrase(&label, &subject)
            || (i.id.len() >= 3 && subject.contains(&i.id))
            || i.r#ref.as_ref().is_some_and(|r| {
                r.len() >= 3 && (subject.contains(r.as_str()) || label_contains_phrase(r, &subject))
            })
    })
}

fn label_contains_phrase(label: &str, phrase: &str) -> bool {
    if label.contains(phrase) {
        return true;
    }
    // Word-boundary-ish: every phrase token appears in order in the label tokens.
    let needle: Vec<&str> = phrase.split_whitespace().filter(|w| !w.is_empty()).collect();
    if needle.is_empty() {
        return false;
    }
    let hay: Vec<&str> = label.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    hay.windows(needle.len())
        .any(|win| win.iter().zip(needle.iter()).all(|(a, b)| a == b))
}

/// Create or update an entity after a lasting interaction.
pub fn touch_entity(
    soft: &mut SoftSave,
    scene_id: &str,
    interest: &SoftInterest,
    flags: &[&str],
    stats: &[(&str, serde_yaml::Value)],
) -> SoftEntity {
    let key_scene = scene_id.to_string();
    let mut entity = soft
        .get_entity(scene_id, &interest.id)
        .cloned()
        .unwrap_or_else(|| SoftEntity {
            id: interest.id.clone(),
            scene: key_scene,
            kind: interest.kind,
            label: interest.label.clone(),
            stats: Default::default(),
            flags: Vec::new(),
        });
    for flag in flags {
        if !entity.flags.iter().any(|f| f == *flag) {
            entity.flags.push((*flag).to_string());
        }
    }
    for (k, v) in stats {
        entity.stats.insert((*k).to_string(), v.clone());
    }
    soft.upsert_entity(entity.clone());
    entity
}

/// Disposition threshold that grants `follow_pc` on a soft creature.
/// Matches [`hexbee_store::Dispositions::SCORE_MAX`].
pub const FOLLOW_DISPOSITION: i32 = 5;

/// Grant follow when disposition is high enough (program grant, not LLM).
pub fn maybe_grant_follow(soft: &mut SoftSave, entity_id: &str, seat: &str) -> bool {
    let score = soft.dispositions.score_toward(entity_id, seat);
    if score < FOLLOW_DISPOSITION {
        return false;
    }
    let Some(mut entity) = soft.entities.values().find(|e| e.id == entity_id).cloned() else {
        return false;
    };
    if entity.flags.iter().any(|f| f == "follow_pc") {
        return false;
    }
    entity.flags.push("follow_pc".into());
    soft.upsert_entity(entity);
    soft.mark_dirty();
    true
}

/// Move soft followers into the acting PC's room; narrate enter/leave.
pub fn tick_followers(
    soft: &mut SoftSave,
    viewer: Location,
    rng: &mut impl rand::Rng,
) -> Vec<String> {
    let viewer_id = scene_id(viewer).to_string();
    let mut lines = Vec::new();
    let ids: Vec<String> = soft
        .entities
        .values()
        .filter(|e| e.flags.iter().any(|f| f == "follow_pc"))
        .map(|e| e.id.clone())
        .collect();
    for id in ids {
        let Some(mut entity) = soft.entities.values().find(|e| e.id == id).cloned() else {
            continue;
        };
        let from = entity.scene.clone();
        if from == viewer_id {
            // Occasionally wander off even when following (small chance).
            if rng.gen_bool(0.08) {
                let opts = [
                    Location::MainHall,
                    Location::Kitchen,
                    Location::Outside,
                    Location::Upstairs,
                ];
                let dest = opts[rng.gen_range(0..opts.len())];
                if dest != viewer {
                    let old_key = SoftSave::entity_key(&from, &id);
                    soft.entities.remove(&old_key);
                    entity.scene = scene_id(dest).into();
                    lines.push(crate::transit::narrate_soft_transit(
                        &entity.label,
                        false,
                        viewer,
                    ));
                    soft.upsert_entity(entity);
                }
            }
            continue;
        }
        // Follow into the PC's room.
        let old_key = SoftSave::entity_key(&from, &id);
        soft.entities.remove(&old_key);
        entity.scene = viewer_id.clone();
        lines.push(crate::transit::narrate_soft_transit(
            &entity.label,
            true,
            viewer,
        ));
        soft.upsert_entity(entity);
    }
    if !lines.is_empty() {
        soft.mark_dirty();
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn main_hall_seeds_kitty_from_canon() {
        let md = include_str!("../canon/world.md");
        let scene = seed_from_canon("main_hall", md).expect("seed");
        assert!(scene.interests.iter().any(|i| i.id == "kitty"));
        assert_eq!(scene.source, SoftSceneSource::Canon);
    }

    #[test]
    fn unknown_place_without_prose_is_none() {
        assert!(seed_from_canon("moon_base", "a quiet village").is_none());
    }

    #[test]
    fn place_absent_from_canon_does_not_seed() {
        assert!(seed_from_canon("kitchen", "# Desert\n\nSand only.").is_none());
    }

    #[tokio::test]
    async fn invent_fallback_when_pack_has_no_place() {
        let mut soft = SoftSave::default();
        let scene = ensure_scene(
            &mut soft,
            Location::Kitchen,
            "# Sparse outpost\n\nWind and sand. No tavern rooms.",
            None,
        )
        .await;
        assert_eq!(scene.source, SoftSceneSource::Invented);
        assert!(!scene.interests.is_empty());
        assert!(!scene.interests.iter().any(|i| leaks_plot(&i.label)));
    }

    #[test]
    fn invent_json_rejects_amulet() {
        let raw = r#"{"interests":[{"id":"amulet","kind":"object","label":"glowing amulet"},{"id":"rat","kind":"creature","label":"mean rat"}]}"#;
        let scene = parse_invented("cave", raw).expect("parse");
        assert!(scene.interests.iter().all(|i| i.id != "amulet"));
        assert!(scene.interests.iter().any(|i| i.id == "rat"));
    }

    #[test]
    fn disposition_grants_follow_pc() {
        let mut soft = SoftSave::default();
        let entity = SoftEntity {
            id: "kitty".into(),
            scene: "main_hall".into(),
            label: "a tabby".into(),
            kind: SoftInterestKind::Creature,
            flags: vec![],
            stats: Default::default(),
        };
        soft.upsert_entity(entity);
        soft.dispositions.apply_delta("kitty", "pc", 5, "petted", &["pc".into()]);
        assert_eq!(soft.dispositions.score_toward("kitty", "pc"), 5);
        assert!(maybe_grant_follow(&mut soft, "kitty", "pc"));
        let e = soft.entities.values().find(|e| e.id == "kitty").unwrap();
        assert!(e.flags.iter().any(|f| f == "follow_pc"));
        assert!(!maybe_grant_follow(&mut soft, "kitty", "pc"));
    }
}
