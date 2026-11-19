//! What a line is asking the program to do.
//!
//! A reasoner (or the offline heuristic) returns a verb, a kind, and a subject.
//! An action also names an ability. The program binds that subject inside one
//! pile and does not borrow a match from another.

use hexbee_provider::LlmClient;
use hexbee_store::{SoftInterest, SoftInterestKind};

use crate::bind::{interactables_for_location, look_scene_line};
use crate::cards::card_for;
use crate::checks::{format_ability_report, resolve_ability_check};
use crate::game::{GameEvent, TavernGame};
use crate::organs::format_narrator_line;
use crate::organs::scene_bind::{
    build_scene_candidates, candidate_kind, interests_at, scene_bind, SceneAction, SceneBindResult,
    SceneKind,
};
use crate::scene::SceneCoordinator;
use crate::skills::{Ability, Skill};
use crate::soft_play;
use crate::state::NpcId;
use crate::world_doc::{is_room_survey_line, SoftFlag, SoftKind};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Verb {
    Ask,
    Look,
    Talk,
    Act,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Character,
    Creature,
    Object,
    Place,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Direction {
    pub verb: Verb,
    pub kind: Kind,
    pub subject: String,
    pub ability: Option<Ability>,
}

/// Handle a line when it belongs to one pile. Room-wide looks stay on the old path.
pub async fn try_specific(
    game: &mut TavernGame,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> Option<Vec<GameEvent>> {
    try_specific_inner(game, input, llm, false).await
}

/// Like [`try_specific`], but never steals a Talk turn for character presence Ask/Look.
pub async fn try_specific_skip_character_presence(
    game: &mut TavernGame,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> Option<Vec<GameEvent>> {
    try_specific_inner(game, input, llm, true).await
}

async fn try_specific_inner(
    game: &mut TavernGame,
    input: &str,
    llm: Option<&dyn LlmClient>,
    skip_character_presence: bool,
) -> Option<Vec<GameEvent>> {
    let normalized = crate::slang::normalize(input);
    if is_room_survey_line(&normalized) && !look_names_subject(&normalized) {
        return None;
    }
    if is_self_or_price(&normalized) {
        return None;
    }
    if authored_path(&normalized) {
        return None;
    }
    ensure_soft_interests(game, llm).await;
    let direction = classify(game, input, &normalized, llm).await?;
    if skip_character_presence
        && matches!(direction.verb, Verb::Ask | Verb::Look)
        && direction.kind == Kind::Character
    {
        return None;
    }
    match direction.verb {
        Verb::Ask | Verb::Look => {
            Some(resolve_perceive(game, &direction, input, llm).await)
        }
        Verb::Talk if direction.kind != Kind::Character => {
            Some(resolve_talk(game, &direction, input, llm).await)
        }
        Verb::Act => Some(resolve_act(game, &direction, &normalized, llm).await),
        Verb::Talk => None,
    }
}

async fn ensure_soft_interests(game: &mut TavernGame, llm: Option<&dyn LlmClient>) {
    let canon = include_str!("../canon/world.md");
    let _ = soft_play::ensure_scene(&mut game.soft, game.world.location, canon, llm).await;
}

fn interest_kind(kind: SoftInterestKind) -> Kind {
    match kind {
        SoftInterestKind::Character => Kind::Character,
        SoftInterestKind::Creature => Kind::Creature,
        SoftInterestKind::Object => Kind::Object,
        SoftInterestKind::Place => Kind::Place,
    }
}

fn scene_kind_to_kind(kind: SceneKind) -> Kind {
    match kind {
        SceneKind::Character => Kind::Character,
        SceneKind::Creature => Kind::Creature,
        SceneKind::Object => Kind::Object,
        SceneKind::Place => Kind::Place,
    }
}

async fn classify(
    game: &TavernGame,
    raw: &str,
    normalized: &str,
    llm: Option<&dyn LlmClient>,
) -> Option<Direction> {
    let interests = interests_at(&game.world, &game.soft);
    let candidates = build_scene_candidates(&game.world, &interests);
    let bind = scene_bind(llm, raw, &candidates, &interests).await?;
    direction_from_bind(bind, &candidates, &interests, normalized)
}

fn direction_from_bind(
    bind: SceneBindResult,
    candidates: &[crate::organs::SceneCandidate],
    interests: &[SoftInterest],
    normalized: &str,
) -> Option<Direction> {
    let verb = match bind.action {
        SceneAction::Ask => Verb::Ask,
        SceneAction::Look => Verb::Look,
        SceneAction::Talk => Verb::Talk,
        SceneAction::Act => Verb::Act,
    };
    if verb == Verb::Look && is_room_survey_line(normalized) && !look_names_subject(normalized) {
        return None;
    }
    let Some(id) = bind.target.as_deref() else {
        // Sticky talk keeps the talk path. Exit queries keep room_scene_answer.
        if verb == Verb::Talk || asks_about_exits(normalized) {
            return None;
        }
        // Presence ask / subject look without a closed id — local pile heuristic.
        if matches!(verb, Verb::Ask | Verb::Look | Verb::Act) {
            return heuristic_with(normalized, interests);
        }
        return None;
    };
    let kind = candidate_kind(candidates, id)
        .map(scene_kind_to_kind)
        .unwrap_or(Kind::Object);
    let subject = id.to_string();
    let ability = if verb == Verb::Act {
        ability_from_line(normalized).or_else(|| ability_from_line(&subject))
    } else {
        None
    };
    if verb == Verb::Act && ability.is_none() {
        return None;
    }
    Some(Direction {
        verb,
        kind,
        subject,
        ability,
    })
}

fn asks_about_exits(lower: &str) -> bool {
    [
        "exit",
        "exits",
        "door",
        "doors",
        "stairs",
        "way out",
        "ways out",
        "leave from",
        "get out",
        "go out",
    ]
    .iter()
    .any(|w| lower.contains(w))
}

#[allow(dead_code)] // exercised by unit tests; live path uses heuristic_with
fn heuristic(lower: &str) -> Option<Direction> {
    heuristic_with(lower, &[])
}

fn heuristic_with(lower: &str, interests: &[SoftInterest]) -> Option<Direction> {
    let kind = kind_of(lower, interests);
    let subject = subject_of(lower, kind, interests);
    let lookish = lower.starts_with("look")
        || lower.starts_with("examine")
        || lower.starts_with("inspect")
        || lower.starts_with("watch");
    let verb = if lookish {
        Verb::Look
    } else if lower.contains("talk to")
        || lower.contains("speak to")
        || lower.contains("speak with")
        || lower.starts_with("say to")
    {
        Verb::Talk
    } else if ability_from_line(lower).is_some()
        && !lower.starts_with("are there")
        && !lower.starts_with("is there")
    {
        Verb::Act
    } else if lower.starts_with("are there")
        || lower.starts_with("is there")
        || lower.starts_with("any ")
        || lower.starts_with("who ")
        || lower.contains("anyone")
        || lower.contains("anybody")
        || lower.contains('?')
    {
        Verb::Ask
    } else {
        return None;
    };
    if verb == Verb::Look && is_room_survey_line(lower) && !look_names_subject(lower) {
        return None;
    }
    let ability = if verb == Verb::Act {
        ability_from_line(lower)
    } else {
        None
    };
    if verb == Verb::Act && ability.is_none() {
        return None;
    }
    Some(Direction {
        verb,
        kind,
        subject,
        ability,
    })
}

fn kind_of(lower: &str, interests: &[SoftInterest]) -> Kind {
    if creature_word(lower) {
        return Kind::Creature;
    }
    if let Some(interest) = match_interest_phrase(lower, interests) {
        return interest_kind(interest.kind);
    }
    if !crate::rules::extract_npc_targets(lower).is_empty()
        || lower.contains("anyone")
        || lower.contains("anybody")
        || lower.contains("who ")
    {
        return Kind::Character;
    }
    if object_word(lower) {
        return Kind::Object;
    }
    if lower.contains("room")
        || lower.contains("hall")
        || lower.contains("place")
        || lower.contains("tavern")
        || is_room_survey_line(lower)
    {
        return Kind::Place;
    }
    if lower.contains("talk to") || lower.contains("speak to") || lower.contains("say to") {
        return Kind::Character;
    }
    Kind::Object
}

fn object_word(lower: &str) -> bool {
    [
        "stool", "door", "mug", "hearth", "fire", "table", "bar", "amulet", "sword", "coin",
        "gold", "key", "chest", "barrel", "sign",
    ]
    .iter()
    .any(|w| {
        lower
            .split(|c: char| !c.is_ascii_alphanumeric())
            .any(|t| t == *w)
    })
}

/// Authored commands keep their own skill, talk, and movement paths.
fn authored_path(normalized: &str) -> bool {
    use crate::rules::{match_rules_normalized, TurnMode};
    let Some(hit) = match_rules_normalized(normalized) else {
        return false;
    };
    if hit.mode == TurnMode::Query {
        return false;
    }
    // Subject look/examine belongs to direction piles, not the room-survey act.
    if hit.action_hint.as_deref() == Some("look") && !is_room_survey_line(normalized) {
        return false;
    }
    if hit.action_hint.as_deref() == Some("look") && look_names_subject(normalized) {
        return false;
    }
    // Physical verbs still roll through direction (shove, press, pry, …).
    if hit.action_hint.as_deref() == Some("manipulate") {
        return false;
    }
    if hit.mode == TurnMode::Talk {
        return kind_of(normalized, &[]) == Kind::Character;
    }
    hit.action_hint.is_some()
}

fn subject_of(lower: &str, kind: Kind, interests: &[SoftInterest]) -> String {
    if let Some(name) = creature_subject(lower) {
        return name;
    }
    if let Some(interest) = match_interest_phrase(lower, interests) {
        return interest
            .r#ref
            .clone()
            .unwrap_or_else(|| interest.id.clone());
    }
    if kind == Kind::Character {
        if let Some(id) = NpcId::parse(lower) {
            return id.slug().into();
        }
        if lower.contains("anyone") || lower.contains("anybody") || lower.contains("who ") {
            return "anyone".into();
        }
    }
    let skip = [
        "are", "there", "any", "the", "this", "that", "around", "here", "what", "who", "look",
        "examine", "inspect", "talk", "speak", "with", "about", "please", "some", "does", "have",
        "shove", "push", "force", "break", "lift", "climb", "grab", "open", "pry", "smash", "at",
        "is", "a", "an", "to", "for", "watch", "in", "on", "of", "from", "into",
    ];
    let content: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !skip.contains(w))
        .collect();
    if content.is_empty() {
        return if kind == Kind::Place {
            "room".into()
        } else {
            String::new()
        };
    }
    if content.len() > 1 {
        return content.join(" ");
    }
    content[0].to_string()
}

fn match_interest_phrase<'a>(
    lower: &str,
    interests: &'a [SoftInterest],
) -> Option<&'a SoftInterest> {
    let skip = [
        "are", "there", "any", "the", "this", "that", "around", "here", "what", "who", "look",
        "examine", "inspect", "talk", "speak", "with", "about", "please", "some", "does", "have",
        "at", "is", "a", "an", "to", "for", "watch", "i", "in", "on", "of", "from", "into",
        "anyone", "anybody",
    ];
    let content: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.len() >= 2 && !skip.contains(w))
        .collect();
    for start in 0..content.len() {
        for end in (start + 1..=content.len()).rev() {
            let phrase = content[start..end].join(" ");
            if let Some(i) = soft_play::find_interest_in(interests, &phrase) {
                return Some(i);
            }
        }
    }
    None
}

