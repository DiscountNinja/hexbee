//! Initiative — PCs may act first once, then NPC block → PC block.

use rand::Rng;

use super::pipeline::Fighter;
use super::proficiency::ProficiencyRank;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CombatPhase {
    /// Opening pass: players act first (only if they won initiative).
    PlayersOpening,
    NpcBlock,
    PlayerBlock,
}

#[derive(Debug, Clone)]
pub struct InitiativeState {
    /// Retained for session/debug; phase already encodes who went first.
    #[allow(dead_code)]
    pub players_won: bool,
    pub phase: CombatPhase,
    pub round: u32,
}

impl InitiativeState {
    pub fn start<R: Rng>(players: &[&Fighter], npcs: &[&Fighter], rng: &mut R) -> Self {
        let pc_init = best_initiative(players, rng);
        let npc_init = best_initiative(npcs, rng);
        let players_won = pc_init >= npc_init;
        Self {
            players_won,
            phase: if players_won {
                CombatPhase::PlayersOpening
            } else {
                CombatPhase::NpcBlock
            },
            round: 1,
        }
    }

    /// Advance after a side has acted.
    pub fn advance_after_side(&mut self) {
        match self.phase {
            CombatPhase::PlayersOpening => {
                self.phase = CombatPhase::NpcBlock;
            }
            CombatPhase::NpcBlock => {
                self.phase = CombatPhase::PlayerBlock;
            }
            CombatPhase::PlayerBlock => {
                self.round += 1;
                self.phase = CombatPhase::NpcBlock;
            }
        }
    }
}

fn best_initiative<R: Rng>(fighters: &[&Fighter], rng: &mut R) -> i32 {
    fighters
        .iter()
        .map(|f| {
            rng.gen_range(1..=20) + crate::skills::ability_mod(f.dex) + f.proficiency.roll(rng) / 2
        })
        .max()
        .unwrap_or(0)
}

#[allow(dead_code)]
fn _rank() -> ProficiencyRank {
    ProficiencyRank::Untrained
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

    fn f(player: bool) -> Fighter {
        Fighter {
            id: if player { "pc" } else { "npc" }.into(),
            name: "X".into(),
            weapon: Weapon::Knife,
            off_hand: None,
            dual_wield_proficient: false,
            proficiency: ProficiencyRank::Trained,
            str: 10,
            dex: if player { 18 } else { 8 },
            con: 10,
            size: CreatureSize::Medium,
            mounted: false,
            body: BodyPlan::humanoid(),
            armor: vec![ArmorPiece::clothing()],
            injuries: InjurySheet::default(),
            is_player: player,
            reach_override: None,
            prefer_mechanism: None,
            ranged_override: None,
        }
    }

    #[test]
    fn phase_cycles_to_npc_then_pc() {
        let mut rng = StdRng::seed_from_u64(9);
        let pc = f(true);
        let npc = f(false);
        let mut st = InitiativeState::start(&[&pc], &[&npc], &mut rng);
        if st.phase == CombatPhase::PlayersOpening {
            st.advance_after_side();
        }
        assert_eq!(st.phase, CombatPhase::NpcBlock);
        st.advance_after_side();
        assert_eq!(st.phase, CombatPhase::PlayerBlock);
        st.advance_after_side();
        assert_eq!(st.phase, CombatPhase::NpcBlock);
        assert_eq!(st.round, 2);
    }
}
