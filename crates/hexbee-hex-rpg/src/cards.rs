use serde::{Deserialize, Serialize};

use crate::state::{NpcId, Sex};
use crate::weapons::Weapon;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CharacterCard {
    pub id: String,
    pub name: String,
    pub sex: Sex,
    pub temperament: String,
    pub description: String,
    pub voice: String,
    pub weapon: String,
    pub likes: Vec<String>,
    pub taboos: Vec<String>,
}

impl CharacterCard {
    pub fn summary(&self) -> String {
        format!(
            "{} ({}) — {}. {}. Voice: {}. Weapon: {}.",
            self.name,
            self.sex.as_str(),
            self.temperament,
            self.description,
            self.voice,
            self.weapon
        )
    }

    /// Short tag for tiny-model prompts (avoids card regurgitation).
    pub fn voice_tag(&self) -> String {
        let temper = self
            .temperament
            .split(',')
            .next()
            .unwrap_or(self.temperament.as_str())
            .trim();
        format!(
            "{}: sex={}, {}, {}",
            self.name,
            self.sex.as_str(),
            temper,
            self.voice
        )
    }

    /// Dialog-facing card slice for Actor (~240 chars): voice, temper, likes/taboos.
    pub fn dialog_digest(&self) -> String {
        let temper = first_sentence(self.temperament.trim(), 80);
        let likes = self
            .likes
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let taboos = self
            .taboos
            .iter()
            .take(2)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let mut s = format!(
            "{} | sex={} | voice: {} | temper: {}",
            self.name,
            self.sex.as_str(),
            first_sentence(self.voice.trim(), 60),
            temper
        );
        if !likes.is_empty() {
            s.push_str(&format!(" | likes: {likes}"));
        }
        if !taboos.is_empty() {
            s.push_str(&format!(" | avoids: {taboos}"));
        }
        if s.chars().count() > 240 {
            s.chars().take(239).collect::<String>() + "…"
        } else {
            s
        }
    }

    /// Name plus one-line look — for scene presence prompts.
    pub fn description_tag(&self) -> String {
        let desc = first_sentence(self.description.trim(), 100);
        if desc.is_empty() {
            self.voice_tag()
        } else {
            format!("{} (sex={}) — {desc}", self.name, self.sex.as_str())
        }
    }

    /// Full look line for the CLI Present roster (no mid-word cuts).
    pub fn present_line(&self) -> String {
        let icon = self
            .npc_id()
            .map(|id| id.icon())
            .unwrap_or_else(|| {
                // Ambient ids are often slugs; name/description carry dog/cat/etc.
                let blob = format!("{} {} {}", self.id, self.name, self.description);
                crate::organs::npc_display_icon(&blob)
            });
        let desc = self.description.trim();
        if desc.is_empty() {
            format!("· {icon} {}", self.name)
        } else {
            format!("· {icon} {} — {desc}", self.name)
        }
    }

    /// Multi-line debug dump for `view card`.
    pub fn debug_dump(&self) -> String {
        let likes = if self.likes.is_empty() {
            "(none)".into()
        } else {
            self.likes.join(", ")
        };
        let taboos = if self.taboos.is_empty() {
            "(none)".into()
        } else {
            self.taboos.join(", ")
        };
        format!(
            "id: {}\nname: {}\nsex: {}\ndescription: {}\ntemperament: {}\nvoice: {}\nweapon: {}\nlikes: {}\ntaboos: {}",
            self.id,
            self.name,
            self.sex.as_str(),
            self.description,
            self.temperament,
            self.voice,
            self.weapon,
            likes,
            taboos
        )
    }

    pub fn npc_id(&self) -> Option<NpcId> {
        NpcId::parse(&self.id).or_else(|| NpcId::parse(&self.name))
    }

    /// Build a talk-only ambient card (no quest id collision).
    pub fn ambient(
        id: impl Into<String>,
        name: impl Into<String>,
        sex: Sex,
        temperament: impl Into<String>,
        description: impl Into<String>,
        voice: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            name: name.into(),
            sex,
            temperament: temperament.into(),
            description: description.into(),
            voice: voice.into(),
            weapon: "none".into(),
            likes: vec![],
            taboos: vec!["quest secrets".into()],
        }
    }

    pub fn weapon_enum(&self) -> Weapon {
        match self.weapon.to_lowercase().as_str() {
            "knife" => Weapon::Knife,
            "mace" => Weapon::Mace,
            "battle axe" | "battleaxe" | "axe" => Weapon::BattleAxe,
            "royal sword" | "sword" => Weapon::RoyalSword,
            _ => Weapon::None,
        }
    }
}

const DEWR: &str = r#"
id = "dewr"
name = "Dewr"
sex = "male"
temperament = "coward: snarky, unhelpful, blusters at soft marks then folds when challenged"
description = "A goblin loitering at the tavern door, palm out, knife at his belt. He wants coin before anyone passes."
voice = "short, mocking, crude"
weapon = "knife"
likes = ["insults", "easy coin", "bullying the weak"]
taboos = ["admitting he is a coward unless cornered", "admitting his toll is a lie unless caught"]
"#;

const SALLY: &str = r#"
id = "sally"
name = "Sally"
sex = "female"
temperament = "flirty, warm to the player, works tips"
description = "Attractive tavern server working the tables. Unarmed. Warm to charm and coin."
voice = "playful, teasing"
weapon = "none"
likes = ["tips", "compliments", "charm"]
taboos = ["violence"]
"#;

