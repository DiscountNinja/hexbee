//! Contested checks — d20 + ability + skill prof vs DC.
//!
//! Kernel owns [`hexbee_kernel::CheckRequest`] / [`hexbee_kernel::CheckOutcome`].
//! The shared roller is [`resolve_skill_check`] (a [`Skill`] + DC + [`CharacterBuild`]).
//! [`CheckKind`] / [`resolve_d20_check`] are thin wrappers that map tavern story beats onto it.

use hexbee_kernel::CheckOutcome;
use rand::Rng;
use serde::{Deserialize, Serialize};

use crate::skills::{Ability, CharacterBuild, Skill};

/// Contested social / world checks (story beats → skill + DC).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum CheckKind {
    PersuadeGrollPassword,
    CharmSally,
    ImpressDremis,
    ChallengeDewr,
    /// Call out Dewr's door scam / refuse to pay.
    SeeThroughScam,
    /// Slip past Dewr at the door without paying (Stealth).
    SneakPastDewr,
}

impl CheckKind {
    pub fn label(self) -> &'static str {
        match self {
            CheckKind::PersuadeGrollPassword => "persuade Groll for the password",
            CheckKind::CharmSally => "charm Sally",
            CheckKind::ImpressDremis => "impress Dremis",
            CheckKind::ChallengeDewr => "challenge Dewr",
            CheckKind::SeeThroughScam => "see through Dewr's scam",
            CheckKind::SneakPastDewr => "sneak past Dewr",
        }
    }

    pub fn skill(self) -> Skill {
        match self {
            CheckKind::PersuadeGrollPassword => Skill::Persuasion,
            CheckKind::CharmSally => Skill::Persuasion,
            CheckKind::ImpressDremis => Skill::Persuasion,
            CheckKind::ChallengeDewr => Skill::Intimidation,
            CheckKind::SeeThroughScam => Skill::Insight,
            CheckKind::SneakPastDewr => Skill::Stealth,
        }
    }

    pub fn ability(self) -> Ability {
        self.skill().ability()
    }
}

/// Base DC for each check (before tip discounts).
pub fn dc_for(kind: CheckKind, sally_tip_discount: bool) -> i32 {
    match kind {
        CheckKind::PersuadeGrollPassword => 12,
        CheckKind::CharmSally => {
            if sally_tip_discount {
                10
            } else {
                14
            }
        }
        CheckKind::ImpressDremis => 16,
        CheckKind::ChallengeDewr => 10,
        CheckKind::SeeThroughScam => 12,
        CheckKind::SneakPastDewr => 14,
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CheckResult {
    pub kind: CheckKind,
    pub skill: Skill,
    pub ability: Ability,
    pub ability_mod: i32,
    pub proficient: bool,
    pub proficiency_bonus: i32,
    pub modifier: i32,
    pub dc: i32,
    pub roll: i32,
    pub total: i32,
    pub success: bool,
}

impl CheckResult {
    pub fn to_outcome(&self) -> CheckOutcome {
        CheckOutcome::from_d20(self.roll, self.modifier, self.dc, self.kind.label())
    }
}

/// A free action check. Constitution has no skill. Authored story checks stay on [`CheckKind`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AbilityCheck {
    pub ability: Ability,
    pub skill: Option<Skill>,
    pub ability_mod: i32,
    pub proficient: bool,
    pub proficiency_bonus: i32,
    pub modifier: i32,
    pub dc: i32,
    pub roll: i32,
    pub total: i32,
    pub success: bool,
}

/// d20 + ability modifier, plus proficiency when `skill` is trained. DC is clamped to 8–16.
pub fn resolve_ability_check<R: Rng>(
    ability: Ability,
    skill: Option<Skill>,
    build: &CharacterBuild,
    dc: i32,
    rng: &mut R,
) -> AbilityCheck {
    let dc = dc.clamp(8, 16);
    let ability_mod = build.abilities.modifier(ability);
    let proficient = skill.is_some_and(|s| build.is_proficient(s));
    let proficiency_bonus = if proficient {
        build.proficiency_bonus
    } else {
        0
    };
    let modifier = ability_mod + proficiency_bonus;
    let roll = rng.gen_range(1..=20);
    let total = roll + modifier;
    AbilityCheck {
        ability,
        skill,
        ability_mod,
        proficient,
        proficiency_bonus,
        modifier,
        dc,
        roll,
        total,
        success: total >= dc,
    }
}

pub fn format_ability_report(result: &AbilityCheck) -> String {
    let mark = if result.success { "✅" } else { "❌" };
    let outcome = if result.success { "Success" } else { "Failure" };
    let prof = if result.proficient {
        format!("+prof {}", result.proficiency_bonus)
    } else {
        "untrained".into()
    };
    let skill = result.skill.map(|s| s.label()).unwrap_or("ability");
    format!(
        "🎲 {skill} ({}) d20 {} + {} ({prof}) = {} vs DC {}\n→ {mark} {outcome}",
        result.ability.label(),
        result.roll,
        result.modifier,
        result.total,
        result.dc,
    )
}

/// A skill roll an adventure or pack asks for: skill, DC, and a short label for the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCheckSpec {
    pub skill: Skill,
    pub dc: i32,
    pub label: String,
    /// Catalog secret that bound this spec, when one did. `None` for the generic pressure move.
    pub secret_id: Option<String>,
}

