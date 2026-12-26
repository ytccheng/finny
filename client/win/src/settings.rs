//! What the user has set, kept in a file from one start to the next: the key they tap to be
//! heard, whether they are heard all the time, whether the conversation panel shows, and where they put it.

use crate::hand::RIGHT_CTRL;
use crate::pet::{PetEffect, PetOutfit};
use crate::wire::Json;
use serde_json::{json, Value};
use std::path::Path;

/// A left, a top, a width and a height, in logical units.
pub type Place = [f64; 4];

// [finny hook]
/// Six canonical Finny voice presets (`id`, Chinese display label), matching `crates/companion/src/persona.rs`.
pub const VOICE_PRESETS: [(&str, &str); 6] = [
    ("female_cute", "软萌可爱（女）"),
    ("female_cool", "清冷御姐（女）"),
    ("female_warm", "元气热情（女）"),
    ("male_cute", "阳光少年（男）"),
    ("male_cool", "高冷沉稳（男）"),
    ("male_warm", "热情开朗（男）"),
];

// [finny hook]
pub const DEFAULT_VOICE: &str = "female_cute";
pub const DEFAULT_OUTFIT: &str = "ocean";
pub const DEFAULT_EFFECT: &str = "aura";

// [finny hook]
/// Whether desktop pet mode is enabled by environment (`KALINO_PET != "0"`).
pub fn pet_env_enabled() -> bool {
    std::env::var("KALINO_PET").map_or(true, |v| v.trim() != "0")
}

// [finny hook]
pub fn normalize_voice(s: &str) -> Option<&'static str> {
    let lower = s.trim().to_ascii_lowercase();
    VOICE_PRESETS.iter().find(|(id, _)| *id == lower).map(|(id, _)| *id)
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    pub trigger: Vec<u16>,
    /// Heard all the time or not, as the user chose; None until they have.
    pub always: Option<bool>,
    // [finny hook]
    /// Whether the conversation panel shows, as the user explicitly chose; None until they toggle it.
    pub panel: Option<bool>,
    /// Where the user put the panel and how big they made it; None until they have.
    pub place: Option<Place>,
    // [finny hook]
    /// Persisted user preference for pet mode; None until explicitly set (`KALINO_PET=0` is runtime-only).
    pub pet_mode: Option<bool>,
    pub pet_outfit: String,
    pub pet_effect: String,
    pub pet_roam: bool,
    pub pet_pos: Option<[f64; 2]>,
    pub voice: String,
    pub muted: bool,
}

impl Settings {
    /// The settings a file holds; what it lacks is as at the first start.
    pub fn of(v: &Value) -> Settings {
        let trigger: Vec<u16> = v["trigger"].as_array().map_or(vec![], |a| {
            a.iter().filter_map(|k| k.as_u64()).filter_map(|k| u16::try_from(k).ok()).collect()
        });
        let place: Vec<f64> = v["place"].as_array().map_or(vec![], |a| a.iter().filter_map(Value::as_f64).collect());
        // [finny hook]
        let pet_mode = v["pet_mode"].as_bool();
        let panel = v["panel"].as_bool();
        let pet_outfit = v["pet_outfit"]
            .as_str()
            .and_then(PetOutfit::from_id)
            .map_or(DEFAULT_OUTFIT, PetOutfit::id)
            .to_string();
        let pet_effect = v["pet_effect"]
            .as_str()
            .and_then(PetEffect::from_id)
            .map_or(DEFAULT_EFFECT, PetEffect::id)
            .to_string();
        let pet_roam = v["pet_roam"].as_bool().unwrap_or(true);
        let pet_pos = v["pet_pos"].as_array().and_then(|a| {
            if a.len() == 2 {
                let x = a[0].as_f64()?;
                let y = a[1].as_f64()?;
                (x.is_finite() && y.is_finite()).then_some([x, y])
            } else {
                None
            }
        });
        let voice = v["voice"]
            .as_str()
            .and_then(normalize_voice)
            .unwrap_or(DEFAULT_VOICE)
            .to_string();
        let muted = v["muted"].as_bool().unwrap_or(false);
        Settings {
            trigger: if trigger.is_empty() { vec![RIGHT_CTRL] } else { trigger },
            always: v["always_listen"].as_bool(),
            panel,
            place: Place::try_from(place).ok(),
            pet_mode,
            pet_outfit,
            pet_effect,
            pet_roam,
            pet_pos,
            voice,
            muted,
        }
    }

