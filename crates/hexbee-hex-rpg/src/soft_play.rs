//! Soft scene interests, entities, and dispositions for a session save.
//!
//! Soft keys are **string scene ids**, the same ids as `saves/<session>/scenes/<id>.yaml`.
//! Adapters pass their own ids (a Blackfall room id, a pack scene key). The `Location` helpers
//! are tavern conveniences that convert through [`scene_id`] and call the `*_in` form.

use hexbee_provider::{complete_json_with_retry, LlmClient};
use hexbee_store::{
    SoftEntity, SoftInterest, SoftInterestKind, SoftSave, SoftScene, SoftSceneSource,
};
use serde::{Deserialize, Serialize};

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
            interests.push(interest("bar", SoftInterestKind::Object, "bar", None));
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
            interests.push(interest("crates", SoftInterestKind::Object, "crates", None));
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

fn interest(id: &str, kind: SoftInterestKind, label: &str, r#ref: Option<&str>) -> SoftInterest {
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
    complete_json_with_retry(llm, system, &user, 2, move |raw| parse_invented(&id, raw)).await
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

/// Every interest seeded for a scene id. Empty when no soft scene exists yet.
pub fn interests_in_scene(soft: &SoftSave, scene_id: &str) -> Vec<SoftInterest> {
    soft.scenes
        .get(scene_id)
        .map(|s| s.interests.clone())
        .unwrap_or_default()
}

/// Creature interests currently seeded for a location (Present / pet targets).
pub fn creature_interests_at<'a>(
    soft: &'a SoftSave,
    loc: Location,
) -> Vec<&'a SoftInterest> {
    creature_interests_in(soft, scene_id(loc))
}

/// Creature interests for a string scene id (Present / pet targets).
pub fn creature_interests_in<'a>(soft: &'a SoftSave, scene_id: &str) -> Vec<&'a SoftInterest> {
    let Some(scene) = soft.scenes.get(scene_id) else {
        return Vec::new();
    };
    scene
        .interests
        .iter()
        .filter(|i| matches!(i.kind, SoftInterestKind::Creature))
        .collect()
}

/// True when the soft scene already lists a creature the line is about.
pub fn line_targets_soft_creature(soft: &SoftSave, loc: Location, line: &str) -> bool {
    line_targets_soft_creature_in(soft, scene_id(loc), line)
}

/// [`line_targets_soft_creature`] for a string scene id.
pub fn line_targets_soft_creature_in(soft: &SoftSave, scene_id: &str, line: &str) -> bool {
    let lower = line.to_lowercase();
    let scene = match soft.scenes.get(scene_id) {
        Some(s) => s,
        None => return false,
    };
    for word in [
        "kitty", "kitten", "cat", "cats", "dog", "dogs", "animal", "animals", "pet", "pets", "rat",
    ] {
        if !lower.split(|c: char| !c.is_alphanumeric()).any(|w| w == word) {
            continue;
        }
        if find_interest(scene, word).is_some_and(|i| {
            matches!(i.kind, SoftInterestKind::Creature)
        }) {
            return true;
        }
    }
    false
}

/// Find an interest in this scene by subject word (kitty, stool, …).
pub fn find_interest<'a>(scene: &'a SoftScene, subject: &str) -> Option<&'a SoftInterest> {
    find_interest_in(&scene.interests, subject)
}

/// Match a subject against a flat interest list (epithets, ids, refs).
pub fn find_interest_in<'a>(
    interests: &'a [SoftInterest],
    subject: &str,
) -> Option<&'a SoftInterest> {
    let subject = subject.trim().to_lowercase();
    if subject.is_empty() {
        return None;
    }
    // Exact id / ref first.
    if let Some(hit) = interests
        .iter()
        .find(|i| i.id == subject || i.r#ref.as_deref() == Some(subject.as_str()))
    {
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
    let needle: Vec<&str> = phrase
        .split_whitespace()
        .filter(|w| !w.is_empty())
        .collect();
    if needle.is_empty() {
        return false;
    }
    let hay: Vec<&str> = label
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    hay.windows(needle.len())
        .any(|win| win.iter().zip(needle.iter()).all(|(a, b)| a == b))
}

/// Fixture the Narrator listed in paint JSON (`noticed`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaintedNotice {
    pub id: String,
    pub kind: SoftInterestKind,
    pub label: String,
}

const MAX_NOTICED_PER_BEAT: usize = 4;

const QUEST_RESERVED_IDS: &[&str] = &["dewr", "sally", "groll", "dremis"];

