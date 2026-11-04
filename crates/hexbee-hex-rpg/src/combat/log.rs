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
        #[serde(skip_serializing_if = "Option::is_none")]
        location: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        mechanism: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        severity: Option<String>,
        #[serde(default)]
        bleed_started: bool,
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

impl RoundLog {
    pub fn push(&mut self, e: CombatEvent) {
        self.events.push(e);
    }

    pub fn to_prompt_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".into())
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
