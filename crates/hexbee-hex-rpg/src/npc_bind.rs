//! Bind player mentions (names, aliases, epithets) to quest NPCs.
//! Shared by talk targeting and look subject resolution.

use hexbee_store::SoftInterest;

use crate::soft_play;
use crate::state::NpcId;

/// Why a mention bound — for organ debug lines.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BindReason {
    Alias(String),
    Epithet(String),
    Name,
}

impl BindReason {
    pub fn debug_label(&self) -> String {
        match self {
            Self::Alias(a) => format!("alias {a}"),
            Self::Epithet(e) => format!("epithet {e}"),
            Self::Name => "name".into(),
        }
    }
}

/// First quest NPC mentioned in a normalized line (tokens + soft-interest epithets).
pub fn bind_npc_mention(
    lower: &str,
    interests: &[SoftInterest],
) -> Option<(NpcId, BindReason)> {
    let lower = lower.trim().to_lowercase();
    if lower.is_empty() {
        return None;
    }

    if let Some((id, reason)) = bind_from_tokens(&lower) {
        return Some((id, reason));
    }

    if let Some(interest) = match_character_interest(&lower, interests) {
        let id = NpcId::parse(interest.r#ref.as_deref().unwrap_or(interest.id.as_str()))
            .or_else(|| NpcId::parse(&interest.id))?;
        return Some((id, BindReason::Epithet(interest.label.clone())));
    }

    None
}

fn bind_from_tokens(lower: &str) -> Option<(NpcId, BindReason)> {
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 3)
        .collect();
    for tok in &tokens {
        if let Some(id) = NpcId::parse(tok) {
            let reason = if matches!(
                *tok,
                "groll" | "sally" | "dewr" | "dremis" | "patron" | "goblin"
            ) {
                BindReason::Name
            } else {
                BindReason::Alias((*tok).into())
            };
            return Some((id, reason));
        }
    }
    // Two-token windows ("dragon newt") — first matching token already covered;
    // also try joined phrases against parse for completeness.
    for window in tokens.windows(2) {
        let phrase = format!("{} {}", window[0], window[1]);
        if let Some(id) = NpcId::parse(&phrase) {
            return Some((id, BindReason::Alias(phrase)));
        }
    }
    None
}

fn match_character_interest<'a>(
    lower: &str,
    interests: &'a [SoftInterest],
) -> Option<&'a SoftInterest> {
    let skip = [
        "are", "there", "any", "the", "this", "that", "around", "here", "what", "who", "look",
        "examine", "inspect", "talk", "speak", "with", "about", "please", "some", "does", "have",
        "at", "is", "a", "an", "to", "for", "watch", "i", "in", "on", "of", "from", "into",
        "anyone", "anybody", "say", "tell", "ask", "hey", "hello",
    ];
    let content: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !skip.contains(w))
        .collect();
    for start in 0..content.len() {
        for end in (start + 1..=content.len()).rev() {
            let phrase = content[start..end].join(" ");
            if let Some(i) = soft_play::find_interest_in(interests, &phrase) {
                if matches!(
                    i.kind,
                    hexbee_store::SoftInterestKind::Character
                ) {
                    return Some(i);
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use hexbee_store::{SoftInterest, SoftInterestKind};

    #[test]
    fn dragon_newt_binds_groll() {
        let (id, reason) = bind_npc_mention("talk to the dragon newt", &[]).unwrap();
        assert_eq!(id, NpcId::Groll);
        assert!(matches!(reason, BindReason::Alias(_)));
    }

    #[test]
    fn cloaked_figure_binds_via_interest() {
        let interests = vec![SoftInterest {
            id: "groll".into(),
            kind: SoftInterestKind::Character,
            label: "cloaked figure sitting apart".into(),
            r#ref: Some("groll".into()),
        }];
        let (id, reason) = bind_npc_mention("talk to the cloaked figure", &interests).unwrap();
        assert_eq!(id, NpcId::Groll);
        assert!(matches!(reason, BindReason::Epithet(_)));
    }
}