/// Look/examine that names something other than the room itself.
pub(crate) fn look_names_subject(lower: &str) -> bool {
    if is_room_survey_line(lower) {
        return false;
    }
    creature_word(lower)
        || NpcId::parse(lower).is_some()
        || lower.contains("look at")
        || lower.contains("look for")
        || lower.starts_with("examine ")
        || lower.starts_with("inspect ")
        || lower.starts_with("watch ")
        || (lower.starts_with("look ") && lower.split_whitespace().count() > 1)
}

fn is_self_or_price(lower: &str) -> bool {
    crate::prices::match_price_query(lower).is_some()
        || lower.contains("inventory")
        || lower == "sheet"
        || lower == "status"
        || lower == "skills"
        || lower.contains("do i have")
}

fn creature_word(lower: &str) -> bool {
    tokens(lower)
        .into_iter()
        .any(|w| is_cat(&w) || is_dog(&w) || is_generic_creature(&w))
}

fn creature_subject(lower: &str) -> Option<String> {
    let words = tokens(lower);
    if words.iter().any(|w| is_cat(w)) {
        return Some("cat".into());
    }
    if words.iter().any(|w| is_dog(w)) {
        return Some("dog".into());
    }
    if words.iter().any(|w| is_generic_creature(w)) {
        return Some("animal".into());
    }
    None
}