    // [finny hook]
    /// Whether desktop pet mode is active in this run (`KALINO_PET=0` is a runtime-only override).
    pub fn pet_active_with_env(&self, env_pet: bool) -> bool {
        env_pet && self.pet_mode.unwrap_or(true)
    }

    // [finny hook]
    pub fn pet_active(&self) -> bool {
        self.pet_active_with_env(pet_env_enabled())
    }

    // [finny hook]
    /// Whether the conversation panel should be shown: explicit user choice if toggled,
    /// otherwise hidden in Clean Pet Mode (`pet_active == true`) and shown in `--no-pet` mode (`pet_active == false`).
    pub fn shows_panel(&self, pet_active: bool) -> bool {
        self.panel.unwrap_or(!pet_active)
    }

    /// The settings as the file holds them. A choice the user has not made is left out: written down with the others,
    /// it would read as theirs from then on, whatever the first start comes to be ("always", an older agent's, was
    /// written so, and is not read).
    pub fn json(&self) -> Value {
        let mut out = Json::new();
        out.insert("trigger".into(), json!(self.trigger));
        // [finny hook] Omit panel and pet_mode until explicitly set so Clean Pet Mode and --no-pet never clobber each other.
        if let Some(panel) = self.panel {
            out.insert("panel".into(), json!(panel));
        }
        if let Some(always) = self.always {
            out.insert("always_listen".into(), json!(always));
        }
        if let Some(place) = self.place {
            out.insert("place".into(), json!(place));
        }
        if let Some(pet_mode) = self.pet_mode {
            out.insert("pet_mode".into(), json!(pet_mode));
        }
        out.insert("pet_outfit".into(), json!(self.pet_outfit));
        out.insert("pet_effect".into(), json!(self.pet_effect));
        out.insert("pet_roam".into(), json!(self.pet_roam));
        if let Some(pos) = self.pet_pos {
            out.insert("pet_pos".into(), json!(pos));
        }
        out.insert("voice".into(), json!(self.voice));
        out.insert("muted".into(), json!(self.muted));
        Value::Object(out)
    }

    /// Heard all the time, unless the user has turned it off: an agent just started is one to speak to.
    pub fn hears_always(&self) -> bool {
        self.always.unwrap_or(true)
    }

    pub fn load(file: &Path) -> Settings {
        let held = std::fs::read(file).ok();
        Settings::of(&held.and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or(Value::Null))
    }