/// One resolved skill roll. No story kind — any adventure can produce and print it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkillCheckRoll {
    pub skill: Skill,
    pub ability: Ability,
    pub ability_mod: i32,
    pub proficient: bool,
    pub proficiency_bonus: i32,
    pub modifier: i32,
    pub dc: i32,
    pub roll: i32,
    pub total: i32,
    pub success: bool,
}

/// Shared roller: d20 + ability mod + (proficiency if trained) vs `dc`. DC is used as given.
pub fn resolve_skill_check<R: Rng>(
    skill: Skill,
    build: &CharacterBuild,
    dc: i32,
    rng: &mut R,
) -> SkillCheckRoll {
    let ability = skill.ability();
    let ability_mod = build.abilities.modifier(ability);
    let proficient = build.is_proficient(skill);
    let proficiency_bonus = if proficient {
        build.proficiency_bonus
    } else {
        0
    };
    let modifier = ability_mod + proficiency_bonus;
    let roll = rng.gen_range(1..=20);
    let total = roll + modifier;
    SkillCheckRoll {
        skill,
        ability,
        ability_mod,
        proficient,
        proficiency_bonus,
        modifier,
        dc,
        roll,
        total,
        success: total >= dc,
    }
}

/// Roll a [`SkillCheckSpec`] for a build.
pub fn resolve_spec<R: Rng>(
    spec: &SkillCheckSpec,
    build: &CharacterBuild,
    rng: &mut R,
) -> SkillCheckRoll {
    resolve_skill_check(spec.skill, build, spec.dc, rng)
}

/// Two-line dice banner, same shape as [`format_ability_report`].
pub fn format_skill_report(result: &SkillCheckRoll) -> String {
    let mark = if result.success { "✅" } else { "❌" };
    let outcome = if result.success { "Success" } else { "Failure" };
    let prof = if result.proficient {
        format!("+prof {}", result.proficiency_bonus)
    } else {
        "untrained".into()
    };
    format!(
        "🎲 {} ({}) d20 {} + {} ({prof}) = {} vs DC {}\n→ {mark} {outcome}",
        result.skill.label(),
        result.ability.label(),
        result.roll,
        result.modifier,
        result.total,
        result.dc,
    )
}

/// Build from sheet `stats` (`str`…`cha`) and skill names in traits/flags.
///
/// Returns `None` when the sheet carries no ability score at all (creatures with only hp, etc.),
/// so callers skip the roll instead of inventing a character. Missing scores default to 10.
pub fn build_from_sheet(sheet: &hexbee_store::ActorSheet) -> Option<CharacterBuild> {
    let read = |ab: Ability| -> Option<i32> {
        let key = ab.as_str();
        sheet
            .stats
            .get(key)
            .or_else(|| sheet.stats.get(key.to_uppercase()))
            .and_then(|v| v.as_i64())
            .map(|n| n as i32)
    };
    if Ability::ALL.iter().all(|ab| read(*ab).is_none()) {
        return None;
    }
    let mut abilities = crate::skills::AbilityScores::from_ordered([10; 6]);
    for ab in Ability::ALL {
        if let Some(n) = read(ab) {
            abilities.set(ab, n);
        }
    }
    let mut skills: Vec<Skill> = Vec::new();
    for token in sheet.traits.iter().chain(sheet.flags.iter()) {
        if let Some(sk) = Skill::parse(token) {
            if !skills.contains(&sk) {
                skills.push(sk);
            }
        }
    }
    Some(CharacterBuild {
        abilities,
        skills,
        proficiency_bonus: crate::skills::PROFICIENCY_BONUS,
        preset: None,
    })
}

