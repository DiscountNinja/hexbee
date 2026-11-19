//! Alarm, VIP protect, Detect, saferoom, and cupbearer wine duty — shared RPG.
//!
//! Adventures opt in with sheet traits (`vip`, `detect`, `wine`, `cupbearer`) and
//! scene flags (`saferoom`, `wine_cellar`). No adventure fiction lives here.

use std::collections::{HashMap, HashSet};

use hexbee_store::ActorSheet;
use rand::Rng;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::alarm::{
    alarm_int_check, pick_saferoom, sheet_is_vip, step_toward, ProtectState, ALARM_INT_DC,
};
use crate::detect::DetectChannel;
use crate::duty::{
    can_fill_glass, cellar_has_wine, cupbearer_next, fill_glass, scene_is_wine_cellar,
    sheet_cupbearer, sheet_wine_drinker, tick_wine_drink, CupbearerAction, WineBottle, WineGlass,
    WINE_DRINK_EVERY,
};
use crate::faction::{
    effective_flags, sheet_attentive, sheet_faction, Faction,
};
use crate::wander::Wanderer;

/// Serializable vigilance clocks. Flatten into adventure runtime for save compat.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct VigilanceState {
    #[serde(default)]
    pub body_scenes: HashSet<String>,
    #[serde(default)]
    pub noise_scenes: HashSet<String>,
    #[serde(default)]
    pub protect: Option<ProtectState>,
    #[serde(default)]
    pub detect: Option<DetectChannel>,
    #[serde(default)]
    pub wine_glass: WineGlass,
    /// Pours left on the cupbearer's bottle.
    #[serde(default, alias = "warden_bottle_pours")]
    pub cupbearer_bottle_pours: u8,
    #[serde(default)]
    pub bottle_seeded: bool,
}

impl VigilanceState {
    pub fn mark_body(&mut self, scene: &str) {
        self.body_scenes.insert(scene.to_string());
    }

    pub fn mark_noise(&mut self, scene: &str) {
        self.noise_scenes.insert(scene.to_string());
    }

    pub fn clear_noise(&mut self) {
        self.noise_scenes.clear();
    }

    pub fn bottle(&self) -> WineBottle {
        WineBottle {
            pours_left: self.cupbearer_bottle_pours,
        }
    }

    pub fn set_bottle(&mut self, bottle: WineBottle) {
        self.cupbearer_bottle_pours = bottle.pours_left;
    }

    pub fn ensure_bottle<R: Rng>(&mut self, rng: &mut R) {
        if self.bottle_seeded {
            return;
        }
        let bottle = WineBottle::roll_full(rng);
        self.cupbearer_bottle_pours = bottle.pours_left;
        self.bottle_seeded = true;
    }

    pub fn cancel_detect(&mut self, actor: &str, reason: &str) -> Option<String> {
        let Some(ch) = self.detect.as_ref() else {
            return None;
        };
        if ch.caster_id != actor || !ch.is_pending() {
            return None;
        }
        if let Some(ch) = self.detect.as_mut() {
            ch.cancel();
        }
        Some(format!("Detect falters — {reason}."))
    }

    pub fn cast_detect(&mut self, caster_id: &str, scene_id: &str) -> Result<String, String> {
        if self.detect.as_ref().is_some_and(|d| d.is_pending()) {
            return Err("Detect is already channeling.".into());
        }
        self.detect = Some(DetectChannel::cast(caster_id, scene_id));
        Ok(format!(
            "👁️ You begin Detect in {scene_id}. Hold still one more action to resolve."
        ))
    }
}

/// Find first VIP archetype id among actors.
pub fn find_vip_archetype(actors: &HashMap<String, ActorSheet>) -> Option<String> {
    actors
        .iter()
        .find(|(_, a)| sheet_is_vip(&a.traits, &a.flags))
        .map(|(id, _)| id.clone())
}

/// First wine-cellar scene (flag or Wine Bottles prop).
pub fn pick_wine_cellar(scenes: &[(String, Value, Vec<String>)]) -> Option<String> {
    let mut ids: Vec<String> = scenes
        .iter()
        .filter(|(_, flags, props)| scene_is_wine_cellar(flags) || cellar_has_wine(props))
        .map(|(id, _, _)| id.clone())
        .collect();
    ids.sort();
    ids.into_iter().next()
}