fn tokens(lower: &str) -> Vec<String> {
    lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| w.to_string())
        .collect()
}

fn is_cat(w: &str) -> bool {
    w == "cat" || w == "cats" || w.starts_with("kitt") || w == "feline"
}

fn is_dog(w: &str) -> bool {
    w == "dog" || w == "dogs" || w == "puppy" || w == "puppies" || w == "hound"
}

fn is_generic_creature(w: &str) -> bool {
    matches!(
        w,
        "animal"
            | "animals"
            | "pet"
            | "pets"
            | "monster"
            | "monsters"
            | "beast"
            | "beasts"
            | "creature"
            | "creatures"
    )
}

fn ability_from_line(lower: &str) -> Option<Ability> {
    if contains_any(
        lower,
        &[
            "shove", "push", "force", "break", "lift", "smash", "pry", "wrestle", "strength",
        ],
    ) {
        return Some(Ability::Str);
    }
    if contains_any(
        lower,
        &[
            "sneak",
            "climb",
            "dodge",
            "slip",
            "grab",
            "palm",
            "dexterity",
        ],
    ) {
        return Some(Ability::Dex);
    }
    if contains_any(
        lower,
        &["endure", "chug", "hold on", "resist", "constitution"],
    ) {
        return Some(Ability::Con);
    }
    if contains_any(
        lower,
        &["recall", "decipher", "study", "figure out", "intelligence"],
    ) {
        return Some(Ability::Int);
    }
    if contains_any(
        lower,
        &["notice", "spot", "soothe", "calm", "pet", "sense", "wisdom"],
    ) {
        return Some(Ability::Wis);
    }
    if contains_any(
        lower,
        &[
            "intimidate",
            "persuade",
            "charm",
            "flirt",
            "deceive",
            "lie",
            "charisma",
        ],
    ) {
        return Some(Ability::Cha);
    }
    None
}

fn contains_any(lower: &str, words: &[&str]) -> bool {
    words.iter().any(|w| lower.contains(w))
}

