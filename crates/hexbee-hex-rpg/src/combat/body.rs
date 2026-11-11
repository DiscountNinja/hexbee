//! Body plans — d10 humanoid/creature maps, custom slots, optional d12 extras.

use serde::{Deserialize, Serialize};

/// Creature size bands.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, Default,
)]
#[serde(rename_all = "snake_case")]
pub enum CreatureSize {
    Tiny,
    Small,
    #[default]
    Medium,
    Large,
    Huge,
}

impl CreatureSize {
    pub fn rank(self) -> i32 {
        match self {
            Self::Tiny => 0,
            Self::Small => 1,
            Self::Medium => 2,
            Self::Large => 3,
            Self::Huge => 4,
        }
    }

    /// Size steps attacker is larger than defender (negative if smaller).
    pub fn advantage_over(self, other: Self) -> i32 {
        self.rank() - other.rank()
    }

    pub fn bump(self, steps: i32) -> Self {
        let r = (self.rank() + steps).clamp(0, 4);
        match r {
            0 => Self::Tiny,
            1 => Self::Small,
            2 => Self::Medium,
            3 => Self::Large,
            _ => Self::Huge,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodyPart {
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub vital: bool,
    /// Death-switch cause when catastrophic on a vital (brain, heart, horn, …).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub death_switch: Option<String>,
    /// Carrying capacity weight when this part is impaired.
    #[serde(default)]
    pub carrying: bool,
    #[serde(default)]
    pub grip: bool,
    #[serde(default)]
    pub mobility: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BodyPlan {
    pub id: String,
    /// Slots 1..=10 (or fewer); index = die face - 1.
    pub parts: Vec<BodyPart>,
    /// Optional extras for d12 (faces 11–12) or named overlays.
    #[serde(default)]
    pub extras: Vec<BodyPart>,
}

impl BodyPlan {
    pub fn humanoid() -> Self {
        Self {
            id: "humanoid".into(),
            parts: vec![
                part("head", "head", true, Some("brain"), false, false, false),
                part("neck", "neck", true, None, false, false, false),
                part(
                    "upper_torso",
                    "upper torso",
                    true,
                    Some("heart"),
                    false,
                    false,
                    false,
                ),
                part(
                    "lower_torso",
                    "lower torso",
                    false,
                    None,
                    false,
                    false,
                    false,
                ),
                part(
                    "dominant_arm",
                    "dominant arm",
                    false,
                    None,
                    true,
                    false,
                    false,
                ),
                part("off_arm", "off arm", false, None, true, false, false),
                part(
                    "dominant_hand",
                    "dominant hand",
                    false,
                    None,
                    false,
                    true,
                    false,
                ),
                part("off_hand", "off hand", false, None, false, true, false),
                part("leg", "leg", false, None, false, false, true),
                part("foot", "foot", false, None, false, false, true),
            ],
            extras: vec![],
        }
    }

    pub fn creature() -> Self {
        let mut p = Self::humanoid();
        p.id = "creature".into();
        if let Some(foot) = p.parts.last_mut() {
            foot.id = "paw".into();
            foot.label = "paw".into();
        }
        p
    }

    pub fn part_for_roll(&self, roll: u8) -> Option<&BodyPart> {
        let idx = (roll as usize).saturating_sub(1);
        if idx < self.parts.len() {
            return self.parts.get(idx);
        }
        let extra_idx = idx - self.parts.len();
        self.extras.get(extra_idx)
    }

    pub fn die_faces(&self) -> u8 {
        let n = self.parts.len() + self.extras.len();
        if n > 10 {
            12
        } else {
            10
        }
    }

    pub fn vital_ids(&self) -> Vec<&str> {
        self.parts
            .iter()
            .chain(self.extras.iter())
            .filter(|p| p.vital)
            .map(|p| p.id.as_str())
            .collect()
    }
}

fn part(
    id: &str,
    label: &str,
    vital: bool,
    death_switch: Option<&str>,
    carrying: bool,
    grip: bool,
    mobility: bool,
) -> BodyPart {
    BodyPart {
        id: id.into(),
        label: label.into(),
        vital,
        death_switch: death_switch.map(str::to_string),
        carrying,
        grip,
        mobility,
    }
}

/// Nudge a raw location roll toward a preferred vital slot (1-based faces).
pub fn bias_toward_vital(roll: u8, plan: &BodyPlan, strength: u8) -> u8 {
    if strength == 0 || plan.parts.is_empty() {
        return roll;
    }
    let vitals: Vec<u8> = plan
        .parts
        .iter()
        .enumerate()
        .filter(|(_, p)| p.vital)
        .map(|(i, _)| (i + 1) as u8)
        .collect();
    if vitals.is_empty() {
        return roll;
    }
    // Pull toward nearest vital by up to `strength` steps on the face number.
    let mut best = roll;
    let mut best_dist = i32::MAX;
    for &v in &vitals {
        let d = (roll as i32 - v as i32).abs();
        if d < best_dist {
            best_dist = d;
            best = v;
        }
    }
    if best_dist == 0 {
        return roll;
    }
    let step = strength.min(best_dist as u8);
    if roll < best {
        roll + step
    } else {
        roll.saturating_sub(step)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn humanoid_has_ten_parts_and_heart_vital() {
        let p = BodyPlan::humanoid();
        assert_eq!(p.parts.len(), 10);
        assert_eq!(p.part_for_roll(3).unwrap().id, "upper_torso");
        assert_eq!(
            p.part_for_roll(3).unwrap().death_switch.as_deref(),
            Some("heart")
        );
        assert!(p.part_for_roll(5).unwrap().carrying);
    }

    #[test]
    fn size_advantage() {
        assert_eq!(CreatureSize::Huge.advantage_over(CreatureSize::Tiny), 4);
        assert_eq!(CreatureSize::Medium.bump(1), CreatureSize::Large);
    }

    #[test]
    fn bias_pulls_toward_head() {
        let p = BodyPlan::humanoid();
        let biased = bias_toward_vital(5, &p, 2);
        assert!(biased <= 5);
        assert!(biased >= 3); // toward torso/head vitals
    }
}
