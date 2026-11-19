//! Identifying-touch — read object combat stats by touch.

use crate::combat::distance::MeleeRangeType;
use crate::fighter_sheet::weapon_from_label;
use crate::weapons::Weapon;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifyReport {
    pub line: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IdentifyDeny {
    pub reason: String,
}

fn has_identifying_touch(traits: &[String]) -> bool {
    traits.iter().any(|t| {
        matches!(
            t.to_lowercase().replace('_', "-").as_str(),
            "identifying-touch" | "identifyingtouch" | "identify-touch"
        )
    })
}

fn looks_like_weapon(label: &str) -> bool {
    let lower = label.to_lowercase();
    [
        "knife", "dagger", "myst", "sword", "club", "axe", "mace", "spear", "bow", "hammer",
        "pick",
    ]
    .iter()
    .any(|k| lower.contains(k))
}

fn range_label(r: MeleeRangeType, ranged: bool) -> String {
    let base = match r {
        MeleeRangeType::Short => "short",
        MeleeRangeType::Medium => "medium",
        MeleeRangeType::Long => "long",
    };
    if ranged {
        format!("{base} (ranged)")
    } else {
        base.into()
    }
}

/// Touch an object: durability, reach, damage type, uses.
/// Optional sheet overrides (`weapon_damage` / `weapon_reach`) win over the weapon enum profile.
pub fn identify_touch_report(
    traits: &[String],
    object_label: &str,
    uses_left: Option<u32>,
) -> Result<IdentifyReport, IdentifyDeny> {
    identify_touch_report_with_overrides(traits, object_label, uses_left, None, None)
}

pub fn identify_touch_report_with_overrides(
    traits: &[String],
    object_label: &str,
    uses_left: Option<u32>,
    damage_override: Option<&str>,
    reach_override: Option<&str>,
) -> Result<IdentifyReport, IdentifyDeny> {
    if !has_identifying_touch(traits) {
        return Err(IdentifyDeny {
            reason: "You lack identifying-touch.".into(),
        });
    }
    if !looks_like_weapon(object_label) {
        return Ok(IdentifyReport {
            line: format!(
                "🖐 {object_label}: no combat stats (not a wielded weapon)."
            ),
        });
    }
    let w = weapon_from_label(object_label);
    if w == Weapon::None {
        return Ok(IdentifyReport {
            line: format!("🖐 {object_label}: nothing to read."),
        });
    }
    let p = w.profile();
    let dmg = damage_override
        .map(|s| s.to_string())
        .unwrap_or_else(|| {
            p.mechanisms
                .iter()
                .map(|m| m.as_str())
                .collect::<Vec<_>>()
                .join("/")
        });
    let reach = if reach_override.is_some_and(|s| {
        crate::fighter_sheet::sheet_weapon_is_ranged(Some(s))
    }) {
        "ranged".into()
    } else {
        reach_override
            .map(|s| s.to_string())
            .unwrap_or_else(|| range_label(p.range, p.ranged))
    };
    let max_uses = w.improvised_max_uses();
    let (durability, uses) = if max_uses > 0 {
        let left = uses_left.unwrap_or(max_uses);
        (
            format!("{left}/{max_uses} uses"),
            format!("{left}/{max_uses}"),
        )
    } else {
        (
            "sturdy".into(),
            uses_left
                .map(|u| u.to_string())
                .unwrap_or_else(|| "durable".into()),
        )
    };
    Ok(IdentifyReport {
        line: format!(
            "🖐 {object_label}: durability {durability}; reach {reach}; damage {dmg} (d{}); uses {uses}.",
            p.die
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn denies_without_trait() {
        let err = identify_touch_report(&[], "Myst Knife", None).unwrap_err();
        assert!(err.reason.contains("identifying-touch"));
    }

    #[test]
    fn reports_knife_stats() {
        let r = identify_touch_report(&["identifying-touch".into()], "Myst Knife", None)
            .expect("ok");
        assert!(r.line.contains("reach"), "{}", r.line);
        assert!(r.line.contains("damage"), "{}", r.line);
        assert!(r.line.contains("durable") || r.line.contains("uses"), "{}", r.line);
    }

    #[test]
    fn non_weapon_prop() {
        let r = identify_touch_report(
            &["identifying-touch".into()],
            "Large red Curtains",
            None,
        )
        .expect("ok");
        assert!(r.line.contains("no combat stats"), "{}", r.line);
    }
}
