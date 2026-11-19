//! Blackfall on the shared turn loop: adapter + dispatch of a routed purpose.
//!
//! Keyword rules run first ([`super::super::blackfall_rules`]). Free language goes through
//! SceneBind and Purpose in [`crate::turn::route_line`]. Every route ends in the same
//! program-owned handlers (`try_go`, `try_conceal`, `fight_lines`, ...) that check legality.

use std::future::Future;

use hexbee_provider::LlmClient;
use hexbee_store::{Campaign, SoftInterest};

use super::super::blackfall_rules::{self as rules, hint_is_free};
use super::CitadelHex;
use crate::stealth_presence::Concealment;
use crate::clarify::ClarifyNeed;
use crate::organs::{PurposeResult, SceneCandidate, SceneKind};
use crate::presence_bind::PresenceTarget;
use crate::rules::{player_path_mark, PathMark};
use crate::turn::{
    candidates_from_presence, dispatch_for, route_debug_lines, PlayAdapter, RouteOutcome,
    TurnDispatch,
};

const CLARIFY_LINE: &str = "Say that more clearly.";

/// One turn's result: lines, whether the game ended, whether the seat's turn is spent.
pub(super) type TurnReply = (Vec<String>, bool, bool);

/// Read-only view of the seat's scene for the shared router.
pub(super) struct BlackfallPlay<'a> {
    pub hex: &'a CitadelHex,
    pub campaign: &'a Campaign,
}

impl BlackfallPlay<'_> {
    fn seat(&self) -> &str {
        &self.campaign.state.current_actor
    }
}

impl PlayAdapter for BlackfallPlay<'_> {
    fn normalize(&self, input: &str) -> String {
        rules::normalize_line(input)
    }

    fn rule_hits(&self, normalized: &str) -> Option<PurposeResult> {
        rules::match_line(normalized)
    }

    fn lexicon_dict_hit(&self, _normalized: &str) -> bool {
        false
    }

    fn lexicon_hit_count(&self, _normalized: &str) -> usize {
        0
    }

    fn scene_candidates(&self) -> Vec<SceneCandidate> {
        self.hex.scene_candidates(self.campaign)
    }

    /// Soft scars for the seat's room, keyed by the room's string id. Empty until a session
    /// authors some; the pack never has to list any.
    fn scene_interests(&self) -> Vec<SoftInterest> {
        crate::soft_play::interests_in_scene(
            &self.campaign.soft,
            &self.hex.seat_scene(self.seat()),
        )
    }

    fn present_summary(&self) -> String {
        let here = self.hex.seat_scene(self.seat());
        let Some(scene) = self.hex.scenes.get(&here) else {
            return String::new();
        };
        self.hex
            .room_cast(self.campaign, scene)
            .into_iter()
            .map(|t| t.label)
            .collect::<Vec<_>>()
            .join("; ")
    }

    fn memory_line(&self) -> String {
        let seat = self.seat();
        let posture = self.hex.seat_concealment(seat);
        format!(
            "{} is {} at {}.",
            self.hex.player_name,
            posture.as_str(),
            self.hex.seat_scene(seat)
        )
    }

    fn location_label(&self) -> String {
        let here = self.hex.seat_scene(self.seat());
        self.hex
            .scenes
            .get(&here)
            .map(|s| s.name.clone())
            .unwrap_or(here)
    }
}

/// Drive a future from sync code: inside a runtime use `block_in_place`, outside build one.
pub(super) fn block_on_turn<F: Future>(fut: F) -> F::Output {
    match tokio::runtime::Handle::try_current() {
        Ok(handle) => tokio::task::block_in_place(|| handle.block_on(fut)),
        Err(_) => tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("turn runtime")
            .block_on(fut),
    }
}

fn clarify_line(need: &ClarifyNeed) -> String {
    match need {
        ClarifyNeed::KernelWordInSpeech { word } => {
            format!("`{word}` is a command word. Say it alone, or rephrase.")
        }
        _ => CLARIFY_LINE.into(),
    }
}

fn words(lower: &str) -> impl Iterator<Item = &str> {
    lower.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty())
}

fn line_has_any(raw: &str, wanted: &[&str]) -> bool {
    let lower = raw.to_lowercase();
    let hit = words(&lower).any(|w| wanted.contains(&w));
    hit
}

fn wants_attack(raw: &str) -> bool {
    line_has_any(
        raw,
        &[
            "attack", "fight", "hit", "strike", "stab", "kill", "slay", "ambush", "punch",
            "shoot", "slash",
        ],
    )
}

fn wants_unlock(raw: &str) -> bool {
    line_has_any(raw, &["unlock", "lockpick", "pick"])
}