fn harmless(lower: &str) -> bool {
    contains_any(
        lower,
        &["pet", "touch", "pat", "stroke", "scratch", "nuzzle"],
    ) && ability_from_line(lower) == Some(Ability::Wis)
        && !contains_any(lower, &["shove", "force", "break", "smash", "pry"])
}

async fn resolve_perceive(
    game: &mut TavernGame,
    direction: &Direction,
    player_line: &str,
    llm: Option<&dyn LlmClient>,
) -> Vec<GameEvent> {
    let kind = match direction.kind {
        Kind::Character => "character",
        Kind::Creature => "creature",
        Kind::Object => "object",
        Kind::Place => "place",
    };
    let verb = match direction.verb {
        Verb::Ask => "Ask",
        Verb::Look => "Look",
        Verb::Talk => "Talk",
        Verb::Act => "Act",
    };
    let debug = GameEvent::Debug(format!("{verb} subject={} kind={kind}", direction.subject));

    if wants_storage_panel_look(game, direction) {
        game.world.player.noticed_storage_seal = true;
        let (fallback, locked) = storage_panel_examine(&game.world.player);
        let mut events = vec![debug];
        events.extend(
            game.examine_paint(
                llm,
                "the proud wall panel",
                locked,
                Some(player_line),
                fallback,
                &[],
            )
            .await,
        );
        return events;
    }

    // Ask that is only presence/yes-no stays short; Look gets detail paint.
    if direction.verb == Verb::Ask && direction.kind != Kind::Place {
        let text = match direction.kind {
            Kind::Character => character_answer(game, direction),
            Kind::Creature => creature_answer(game, direction),
            Kind::Object => object_answer(game, direction),
            Kind::Place => look_scene_line(&game.world, &game.scene),
        };
        return vec![debug, GameEvent::Narration(text)];
    }

    match direction.kind {
        Kind::Character => {
            let visible = SceneCoordinator::visible_npcs(&game.world);
            if direction.subject.is_empty() || direction.subject == "anyone" {
                let text = character_answer(game, direction);
                return vec![debug, GameEvent::Narration(text)];
            }
            let Some(id) = resolve_npc_subject(game, &direction.subject) else {
                return vec![
                    debug,
                    GameEvent::Narration(format!("No one called {} is here.", direction.subject)),
                ];
            };
            if !visible.contains(&id) {
                return vec![
                    debug,
                    GameEvent::Narration(format!("{} isn't here.", id.display_name())),
                ];
            }
            let tag = card_for(&game.cards, id)
                .map(|c| c.description_tag())
                .unwrap_or_else(|| format!("{} is here.", id.display_name()));
            let involved = card_for(&game.cards, id)
                .map(|c| vec![c.description_tag()])
                .unwrap_or_default();
            let mut events = vec![debug];
            events.extend(
                game.examine_paint(
                    llm,
                    id.display_name(),
                    vec![
                        format!("examine_subject={}", id.slug()),
                        "examine_kind=character".into(),
                        format!("card={tag}"),
                    ],
                    Some(player_line),
                    tag,
                    &involved,
                )
                .await,
            );
            events
        }
        Kind::Creature => {
            let fallback = creature_answer(game, direction);
            if fallback.starts_with("No ") {
                return vec![debug, GameEvent::Narration(fallback)];
            }
            let label = if direction.subject.is_empty() {
                "the creature".into()
            } else {
                direction.subject.clone()
            };
            let (paint_fallback, locked) =
                soft_subject_examine(game, &direction.subject, SoftInterestKind::Creature)
                    .unwrap_or_else(|| {
                        (
                            fallback.clone(),
                            vec![
                                "examine_kind=creature".into(),
                                format!("examine_subject={label}"),
                                format!("known={fallback}"),
                            ],
                        )
                    });
            let mut events = vec![debug];
            events.extend(
                game.examine_paint(
                    llm,
                    &label,
                    locked,
                    Some(player_line),
                    paint_fallback,
                    &[],
                )
                .await,
            );
            events
        }
        Kind::Object => {
            let fallback = object_answer(game, direction);
            if fallback.starts_with("No ") || fallback.starts_with("Nothing ") {
                return vec![debug, GameEvent::Narration(fallback)];
            }
            let label = if direction.subject.is_empty() {
                "the object".into()
            } else {
                direction.subject.clone()
            };
            let (paint_fallback, locked) =
                soft_subject_examine(game, &direction.subject, SoftInterestKind::Object)
                    .unwrap_or_else(|| {
                        (
                            fallback.clone(),
                            vec![
                                "examine_kind=object".into(),
                                format!("examine_subject={label}"),
                                format!("known={fallback}"),
                            ],
                        )
                    });
            let mut events = vec![debug];
            events.extend(
                game.examine_paint(
                    llm,
                    &label,
                    locked,
                    Some(player_line),
                    paint_fallback,
                    &[],
                )
                .await,
            );
            events
        }
        Kind::Place => {
            let text = look_scene_line(&game.world, &game.scene);
            vec![debug, GameEvent::Narration(text)]
        }
    }
}

