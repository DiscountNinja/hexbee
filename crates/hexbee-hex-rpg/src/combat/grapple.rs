//! Grapple / restrain — skill vs stats + size; fail may open fists.

use rand::Rng;

use crate::skills::{ability_mod, Ability};

use super::log::{CombatEvent, RoundLog};
use super::pipeline::Fighter;
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GrappleOutcome {
    Restrained,
    FailedOpenUnarmed,
    Failed,
}

pub fn resolve_grapple<R: Rng>(
    attacker: &Fighter,
    defender: &Fighter,
    athletics_prof: ProficiencyRank,
    log: &mut RoundLog,
    rng: &mut R,
) -> GrappleOutcome {
    let size_mod = attacker
        .effective_size()
        .advantage_over(defender.effective_size())
        * 2;
    let atk =
        rng.gen_range(1..=20) + ability_mod(attacker.str) + athletics_prof.roll(rng) + size_mod;
    let def = 10
        + ability_mod(defender.str).max(ability_mod(defender.dex))
        + defender.proficiency.roll(rng);
    if atk >= def {
        log.push(CombatEvent::Switch {
            subject: defender.name.clone(),
            switch: "restrained".into(),
            reason: format!("grapple_by_{}", attacker.id),
        });
        GrappleOutcome::Restrained
    } else if rng.gen_bool(0.5) {
        // Failure can initiate unarmed combat.
        log.push(CombatEvent::Switch {
            subject: attacker.name.clone(),
            switch: "unarmed_clash".into(),
            reason: "grapple_failed".into(),
        });
        GrappleOutcome::FailedOpenUnarmed
    } else {
        GrappleOutcome::Failed
    }
}

#[allow(dead_code)]
fn _ability_used() -> Ability {
    Ability::Str
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::armor::ArmorPiece;
    use crate::combat::body::{BodyPlan, CreatureSize};
    use crate::combat::injury::InjurySheet;
    use crate::weapons::Weapon;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    fn f(name: &str, size: CreatureSize) -> Fighter {
        Fighter {
            id: name.into(),
            name: name.into(),
            weapon: Weapon::None,
            off_hand: None,
            dual_wield_proficient: false,
            proficiency: ProficiencyRank::Trained,
            str: 16,
            dex: 10,
            con: 12,
            size,
            mounted: false,
            body: BodyPlan::humanoid(),
            armor: vec![ArmorPiece::clothing()],
            injuries: InjurySheet::default(),
            is_player: false,
            reach_override: None,
            prefer_mechanism: None,
            ranged_override: None,
        }
    }

    #[test]
    fn large_favors_grapple() {
        let mut rng = StdRng::seed_from_u64(1);
        let atk = f("ogre", CreatureSize::Large);
        let def = f("goblin", CreatureSize::Small);
        let mut log = RoundLog::default();
        let mut wins = 0;
        for _ in 0..20 {
            if resolve_grapple(&atk, &def, ProficiencyRank::Trained, &mut log, &mut rng)
                == GrappleOutcome::Restrained
            {
                wins += 1;
            }
        }
        assert!(wins > 5);
    }
}