/// Parse and validate one `noticed` array element from Narrator JSON.
pub fn accept_painted_notice(id: &str, kind: &str, label: &str) -> Option<PaintedNotice> {
    let label = label.trim();
    if label.is_empty() {
        return None;
    }
    if leaks_plot(label) || leaks_plot(id) {
        return None;
    }
    let kind = match kind.trim().to_lowercase().as_str() {
        "object" | "item" | "thing" => SoftInterestKind::Object,
        "place" => SoftInterestKind::Place,
        "creature" | "animal" => SoftInterestKind::Creature,
        // Characters / quest cast are never minted from paint.
        _ => return None,
    };
    let id = sanitize_id(id);
    if id.is_empty() || id.len() < 2 {
        return None;
    }
    if QUEST_RESERVED_IDS.contains(&id.as_str()) {
        return None;
    }
    Some(PaintedNotice {
        id,
        kind,
        label: label.chars().take(80).collect(),
    })
}

/// Parse `noticed` from a Narrator JSON object value.
pub fn parse_noticed_value(v: &serde_json::Value) -> Vec<PaintedNotice> {
    let Some(arr) = v.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in arr.iter().take(MAX_NOTICED_PER_BEAT) {
        let Some(obj) = item.as_object() else {
            continue;
        };
        let id = obj
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim();
        let kind = obj
            .get("kind")
            .and_then(|x| x.as_str())
            .unwrap_or("object")
            .trim();
        let label = obj
            .get("label")
            .and_then(|x| x.as_str())
            .unwrap_or("")
            .trim();
        if let Some(n) = accept_painted_notice(id, kind, label) {
            if !out.iter().any(|e: &PaintedNotice| e.id == n.id) {
                out.push(n);
            }
        }
    }
    out
}

/// Merge painted fixtures into the soft scene; mark entities noticed.
/// Returns how many interests were newly added.
pub fn merge_painted_notices(
    soft: &mut SoftSave,
    loc: Location,
    notices: &[PaintedNotice],
) -> usize {
    if notices.is_empty() {
        return 0;
    }
    let sid = scene_id(loc).to_string();
    if soft.scenes.get(&sid).is_none() {
        soft.upsert_scene(SoftScene {
            id: sid.clone(),
            source: SoftSceneSource::Invented,
            interests: Vec::new(),
        });
    }
    let mut added = 0;
    let mut to_touch: Vec<SoftInterest> = Vec::new();
    {
        let scene = soft.scenes.get_mut(&sid).expect("scene upserted");
        for notice in notices.iter().take(MAX_NOTICED_PER_BEAT) {
            if let Some(existing) = scene.interests.iter().find(|i| i.id == notice.id) {
                to_touch.push(existing.clone());
                continue;
            }
            let interest = SoftInterest {
                id: notice.id.clone(),
                kind: notice.kind,
                label: notice.label.clone(),
                r#ref: None,
            };
            scene.interests.push(interest.clone());
            added += 1;
            to_touch.push(interest);
        }
    }
    for interest in &to_touch {
        touch_entity(soft, &sid, interest, &["noticed"], &[]);
    }
    if added > 0 || !to_touch.is_empty() {
        soft.mark_dirty();
    }
    added
}

/// Best Object interest mentioned in the player line (longest label/id hit wins).
pub fn find_object_in_line<'a>(scene: &'a SoftScene, line: &str) -> Option<&'a SoftInterest> {
    let lower = line.to_lowercase();
    let mut best: Option<&SoftInterest> = None;
    let mut best_len = 0usize;
    for interest in &scene.interests {
        if interest.kind != SoftInterestKind::Object {
            continue;
        }
        let label = interest.label.to_lowercase();
        let id_hit = interest.id.len() >= 3 && lower.contains(&interest.id);
        let label_hit = label.len() >= 3 && (lower.contains(&label) || label_contains_phrase(&lower, &label));
        // Also match a distinctive token from the label (e.g. "journal" in "leather journal").
        let token_hit = label
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| w.len() >= 4)
            .any(|w| lower.contains(w));
        if !(id_hit || label_hit || token_hit) {
            continue;
        }
        let score = label.len().max(interest.id.len());
        if score > best_len {
            best_len = score;
            best = Some(interest);
        }
    }
    best.or_else(|| {
        // Fallback: classic furniture words against seeded interests.
        for word in ["stool", "chair", "table", "mug", "bar", "nightstand", "journal"] {
            if lower.contains(word) {
                if let Some(hit) = find_interest(scene, word) {
                    if hit.kind == SoftInterestKind::Object {
                        return Some(hit);
                    }
                }
            }
        }
        None
    })
}

/// True when the line tries to pocket / keep a soft prop (no inventory grant).
/// Bare "pick up" / "grab" are wield, not take.
pub fn wants_take_soft_object(lower: &str) -> bool {
    let t = lower.trim();
    t.contains("pocket")
        || t.contains("steal ")
        || t.starts_with("take ")
        || t.contains(" take ")
        || t.contains("keep the")
        || t.contains("keep it")
        || t.contains("put it in")
        || t.contains("stow ")
        || t.contains("into my pack")
        || t.contains("in my bag")
        || t.contains("in my inventory")
}