/// Cue in scene + attentive antagonist NPC Int check → start protect.
pub fn try_alarm_on_enter<R: Rng>(
    state: &mut VigilanceState,
    scene_id: &str,
    watcher: &ActorSheet,
    runtime_flags: Option<&[String]>,
    vip_archetype: &str,
    saferoom_id: &str,
    rng: &mut R,
) -> Vec<String> {
    let has_cue = state.body_scenes.contains(scene_id) || state.noise_scenes.contains(scene_id);
    if !has_cue {
        return Vec::new();
    }
    if state.protect.as_ref().is_some_and(|p| p.active()) {
        return Vec::new();
    }
    if watcher.player_controllable {
        return Vec::new();
    }
    if sheet_faction(watcher) != Faction::Antagonist {
        return Vec::new();
    }
    let flags = effective_flags(&watcher.flags, runtime_flags);
    if !sheet_attentive(&watcher.traits, &flags) {
        return Vec::new();
    }
    let (ok, _, _) = alarm_int_check(&watcher.stats, ALARM_INT_DC, rng);
    if !ok {
        return Vec::new();
    }
    state.protect = Some(ProtectState::start(vip_archetype, saferoom_id));
    vec!["🔔 Alarm — protect the VIP! Guards move toward the saferoom.".into()]
}

/// Result of a protect tick: placement moves + notes; protect may clear.
pub fn tick_protect(
    state: &mut VigilanceState,
    placements: &mut HashMap<String, Wanderer>,
    dead: &HashSet<String>,
    actors: &HashMap<String, ActorSheet>,
    exits: &HashMap<String, Vec<String>>,
    player_scene: &str,
) -> Vec<String> {
    let Some(protect) = state.protect.clone() else {
        return Vec::new();
    };
    if !protect.active() {
        state.protect = None;
        return Vec::new();
    }
    let goal = protect.saferoom_id.clone();
    let mut notes = Vec::new();

    let vip_ids: Vec<String> = placements
        .values()
        .filter(|p| p.archetype_id == protect.vip_archetype)
        .map(|p| p.instance_id.clone())
        .collect();
    for iid in vip_ids {
        let from = placements
            .get(&iid)
            .map(|p| p.scene_id.clone())
            .unwrap_or_default();
        if let Some(next) = step_toward(&from, &goal, exits) {
            if let Some(slot) = placements.get_mut(&iid) {
                slot.scene_id = next.clone();
            }
            let label = actors
                .get(&protect.vip_archetype)
                .map(|a| a.name.as_str())
                .unwrap_or("VIP");
            if from == player_scene && next != player_scene {
                notes.push(format!("👑 {label} flees toward {next}."));
            } else if next == player_scene && from != player_scene {
                notes.push(format!("👑 {label} arrives seeking safety."));
            } else if next == goal {
                notes.push(format!("👑 {label} reaches the saferoom."));
            }
        }
    }

    let guard_ids: Vec<(String, String)> = placements
        .values()
        .filter(|p| {
            !dead.contains(&p.instance_id)
                && p.archetype_id != protect.vip_archetype
                && actors.get(&p.archetype_id).is_some_and(|a| {
                    !a.player_controllable
                        && sheet_faction(a) == Faction::Antagonist
                        && sheet_attentive(&a.traits, &a.flags)
                })
        })
        .map(|p| (p.instance_id.clone(), p.archetype_id.clone()))
        .collect();
    for (iid, arch) in guard_ids {
        let from = placements
            .get(&iid)
            .map(|p| p.scene_id.clone())
            .unwrap_or_default();
        if let Some(next) = step_toward(&from, &goal, exits) {
            if let Some(slot) = placements.get_mut(&iid) {
                slot.scene_id = next.clone();
            }
            let label = actors
                .get(&arch)
                .map(|a| a.name.as_str())
                .unwrap_or("Guard");
            if from == player_scene && next != player_scene {
                notes.push(format!("🛡 {label} rushes toward {next}."));
            } else if next == player_scene && from != player_scene {
                notes.push(format!("🛡 {label} rushes in."));
            }
        }
    }

    if let Some(p) = state.protect.as_mut() {
        if !p.tick() {
            notes.push("🛡 The protect order relaxes.".into());
            state.protect = None;
        }
    }
    notes
}

/// Resolve Detect if due. Returns (notes, scene_to_clear_concealment).
pub fn tick_detect_resolve(state: &mut VigilanceState) -> (Vec<String>, Option<String>) {
    let Some(ch) = state.detect.as_mut() else {
        return (Vec::new(), None);
    };
    let Some(scene) = ch.try_resolve() else {
        return (Vec::new(), None);
    };
    (
        vec![format!(
            "👁️ Detect resolves in {scene} — the room is laid bare."
        )],
        Some(scene),
    )
}