/// Main-hall look/ask at the proud panel / seam — sets the Groll explore lead flag.
fn wants_storage_panel_look(game: &TavernGame, direction: &Direction) -> bool {
    if game.world.location != crate::state::Location::MainHall {
        return false;
    }
    if !matches!(direction.verb, Verb::Ask | Verb::Look) {
        return false;
    }
    let sub = direction.subject.to_lowercase();
    ["panel", "seam", "wall", "storage"]
        .iter()
        .any(|w| sub.contains(w))
}

fn storage_panel_examine_sealed() -> &'static str {
    "A panel on the far wall sits a little proud of the others. A seal sits in the seam — \
unbroken. The panel does not shift."
}

fn storage_panel_examine_open() -> &'static str {
    "The panel on the far wall sits ajar. The seal in the seam is broken — wax cracked, \
the way beyond no longer hidden."
}

/// Authored panel copy + locked facts from committed seal state.
pub fn storage_panel_examine(player: &crate::state::PlayerState) -> (String, Vec<String>) {
    if player.storage_seal_broken {
        (
            storage_panel_examine_open().into(),
            vec![
                "examine_subject=panel".into(),
                "seal_in_seam=true".into(),
                "seal_broken=true".into(),
                "panel_ajar=true".into(),
            ],
        )
    } else {
        (
            storage_panel_examine_sealed().into(),
            vec![
                "examine_subject=panel".into(),
                "seal_in_seam=true".into(),
                "seal_unbroken=true".into(),
                "panel_does_not_shift=true".into(),
            ],
        )
    }
}

/// Soft interest + entity flags → examine fallback and locked facts.
fn soft_subject_examine(
    game: &TavernGame,
    subject: &str,
    want: SoftInterestKind,
) -> Option<(String, Vec<String>)> {
    if subject.is_empty() {
        return None;
    }
    let sid = soft_play::scene_id(game.world.location);
    let scene = game.soft.scenes.get(sid)?;
    let interest = soft_play::find_interest(scene, subject)?;
    if interest.kind != want {
        return None;
    }
    let label = interest.label.clone();
    let kind = match want {
        SoftInterestKind::Object => "object",
        SoftInterestKind::Creature => "creature",
        SoftInterestKind::Character => "character",
        SoftInterestKind::Place => "place",
    };
    let mut locked = vec![
        format!("examine_kind={kind}"),
        format!("examine_subject={}", interest.id),
        format!("known={label}"),
    ];
    if let Some(entity) = game.soft.get_entity(sid, &interest.id) {
        for flag in &entity.flags {
            locked.push(format!("{flag}=true"));
        }
    }
    let fallback = format!("You look closer. {label}.");
    Some((fallback, locked))
}

fn character_answer(game: &TavernGame, direction: &Direction) -> String {
    let visible = SceneCoordinator::visible_npcs(&game.world);
    if direction.subject.is_empty() || direction.subject == "anyone" {
        if visible.is_empty() {
            return "No one notable here.".into();
        }
        let names = visible
            .iter()
            .map(|id| id.display_name())
            .collect::<Vec<_>>()
            .join(", ");
        return format!("Yes — {names}.");
    }
    let Some(id) = resolve_npc_subject(game, &direction.subject) else {
        return format!("No one called {} is here.", direction.subject);
    };
    if !visible.contains(&id) {
        return format!("{} isn't here.", id.display_name());
    }
    if direction.verb == Verb::Look {
        if let Some(card) = card_for(&game.cards, id) {
            return card.description_tag();
        }
    }
    format!("{} is here.", id.display_name())
}

