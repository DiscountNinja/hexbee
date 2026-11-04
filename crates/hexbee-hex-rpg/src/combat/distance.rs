//! Soft scene distance bands — one band per move turn.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DistanceBand {
    Here,
    Near,
    Mid,
    Far,
    Out,
}

impl DistanceBand {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Here => "here",
            Self::Near => "near",
            Self::Mid => "mid",
            Self::Far => "far",
            Self::Out => "out",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "here" | "touch" => Some(Self::Here),
            "near" => Some(Self::Near),
            "mid" | "medium" => Some(Self::Mid),
            "far" => Some(Self::Far),
            "out" => Some(Self::Out),
            _ => None,
        }
    }

    pub fn rank(self) -> i32 {
        match self {
            Self::Here => 0,
            Self::Near => 1,
            Self::Mid => 2,
            Self::Far => 3,
            Self::Out => 4,
        }
    }

    pub fn from_rank(r: i32) -> Self {
        match r.clamp(0, 4) {
            0 => Self::Here,
            1 => Self::Near,
            2 => Self::Mid,
            3 => Self::Far,
            _ => Self::Out,
        }
    }

    /// Close one band toward the target (far→mid→near→here).
    pub fn close_one(self) -> Self {
        Self::from_rank(self.rank() - 1)
    }

    /// Open one band away (here→near→mid→far→out).
    pub fn open_one(self) -> Self {
        Self::from_rank(self.rank() + 1)
    }

    pub fn melee_ok(self) -> bool {
        matches!(self, Self::Here | Self::Near | Self::Mid)
    }

    pub fn touch_ok(self) -> bool {
        matches!(self, Self::Here | Self::Near)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MeleeRangeType {
    Short,
    Medium,
    Long,
}

impl MeleeRangeType {
    pub fn rank(self) -> i32 {
        match self {
            Self::Short => 0,
            Self::Medium => 1,
            Self::Long => 2,
        }
    }
}

/// Accuracy steps from weapon range types at engagement (± capped at 2).
pub fn melee_range_accuracy_steps(attacker: MeleeRangeType, defender: MeleeRangeType) -> i32 {
    (attacker.rank() - defender.rank()).clamp(-2, 2)
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SceneDistances {
    /// from_id → (to_id → band)
    #[serde(default)]
    pub from: HashMap<String, HashMap<String, DistanceBand>>,
    /// Soft radial map: actor/prop → band from room center.
    #[serde(default)]
    pub center: HashMap<String, DistanceBand>,
    /// Lazy pairwise overrides when two far-from-center actors interact.
    #[serde(default)]
    pub pairwise: HashMap<String, DistanceBand>,
    /// Current blast/grenade epicenter actor or prop id.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub epicenter: Option<String>,
    #[serde(default)]
    pub prop_tags: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exit_id: Option<String>,
}

fn pair_key(a: &str, b: &str) -> String {
    if a <= b {
        format!("{a}|{b}")
    } else {
        format!("{b}|{a}")
    }
}

impl SceneDistances {
    pub fn get(&self, from: &str, to: &str) -> DistanceBand {
        let key = pair_key(from, to);
        if let Some(b) = self.pairwise.get(&key).copied() {
            return b;
        }
        if let Some(b) = self
            .from
            .get(from)
            .and_then(|m| m.get(to).copied())
        {
            return b;
        }
        // Infer from room-center bands when no explicit edge (max ≈ separation).
        match (self.center.get(from), self.center.get(to)) {
            (Some(&a), Some(&b)) => DistanceBand::from_rank(a.rank().max(b.rank())),
            _ => DistanceBand::Mid,
        }
    }

    pub fn set(&mut self, from: &str, to: &str, band: DistanceBand) {
        self.from
            .entry(from.to_string())
            .or_default()
            .insert(to.to_string(), band);
        // Keep symmetric for simplicity.
        self.from
            .entry(to.to_string())
            .or_default()
            .insert(from.to_string(), band);
    }

    pub fn set_center(&mut self, actor: &str, band: DistanceBand) {
        self.center.insert(actor.to_string(), band);
    }

    pub fn center_of(&self, actor: &str) -> DistanceBand {
        self.center
            .get(actor)
            .copied()
            .unwrap_or(DistanceBand::Mid)
    }

    /// Lazy pairwise fill when two far-from-center actors interact (melee/grapple).
    pub fn promote_pairwise(&mut self, a: &str, b: &str, band: DistanceBand) {
        self.pairwise.insert(pair_key(a, b), band);
        self.set(a, b, band);
    }

    pub fn set_epicenter(&mut self, id: &str) {
        self.epicenter = Some(id.to_string());
    }

    /// Band from actor to current blast epicenter (falls back to center).
    pub fn band_to_epicenter(&self, actor: &str) -> DistanceBand {
        let Some(epi) = self.epicenter.as_deref() else {
            return self.center_of(actor);
        };
        if actor == epi {
            return DistanceBand::Here;
        }
        self.get(actor, epi)
    }

    pub fn close_toward(&mut self, actor: &str, target: &str) -> DistanceBand {
        let next = self.get(actor, target).close_one();
        self.set(actor, target, next);
        next
    }

    pub fn open_from(&mut self, actor: &str, target: &str) -> DistanceBand {
        let next = self.get(actor, target).open_one();
        self.set(actor, target, next);
        next
    }

    pub fn has_tag(&self, prop: &str, tag: &str) -> bool {
        self.prop_tags
            .get(prop)
            .map(|t| t.iter().any(|x| x == tag))
            .unwrap_or(false)
    }

    pub fn constricts_long(&self, actor: &str) -> bool {
        self.prop_tags.iter().any(|(prop, tags)| {
            tags.iter().any(|t| t == "constrict_long")
                && self.get(actor, prop).touch_ok()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_band_close() {
        let mut d = SceneDistances::default();
        d.set("pc", "rock", DistanceBand::Far);
        assert_eq!(d.close_toward("pc", "rock"), DistanceBand::Mid);
        assert_eq!(d.close_toward("pc", "rock"), DistanceBand::Near);
        assert_eq!(d.close_toward("pc", "rock"), DistanceBand::Here);
    }

    #[test]
    fn spear_vs_knife_accuracy() {
        assert_eq!(
            melee_range_accuracy_steps(MeleeRangeType::Long, MeleeRangeType::Short),
            2
        );
    }

    #[test]
    fn epicenter_blast_bands() {
        let mut d = SceneDistances::default();
        d.set_center("pc", DistanceBand::Here);
        d.set_center("a", DistanceBand::Near);
        d.set_center("b", DistanceBand::Far);
        d.set("pc", "a", DistanceBand::Near);
        d.set("pc", "b", DistanceBand::Far);
        d.set_epicenter("pc");
        assert_eq!(d.band_to_epicenter("pc"), DistanceBand::Here);
        assert_eq!(d.band_to_epicenter("a"), DistanceBand::Near);
        assert_eq!(d.band_to_epicenter("b"), DistanceBand::Far);
    }

    #[test]
    fn lazy_pairwise_for_far_actors() {
        let mut d = SceneDistances::default();
        d.set_center("a", DistanceBand::Far);
        d.set_center("b", DistanceBand::Far);
        // Without pairwise, far+far inference is ambiguous — promote edge.
        d.promote_pairwise("a", "b", DistanceBand::Near);
        assert_eq!(d.get("a", "b"), DistanceBand::Near);
    }
}
