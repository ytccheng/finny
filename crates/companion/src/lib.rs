//! Finny companion crate: voice personas, outfits/effects, persistent settings,
//! read-only progress snapshot, and zero-latency / side-channel speech router.

pub mod persona;
pub mod router;
pub mod snapshot;
pub mod store;

pub use persona::{EffectId, OutfitId, VoicePersona, VoiceSpec};
pub use router::{
    build_side_prompt, match_local_command, parse_side_reply, LocalCommand, SideRoute,
};
pub use snapshot::{ProgressSnapshot, SnapshotBox};
pub use store::{default_path, CompanionSettings};
