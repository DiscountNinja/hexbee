//! Spell/item classify, prompt redress QC — school from YAML only.

use serde::{Deserialize, Serialize};

use super::gear::{GearCatalog, SpellSchool};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CastDraft {
    pub raw_line: String,
    #[serde(default)]
    pub redressed: String,
    #[serde(default)]
    pub spell_or_item_id: String,
    #[serde(default)]
    pub school: SpellSchool,
    #[serde(default)]
    pub target_ids: Vec<String>,
}

/// Build a cast draft from text + catalog (no LLM required for lexicon hits).
pub fn classify_cast(raw: &str, catalog: &GearCatalog) -> Option<CastDraft> {
    let g = catalog.match_from_text(raw)?;
    Some(CastDraft {
        raw_line: raw.to_string(),
        redressed: String::new(),
        spell_or_item_id: g.id.clone(),
        school: g.school,
        target_ids: extract_targets(raw),
    })
}

fn extract_targets(raw: &str) -> Vec<String> {
    let lower = raw.to_lowercase();
    let mut out = Vec::new();
    for name in [
        "dewr", "groll", "dremis", "sally", "goblin", "doorway", "pc",
    ] {
        if lower.contains(name) {
            out.push(name.into());
        }
    }
    out
}

/// Parse LLM JSON classify response against catalog. School always from YAML row.
pub fn parse_classify_json(raw: &str, catalog: &GearCatalog) -> Option<CastDraft> {
    let start = raw.find('{')?;
    let end = raw.rfind('}')?;
    #[derive(Deserialize)]
    struct J {
        spell_or_item_id: String,
        #[serde(default)]
        target_ids: Vec<String>,
        #[serde(default)]
        raw_line: String,
    }
    let j: J = serde_json::from_str(&raw[start..=end]).ok()?;
    let g = catalog.get(&j.spell_or_item_id)?;
    Some(CastDraft {
        raw_line: if j.raw_line.is_empty() {
            String::new()
        } else {
            j.raw_line
        },
        redressed: String::new(),
        spell_or_item_id: g.id.clone(),
        school: g.school,
        target_ids: j.target_ids,
    })
}

/// Locked school authoring positions (also in schools.rs module docs / design doc).
pub fn school_authoring_notes() -> &'static str {
    "Brick-wall / school id hints:\n\
- pass through / perception only → illusion\n\
- solid temporary mass → conjuration\n\
- explodes / stabs / area deny → ward\n\
- mutate what exists (form, place, status, buff, curse, teleport, dispel, blind, time) → alteration\n\
- direct attack / direct poison → destruction\n\
- treatment / recovery / resurrection → healing\n\
Positions:\n\
- Charm is hard Illusion (trickery/belief), not lazy mind-control; countered by detection/disbelief, not only dispel.\n\
- Buffs are Alteration — ranking that school is intentional and valuable.\n\
- Divination/detection stay Illusion; resurrection is Healing."
}

/// Prompt template for classify organ — pick id only; school lives on YAML.
pub fn classify_system_prompt(catalog: &GearCatalog) -> String {
    let hints = catalog.id_school_hints();
    format!(
        "Identify the gear or spell id. Return ONLY JSON:\n\
{{\"spell_or_item_id\":\"id\",\"target_ids\":[\"...\"]}}\n\
School is NOT chosen by you — it is fixed on the YAML row.\n\
{}\n\
Allowed ids: {}",
        school_authoring_notes(),
        hints.join(", ")
    )
}

/// Redress QC: keep technical details + spirit. Returns Ok(redressed) or Err reason.
pub fn redress_quality_check(original: &str, redressed: &str) -> Result<(), String> {
    let o = original.to_lowercase();
    let r = redressed.to_lowercase();
    for token in [
        "firebolt",
        "fire bolt",
        "m1911",
        "pistol",
        "bow",
        "arrow",
        "grenade",
        "polymorph",
        "illusion",
        "barrier",
        "glyph",
        "mend",
        "three",
        "3",
    ] {
        if o.contains(token) && !r.contains(token) && !r.contains(&token.replace(' ', "")) {
            if token == "three" && r.contains('3') {
                continue;
            }
            if token == "3" && r.contains("three") {
                continue;
            }
            return Err(format!("lost technical detail: {token}"));
        }
    }
    if redressed.trim().is_empty() {
        return Err("empty redress".into());
    }
    for ban in ["amulet", "password", "infinite charges"] {
        if r.contains(ban) && !o.contains(ban) {
            return Err(format!("spirit break: invented {ban}"));
        }
    }
    Ok(())
}

pub fn apply_redress(draft: &mut CastDraft, redressed: String) {
    match redress_quality_check(&draft.raw_line, &redressed) {
        Ok(()) => draft.redressed = redressed,
        Err(_) => draft.redressed.clear(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::combat::gear::{builtin_gear, GearCatalog, SpellSchool};

    fn cat() -> GearCatalog {
        GearCatalog {
            by_id: builtin_gear()
                .into_iter()
                .map(|g| (g.id.clone(), g))
                .collect(),
        }
    }

    #[test]
    fn classify_firebolt() {
        let d = classify_cast("I use the scroll of firebolt on Dewr", &cat()).unwrap();
        assert_eq!(d.spell_or_item_id, "scroll_firebolt");
        assert_eq!(d.school, SpellSchool::Destruction);
        assert!(d.target_ids.iter().any(|t| t == "dewr"));
    }

    #[test]
    fn classify_rejects_unknown() {
        assert!(classify_cast("I invent mega death ray", &cat()).is_none());
    }

    #[test]
    fn redress_rejects_lost_detail() {
        assert!(redress_quality_check("cast firebolt at dewr", "I attack someone").is_err());
    }

    #[test]
    fn polymorph_is_alteration() {
        let d = classify_cast("I use the wand of polymorph on Dewr", &cat()).unwrap();
        assert_eq!(d.school, SpellSchool::Alteration);
    }

    #[test]
    fn authoring_notes_lock_charm_and_buffs() {
        let n = school_authoring_notes();
        assert!(n.contains("Charm is hard Illusion"));
        assert!(n.contains("Buffs are Alteration"));
    }
}
