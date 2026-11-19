//! Campaign file store — source of truth on disk.

mod actor;
mod campaign;
mod config;
mod discover;
mod goals;
mod patch;
mod scene;
mod soft;
mod transcript;

pub use actor::{ActorProgress, ActorSheet};
pub use campaign::{Campaign, CampaignState, Result as StoreResult, StoreError, WorldFileKind};
pub use config::{CapabilityKind, GrantEntry, HexConfig};
pub use discover::{
    default_adventures_dir, discover_adventures, hex_toml_path, load_hex_config, load_pack_prose,
    AdventureRef,
};
pub use goals::{GoalEntry, GoalsDoc};
pub use patch::{path_matches_pattern, StorePatch};
pub use scene::{ExitDef, LockDef, PropDef, SceneDef, SecretDef};
pub use soft::{
    CachedArrivalPaint, Dispositions, SessionMeta, SoftEntity, SoftInterest, SoftInterestKind,
    SoftSave, SoftScene, SoftSceneSource,
};
pub use transcript::{TranscriptBeat, TranscriptLog};