/// Grab / pick up / wield a soft prop as a room weapon (not inventory).
pub fn wants_wield_soft(lower: &str) -> bool {
    let t = lower.trim();
    t.contains("grab ")
        || t.contains("grab the")
        || t.contains("pick up")
        || t.contains("wield ")
        || t.contains("arm with")
        || t.contains("arm myself with")
        || (t.contains("swing the") && !t.contains("at "))
        || (t.contains("use the")
            && (t.contains("as a weapon") || t.contains("as weapon")))
}

/// Attack line that names a soft prop as the weapon.
pub fn wants_attack_with_soft(lower: &str) -> bool {
    (lower.contains("with the") || lower.contains("with a ") || lower.contains("using the"))
        && (lower.contains("hit")
            || lower.contains("attack")
            || lower.contains("strike")
            || lower.contains("smash")
            || lower.contains("bash")
            || lower.contains("fight")
            || lower.contains("swing"))
}

/// Keyword classify soft label/id → improvised weapon (default blunt).
pub fn classify_improvised(label: &str, id: &str) -> crate::weapons::Weapon {
    use crate::weapons::Weapon;
    let hay = format!("{} {}", label, id).to_lowercase();
    const SHARP: &[&str] = &[
        "glass", "shard", "razor", "nail", "spike", "broken bottle", "bottle glass",
    ];
    const REACH: &[&str] = &[
        "broom", "pole", "stick", "staff", "poker", "spear", "rod", "mop", "cane",
    ];
    if SHARP.iter().any(|w| hay.contains(w)) {
        return Weapon::ImprovisedSharp;
    }
    if REACH.iter().any(|w| hay.contains(w)) {
        return Weapon::ImprovisedReach;
    }
    Weapon::ImprovisedBlunt
}

pub fn entity_is_broken(entity: &SoftEntity) -> bool {
    entity.flags.iter().any(|f| f == "broken")
}

pub fn entity_uses(entity: &SoftEntity) -> Option<u32> {
    entity.stats.get("uses").and_then(|v| {
        v.as_u64()
            .map(|n| n as u32)
            .or_else(|| v.as_i64().map(|n| n.max(0) as u32))
    })
}

/// True when this interest can be wielded (object, not broken).
pub fn can_wield(soft: &SoftSave, scene_id: &str, interest: &SoftInterest) -> bool {
    if interest.kind != SoftInterestKind::Object {
        return false;
    }
    if let Some(entity) = soft.get_entity(scene_id, &interest.id) {
        if entity_is_broken(entity) {
            return false;
        }
    }
    true
}

/// Ensure uses stat is set for this improvised weapon; return remaining uses.
pub fn ensure_improvised_uses(
    soft: &mut SoftSave,
    scene_id: &str,
    interest: &SoftInterest,
    weapon: crate::weapons::Weapon,
) -> u32 {
    let max = weapon.improvised_max_uses().max(1);
    if let Some(entity) = soft.get_entity(scene_id, &interest.id) {
        if entity_is_broken(entity) {
            return 0;
        }
        if let Some(u) = entity_uses(entity) {
            return u;
        }
    }
    touch_entity(
        soft,
        scene_id,
        interest,
        &["noticed"],
        &[("uses", serde_yaml::Value::Number(max.into()))],
    );
    max
}