/// Bind a name or epithet (`cloaked figure`) to a visible/scene NPC via soft interests.
fn resolve_npc_subject(game: &TavernGame, subject: &str) -> Option<NpcId> {
    if let Some(id) = NpcId::parse(subject) {
        return Some(id);
    }
    let sid = soft_play::scene_id(game.world.location);
    let scene = game.soft.scenes.get(sid)?;
    let interest = soft_play::find_interest(scene, subject)?;
    NpcId::parse(interest.r#ref.as_deref().unwrap_or(interest.id.as_str()))
        .or_else(|| NpcId::parse(&interest.id))
}

fn creature_answer(game: &mut TavernGame, direction: &Direction) -> String {
    let found = find_flag(game, Kind::Creature, &direction.subject)
        .map(|flag| (flag.id.clone(), flag.text.clone()));
    if let Some((id, text)) = found {
        game.world_doc.discover(&mut game.world, &id);
        if direction.verb == Verb::Look {
            return format!("You look closer. {text}");
        }
        return format!("Yes — {}.", soften(&text));
    }
    if let Some(label) = interest_label(game, &direction.subject, SoftInterestKind::Creature) {
        if direction.verb == Verb::Look {
            return format!("You look closer. {label}.");
        }
        return format!("Yes — {label}.");
    }
    let label = if direction.subject.is_empty() {
        "animals".into()
    } else {
        direction.subject.clone()
    };
    format!("No {label} here.")
}

fn object_answer(game: &mut TavernGame, direction: &Direction) -> String {
    let found = find_flag(game, Kind::Object, &direction.subject)
        .map(|flag| (flag.id.clone(), flag.text.clone()));
    if let Some((id, text)) = found {
        game.world_doc.discover(&mut game.world, &id);
        if direction.verb == Verb::Look {
            return format!("You look closer. {text}");
        }
        return format!("Yes — {}.", soften(&text));
    }
    if let Some(label) = interest_label(game, &direction.subject, SoftInterestKind::Object) {
        return format!("Yes — {label}.");
    }
    if let Some(label) = interactables_for_location(&game.world)
        .into_iter()
        .find(|label| {
            label.to_lowercase().contains(&direction.subject) && !direction.subject.is_empty()
        })
    {
        return format!("Yes — {label}.");
    }
    if direction.subject.is_empty() {
        return "Nothing by that name is here.".into();
    }
    format!("No {} here.", direction.subject)
}

fn interest_label(game: &TavernGame, subject: &str, want: SoftInterestKind) -> Option<String> {
    let sid = soft_play::scene_id(game.world.location);
    let scene = game.soft.scenes.get(sid)?;
    let interest = soft_play::find_interest(scene, subject)?;
    if interest.kind != want {
        return None;
    }
    Some(interest.label.clone())
}

fn find_flag<'a>(game: &'a TavernGame, kind: Kind, subject: &str) -> Option<&'a SoftFlag> {
    game.world_doc
        .at_location(game.world.location)
        .filter(|flag| flag_matches(flag, kind, subject))
        .max_by_key(|flag| flag.text.len())
}

fn flag_matches(flag: &SoftFlag, kind: Kind, subject: &str) -> bool {
    let text = flag.text.to_lowercase();
    let name = flag.name.clone().unwrap_or_default().to_lowercase();
    let blob = format!("{text} {name}");
    match kind {
        Kind::Creature => {
            let animal = flag.kind == Some(SoftKind::Animal) || creature_word(&blob);
            if !animal {
                return false;
            }
            subject.is_empty()
                || subject == "animal"
                || subject == "creature"
                || creature_subject(&blob).as_deref() == Some(subject)
        }
        Kind::Object => {
            let objectish = flag.kind == Some(SoftKind::Object) || flag.kind.is_none();
            objectish && !subject.is_empty() && blob.contains(subject) && !creature_word(&blob)
        }
        Kind::Character => {
            flag.kind == Some(SoftKind::Person) && !subject.is_empty() && blob.contains(subject)
        }
        Kind::Place => false,
    }
}

fn soften(text: &str) -> String {
    let lower = text.trim().to_lowercase();
    if let Some(rest) = lower.strip_prefix("there's a ") {
        return rest.to_string();
    }
    if let Some(rest) = lower.strip_prefix("there is a ") {
        return rest.to_string();
    }
    text.trim().to_string()
}

