//! Environmental scars from heavy hits — soft save only.

use hexbee_store::{SoftEntity, SoftInterestKind, SoftSave};

use super::log::{CombatEvent, RoundLog};
use crate::weapons::Weapon;

/// On crushing / absurd margin hits vs structure, scar the open soft save.
pub fn maybe_scar_structure(
    soft: &mut SoftSave,
    scene_id: &str,
    prop_id: &str,
    weapon: Weapon,
    margin: i32,
    log: &mut RoundLog,
) {
    let profile = weapon.profile();
    if !(profile.crushing || profile.noise >= 4) || margin < 6 {
        return;
    }
    let mut entity = soft
        .get_entity(scene_id, prop_id)
        .cloned()
        .unwrap_or_else(|| SoftEntity {
            id: prop_id.into(),
            scene: scene_id.into(),
            kind: SoftInterestKind::Object,
            label: prop_id.replace('_', " "),
            stats: Default::default(),
            flags: Vec::new(),
        });
    if !entity.flags.iter().any(|f| f == "scarred") {
        entity.flags.push("scarred".into());
        entity.flags.push("damaged".into());
        entity.label = format!("damaged {}", entity.label);
    }
    soft.upsert_entity(entity);
    log.push(CombatEvent::Switch {
        subject: format!("{scene_id}/{prop_id}"),
        switch: "env_scar".into(),
        reason: format!("{} margin {margin}", weapon.display_name()),
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn warpick_scars_floor() {
        let mut soft = SoftSave::default();
        let mut log = RoundLog::default();
        maybe_scar_structure(
            &mut soft,
            "main_hall",
            "floor",
            Weapon::WarPick,
            8,
            &mut log,
        );
        assert!(soft.get_entity("main_hall", "floor").is_some());
    }
}