/// Empty VIP wine glass on the drink clock. `cupbearer_player` when a controllable cupbearer exists.
pub fn tick_wine(
    state: &mut VigilanceState,
    spend_count: u32,
    actors: &HashMap<String, ActorSheet>,
    placements: &HashMap<String, Wanderer>,
    player_scene: &str,
    cupbearer_is_player: bool,
) -> Vec<String> {
    if !tick_wine_drink(spend_count, WINE_DRINK_EVERY) {
        return Vec::new();
    }
    let Some(vip) = find_vip_archetype(actors) else {
        return Vec::new();
    };
    let Some(sheet) = actors.get(&vip) else {
        return Vec::new();
    };
    if !sheet_wine_drinker(&sheet.traits, &sheet.flags) {
        return Vec::new();
    }
    if state.wine_glass.empty {
        return Vec::new();
    }
    state.wine_glass.mark_empty();
    let vip_scene = placements
        .values()
        .find(|p| p.archetype_id == vip)
        .map(|p| p.scene_id.as_str())
        .unwrap_or("");
    if vip_scene == player_scene {
        return vec![format!("🍷 {}'s glass is empty.", sheet.name)];
    }
    if cupbearer_is_player {
        return vec![format!("🍷 {}'s glass is empty — refill it.", sheet.name)];
    }
    Vec::new()
}

/// One NPC cupbearer step. Returns notes and optional new seat scene for the cupbearer id.
pub fn tick_cupbearer_npc<R: Rng>(
    state: &mut VigilanceState,
    _cupbearer_id: &str,
    cupbearer: &ActorSheet,
    cupbearer_scene: &str,
    actors: &HashMap<String, ActorSheet>,
    placements: &HashMap<String, Wanderer>,
    exits: &HashMap<String, Vec<String>>,
    saferoom_id: Option<&str>,
    cellar_id: Option<&str>,
    player_scene: &str,
    rng: &mut R,
) -> (Vec<String>, Option<String>) {
    if cupbearer.player_controllable {
        return (Vec::new(), None);
    }
    if !sheet_cupbearer(&cupbearer.traits, &cupbearer.flags) {
        return (Vec::new(), None);
    }
    if state.protect.as_ref().is_some_and(|p| p.active()) {
        return (Vec::new(), None);
    }
    if state.detect.as_ref().is_some_and(|d| d.is_pending()) {
        return (Vec::new(), None);
    }
    let label = if cupbearer.name.trim().is_empty() {
        "Cupbearer"
    } else {
        cupbearer.name.as_str()
    };
    let action = cupbearer_next(state.wine_glass.empty, state.bottle());
    match action {
        CupbearerAction::None => (Vec::new(), None),
        CupbearerAction::Fill => {
            let Some(vip) = find_vip_archetype(actors) else {
                return (Vec::new(), None);
            };
            let vip_scene = placements
                .values()
                .find(|p| p.archetype_id == vip)
                .map(|p| p.scene_id.clone())
                .or_else(|| saferoom_id.map(|s| s.to_string()));
            let Some(vip_scene) = vip_scene else {
                return (Vec::new(), None);
            };
            if cupbearer_scene == vip_scene {
                let mut glass = state.wine_glass;
                let mut bottle = state.bottle();
                if fill_glass(&mut glass, &mut bottle) {
                    state.wine_glass = glass;
                    state.set_bottle(bottle);
                    let vip_name = actors
                        .get(&vip)
                        .map(|a| a.name.as_str())
                        .unwrap_or("the VIP");
                    if player_scene == vip_scene {
                        return (
                            vec![format!(
                                "🍷 {label} refills {vip_name}'s glass ({} pours left).",
                                state.cupbearer_bottle_pours
                            )],
                            None,
                        );
                    }
                }
                (Vec::new(), None)
            } else if let Some(next) = step_toward(cupbearer_scene, &vip_scene, exits) {
                let notes = if player_scene == cupbearer_scene {
                    vec![format!("🍷 {label} leaves toward {next} (cupbearer).")]
                } else if player_scene == next {
                    vec![format!("🍷 {label} arrives with the wine.")]
                } else {
                    Vec::new()
                };
                (notes, Some(next))
            } else {
                (Vec::new(), None)
            }
        }
        CupbearerAction::FetchBottle => {
            let Some(cellar) = cellar_id else {
                return (Vec::new(), None);
            };
            if cupbearer_scene == cellar {
                let bottle = WineBottle::roll_full(rng);
                state.set_bottle(bottle);
                let notes = if player_scene == cellar {
                    vec![format!(
                        "🍷 {label} takes a fresh wine bottle ({} pours).",
                        state.cupbearer_bottle_pours
                    )]
                } else {
                    Vec::new()
                };
                (notes, None)
            } else if let Some(next) = step_toward(cupbearer_scene, cellar, exits) {
                let notes = if player_scene == cupbearer_scene {
                    vec![format!("🍷 {label} heads to the cellar via {next}.")]
                } else if player_scene == next {
                    vec![format!("🍷 {label} passes through, seeking wine.")]
                } else {
                    Vec::new()
                };
                (notes, Some(next))
            } else {
                (Vec::new(), None)
            }
        }
    }
}

