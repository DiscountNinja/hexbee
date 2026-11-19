//! Round combat event log — program commits; LLM describes.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum CombatEvent {
    Attack {
        attacker: String,
        defender: String,
        weapon: String,
        hit: bool,
        margin: i32,
        /// Attack d20 face (Director feed).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        roll_d20: Option<i32>,
        /// Attack total after mods.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        attack_total: Option<i32>,
        /// Defense target number.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        defense_tn: Option<i32>,
        /// Raw damage die before soak (on hit).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damage_roll: Option<i32>,
        /// Damage after soak.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        damage_effective: Option<i32>,
        #[serde(skip_serializing_if = "Option::is_none")]
        location: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mechanism: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        severity: Option<String>,
        #[serde(default)]
        bleed_started: bool,
        /// Bleed elapsed/lethal_at when a bleed wound was just applied.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bleed_elapsed: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        bleed_lethal_at: Option<i32>,
        #[serde(default)]
        silent: bool,
        #[serde(default)]
        dual_wield_penalty: bool,
    },
    BleedTick {
        subject: String,
        injury_id: String,
        elapsed: i32,
        rate: i32,
    },
    Switch {
        subject: String,
        switch: String,
        reason: String,
    },
    Morale {
        subject: String,
        score: i32,
        fleeing: bool,
        broken: bool,
    },
    Move {
        actor: String,
        toward: String,
        band: String,
    },
    Tend {
        actor: String,
        wound_id: String,
        quality: i32,
    },
    Wake {
        scope: String,
        reason: String,
    },
    FinishOff {
        actor: String,
        target: String,
    },
    /// Gear combat_description / flavor committed before resolve.
    Flavor {
        text: String,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoundLog {
    pub round: u32,
    pub events: Vec<CombatEvent>,
}

impl CombatEvent {
    /// Director pawn lines for one committed combat fact.
    pub fn director_lines(&self) -> Vec<String> {
        match self {
            CombatEvent::Attack {
                attacker,
                defender,
                weapon,
                hit,
                margin,
                roll_d20,
                attack_total,
                defense_tn,
                damage_roll,
                damage_effective,
                location,
                mechanism,
                severity,
                bleed_started,
                bleed_elapsed,
                bleed_lethal_at,
                silent,
                ..
            } => {
                let mut lines = Vec::new();
                let verb = if attacker.eq_ignore_ascii_case("you") {
                    "attack"
                } else {
                    "attacks"
                };
                if let (Some(d20), Some(total), Some(tn)) = (roll_d20, attack_total, defense_tn) {
                    let outcome = if *hit { "hit" } else { "miss" };
                    lines.push(format!(
                        "♟️ {attacker} {verb} {defender} with {weapon}: d20 {d20} → {total} vs TN {tn} (margin {margin:+}) — {outcome}"
                    ));
                } else {
                    lines.push(format!(
                        "♟️ {attacker} {verb} {defender} with {weapon} — {}",
                        if *hit { "hit" } else { "miss" }
                    ));
                }
                if *hit {
                    let loc = location.as_deref().unwrap_or("body");
                    let sev = severity.as_deref().unwrap_or("wound");
                    let mech = mechanism.as_deref().unwrap_or("strike");
                    let mut effect = format!("♟️ Effect: {sev} {mech} to the {loc}");
                    if let (Some(dr), Some(eff)) = (damage_roll, damage_effective) {
                        effect.push_str(&format!(" (damage die {dr} → {eff} after soak)"));
                    }
                    if *silent {
                        effect.push_str(" [silent]");
                    }
                    lines.push(effect);
                    if *bleed_started {
                        let timer = match (bleed_elapsed, bleed_lethal_at) {
                            (Some(e), Some(l)) => format!(" ({e}/{l})"),
                            _ => String::new(),
                        };
                        lines.push(format!("♟️ Bleed started{timer}."));
                    }
                }
                lines
            }
            CombatEvent::Switch {
                subject,
                switch,
                reason,
            } => vec![format!("♟️ {subject}: {switch} ({reason})")],
            CombatEvent::BleedTick {
                subject,
                injury_id,
                elapsed,
                rate,
            } => vec![format!(
                "♟️ {subject} bleeds ({injury_id}): +{rate} → {elapsed}"
            )],
            CombatEvent::Morale {
                subject,
                score,
                fleeing,
                ..
            } => {
                if *fleeing {
                    vec![format!("♟️ {subject} breaks and flees (morale {score}).")]
                } else {
                    vec![format!("♟️ {subject} morale → {score}.")]
                }
            }
            CombatEvent::FinishOff { actor, target } => {
                vec![format!("♟️ {actor} finishes off {target}.")]
            }
            CombatEvent::Flavor { text } => vec![format!("♟️ {text}")],
            CombatEvent::Move {
                actor,
                toward,
                band,
            } => vec![format!("♟️ {actor} moves toward {toward} ({band}).")],
            CombatEvent::Tend {
                actor,
                wound_id,
                quality,
            } => vec![format!("♟️ {actor} tends {wound_id} (quality {quality}).")],
            CombatEvent::Wake { scope, reason } => {
                vec![format!("♟️ Alarm wakes {scope}: {reason}")]
            }
        }
    }
}

impl RoundLog {
    pub fn push(&mut self, e: CombatEvent) {
        self.events.push(e);
    }

    pub fn to_prompt_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
    }

    /// Program-owned Director feed lines (`♟️`) for this round — rolls, hit, damage, effect.
    pub fn director_lines(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for e in &self.events {
            lines.extend(e.director_lines());
        }
        lines
    }

    pub fn narration_fallback(&self) -> String {
        let mut lines = Vec::new();
        for e in &self.events {
            match e {
                CombatEvent::Attack {
                    attacker,
                    defender,
                    hit,
                    location,
                    severity,
                    mechanism,
                    silent,
                    ..
                } => {
                    if *hit {
                        lines.push(format!(
                            "{attacker} hits {defender}{} ({} {}){}",
                            location
                                .as_ref()
                                .map(|l| format!(" in the {l}"))
                                .unwrap_or_default(),
                            severity.as_deref().unwrap_or("?"),
                            mechanism.as_deref().unwrap_or("?"),
                            if *silent { " [silent]" } else { "" }
                        ));
                    } else {
                        lines.push(format!("{attacker} misses {defender}."));
                    }
                }
                CombatEvent::Switch {
                    subject,
                    switch,
                    reason,
                } => lines.push(format!("{subject}: {switch} ({reason})")),
                CombatEvent::BleedTick {
                    subject,
                    injury_id,
                    elapsed,
                    rate,
                } => lines.push(format!(
                    "{subject} bleeds from {injury_id} (+{rate} → {elapsed})"
                )),
                CombatEvent::Morale {
                    subject,
                    score,
                    fleeing,
                    ..
                } => {
                    if *fleeing {
                        lines.push(format!("{subject} breaks and flees (morale {score})."));
                    } else {
                        lines.push(format!("{subject} morale → {score}."));
                    }
                }
                CombatEvent::Move {
                    actor,
                    toward,
                    band,
                } => lines.push(format!("{actor} moves toward {toward} ({band}).")),
                CombatEvent::Tend {
                    actor,
                    wound_id,
                    quality,
                } => lines.push(format!("{actor} tends {wound_id} (quality {quality}).")),
                CombatEvent::Wake { scope, reason } => {
                    lines.push(format!("Alarm wakes {scope}: {reason}"));
                }
                CombatEvent::FinishOff { actor, target } => {
                    lines.push(format!("{actor} finishes off {target}."));
                }
                CombatEvent::Flavor { text } => lines.push(text.clone()),
            }
        }
        if lines.is_empty() {
            "The exchange ends without a clear blow.".into()
        } else {
            lines.join("\n")
        }
    }
}
