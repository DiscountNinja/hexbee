//! VIP wine need and cupbearer bottle duty — shared RPG.

use rand::Rng;
use serde::{Deserialize, Serialize};

/// Spent actions between VIP glass empties.
pub const WINE_DRINK_EVERY: u32 = 4;

/// Pours rolled onto a freshly acquired bottle.
pub const BOTTLE_POURS_MIN: u8 = 3;
pub const BOTTLE_POURS_MAX: u8 = 6;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WineGlass {
    pub empty: bool,
}

impl WineGlass {
    pub fn full() -> Self {
        Self { empty: false }
    }

    pub fn mark_empty(&mut self) {
        self.empty = true;
    }

    pub fn fill(&mut self) {
        self.empty = false;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct WineBottle {
    pub pours_left: u8,
}

impl WineBottle {
    pub fn empty() -> Self {
        Self { pours_left: 0 }
    }

    pub fn roll_full<R: Rng>(rng: &mut R) -> Self {
        Self {
            pours_left: rng.gen_range(BOTTLE_POURS_MIN..=BOTTLE_POURS_MAX),
        }
    }

    pub fn has_pours(self) -> bool {
        self.pours_left > 0
    }

    /// Decrement one pour. False if already empty.
    pub fn pour(&mut self) -> bool {
        if self.pours_left == 0 {
            return false;
        }
        self.pours_left -= 1;
        true
    }
}

/// Sheet trait `wine` / `wine-drinker`.
pub fn sheet_wine_drinker(traits: &[String], flags: &[String]) -> bool {
    let hit = |s: &str| {
        let l = s.to_lowercase();
        matches!(l.as_str(), "wine" | "wine-drinker" | "winedrinker")
    };
    traits.iter().any(|t| hit(t)) || flags.iter().any(|f| hit(f))
}

/// Sheet trait `cupbearer`.
pub fn sheet_cupbearer(traits: &[String], flags: &[String]) -> bool {
    let hit = |s: &str| s.eq_ignore_ascii_case("cupbearer");
    traits.iter().any(|t| hit(t)) || flags.iter().any(|f| hit(f))
}

/// Inventory line looks like a (possibly empty) wine bottle.
pub fn inventory_has_bottle(inventory: &[String]) -> bool {
    inventory.iter().any(|i| {
        let l = i.to_lowercase();
        l.contains("bottle") && l.contains("wine")
    })
}

/// Scene props include wine stock (e.g. "Wine Bottles").
pub fn cellar_has_wine(prop_names: &[String]) -> bool {
    prop_names.iter().any(|p| {
        let l = p.to_lowercase();
        l.contains("wine") && l.contains("bottle") && !l.contains("empty")
    })
}

/// Scene flag `wine_cellar`.
pub fn scene_is_wine_cellar(flags: &serde_json::Value) -> bool {
    match flags.get("wine_cellar").or_else(|| flags.get("wine-cellar")) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => {
            let l = s.to_lowercase();
            matches!(l.as_str(), "true" | "1" | "yes")
        }
        _ => false,
    }
}

/// True when spend_count is a multiple of `every` (and > 0).
pub fn tick_wine_drink(spend_count: u32, every: u32) -> bool {
    every > 0 && spend_count > 0 && spend_count % every == 0
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CupbearerAction {
    Fill,
    FetchBottle,
    None,
}

/// Next cupbearer action when not Protect/Detect-busy.
pub fn cupbearer_next(glass_empty: bool, bottle: WineBottle) -> CupbearerAction {
    if !glass_empty && bottle.has_pours() {
        return CupbearerAction::None;
    }
    if glass_empty && bottle.has_pours() {
        return CupbearerAction::Fill;
    }
    // Glass empty with dry bottle, or dry bottle ahead of the next empty glass.
    if !bottle.has_pours() {
        return CupbearerAction::FetchBottle;
    }
    CupbearerAction::None
}

pub fn can_fill_glass(
    cupbearer: bool,
    bottle: WineBottle,
    same_room_as_vip: bool,
    glass_empty: bool,
) -> bool {
    cupbearer && glass_empty && bottle.has_pours() && same_room_as_vip
}

/// Apply a pour: glass full, bottle decremented. False if cannot.
pub fn fill_glass(glass: &mut WineGlass, bottle: &mut WineBottle) -> bool {
    if !glass.empty || !bottle.pour() {
        return false;
    }
    glass.fill();
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use rand::rngs::StdRng;
    use rand::SeedableRng;

    #[test]
    fn wine_clock() {
        assert!(!tick_wine_drink(0, 4));
        assert!(!tick_wine_drink(1, 4));
        assert!(!tick_wine_drink(3, 4));
        assert!(tick_wine_drink(4, 4));
        assert!(tick_wine_drink(8, 4));
    }

    #[test]
    fn bottle_pours_range() {
        let mut rng = StdRng::seed_from_u64(99);
        for _ in 0..20 {
            let b = WineBottle::roll_full(&mut rng);
            assert!((BOTTLE_POURS_MIN..=BOTTLE_POURS_MAX).contains(&b.pours_left));
        }
    }

    #[test]
    fn pour_decrements_then_blocks() {
        let mut b = WineBottle { pours_left: 2 };
        assert!(b.pour());
        assert_eq!(b.pours_left, 1);
        assert!(b.pour());
        assert_eq!(b.pours_left, 0);
        assert!(!b.pour());
    }

    #[test]
    fn fill_requires_pours_and_empty_glass() {
        let mut glass = WineGlass { empty: true };
        let mut bottle = WineBottle { pours_left: 3 };
        assert!(fill_glass(&mut glass, &mut bottle));
        assert!(!glass.empty);
        assert_eq!(bottle.pours_left, 2);
        assert!(!fill_glass(&mut glass, &mut bottle));
    }

    #[test]
    fn cupbearer_priority() {
        assert_eq!(
            cupbearer_next(true, WineBottle { pours_left: 2 }),
            CupbearerAction::Fill
        );
        assert_eq!(
            cupbearer_next(true, WineBottle::empty()),
            CupbearerAction::FetchBottle
        );
        assert_eq!(
            cupbearer_next(false, WineBottle::empty()),
            CupbearerAction::FetchBottle
        );
        assert_eq!(
            cupbearer_next(false, WineBottle { pours_left: 1 }),
            CupbearerAction::None
        );
    }

    #[test]
    fn cellar_props() {
        assert!(cellar_has_wine(&["Wine Bottles".into(), "Empty Wine Bottles".into()]));
        assert!(!cellar_has_wine(&["Empty Wine Bottles".into()]));
        assert!(!cellar_has_wine(&["Barrles of Beer".into()]));
    }

    #[test]
    fn traits() {
        assert!(sheet_wine_drinker(&["wine".into()], &[]));
        assert!(!sheet_wine_drinker(&["drunk".into()], &[]));
        assert!(sheet_cupbearer(&["cupbearer".into()], &[]));
    }
}