const GROLL: &str = r#"
id = "groll"
name = "Groll"
sex = "male"
temperament = "rude, guarded"
description = "A cloaked dragon-newt patron in the corner. Hard to see. Speaks little."
voice = "gravelly, dismissive"
weapon = "mace"
likes = ["being left alone", "strong drinks"]
taboos = ["revealing his face", "volunteering secrets unprompted"]
"#;

const DREMIS: &str = r#"
id = "dremis"
name = "Dremis"
sex = "male"
temperament = "dark, volatile, quick to anger and quick to forgive"
description = "A black-and-red winged knight wreathed in smoke, fur cape, glowing red eyes. Presence like a weight on the chest."
voice = "intense, clipped, dangerous"
weapon = "battle axe"
likes = ["respect", "courage"]
taboos = ["insults", "mockery"]
"#;

pub fn load_builtin_cards() -> Vec<CharacterCard> {
    [DEWR, SALLY, GROLL, DREMIS]
        .into_iter()
        .map(|raw| toml::from_str(raw).expect("builtin card must parse"))
        .collect()
}

pub fn card_for(cards: &[CharacterCard], id: NpcId) -> Option<&CharacterCard> {
    cards.iter().find(|c| c.npc_id() == Some(id))
}

/// Prefer a full sentence; otherwise cut on a word boundary (never mid-word).
fn first_sentence(text: &str, max_chars: usize) -> String {
    let text = text.trim();
    if text.is_empty() {
        return String::new();
    }
    if let Some(end) = text.find(['.', '!', '?']) {
        let sentence: String = text[..=end].trim().to_string();
        if sentence.chars().count() <= max_chars {
            return sentence;
        }
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let truncated: String = text.chars().take(max_chars).collect();
    if let Some(idx) = truncated.rfind(|c: char| c.is_whitespace()) {
        truncated[..idx].trim_end().to_string()
    } else {
        truncated
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtins_load() {
        let cards = load_builtin_cards();
        assert_eq!(cards.len(), 4);
        assert!(card_for(&cards, NpcId::Dewr).is_some());
        assert!(card_for(&cards, NpcId::Dremis).is_some());
        assert_eq!(card_for(&cards, NpcId::Sally).unwrap().sex, Sex::Female);
        assert_eq!(card_for(&cards, NpcId::Dewr).unwrap().sex, Sex::Male);
        assert_eq!(card_for(&cards, NpcId::Groll).unwrap().sex, Sex::Male);
        assert_eq!(card_for(&cards, NpcId::Dremis).unwrap().sex, Sex::Male);
    }

    #[test]
    fn digests_mention_sex() {
        let cards = load_builtin_cards();
        let sally = card_for(&cards, NpcId::Sally).unwrap();
        let dig = sally.dialog_digest();
        assert!(dig.contains("sex=female"), "got {dig}");
        let tag = sally.description_tag();
        assert!(tag.contains("sex=female"), "got {tag}");
        assert!(sally.summary().contains("female"), "got {}", sally.summary());
    }

    #[test]
    fn present_line_keeps_full_dewr_description() {
        let cards = load_builtin_cards();
        let dewr = card_for(&cards, NpcId::Dewr).unwrap();
        let line = dewr.present_line();
        assert!(line.contains("anyone passes"), "got {line}");
        assert!(!line.ends_with("before a"));
    }

    #[test]
    fn present_line_dog_and_cat_use_animal_icons() {
        let dog = CharacterCard::ambient(
            "ambient_7",
            "Rusty",
            Sex::Male,
            "loyal",
            "a muddy dog with a torn ear",
            "woof",
        );
        let cat = CharacterCard::ambient(
            "soft_kitty",
            "Mews",
            Sex::Female,
            "aloof",
            "a kitchen kitty on the warm stones",
            "mrr",
        );
        let dog_line = dog.present_line();
        let cat_line = cat.present_line();
        assert!(dog_line.contains("🐕"), "got {dog_line}");
        assert!(!dog_line.contains("🧑"), "got {dog_line}");
        assert!(cat_line.contains("🐈"), "got {cat_line}");
        assert!(!cat_line.contains("🧑"), "got {cat_line}");
    }

    #[test]
    fn description_tag_does_not_cut_mid_word() {
        let card = CharacterCard::ambient(
            "x",
            "X",
            Sex::Male,
            "quiet",
            "A very long description that goes on and on about the muddy street lantern light and a goblin who wants coin before anyone passes the crooked door tonight under the rain.",
            "plain",
        );
        let tag = card.description_tag();
        let after_em = tag.split("— ").nth(1).unwrap_or(&tag);
        assert!(
            !after_em.ends_with(" a") && !after_em.ends_with(" the"),
            "mid-word/awkward cut: {tag}"
        );
    }

    #[test]
    fn dialog_digest_includes_voice_and_likes() {
        let cards = load_builtin_cards();
        let sally = card_for(&cards, NpcId::Sally).unwrap();
        let dig = sally.dialog_digest();
        assert!(dig.contains("Sally"), "got {dig}");
        assert!(dig.contains("voice:"), "got {dig}");
        assert!(dig.contains("likes:") || dig.contains("tips"), "got {dig}");
        assert!(
            dig.chars().count() <= 240,
            "got len {}",
            dig.chars().count()
        );
    }
}