    pub fn save(&self, file: &Path) {
        if let Some(folder) = file.parent() {
            let _ = std::fs::create_dir_all(folder);
        }
        let _ = std::fs::write(file, serde_json::to_vec_pretty(&self.json()).unwrap_or_default());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn clean_pet_mode_defaults_from_null() {
        let s = Settings::of(&Value::Null);
        assert_eq!(s.pet_mode, None);
        assert_eq!(s.panel, None);
        assert!(s.pet_active_with_env(true));
        assert!(!s.shows_panel(true), "Clean Pet Mode must default panel to hidden");
        assert_eq!(s.pet_outfit, "ocean");
        assert_eq!(s.pet_effect, "aura");
        assert!(s.pet_roam);
        assert_eq!(s.pet_pos, None);
        assert_eq!(s.voice, "female_cute");
        assert!(!s.muted);
    }

    #[test]
    fn explicit_panel_toggle_persists_across_restarts() {
        // Explicit panel=true in Clean Pet Mode persists across restarts.
        let mut s = Settings::of(&Value::Null);
        s.panel = Some(true);
        let reloaded = Settings::of(&s.json());
        assert_eq!(reloaded.panel, Some(true));
        assert!(reloaded.pet_active_with_env(true));
        assert!(reloaded.shows_panel(true));

        // Explicit panel=false also persists across restarts (including --no-pet).
        let mut s_off = Settings::of(&Value::Null);
        s_off.panel = Some(false);
        let reloaded_off = Settings::of(&s_off.json());
        assert_eq!(reloaded_off.panel, Some(false));
        assert!(!reloaded_off.shows_panel(false));
    }

    #[test]
    fn no_pet_runtime_save_does_not_clobber_next_normal_run() {
        // Session 1: launched with --no-pet (KALINO_PET=0), user modifies a non-panel setting and saves.
        let mut s = Settings::of(&Value::Null);
        let pet_active_session_1 = s.pet_active_with_env(false);
        assert!(!pet_active_session_1);
        assert!(s.shows_panel(pet_active_session_1), "--no-pet must show conversation panel by default");
        s.always = Some(false);
        let saved = s.json();
        assert!(saved.get("pet_mode").is_none(), "runtime --no-pet override must not persist pet_mode=false");
        assert!(saved.get("panel").is_none(), "untoggled panel must not be persisted");

        // Session 2: next normal run (KALINO_PET unset/1) still starts in Clean Pet Mode.
        let next = Settings::of(&saved);
        let pet_active_session_2 = next.pet_active_with_env(true);
        assert!(pet_active_session_2, "pet mode must remain active on next normal run");
        assert!(!next.shows_panel(pet_active_session_2), "Clean Pet Mode must still hide panel by default");
        assert_eq!(next.always, Some(false));
    }

    #[test]
    fn clean_pet_mode_save_restores_panel_on_next_no_pet_run() {
        // Session 1: Clean Pet Mode saves outfit/voice/roam without toggling panel.
        let mut s = Settings::of(&Value::Null);
        assert!(s.pet_active_with_env(true));
        assert!(!s.shows_panel(true));
        s.pet_outfit = "sakura".into();
        s.voice = "male_warm".into();
        s.pet_roam = false;
        let saved = s.json();
        assert!(saved.get("panel").is_none(), "saving pet settings must not persist panel=false");

        // Session 2: launched with --no-pet (KALINO_PET=0) restores panel=true while keeping pet prefs.
        let next = Settings::of(&saved);
        let pet_active_session_2 = next.pet_active_with_env(false);
        assert!(!pet_active_session_2);
        assert!(next.shows_panel(pet_active_session_2), "--no-pet run must restore conversation panel");
        assert_eq!(next.pet_outfit, "sakura");
        assert_eq!(next.voice, "male_warm");
        assert!(!next.pet_roam);
    }

    #[test]
    fn pet_settings_round_trip_and_file_persistence() {
        let mut s = Settings::of(&Value::Null);
        s.panel = Some(true);
        s.pet_outfit = "sakura".into();
        s.pet_effect = "sparkle".into();
        s.pet_roam = false;
        s.pet_pos = Some([320.5, 512.0]);
        s.voice = "male_warm".into();
        s.muted = true;

        let encoded = s.json();
        let decoded = Settings::of(&encoded);
        assert_eq!(decoded, s);

        let dir = std::env::temp_dir().join(format!("finny-settings-test-{}", std::process::id()));
        let path = dir.join("settings.json");
        s.save(&path);
        let loaded = Settings::load(&path);
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(loaded, s);
    }

    #[test]
    fn invalid_pet_fields_fall_back_to_safe_defaults() {
        let v = json!({
            "pet_outfit": "unknown_outfit",
            "pet_effect": "bogus_effect",
            "voice": "not_a_voice",
            "pet_pos": [123.0, "bad"],
            "pet_roam": false,
            "muted": true
        });
        let s = Settings::of(&v);
        assert_eq!(s.pet_outfit, "ocean");
        assert_eq!(s.pet_effect, "aura");
        assert_eq!(s.voice, "female_cute");
        assert_eq!(s.pet_pos, None);
        assert!(!s.pet_roam);
        assert!(s.muted);
    }
}