/// Detect → protect → wine → cupbearer NPC. Caller runs wander separately and clears noise.
pub fn tick_after_spend<R: Rng>(
    state: &mut VigilanceState,
    spend_count: u32,
    placements: &mut HashMap<String, Wanderer>,
    dead: &HashSet<String>,
    actors: &HashMap<String, ActorSheet>,
    exits: &HashMap<String, Vec<String>>,
    seat_scenes: &mut HashMap<String, String>,
    player_scene: &str,
    cupbearer_id: Option<&str>,
    saferoom_id: Option<&str>,
    cellar_id: Option<&str>,
    rng: &mut R,
) -> (Vec<String>, Option<String>) {
    let mut notes = Vec::new();
    let (detect_notes, clear_scene) = tick_detect_resolve(state);
    notes.extend(detect_notes);
    notes.extend(tick_protect(
        state,
        placements,
        dead,
        actors,
        exits,
        player_scene,
    ));

    let cupbearer_is_player = cupbearer_id
        .and_then(|id| actors.get(id))
        .is_some_and(|a| sheet_cupbearer(&a.traits, &a.flags) && a.player_controllable);
    notes.extend(tick_wine(
        state,
        spend_count,
        actors,
        placements,
        player_scene,
        cupbearer_is_player,
    ));

    if let Some(cid) = cupbearer_id {
        if let Some(sheet) = actors.get(cid).cloned() {
            let scene = seat_scenes
                .get(cid)
                .cloned()
                .unwrap_or_else(|| player_scene.to_string());
            let (cup_notes, new_scene) = tick_cupbearer_npc(
                state,
                cid,
                &sheet,
                &scene,
                actors,
                placements,
                exits,
                saferoom_id,
                cellar_id,
                player_scene,
                rng,
            );
            notes.extend(cup_notes);
            if let Some(next) = new_scene {
                seat_scenes.insert(cid.to_string(), next);
            }
        }
    }

    (notes, clear_scene)
}

/// Player fill-glass attempt.
pub fn try_fill_glass(
    state: &mut VigilanceState,
    cupbearer: &ActorSheet,
    cupbearer_scene: &str,
    vip_scene: &str,
    vip_name: &str,
) -> Result<String, String> {
    if !sheet_cupbearer(&cupbearer.traits, &cupbearer.flags) {
        return Err("You are not the cupbearer.".into());
    }
    if !can_fill_glass(
        true,
        state.bottle(),
        cupbearer_scene == vip_scene,
        state.wine_glass.empty,
    ) {
        if !state.wine_glass.empty {
            return Err("The glass is already full.".into());
        }
        if !state.bottle().has_pours() {
            return Err("Your bottle is empty — fetch wine from the cellar.".into());
        }
        return Err(format!(
            "You must be in the same room as the VIP ({vip_scene})."
        ));
    }
    let mut glass = state.wine_glass;
    let mut bottle = state.bottle();
    if !fill_glass(&mut glass, &mut bottle) {
        return Err("Cannot fill.".into());
    }
    state.wine_glass = glass;
    state.set_bottle(bottle);
    Ok(format!(
        "🍷 You refill {vip_name}'s glass ({} pours left in the bottle).",
        state.cupbearer_bottle_pours
    ))
}

/// Player fetch bottle in a wine cellar.
pub fn try_fetch_bottle<R: Rng>(
    state: &mut VigilanceState,
    cupbearer: &ActorSheet,
    here: &str,
    cellar_id: &str,
    prop_names: &[String],
    rng: &mut R,
) -> Result<String, String> {
    if !sheet_cupbearer(&cupbearer.traits, &cupbearer.flags) {
        return Err("You are not the cupbearer.".into());
    }
    if here != cellar_id {
        return Err(format!("Wine stock is in {cellar_id}. Go there first."));
    }
    if !cellar_has_wine(prop_names) {
        return Err("No wine bottles here.".into());
    }
    let bottle = WineBottle::roll_full(rng);
    state.set_bottle(bottle);
    Ok(format!(
        "🍷 You take a fresh wine bottle ({} pours).",
        state.cupbearer_bottle_pours
    ))
}

