//! Infection / immunity / illness — both meters count up to 100.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiseaseTrack {
    pub id: String,
    pub label: String,
    pub deadly: bool,
    /// Infection / toxin pressure (deadly only).
    #[serde(default)]
    pub infection: i32,
    #[serde(default)]
    pub immunity: i32,
    /// Turns between infection ticks.
    pub progress_every: u32,
    /// Turns between allowed treatments (~¾ of progress_every).
    pub treat_every: u32,
    #[serde(default)]
    pub turns_since_progress: u32,
    #[serde(default)]
    pub turns_until_treat: u32,
    #[serde(default)]
    pub natural_immunity_per_tick: i32,
}

impl DiseaseTrack {
    pub fn wound_infection(id: impl Into<String>) -> Self {
        let progress_every = 8;
        Self {
            id: id.into(),
            label: "wound infection".into(),
            deadly: true,
            infection: 0,
            immunity: 10, // body starts with some immunity
            progress_every,
            treat_every: ((progress_every as f32) * 0.75).round() as u32,
            turns_since_progress: 0,
            turns_until_treat: 0,
            natural_immunity_per_tick: 1,
        }
    }

    pub fn poison(id: impl Into<String>, label: &str, deadly: bool, strength: u8) -> Self {
        let progress_every = match strength {
            0 | 1 => 10,
            2 => 6,
            _ => 4,
        };
        Self {
            id: id.into(),
            label: label.into(),
            deadly,
            infection: 0,
            immunity: 5,
            progress_every,
            treat_every: ((progress_every as f32) * 0.75).round() as u32,
            turns_since_progress: 0,
            turns_until_treat: 0,
            natural_immunity_per_tick: 1,
        }
    }

    /// Apply stealthy poison (illness template). Strength 1–3.
    pub fn apply_poison_dose(sheet: &mut DiseaseSheet, strength: u8) {
        let deadly = strength >= 2;
        let id = format!("poison_{}", sheet.tracks.len() + 1);
        sheet
            .tracks
            .push(Self::poison(id, "blade poison", deadly, strength));
    }

    pub fn non_deadly_illness(id: impl Into<String>, label: &str) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            deadly: false,
            infection: 0,
            immunity: 0,
            progress_every: 6,
            treat_every: 4,
            turns_since_progress: 0,
            turns_until_treat: 0,
            natural_immunity_per_tick: 2,
        }
    }

    pub fn can_treat(&self) -> bool {
        self.turns_until_treat == 0
    }

    pub fn apply_treatment(&mut self, immunity_boost: i32) -> Result<(), &'static str> {
        if !self.can_treat() {
            return Err("treatment not ready yet");
        }
        self.immunity = (self.immunity + immunity_boost).min(100);
        self.turns_until_treat = self.treat_every;
        Ok(())
    }

    /// Tick one turn. Returns Some(survived) when deadly disease resolves at infection 100.
    pub fn tick(&mut self) -> Option<bool> {
        if self.turns_until_treat > 0 {
            self.turns_until_treat -= 1;
        }
        self.turns_since_progress += 1;
        if self.turns_since_progress < self.progress_every {
            return None;
        }
        self.turns_since_progress = 0;
        self.immunity = (self.immunity + self.natural_immunity_per_tick).min(100);

        if self.deadly {
            self.infection = (self.infection + 5).min(100);
            if self.infection >= 100 {
                return Some(self.immunity >= 100);
            }
            None
        } else {
            // Non-deadly: immunity only; clear at 100.
            if self.immunity >= 100 {
                return Some(true);
            }
            None
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct DiseaseSheet {
    #[serde(default)]
    pub tracks: Vec<DiseaseTrack>,
}

impl DiseaseSheet {
    pub fn tick_all(&mut self) -> Vec<(String, bool)> {
        let mut resolved = Vec::new();
        let mut keep = Vec::new();
        for mut t in self.tracks.drain(..) {
            match t.tick() {
                Some(survived) => resolved.push((t.id.clone(), survived)),
                None => keep.push(t),
            }
        }
        self.tracks = keep;
        resolved
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deadly_survives_with_full_immunity() {
        let mut d = DiseaseTrack::wound_infection("inf1");
        d.immunity = 100;
        d.infection = 95;
        d.turns_since_progress = d.progress_every;
        assert_eq!(d.tick(), Some(true));
    }

    #[test]
    fn deadly_dies_without_immunity() {
        let mut d = DiseaseTrack::wound_infection("inf1");
        d.immunity = 40;
        d.infection = 95;
        d.turns_since_progress = d.progress_every;
        assert_eq!(d.tick(), Some(false));
    }

    #[test]
    fn treat_cooldown() {
        let mut d = DiseaseTrack::wound_infection("inf1");
        d.apply_treatment(20).unwrap();
        assert!(d.apply_treatment(10).is_err());
    }

    #[test]
    fn poison_dose_adds_track() {
        let mut sheet = DiseaseSheet::default();
        DiseaseTrack::apply_poison_dose(&mut sheet, 3);
        assert_eq!(sheet.tracks.len(), 1);
        assert!(sheet.tracks[0].deadly);
    }

    #[test]
    fn non_deadly_immunity_only() {
        let mut d = DiseaseTrack::non_deadly_illness("cold", "cold");
        d.immunity = 98;
        d.turns_since_progress = d.progress_every;
        assert_eq!(d.tick(), Some(true));
    }
}