/// Spend one improvised use after an attack. Returns (uses_left, just_broke).
pub fn spend_improvised_use(
    soft: &mut SoftSave,
    scene_id: &str,
    interest: &SoftInterest,
) -> (u32, bool) {
    let current = soft
        .get_entity(scene_id, &interest.id)
        .and_then(entity_uses)
        .unwrap_or(1);
    let next = current.saturating_sub(1);
    if next == 0 {
        let mut entity = touch_entity(
            soft,
            scene_id,
            interest,
            &["broken", "noticed"],
            &[("uses", serde_yaml::Value::Number(0.into()))],
        );
        entity.flags.retain(|f| f != "wielded");
        soft.upsert_entity(entity);
        if let Some(sc) = soft.scenes.get_mut(scene_id) {
            if let Some(slot) = sc.interests.iter_mut().find(|i| i.id == interest.id) {
                if !slot.label.contains("broken") {
                    slot.label = format!("broken {}", slot.label);
                }
            }
        }
        soft.mark_dirty();
        (0, true)
    } else {
        touch_entity(
            soft,
            scene_id,
            interest,
            &["noticed", "wielded"],
            &[("uses", serde_yaml::Value::Number(next.into()))],
        );
        (next, false)
    }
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
    fn merge_painted_notices_adds_bindable_interests() {
        let mut soft = SoftSave::default();
        let notices = vec![
            PaintedNotice {
                id: "nightstand".into(),
                kind: SoftInterestKind::Object,
                label: "wooden nightstand".into(),
            },
            PaintedNotice {
                id: "journal".into(),
                kind: SoftInterestKind::Object,
                label: "leather journal".into(),
            },
        ];
        let added = merge_painted_notices(&mut soft, Location::Upstairs, &notices);
        assert_eq!(added, 2);
        let scene = soft.scenes.get("upstairs").expect("scene");
        assert!(find_interest(scene, "journal").is_some());
        assert!(find_object_in_line(scene, "open the journal").is_some());
        let entity = soft.get_entity("upstairs", "journal").expect("entity");
        assert!(entity.flags.iter().any(|f| f == "noticed"));
        // Second paint is idempotent.
        assert_eq!(
            merge_painted_notices(&mut soft, Location::Upstairs, &notices),
            0
        );
    }

    #[test]
    fn accept_painted_notice_rejects_leaks_and_quest_cast() {
        assert!(accept_painted_notice("amulet", "object", "glowing amulet").is_none());
        assert!(accept_painted_notice("sally", "creature", "a waitress").is_none());
        assert!(accept_painted_notice("thug", "character", "a thug").is_none());
        assert!(accept_painted_notice("journal", "object", "leather journal").is_some());
    }

    #[test]
    fn break_scar_on_painted_object() {
        let mut soft = SoftSave::default();
        merge_painted_notices(
            &mut soft,
            Location::Upstairs,
            &[PaintedNotice {
                id: "nightstand".into(),
                kind: SoftInterestKind::Object,
                label: "wooden nightstand".into(),
            }],
        );
        let scene = soft.scenes.get("upstairs").unwrap().clone();
        let interest = find_object_in_line(&scene, "smash the nightstand")
            .expect("match")
            .clone();
        let entity = touch_entity(
            &mut soft,
            "upstairs",
            &interest,
            &["broken", "noticed"],
            &[],
        );
        assert!(entity.flags.iter().any(|f| f == "broken"));
    }

    #[test]
    fn wants_take_soft_detects_pocket() {
        assert!(wants_take_soft_object("take the journal"));
        assert!(wants_take_soft_object("i pocket the journal"));
        assert!(!wants_take_soft_object("look at the journal"));
        assert!(!wants_take_soft_object("pick up the stool"));
        assert!(wants_wield_soft("pick up the stool"));
        assert!(wants_wield_soft("grab the stool"));
    }

    #[test]
    fn classify_improvised_keywords() {
        use crate::weapons::Weapon;
        assert_eq!(
            classify_improvised("wooden stool", "stool_near_hearth"),
            Weapon::ImprovisedBlunt
        );
        assert_eq!(Weapon::ImprovisedBlunt.improvised_max_uses(), 2);
        assert_eq!(
            classify_improvised("shard of glass", "glass"),
            Weapon::ImprovisedSharp
        );
        assert_eq!(Weapon::ImprovisedSharp.improvised_max_uses(), 1);
        assert_eq!(
            classify_improvised("hearth poker", "poker"),
            Weapon::ImprovisedReach
        );
        assert_eq!(
            classify_improvised("mysterious doodad", "x"),
            Weapon::ImprovisedBlunt
        );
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
        soft.dispositions
            .apply_delta("kitty", "pc", 5, "petted", &["pc".into()]);
        assert_eq!(soft.dispositions.score_toward("kitty", "pc"), 5);
        assert!(maybe_grant_follow(&mut soft, "kitty", "pc"));
        let e = soft.entities.values().find(|e| e.id == "kitty").unwrap();
        assert!(e.flags.iter().any(|f| f == "follow_pc"));
        assert!(!maybe_grant_follow(&mut soft, "kitty", "pc"));
    }

    #[test]
    fn string_scene_ids_match_location_helpers() {
        let mut soft = SoftSave::default();
        soft.upsert_scene(SoftScene {
            id: "Hall".into(),
            source: SoftSceneSource::Canon,
            interests: vec![SoftInterest {
                id: "cat".into(),
                kind: SoftInterestKind::Creature,
                label: "cat".into(),
                r#ref: None,
            }],
        });
        assert_eq!(interests_in_scene(&soft, "Hall").len(), 1);
        assert!(interests_in_scene(&soft, "Nowhere").is_empty());
        assert_eq!(creature_interests_in(&soft, "Hall").len(), 1);
        assert!(line_targets_soft_creature_in(&soft, "Hall", "pet the cat"));
        assert!(!line_targets_soft_creature_in(&soft, "Nowhere", "pet the cat"));
        // Tavern Location form is the same lookup through scene_id.
        assert!(creature_interests_at(&soft, Location::MainHall).is_empty());
    }
}
