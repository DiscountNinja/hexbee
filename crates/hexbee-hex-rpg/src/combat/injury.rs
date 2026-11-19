//! Wounds, scars, bleed timers, tend — empty list = healthy.

use serde::{Deserialize, Serialize};

use super::mechanism::{DamageMechanism, WoundSeverity};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BleedState {
    pub rate: i32,
    pub elapsed: i32,
    /// When elapsed >= faint_at, the casualty passes out (if still conscious).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub faint_at: Option<i32>,
    /// When elapsed >= lethal_at, death switch fires.
    pub lethal_at: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TendState {
    /// 0–200 quality scale from the plan.
    pub quality: i32,
    pub at_beat: u32,
    /// Turns until tend is allowed again.
    #[serde(default)]
    pub next_tend_in: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Wound {
    pub id: String,
    pub location: String,
    pub mechanism: DamageMechanism,
    pub severity: WoundSeverity,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bleed: Option<BleedState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tend: Option<TendState>,
    pub pain: i32,
    #[serde(default)]
    pub flags: Vec<String>,
    /// Heal progress 0–100.
    #[serde(default)]
    pub heal: i32,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Scar {
    pub id: String,
    pub location: String,
    pub pain: i32,
    #[serde(default)]
    pub permanent: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct InjurySheet {
    #[serde(default)]
    pub injuries: Vec<Wound>,
    #[serde(default)]
    pub scars: Vec<Scar>,
    #[serde(default)]
    pub missing: Vec<String>,
    /// Instant death cause if set.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub death_switch: Option<String>,
    #[serde(default)]
    pub unconscious: bool,
    #[serde(default)]
    pub pain_total: i32,
}

impl InjurySheet {
    pub fn is_healthy(&self) -> bool {
        self.injuries.is_empty()
            && self.scars.is_empty()
            && self.missing.is_empty()
            && self.death_switch.is_none()
            && !self.unconscious
    }

    pub fn is_dead(&self) -> bool {
        self.death_switch.is_some()
    }

    pub fn is_alive(&self) -> bool {
        !self.is_dead()
    }

    pub fn carrying_penalty(&self) -> i32 {
        let mut pen = 0;
        for w in &self.injuries {
            if w.flags.iter().any(|f| f == "carrying_impaired") {
                pen += 1 + w.severity.bleed_scale();
            }
        }
        for m in &self.missing {
            if m.contains("arm") {
                pen += 3;
            }
        }
        pen
    }

    pub fn summary_line(&self) -> String {
        if self.is_dead() {
            return format!(
                "Dead ({}).",
                self.death_switch.as_deref().unwrap_or("unknown")
            );
        }
        let bleeding: Vec<_> = self
            .injuries
            .iter()
            .filter_map(|w| w.bleed.as_ref().map(|b| (w, b)))
            .collect();
        let bleed_countdown = if !bleeding.is_empty() {
            let mut worst = bleeding;
            worst.sort_by_key(|(_, b)| b.lethal_at.saturating_sub(b.elapsed));
            let (w, b) = worst[0];
            let more = if worst.len() > 1 {
                format!(" +{} more", worst.len() - 1)
            } else {
                String::new()
            };
            Some(format!(
                "bleeding {} {}/{} (+{}/tick){more}",
                w.location, b.elapsed, b.lethal_at, b.rate
            ))
        } else {
            None
        };
        if self.unconscious {
            return match bleed_countdown {
                Some(b) => format!("Unconscious, {b}"),
                None => "Unconscious.".into(),
            };
        }
        if let Some(b) = bleed_countdown {
            return b;
        }
        if !self.injuries.is_empty() {
            return format!("{} open wound(s).", self.injuries.len());
        }
        if !self.scars.is_empty() {
            return "Scarred but stable.".into();
        }
        "Healthy.".into()
    }

    pub fn full_report(&self) -> String {
        if self.is_healthy() {
            return "Healthy — no injuries on record.".into();
        }
        let mut lines = Vec::new();
        if let Some(sw) = &self.death_switch {
            lines.push(format!("Death switch: {sw}"));
        }
        if self.unconscious {
            lines.push("Unconscious.".into());
        }
        for w in &self.injuries {
            let bleed = w
                .bleed
                .as_ref()
                .map(|b| format!(" bleed {}/{}", b.elapsed, b.lethal_at))
                .unwrap_or_default();
            lines.push(format!(
                "- {} {} on {} (pain {}){bleed}",
                w.severity.as_str(),
                w.mechanism.as_str(),
                w.location,
                w.pain
            ));
        }
        for s in &self.scars {
            lines.push(format!(
                "- scar on {} (pain {}, permanent={})",
                s.location, s.pain, s.permanent
            ));
        }
        for m in &self.missing {
            lines.push(format!("- missing: {m}"));
        }
        lines.join("\n")
    }

    pub fn apply_wound(&mut self, wound: Wound, consciousness_threshold: i32) {
        self.pain_total += wound.pain;
        if wound.severity == WoundSeverity::Catastrophic {
            // Caller may set death_switch for vitals; limb loss goes to missing.
            if wound.flags.iter().any(|f| f == "amputate") {
                if !self.missing.contains(&wound.location) {
                    self.missing.push(wound.location.clone());
                }
            }
        }
        self.injuries.push(wound);
        if self.pain_total >= consciousness_threshold {
            self.unconscious = true;
        }
    }

    /// Stump bleed after a limb is torn/crushed off — avulsion-class, faints before lethal.
    pub fn stump_bleed_state() -> BleedState {
        let rate = DamageMechanism::Avulsion.base_bleed_rate().max(2);
        BleedState {
            rate,
            elapsed: 0,
            faint_at: Some(6),
            lethal_at: 18,
        }
    }

    /// Attach stump bleed (avulsion profile) to a wound that lost a limb.
    pub fn apply_stump_bleed(wound: &mut Wound) {
        wound.mechanism = DamageMechanism::Avulsion;
        wound.bleed = Some(Self::stump_bleed_state());
        if !wound.flags.iter().any(|f| f == "bleeding") {
            wound.flags.push("bleeding".into());
        }
        if !wound.flags.iter().any(|f| f == "stump") {
            wound.flags.push("stump".into());
        }
        // Torn-off limbs hurt enough to threaten KO immediately.
        wound.pain = wound.pain.max(4 + WoundSeverity::Catastrophic.bleed_scale());
    }

    pub fn set_death_switch(&mut self, cause: impl Into<String>) {
        self.death_switch = Some(cause.into());
        self.unconscious = true;
    }

    /// Light recovery from a meal — ease one light wound or pain; no HP.
    pub fn rest_meal(&mut self) {
        if self.is_dead() {
            return;
        }
        if let Some(w) = self
            .injuries
            .iter_mut()
            .filter(|w| w.bleed.is_none())
            .min_by_key(|w| w.severity.bleed_scale())
        {
            w.heal = (w.heal + 30).min(100);
            w.pain = (w.pain - 1).max(0);
            if w.heal >= 100 && matches!(w.severity, WoundSeverity::Light) {
                let id = w.id.clone();
                let loc = w.location.clone();
                self.injuries.retain(|x| x.id != id);
                self.scars.push(Scar {
                    id,
                    location: loc,
                    pain: 0,
                    permanent: false,
                });
            }
        }
        self.pain_total = self.injuries.iter().map(|w| w.pain).sum();
    }

    /// Full rest — stop bleeds, clear unconscious if not dead, mend open wounds into scars.
    pub fn rest_full(&mut self) {
        if self.is_dead() {
            return;
        }
        for w in &mut self.injuries {
            w.bleed = None;
            w.flags.retain(|f| f != "bleeding");
            w.heal = 100;
        }
        let mut scars = Vec::new();
        let kept: Vec<_> = self
            .injuries
            .drain(..)
            .filter_map(|w| {
                if matches!(w.severity, WoundSeverity::Catastrophic) {
                    Some(w)
                } else {
                    scars.push(Scar {
                        id: w.id.clone(),
                        location: w.location.clone(),
                        pain: 0,
                        permanent: matches!(w.severity, WoundSeverity::Severe),
                    });
                    None
                }
            })
            .collect();
        self.injuries = kept;
        self.scars.extend(scars);
        self.unconscious = false;
        self.pain_total = self.injuries.iter().map(|w| w.pain).sum();
    }

    /// Advance all bleed timers. Returns true if a timer caused death.
    /// Stump / heavy bleeds may set `unconscious` at `faint_at` before lethality.
    pub fn tick_bleeds(&mut self) -> bool {
        if self.is_dead() {
            return true;
        }
        for w in &mut self.injuries {
            if let Some(b) = w.bleed.as_mut() {
                b.elapsed += b.rate;
                if b.elapsed >= b.lethal_at {
                    self.death_switch = Some(format!("bleed:{}", w.id));
                    self.unconscious = true;
                    return true;
                }
                if let Some(faint) = b.faint_at {
                    if b.elapsed >= faint {
                        self.unconscious = true;
                    }
                }
            }
        }
        false
    }

    /// Tend one wound by id. Returns false if not found or schedule blocked.
    pub fn tend_wound(
        &mut self,
        wound_id: &str,
        quality: i32,
        beat: u32,
    ) -> Result<(), &'static str> {
        let w = self
            .injuries
            .iter_mut()
            .find(|w| w.id == wound_id)
            .ok_or("no such wound")?;
        if w.flags.iter().any(|f| f == "foreign_body") {
            return Err("remove the foreign body first");
        }
        if let Some(t) = &w.tend {
            if t.next_tend_in > 0 {
                return Err("treatment not ready yet");
            }
        }
        let stop_bleed = quality >= tend_bleed_threshold(w.severity);
        if stop_bleed {
            w.bleed = None;
            w.flags.retain(|f| f != "bleeding");
        }
        let next = treatment_cooldown(w.mechanism);
        w.tend = Some(TendState {
            quality,
            at_beat: beat,
            next_tend_in: next,
        });
        Ok(())
    }

    pub fn tick_tend_cooldowns(&mut self) {
        for w in &mut self.injuries {
            if let Some(t) = w.tend.as_mut() {
                if t.next_tend_in > 0 {
                    t.next_tend_in -= 1;
                }
            }
        }
    }

    pub fn has_foreign_body(&self, wound_id: &str) -> bool {
        self.injuries
            .iter()
            .any(|w| w.id == wound_id && w.flags.iter().any(|f| f == "foreign_body"))
    }

    /// Remove arrow/bolt before tend. Risk: may worsen bleed on fail.
    /// `risk_roll` is 1..=20; fail if < 8.
    pub fn remove_foreign_body(
        &mut self,
        wound_id: &str,
        risk_roll: i32,
    ) -> Result<&'static str, &'static str> {
        let w = self
            .injuries
            .iter_mut()
            .find(|w| w.id == wound_id)
            .ok_or("no such wound")?;
        if !w.flags.iter().any(|f| f == "foreign_body") {
            return Err("no foreign body in that wound");
        }
        w.flags.retain(|f| f != "foreign_body");
        if risk_roll < 8 {
            // Botched extraction — restart or worsen bleed.
            let rate = w.mechanism.base_bleed_rate() * (w.severity.bleed_scale() + 1);
            let elapsed = w.bleed.as_ref().map(|b| b.elapsed).unwrap_or(0);
            let faint_at = w.bleed.as_ref().and_then(|b| b.faint_at);
            w.bleed = Some(BleedState {
                rate: rate.max(1),
                elapsed,
                faint_at,
                lethal_at: 20,
            });
            if !w.flags.iter().any(|f| f == "bleeding") {
                w.flags.push("bleeding".into());
            }
            Ok("removed with complication — bleeding worsens")
        } else {
            Ok("foreign body removed")
        }
    }
}

fn tend_bleed_threshold(sev: WoundSeverity) -> i32 {
    match sev {
        WoundSeverity::Light | WoundSeverity::Moderate => 40,
        WoundSeverity::Deep => 60,
        WoundSeverity::Severe => 100,
        WoundSeverity::Catastrophic => 150,
    }
}

/// Progression-friendly: treatment allowed more often than disease ticks (~3/4).
fn treatment_cooldown(mech: DamageMechanism) -> u32 {
    let prog = match mech {
        DamageMechanism::Scratch => 4,
        DamageMechanism::Cut | DamageMechanism::Crush => 6,
        DamageMechanism::Stab | DamageMechanism::Bite | DamageMechanism::Penetrate => 8,
        DamageMechanism::Burn
        | DamageMechanism::Frostbite
        | DamageMechanism::Electricity
        | DamageMechanism::Avulsion => 10,
    };
    ((prog as f32) * 0.75).round() as u32
}

pub fn make_wound(
    id: impl Into<String>,
    location: impl Into<String>,
    mechanism: DamageMechanism,
    severity: WoundSeverity,
    carrying: bool,
) -> Wound {
    let rate = match mechanism {
        // Tiger-claw scratches: always a light weep; never a heavy arterial gush.
        DamageMechanism::Scratch => {
            let r = mechanism.base_bleed_rate() * severity.bleed_scale().max(1);
            r.clamp(1, 2)
        }
        _ => mechanism.base_bleed_rate() * severity.bleed_scale(),
    };
    let bleed = if rate > 0 {
        Some(BleedState {
            rate,
            elapsed: 0,
            faint_at: None,
            lethal_at: 20,
        })
    } else {
        None
    };
    let mut flags = Vec::new();
    if bleed.is_some() {
        flags.push("bleeding".into());
    }
    if carrying {
        flags.push("carrying_impaired".into());
    }
    Wound {
        id: id.into(),
        location: location.into(),
        mechanism,
        severity,
        bleed,
        tend: None,
        pain: 1 + severity.bleed_scale(),
        flags,
        heal: 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_is_healthy() {
        assert!(InjurySheet::default().is_healthy());
    }

    #[test]
    fn bleed_kills_when_elapsed() {
        let mut sheet = InjurySheet::default();
        let mut w = make_wound(
            "w1",
            "leg",
            DamageMechanism::Cut,
            WoundSeverity::Deep,
            false,
        );
        if let Some(b) = w.bleed.as_mut() {
            b.lethal_at = 4;
            b.rate = 2;
        }
        sheet.apply_wound(w, 99);
        assert!(!sheet.tick_bleeds());
        assert!(sheet.tick_bleeds());
        assert!(sheet.is_dead());
    }

    #[test]
    fn crush_does_not_bleed_naturally() {
        let w = make_wound(
            "w1",
            "arm",
            DamageMechanism::Crush,
            WoundSeverity::Severe,
            true,
        );
        assert!(w.bleed.is_none());
    }

    #[test]
    fn scratch_weeps_lightly() {
        let light = make_wound(
            "s1",
            "arm",
            DamageMechanism::Scratch,
            WoundSeverity::Light,
            false,
        );
        assert_eq!(light.bleed.as_ref().map(|b| b.rate), Some(1));
        let deep = make_wound(
            "s2",
            "arm",
            DamageMechanism::Scratch,
            WoundSeverity::Catastrophic,
            false,
        );
        assert_eq!(deep.bleed.as_ref().map(|b| b.rate), Some(2));
    }

    #[test]
    fn stump_bleed_faints_then_kills_if_untended() {
        let mut sheet = InjurySheet::default();
        let mut w = make_wound(
            "w1",
            "leg",
            DamageMechanism::Crush,
            WoundSeverity::Catastrophic,
            true,
        );
        w.flags.push("amputate".into());
        InjurySheet::apply_stump_bleed(&mut w);
        assert!(w.bleed.is_some());
        assert_eq!(w.mechanism, DamageMechanism::Avulsion);
        let faint_at = w.bleed.as_ref().unwrap().faint_at.unwrap();
        sheet.apply_wound(w, 99);
        assert!(sheet.missing.iter().any(|m| m == "leg"));
        // Slow the clock so faint lands before lethal.
        if let Some(b) = sheet.injuries[0].bleed.as_mut() {
            b.rate = 2;
            b.faint_at = Some(4);
            b.lethal_at = 10;
        }
        assert!(!sheet.tick_bleeds()); // elapsed 2
        assert!(!sheet.unconscious);
        assert!(!sheet.tick_bleeds()); // elapsed 4 → faint
        assert!(sheet.unconscious, "stump bleed should cause pass-out at faint_at ({faint_at})");
        assert!(!sheet.is_dead());
        assert!(!sheet.tick_bleeds()); // 6
        assert!(!sheet.tick_bleeds()); // 8
        assert!(sheet.tick_bleeds()); // 10 lethal
        assert!(sheet.is_dead());
    }

    #[test]
    fn tend_stops_stump_bleed() {
        let mut sheet = InjurySheet::default();
        let mut w = make_wound(
            "stump1",
            "dominant_arm",
            DamageMechanism::Crush,
            WoundSeverity::Catastrophic,
            true,
        );
        InjurySheet::apply_stump_bleed(&mut w);
        sheet.apply_wound(w, 99);
        // Catastrophic tend threshold is 150 — use high quality
        sheet.tend_wound("stump1", 150, 1).unwrap();
        assert!(sheet.injuries[0].bleed.is_none());
    }

    #[test]
    fn tend_stops_bleed() {
        let mut sheet = InjurySheet::default();
        sheet.apply_wound(
            make_wound(
                "w1",
                "arm",
                DamageMechanism::Cut,
                WoundSeverity::Moderate,
                true,
            ),
            99,
        );
        assert!(sheet.injuries[0].bleed.is_some());
        sheet.tend_wound("w1", 100, 1).unwrap();
        assert!(sheet.injuries[0].bleed.is_none());
    }

    #[test]
    fn remove_foreign_body_then_tend() {
        let mut sheet = InjurySheet::default();
        let mut w = make_wound(
            "w1",
            "torso",
            DamageMechanism::Penetrate,
            WoundSeverity::Moderate,
            false,
        );
        w.flags.push("foreign_body".into());
        sheet.apply_wound(w, 99);
        assert!(sheet.remove_foreign_body("w1", 15).is_ok());
        assert!(!sheet.has_foreign_body("w1"));
        sheet.tend_wound("w1", 100, 1).unwrap();
    }
}