/// Stable RNG seed for a check: campaign seed, a tick (spent actions), and the player's line.
pub fn check_seed(base: Option<u64>, tick: u64, line: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in line.trim().to_lowercase().bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    base.unwrap_or(1) ^ h ^ tick.wrapping_mul(0x9e37_79b9_7f4a_7c15)
}

/// Roll d20 + ability_mod + (prof if skilled) vs DC for a tavern story beat.
pub fn resolve_d20_check<R: Rng>(
    kind: CheckKind,
    build: &CharacterBuild,
    dc: i32,
    rng: &mut R,
) -> CheckResult {
    let r = resolve_skill_check(kind.skill(), build, dc, rng);
    CheckResult {
        kind,
        skill: r.skill,
        ability: r.ability,
        ability_mod: r.ability_mod,
        proficient: r.proficient,
        proficiency_bonus: r.proficiency_bonus,
        modifier: r.modifier,
        dc: r.dc,
        roll: r.roll,
        total: r.total,
        success: r.success,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::skills::{BuildPreset, CharacterBuild};
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn sally_tip_lowers_dc() {
        assert_eq!(dc_for(CheckKind::CharmSally, false), 14);
        assert_eq!(dc_for(CheckKind::CharmSally, true), 10);
    }

    #[test]
    fn challenge_uses_intimidation() {
        assert_eq!(CheckKind::ChallengeDewr.skill(), Skill::Intimidation);
    }

    #[test]
    fn face_usually_beats_challenge_dc() {
        let mut rng = StdRng::seed_from_u64(42);
        // Bruiser: Intimidation proficient, CHA 10 → +0+2 = +2 vs DC 10
        let build = CharacterBuild::from_preset(BuildPreset::Bruiser);
        let mut successes = 0;
        for _ in 0..40 {
            let r = resolve_d20_check(CheckKind::ChallengeDewr, &build, 10, &mut rng);
            if r.success {
                successes += 1;
            }
        }
        assert!(successes >= 20, "expected most successes, got {successes}");
    }

    #[test]
    fn skill_check_report_names_skill_and_dc() {
        let mut rng = StdRng::seed_from_u64(7);
        let build = CharacterBuild::from_preset(BuildPreset::Face);
        let r = resolve_skill_check(Skill::Persuasion, &build, 13, &mut rng);
        assert_eq!(r.skill, Skill::Persuasion);
        assert_eq!(r.ability, Ability::Cha);
        assert_eq!(r.total, r.roll + r.modifier);
        assert_eq!(r.success, r.total >= 13);
        let report = format_skill_report(&r);
        assert!(report.contains("Persuasion"), "{report}");
        assert!(report.contains("vs DC 13"), "{report}");
        assert!(report.contains("d20"), "{report}");
    }

    #[test]
    fn story_wrapper_matches_shared_roller() {
        let build = CharacterBuild::from_preset(BuildPreset::Face);
        let a = resolve_d20_check(
            CheckKind::CharmSally,
            &build,
            14,
            &mut StdRng::seed_from_u64(11),
        );
        let b = resolve_skill_check(Skill::Persuasion, &build, 14, &mut StdRng::seed_from_u64(11));
        assert_eq!((a.roll, a.total, a.success), (b.roll, b.total, b.success));
    }

    #[test]
    fn build_from_sheet_reads_stats_and_skill_traits() {
        let mut sheet: hexbee_store::ActorSheet = serde_yaml::from_str(
            "id: p\nname: P\nvoice: v\ntraits: [persuasion, stealth, small]\nstats: { cha: 14, dex: 16 }\n",
        )
        .unwrap();
        let build = build_from_sheet(&sheet).expect("has abilities");
        assert_eq!(build.abilities.cha, 14);
        assert_eq!(build.abilities.str, 10);
        assert!(build.is_proficient(Skill::Persuasion));
        assert!(build.is_proficient(Skill::Stealth));
        sheet.stats = serde_json::json!({ "hp": 5 });
        assert!(build_from_sheet(&sheet).is_none());
    }

    #[test]
    fn check_seed_is_stable_and_varies() {
        assert_eq!(check_seed(Some(3), 1, "a"), check_seed(Some(3), 1, "a"));
        assert_ne!(check_seed(Some(3), 1, "a"), check_seed(Some(3), 2, "a"));
        assert_ne!(check_seed(Some(3), 1, "a"), check_seed(Some(3), 1, "b"));
    }

    #[test]
    fn outcome_report_mentions_d20() {
        let o = CheckOutcome::from_d20(15, 3, 12, "test");
        assert!(o.success);
        assert!(o.report.contains("d20"));
    }
}