/// Saferoom from scene flag list.
pub fn saferoom_from_scenes(scenes: &[(String, Value)]) -> Option<String> {
    pick_saferoom(scenes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;
    use serde_json::json;

    fn sheet(name: &str, traits: &[&str], antag: bool, controllable: bool) -> ActorSheet {
        ActorSheet {
            id: name.to_string(),
            name: name.to_string(),
            player_controllable: controllable,
            voice: String::new(),
            traits: traits.iter().map(|t| (*t).to_string()).collect(),
            stats: json!({"int": 14}),
            inventory: vec![],
            flags: vec![],
            known_facts: vec![],
            relationships: if antag {
                json!({"antagonist": true})
            } else {
                json!({"protagonist": true})
            },
            temperament: String::new(),
            description: String::new(),
            weapon: String::new(),
            weapon_damage: None,
            weapon_reach: None,
            likes: vec![],
            taboos: vec![],
            progress: None,
        }
    }

    #[test]
    fn alarm_raises_protect() {
        let mut state = VigilanceState::default();
        state.mark_body("Hall");
        let watcher = sheet("guard", &[], true, false);
        let mut notes = Vec::new();
        for seed in 0..40u64 {
            let mut rng = StdRng::seed_from_u64(seed);
            notes = try_alarm_on_enter(
                &mut state,
                "Hall",
                &watcher,
                None,
                "vip",
                "Safe",
                &mut rng,
            );
            if !notes.is_empty() {
                break;
            }
            // Reset protect attempt between seeds if somehow set without notes
            state.protect = None;
        }
        assert!(!notes.is_empty(), "expected an Int pass eventually");
        assert!(state.protect.as_ref().unwrap().active());
    }

    #[test]
    fn protect_steps_vip() {
        let mut state = VigilanceState::default();
        state.protect = Some(ProtectState::start("vip", "Safe"));
        let mut placements = HashMap::new();
        placements.insert(
            "vip".into(),
            Wanderer {
                instance_id: "vip".into(),
                archetype_id: "vip".into(),
                scene_id: "A".into(),
            },
        );
        let mut actors = HashMap::new();
        actors.insert("vip".into(), sheet("VIP", &["vip", "wine"], true, false));
        let mut exits = HashMap::new();
        exits.insert("A".into(), vec!["Safe".into()]);
        exits.insert("Safe".into(), vec!["A".into()]);
        let dead = HashSet::new();
        let notes = tick_protect(
            &mut state,
            &mut placements,
            &dead,
            &actors,
            &exits,
            "A",
        );
        assert_eq!(placements["vip"].scene_id, "Safe");
        assert!(!notes.is_empty());
    }

    #[test]
    fn detect_two_spend() {
        let mut state = VigilanceState::default();
        state.cast_detect("p2", "Hall").unwrap();
        let (n1, s1) = tick_detect_resolve(&mut state);
        assert!(n1.is_empty() && s1.is_none());
        let (n2, s2) = tick_detect_resolve(&mut state);
        assert!(s2.as_deref() == Some("Hall"));
        assert!(!n2.is_empty());
    }

    #[test]
    fn wine_and_fill() {
        let mut state = VigilanceState::default();
        state.ensure_bottle(&mut StdRng::seed_from_u64(2));
        assert!((3..=6).contains(&state.cupbearer_bottle_pours));
        let mut actors = HashMap::new();
        actors.insert("vip".into(), sheet("Queen", &["vip", "wine"], true, false));
        let placements = HashMap::new();
        state.wine_glass = WineGlass::full();
        let notes = tick_wine(&mut state, 4, &actors, &placements, "X", true);
        assert!(state.wine_glass.empty);
        assert!(!notes.is_empty());
        let cup = sheet("Cup", &["cupbearer"], true, true);
        let pours = state.cupbearer_bottle_pours;
        let msg = try_fill_glass(&mut state, &cup, "X", "X", "Queen").unwrap();
        assert!(msg.contains("refill"));
        assert_eq!(state.cupbearer_bottle_pours, pours - 1);
    }

    #[test]
    fn flatten_alias_warden_pours() {
        let v: VigilanceState = serde_json::from_value(json!({
            "warden_bottle_pours": 5,
            "bottle_seeded": true
        }))
        .unwrap();
        assert_eq!(v.cupbearer_bottle_pours, 5);
    }
}