fn wants_touch(raw: &str) -> bool {
    line_has_any(raw, &["touch", "feel", "identify", "grab", "handle"])
}

/// Keep the player's own verb when it is already a command; else spell one from the target.
fn command_line(raw: &str, prefixes: &[&str], synthesized: String) -> String {
    let lower = raw.trim().to_lowercase();
    if prefixes.iter().any(|p| lower.starts_with(p)) {
        raw.trim().to_string()
    } else {
        synthesized
    }
}

fn find_cast<'t>(cast: &'t [PresenceTarget], wanted: &str) -> Option<&'t PresenceTarget> {
    let w = wanted.trim();
    if w.is_empty() {
        return None;
    }
    cast.iter().find(|t| {
        t.instance_id.eq_ignore_ascii_case(w)
            || t.label.eq_ignore_ascii_case(w)
            || t.archetype_id.eq_ignore_ascii_case(w)
    })
}

impl CitadelHex {
    /// Closed SceneBind list for the seat's scene: cast, visible exits, props, the room.
    pub(super) fn scene_candidates(&self, campaign: &Campaign) -> Vec<SceneCandidate> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let Some(scene) = self.scenes.get(&here) else {
            return Vec::new();
        };
        let mut entries: Vec<(String, String, SceneKind)> = self
            .room_cast(campaign, scene)
            .into_iter()
            .map(|t| (t.instance_id, t.label, SceneKind::Character))
            .collect();
        for e in self.visible_exit_labels(scene) {
            // Candidate id is the destination room id (H3); match_exit_label resolves go.
            let name = self
                .scenes
                .get(&e.target_id)
                .map(|s| s.name.trim())
                .filter(|n| !n.is_empty() && *n != e.label)
                .unwrap_or("");
            let label = if name.is_empty() {
                e.label.clone()
            } else {
                format!("{} ({name})", e.label)
            };
            entries.push((e.label, label, SceneKind::Place));
        }
        for prop in scene.prop_names() {
            entries.push((prop.clone(), prop, SceneKind::Object));
        }
        candidates_from_presence(entries, Some(&format!("{} (the room)", scene.name)))
    }

    /// One player line: keyword rules, then SceneBind / Purpose, then the program handler.
    pub(super) fn play_line(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> TurnReply {
        let normalized = rules::normalize_line(raw);
        // A hidden way is found by the program matching its trigger, not by a model.
        // Quoted speech never pulls a lever.
        if rules::match_line(&normalized).is_none()
            && player_path_mark(raw) != Some(PathMark::Dialog)
        {
            if let Some(msg) = self.try_reveal_secret(campaign, raw) {
                return (msg, false, Self::spends_turn(raw));
            }
        }

        let outcome = {
            let mut adapter = BlackfallPlay {
                hex: &*self,
                campaign: &*campaign,
            };
            block_on_turn(crate::turn::route_line(&mut adapter, raw, llm))
        };
        let mut debug = route_debug_lines(&outcome);

        let (mut lines, ended, spent) = match outcome {
            RouteOutcome::Store(line) => (vec![line], false, false),
            RouteOutcome::Clarify(need) => (vec![clarify_line(&need)], false, false),
            RouteOutcome::FlavorTalk(_) => (self.flavor_talk(campaign, raw, llm), false, true),
            RouteOutcome::Purpose(purpose) => self.run_purpose(campaign, raw, &purpose, llm),
        };
        // Kernel `debug` gates 🔧 display; always emit so the toggle has something to show.
        debug.append(&mut lines);
        (debug, ended, spent)
    }

    /// Unmatched chatter goes to the scene's main speaker or greeter, if anyone is here.
    fn flavor_talk(
        &self,
        campaign: &Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let anyone = self
            .scenes
            .get(&here)
            .map(|s| !self.room_cast(campaign, s).is_empty())
            .unwrap_or(false);
        if !anyone {
            return vec!["No one here answers.".into()];
        }
        self.talk_lines(campaign, raw, llm)
    }

    fn run_purpose(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        purpose: &PurposeResult,
        llm: Option<&dyn LlmClient>,
    ) -> TurnReply {
        let hint = purpose.action_hint.as_deref().unwrap_or("");
        let target = purpose.targets.first().map(String::as_str).unwrap_or("");
        let spends = !hint_is_free(hint);
        let mut ended = false;

        let lines = match hint {
            rules::HINT_LOOK => self.look_or_describe(campaign, raw, target, llm),
            rules::HINT_INVENTORY => self.inventory_lines(campaign),
            rules::HINT_HELP => self.help_lines(),
            rules::HINT_DETECT => self.try_detect(campaign, llm, raw),
            rules::HINT_FILL_GLASS => self.try_fill_glass(campaign, llm, raw),
            rules::HINT_FETCH_BOTTLE => self.try_fetch_bottle(campaign, llm, raw),
            rules::HINT_GO => self.try_go(campaign, target, llm, raw),
            rules::HINT_LEAVE => self.leave_by_first_exit(campaign, llm, raw),
            rules::HINT_STEALTH => self.try_conceal(campaign, Concealment::Stealth, llm, raw),
            rules::HINT_HIDE => self.try_conceal(campaign, Concealment::Hidden, llm, raw),
            rules::HINT_HIDE_BEHIND => self.try_conceal(campaign, Concealment::Hiding, llm, raw),
            rules::HINT_UNHIDE => self.step_into_open(campaign, llm, raw),
            rules::HINT_UNLOCK => {
                let line = command_line(
                    raw,
                    &["unlock ", "lockpick ", "pick "],
                    format!("unlock {target}"),
                );
                self.try_unlock_cmd(campaign, &line, llm)
            }
            rules::HINT_TOUCH => {
                let line = command_line(
                    raw,
                    &["touch ", "identify ", "feel "],
                    format!("touch {target}"),
                );
                self.touch_lines(campaign, &line)
            }
            rules::HINT_TALK => self.talk_to(campaign, raw, target, llm),
            rules::HINT_FIGHT => {
                let line = self.fight_command(campaign, raw, target);
                let (lines, victory) = self.fight_lines(campaign, &line, llm);
                ended = victory;
                lines
            }
            rules::HINT_KILL_QUEEN => {
                let (lines, victory) = self.kill_queen(campaign, raw, llm);
                ended = victory;
                lines
            }
            _ => match dispatch_for(purpose) {
                TurnDispatch::Talk => self.talk_to(campaign, raw, target, llm),
                TurnDispatch::Query | TurnDispatch::Observe => {
                    return (
                        self.look_or_describe(campaign, raw, target, llm),
                        false,
                        false,
                    );
                }
                TurnDispatch::Ambiguous => {
                    return (vec![CLARIFY_LINE.into()], false, false);
                }
                TurnDispatch::Act => {
                    let (lines, victory) = self.act_on_target(campaign, raw, target, llm);
                    ended = victory;
                    lines
                }
            },
        };
        (lines, ended, spends)
    }

    fn help_lines(&self) -> Vec<String> {
        vec![
            "Blackfall: look, inventory, go/move <room>, talk/fight <name>, stealth/hide, unlock/lockpick, touch."
                .into(),
            "Warden: detect, fill glass / pour wine, take wine / get bottle (Cellar).".into(),
            format!("Party mode: {}", self.runtime.party_mode.label()),
            "Paths name destination rooms (e.g. go Hall, move H3, go CB1).".into(),
        ]
    }

    /// Survey the room, or describe one bound target from its sheet.
    /// Sticky owns Present / Paths — do not dump look_lines as banners after paint.
    fn look_or_describe(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        target: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        if let Some(line) = self.describe_cast_member(campaign, target) {
            return vec![line];
        }
        let here = self.seat_scene(&campaign.state.current_actor);
        let fallback = self
            .scenes
            .get(&here)
            .map(|s| s.description.trim().to_string())
            .filter(|d| !d.is_empty())
            .unwrap_or_else(|| "You look around.".into());
        let banners = self.attack_on_sight(campaign);
        self.paint_banners(
            campaign,
            llm,
            "Survey the room",
            vec!["success=true".into(), "look=true".into()],
            Some(raw),
            &fallback,
            banners,
        )
    }

    fn describe_cast_member(&self, campaign: &Campaign, target: &str) -> Option<String> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let scene = self.scenes.get(&here)?;
        let cast = self.room_cast(campaign, scene);
        let t = find_cast(&cast, target)?;
        let sheet = campaign.actors.get(&t.archetype_id)?;
        let desc = sheet.description.trim();
        if desc.is_empty() {
            None
        } else {
            Some(format!("{}: {desc}", t.label))
        }
    }

    fn leave_by_first_exit(
        &mut self,
        campaign: &mut Campaign,
        llm: Option<&dyn LlmClient>,
        raw: &str,
    ) -> Vec<String> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let first = self
            .scenes
            .get(&here)
            .and_then(|scene| self.visible_exit_targets(scene).into_iter().next());
        match first {
            Some(first) => self.try_go(campaign, &first, llm, raw),
            None => vec!["No exit from here.".into()],
        }
    }

    fn step_into_open(
        &mut self,
        campaign: &Campaign,
        llm: Option<&dyn LlmClient>,
        raw: &str,
    ) -> Vec<String> {
        let seat = campaign.state.current_actor.clone();
        self.set_seat_concealment(&seat, Concealment::Clear);
        self.paint_banners(
            campaign,
            llm,
            "Step into the open",
            vec!["success=true".into(), "posture=clear".into()],
            Some(raw),
            "You step into the open.",
            vec!["You step into the open.".into()],
        )
    }

    /// Talk to a bound cast member; fall back to the player's own words for the bind.
    fn talk_to(
        &self,
        campaign: &Campaign,
        raw: &str,
        target: &str,
        llm: Option<&dyn LlmClient>,
    ) -> Vec<String> {
        let here = self.seat_scene(&campaign.state.current_actor);
        let bound = self.scenes.get(&here).and_then(|scene| {
            let cast = self.room_cast(campaign, scene);
            find_cast(&cast, target).map(|t| t.label.clone())
        });
        match bound {
            // The label picks the target; the player's own words still carry any pressure.
            Some(label) => self.talk_lines_with(campaign, &format!("talk to {label}"), raw, llm),
            None => self.talk_lines(campaign, raw, llm),
        }
    }

    /// A fight line `fight_lines` can bind: the cast label when the target is known.
    fn fight_command(&self, campaign: &Campaign, raw: &str, target: &str) -> String {
        let here = self.seat_scene(&campaign.state.current_actor);
        let bound = self.scenes.get(&here).and_then(|scene| {
            let cast = self.room_cast(campaign, scene);
            find_cast(&cast, target).map(|t| t.label.clone())
        });
        match bound {
            Some(label) => format!("fight {label}"),
            None if !target.trim().is_empty() => format!("fight {}", target.trim()),
            None => raw.trim().to_string(),
        }
    }

    fn kill_queen(
        &mut self,
        campaign: &Campaign,
        raw: &str,
        llm: Option<&dyn LlmClient>,
    ) -> (Vec<String>, bool) {
        let here = self.seat_scene(&campaign.state.current_actor);
        if here != "Dining" && here != "Throneroom" {
            return (vec!["The queen is not here.".into()], false);
        }
        self.runtime.queen_slain = true;
        self.runtime.ending = Some("victory".into());
        let lines = self.paint_banners(
            campaign,
            llm,
            "Assassinate the queen",
            vec![
                "success=true".into(),
                "queen_slain=true".into(),
                "victory=true".into(),
            ],
            Some(raw),
            "♟️ The strike lands — Seraphine falls.",
            vec![
                "♟️ The strike lands — Seraphine falls.".into(),
                "🏁 Assassin victory.".into(),
            ],
        );
        (lines, true)
    }

    /// A free-language act bound to one closed-list id. The id picks the handler family;
    /// the handler still decides whether the act is legal.
    fn act_on_target(
        &mut self,
        campaign: &mut Campaign,
        raw: &str,
        target: &str,
        llm: Option<&dyn LlmClient>,
    ) -> (Vec<String>, bool) {
        let fallback = || {
            (
                vec![format!(
                    "You try: {raw}. Try look, go <exit>, talk/fight <name>, stealth, or unlock."
                )],
                false,
            )
        };
        if target.is_empty() {
            return fallback();
        }
        if target == "room" {
            return (self.look_or_describe(campaign, raw, "", llm), false);
        }
        let candidates = self.scene_candidates(campaign);
        let Some(kind) = candidates.iter().find(|c| c.id == target).map(|c| c.kind) else {
            return fallback();
        };
        match kind {
            SceneKind::Place | SceneKind::Object if wants_unlock(raw) => {
                let line = format!("unlock {target}");
                (self.try_unlock_cmd(campaign, &line, llm), false)
            }
            SceneKind::Place => {
                let here = self.seat_scene(&campaign.state.current_actor);
                let reachable = self
                    .scenes
                    .get(&here)
                    .and_then(|s| self.resolve_exit_dest(s, target));
                match reachable {
                    Some(dest) => (self.try_go(campaign, &dest, llm, raw), false),
                    None => fallback(),
                }
            }
            SceneKind::Character | SceneKind::Creature if wants_attack(raw) => {
                let line = self.fight_command(campaign, raw, target);
                self.fight_lines(campaign, &line, llm)
            }
            SceneKind::Character | SceneKind::Creature => {
                (self.talk_to(campaign, raw, target, llm), false)
            }
            SceneKind::Object if wants_touch(raw) => {
                (self.touch_lines(campaign, &format!("touch {target}")), false)
            }
            SceneKind::Object => fallback(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adventure::blackfall::tests_support::hall_session;

    #[test]
    fn scene_bind_candidates_include_hall_cast() {
        let (hex, campaign) = hall_session();
        let list = hex.scene_candidates(&campaign);
        assert!(
            list.iter()
                .any(|c| c.kind == SceneKind::Character && c.label.contains("Ogre Soldier 1")),
            "{list:?}"
        );
        assert!(list.iter().any(|c| c.id == "room" && c.kind == SceneKind::Place));
        assert!(list.iter().any(|c| c.kind == SceneKind::Place && c.id != "room"));
    }

    #[test]
    fn adapter_sees_hall_cast_and_location() {
        let (hex, campaign) = hall_session();
        let adapter = BlackfallPlay {
            hex: &hex,
            campaign: &campaign,
        };
        assert!(adapter.present_summary().contains("Ogre Soldier"));
        assert!(!adapter.location_label().is_empty());
        assert!(adapter.rule_hits("sneak").is_some());
        assert!(adapter.rule_hits("tiptoe past the guards").is_none());
    }

    #[test]
    fn sneak_hits_stealth_through_the_shared_loop() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, ended, spent) = hex.play_line(&mut campaign, "sneak", None);
        let text = lines.join("\n").to_lowercase();
        assert!(!ended);
        assert!(spent, "stealth spends the turn");
        assert!(
            text.contains("stealth") || text.contains("d20") || text.contains("dc"),
            "{text}"
        );
        assert!(!text.contains("unknown command"), "{text}");
    }

    #[test]
    fn keyword_commands_are_not_opaque() {
        let (mut hex, mut campaign) = hall_session();
        for line in ["hide", "detect", "unhide", "cloak", "pour wine", "leave"] {
            let (lines, _, _) = hex.play_line(&mut campaign, line, None);
            let text = lines.join("\n").to_lowercase();
            assert!(!text.contains("unknown command"), "{line}: {text}");
        }
    }

    #[test]
    fn reads_do_not_spend_and_look_prints_the_room() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, _, spent) = hex.play_line(&mut campaign, "look", None);
        assert!(!spent);
        let joined = lines.join("\n");
        assert!(
            lines.iter().any(|l| l.starts_with("🔧 Purpose")),
            "look emits organ trace:\n{joined}"
        );
        assert!(joined.contains('🪶'), "look paints:\n{joined}");
        // Sticky owns Present — look must not dump a second board on the feed.
        assert!(!joined.contains("Present:"), "{joined}");
        assert!(
            hex.look_lines(&campaign).join("\n").contains("Present:"),
            "room roster still available via look_lines"
        );
        let (_, _, spent) = hex.play_line(&mut campaign, "inventory", None);
        assert!(!spent);
        let (_, _, spent) = hex.play_line(&mut campaign, "help", None);
        assert!(!spent);
    }

    #[test]
    fn go_keyword_travels_and_bad_exit_denied() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, _, spent) = hex.play_line(&mut campaign, "go nowhere-land", None);
        assert!(spent);
        assert!(lines.join("\n").contains("No way to"), "{lines:?}");
    }

    #[test]
    fn multi_move_line_is_refused_without_spending() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, _, spent) = hex.play_line(&mut campaign, "look; sneak", None);
        assert!(!spent);
        assert!(!lines.is_empty());
    }

    #[test]
    fn talk_keyword_binds_named_cast() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, _, spent) = hex.play_line(&mut campaign, "talk to Ogre Soldier 2", None);
        assert!(spent);
        assert!(lines.join("\n").contains("Ogre Soldier 2"), "{lines:?}");
    }

    #[test]
    fn free_language_never_panics_and_stays_program_owned() {
        let (mut hex, mut campaign) = hall_session();
        for line in [
            "tiptoe past the guards",
            "I attack Ogre Soldier 1",
            "who is here?",
            "what a lovely evening",
            "*pulls the lever*",
            "\"good evening\"",
        ] {
            let (lines, ended, _) = hex.play_line(&mut campaign, line, None);
            assert!(!lines.is_empty(), "{line}");
            assert!(!ended, "{line}: free language must not end the game");
        }
        assert!(hex.runtime.ending.is_none());
    }

    #[test]
    fn kill_queen_outside_her_rooms_is_denied() {
        let (mut hex, mut campaign) = hall_session();
        let (lines, ended, _) = hex.play_line(&mut campaign, "kill queen", None);
        assert!(!ended);
        assert!(
            lines.iter().any(|l| l.contains("The queen is not here.")),
            "{lines:?}"
        );
        assert!(
            lines.iter().any(|l| l.starts_with("🔧 Purpose")),
            "{lines:?}"
        );
    }
}