/// Talk to a verified non-person (or place) subject from the closed scene list.
pub async fn resolve_talk_to_subject(
    game: &mut TavernGame,
    subject: &str,
    kind: Kind,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> Vec<GameEvent> {
    let direction = Direction {
        verb: Verb::Talk,
        kind,
        subject: subject.to_string(),
        ability: None,
    };
    resolve_talk(game, &direction, input, llm).await
}

async fn resolve_talk(
    game: &mut TavernGame,
    direction: &Direction,
    input: &str,
    llm: Option<&dyn LlmClient>,
) -> Vec<GameEvent> {
    let _ = (input, llm);
    match direction.kind {
        Kind::Place => vec![GameEvent::Narration("The room doesn't answer.".into())],
        Kind::Object => talk_unvoiced(game, direction, "It stays silent."),
        Kind::Creature => talk_unvoiced(game, direction, "It stirs, but it doesn't speak."),
        Kind::Character => vec![GameEvent::Narration(
            "There's no one by that name to talk to.".into(),
        )],
    }
}

fn talk_unvoiced(game: &mut TavernGame, direction: &Direction, silent: &str) -> Vec<GameEvent> {
    let found = find_flag(game, direction.kind, &direction.subject).map(|flag| {
        (
            flag.id.clone(),
            flag.text.clone(),
            flag.voice.clone().filter(|v| !v.trim().is_empty()),
            flag.name
                .clone()
                .unwrap_or_else(|| direction.subject.clone()),
        )
    });
    if let Some((id, text, voice, name)) = found {
        game.world_doc.discover(&mut game.world, &id);
        if let Some(voice) = voice {
            return vec![GameEvent::Narration(format!(
                "💬 {name}: *{voice}* \"I hear you.\""
            ))];
        }
        return vec![GameEvent::Narration(format_narrator_line(&format!(
            "{text} {silent}"
        )))];
    }
    let label = if direction.subject.is_empty() {
        "That".into()
    } else {
        direction.subject.clone()
    };
    vec![GameEvent::Narration(format!(
        "{label} isn't here to answer."
    ))]
}

async fn resolve_act(
    game: &mut TavernGame,
    direction: &Direction,
    lower: &str,
    llm: Option<&dyn LlmClient>,
) -> Vec<GameEvent> {
    let Some(ability) = direction.ability.or_else(|| ability_from_line(lower)) else {
        return vec![GameEvent::Narration(
            "That action needs a strength, dexterity, constitution, intelligence, wisdom, or charisma attempt.".into(),
        )];
    };
    let subject = if direction.subject.is_empty() {
        "it".into()
    } else {
        direction.subject.clone()
    };
    let involved = involved_subject_cards(game, &subject);

    if harmless(lower) {
        let found = find_flag(game, direction.kind, &direction.subject)
            .map(|flag| (flag.id.clone(), flag.text.clone()));
        if let Some((id, text)) = found {
            game.world_doc.discover(&mut game.world, &id);
            let fallback = format!("You manage it without a struggle. {text}");
            return game
                .say_with_involved(
                    llm,
                    &format!(
                        "Harmless act on {subject}. World note is locked — describe it. Mundane sensory color OK."
                    ),
                    vec![
                        format!("subject={subject}"),
                        format!("world_note={text}"),
                        "success=true".into(),
                        "harmless=true".into(),
                    ],
                    Some(lower),
                    fallback,
                    &involved,
                )
                .await;
        }
        let fallback = format!("You manage the {subject} without a struggle.");
        return game
            .say_with_involved(
                llm,
                &format!("Harmless act on {subject}. Paint the beat with sensory detail. No loot or new plot."),
                vec![
                    format!("subject={subject}"),
                    "success=true".into(),
                    "harmless=true".into(),
                ],
                Some(lower),
                fallback,
                &involved,
            )
            .await;
    }
    let world_note = find_flag(game, direction.kind, &direction.subject).map(|f| f.text.clone());
    let dc = find_flag(game, direction.kind, &direction.subject)
        .and_then(|f| f.stake.as_ref())
        .and_then(|s| s.dc)
        .unwrap_or(12)
        .to_owned();
    let skill = skill_for(ability, lower);
    let check = resolve_ability_check(ability, skill, &game.world.player.build, dc, &mut game.rng);
    let report = format_ability_report(&check);
    let beat = if check.success {
        format!("The {subject} gives way.")
    } else {
        format!("The {subject} holds.")
    };
    let mut locked = vec![
        format!("subject={subject}"),
        format!("ability={}", ability.label()),
        format!("success={}", check.success),
        format!("check_report={report}"),
    ];
    if check.success {
        if let Some(id) =
            find_flag(game, direction.kind, &direction.subject).map(|flag| flag.id.clone())
        {
            game.world_doc.discover(&mut game.world, &id);
        }
        if let Some(text) = world_note {
            locked.push(format!("world_note={text}"));
        }
    }
    let mut events = vec![GameEvent::Narration(report)];
    events.extend(
        game.say_with_involved(
            llm,
            &format!(
                "Ability check already resolved. Subject is {subject}. \
Honor success/fail in locked outcome. Describe the attempt and how the world answers. \
If world_note is present, weave that fact in. No quoted NPC speech."
            ),
            locked,
            Some(lower),
            beat,
            &involved,
        )
        .await,
    );
    events
}

fn involved_subject_cards(game: &TavernGame, subject: &str) -> Vec<String> {
    let mut out = Vec::new();
    if let Some(id) = NpcId::parse(subject) {
        if let Some(card) = card_for(&game.cards, id) {
            out.push(card.description_tag());
        }
    }
    out
}

fn skill_for(ability: Ability, lower: &str) -> Option<Skill> {
    match ability {
        Ability::Str => Some(Skill::Athletics),
        Ability::Dex => {
            if lower.contains("sneak") || lower.contains("slip") || lower.contains("hide") {
                Some(Skill::Stealth)
            } else if lower.contains("grab") || lower.contains("palm") || lower.contains("pick") {
                Some(Skill::SleightOfHand)
            } else {
                Some(Skill::Acrobatics)
            }
        }
        Ability::Con => None,
        Ability::Int => {
            if lower.contains("recall") || lower.contains("history") {
                Some(Skill::History)
            } else {
                Some(Skill::Investigation)
            }
        }
        Ability::Wis => {
            if lower.contains("pet") || lower.contains("calm") || lower.contains("soothe") {
                Some(Skill::AnimalHandling)
            } else if lower.contains("notice") || lower.contains("spot") || lower.contains("search")
            {
                Some(Skill::Perception)
            } else {
                Some(Skill::Insight)
            }
        }
        Ability::Cha => {
            if lower.contains("intimidate") || lower.contains("threaten") {
                Some(Skill::Intimidation)
            } else if lower.contains("lie") || lower.contains("deceive") {
                Some(Skill::Deception)
            } else {
                Some(Skill::Persuasion)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kitties_are_an_ask_about_a_cat() {
        let dir = heuristic("are there any kitties around").unwrap();
        assert_eq!(dir.verb, Verb::Ask);
        assert_eq!(dir.kind, Kind::Creature);
        assert_eq!(dir.subject, "cat");
    }

    #[test]
    fn shove_is_strength() {
        let dir = heuristic("i shove the stool").unwrap();
        assert_eq!(dir.verb, Verb::Act);
        assert_eq!(dir.kind, Kind::Object);
        assert_eq!(dir.ability, Some(Ability::Str));
    }

    #[test]
    fn constitution_has_no_skill() {
        assert!(skill_for(Ability::Con, "i endure the cold").is_none());
    }

    #[tokio::test]
    async fn kitties_answer_from_the_note_not_the_room() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line("Are there any kitties around?", None)
            .await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.to_lowercase().contains("kitty"),
            "expected the fireplace note, got {text}"
        );
        assert!(
            !text.contains("Sally"),
            "characters stay out of a creature answer, got {text}"
        );
        assert!(
            !text.contains("Ways out"),
            "room survey stays out, got {text}"
        );
    }

    #[tokio::test]
    async fn shove_rolls_strength() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("I shove the stool.", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("STR"),
            "expected a strength check, got {text}"
        );
        assert!(text.contains("🎲"), "expected a roll, got {text}");
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
            )),
            "offline shove still gets Narrator fallback feather, got {events:?}"
        );
    }

    #[tokio::test]
    async fn shove_fakellm_paints_after_check() {
        use crate::game::TavernGame;
        use crate::state::Location;
        use hexbee_provider::FakeLlm;

        let llm = FakeLlm::new([
            // SceneBind (if routed) + Narrator
            r#"{"action":"act","target":"stool_near_hearth","confidence":0.9}"#,
            r#"{"action":"act","target":"stool_near_hearth","confidence":0.9}"#,
            r#"{"line":"You dig a shoulder into the stool and it skids across the boards."}"#,
            r#"{"line":"You dig a shoulder into the stool and it skids across the boards."}"#,
        ]);
        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game
            .handle_line(
                "I shove the stool.",
                Some(&llm as &dyn hexbee_provider::LlmClient),
            )
            .await;
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.contains("🎲") && s.contains("STR")
            )),
            "expected ability report before paint, got {events:?}"
        );
        assert!(
            events.iter().any(|e| matches!(
                e,
                GameEvent::Narration(s) if s.starts_with("🪶")
                    && (s.contains("stool") || s.contains("shoulder") || s.contains("skid"))
            )),
            "expected Narrator paint after check, got {events:?}"
        );
    }

    #[test]
    fn look_at_cloaked_figure_is_character_look() {
        let interests = vec![SoftInterest {
            id: "groll".into(),
            kind: SoftInterestKind::Character,
            label: "cloaked figure sitting apart".into(),
            r#ref: Some("groll".into()),
        }];
        let dir = heuristic_with("look at the cloaked figure", &interests).unwrap();
        assert_eq!(dir.verb, Verb::Look);
        assert_eq!(dir.kind, Kind::Character);
        assert_eq!(dir.subject, "groll");
    }

    #[test]
    fn bare_look_stays_room_survey() {
        assert!(authored_path("look"));
        assert!(authored_path("look around"));
        assert!(!authored_path("look at the cloaked figure"));
        assert!(!look_names_subject("look"));
        assert!(look_names_subject("look at the cloaked figure"));
    }

    #[tokio::test]
    async fn look_at_cloaked_figure_returns_groll_card() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        game.world.player.has_password = false;
        let events = game.handle_line("look at the cloaked figure", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.to_lowercase().contains("dragon-newt"),
            "expected Groll card description, got {text}"
        );
        assert!(
            !text.contains("Ways out"),
            "must not dump room survey, got {text}"
        );
    }

    #[tokio::test]
    async fn examine_cloaked_figure_returns_groll_card() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("examine the cloaked figure", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.to_lowercase().contains("cloaked"),
            "expected Groll look, got {text}"
        );
    }

    #[tokio::test]
    async fn who_is_cloaked_figure_hits_character_pile() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("who is the cloaked figure", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Groll") || text.to_lowercase().contains("here"),
            "expected character pile answer, got {text}"
        );
        assert!(
            !text.contains("💬"),
            "ask must not open talk dialogue, got {text}"
        );
    }

    #[tokio::test]
    async fn bare_look_still_surveys_room() {
        use crate::game::TavernGame;
        use crate::state::Location;

        let mut game = TavernGame::new(Some(1));
        game.world.location = Location::MainHall;
        game.world.player.dewr_scam_cleared = true;
        let events = game.handle_line("look", None).await;
        let text = events
            .iter()
            .filter_map(|e| match e {
                GameEvent::Narration(s) => Some(s.as_str()),
                _ => None,
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(
            text.contains("Ways out")
                || text.to_lowercase().contains("hall")
                || text.to_lowercase().contains("you see"),
            "bare look should survey the room, got {text}"
        );
    }
}
