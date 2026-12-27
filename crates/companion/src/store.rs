//! Persistent companion settings stored in `~/.config/kalino/companion.json`.

use crate::persona::{EffectId, OutfitId, VoicePersona};
use kalino_base::places;
use serde_json::{Map, Value};
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Persisted Finny companion configuration.
#[derive(Debug, Clone, PartialEq)]
pub struct CompanionSettings {
    pub voice: VoicePersona,
    pub tts_enabled: bool,
    pub pet_outfit: OutfitId,
    pub pet_effect: EffectId,
    pub pet_roam: bool,
    pub pet_pos: Option<(i32, i32)>,
    pub no_hand_stop: bool,
    pub custom_tts_url: Option<String>,
    pub custom_tts_key: Option<String>,
    pub custom_tts_model: Option<String>,
    pub custom_tts_voice: Option<String>,
    pub custom_asr_url: Option<String>,
    pub custom_asr_key: Option<String>,
    pub custom_asr_model: Option<String>,
    pub custom_asr_lang: Option<String>,
}

impl Default for CompanionSettings {
    fn default() -> Self {
        Self {
            voice: VoicePersona::FemaleCute,
            tts_enabled: true,
            pet_outfit: OutfitId::Ocean,
            pet_effect: EffectId::Aura,
            pet_roam: true,
            pet_pos: None,
            no_hand_stop: true,
            custom_tts_url: None,
            custom_tts_key: None,
            custom_tts_model: None,
            custom_tts_voice: None,
            custom_asr_url: None,
            custom_asr_key: None,
            custom_asr_model: None,
            custom_asr_lang: None,
        }
    }
}

/// Default config file location: `~/.config/kalino/companion.json`.
pub fn default_path() -> PathBuf {
    places::config().join("companion.json")
}

fn opt_nonempty_str(map: &Map<String, Value>, key: &str) -> Option<String> {
    map.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn opt_pos(map: &Map<String, Value>, key: &str) -> Option<(i32, i32)> {
    let arr = map.get(key)?.as_array()?;
    if arr.len() != 2 {
        return None;
    }
    let x = arr[0].as_i64().and_then(|v| i32::try_from(v).ok())?;
    let y = arr[1].as_i64().and_then(|v| i32::try_from(v).ok())?;
    Some((x, y))
}

impl CompanionSettings {
    /// Parse settings from a JSON value, recovering each invalid or unknown field cleanly to its default.
    pub fn from_json(value: &Value) -> Self {
        let mut settings = Self::default();
        let Some(map) = value.as_object() else {
            return settings;
        };

        if let Some(voice) = map.get("voice").and_then(Value::as_str).and_then(VoicePersona::from_id) {
            settings.voice = voice;
        }
        if let Some(tts_enabled) = map.get("tts_enabled").and_then(Value::as_bool) {
            settings.tts_enabled = tts_enabled;
        }
        if let Some(outfit) = map.get("pet_outfit").and_then(Value::as_str).and_then(OutfitId::from_id) {
            settings.pet_outfit = outfit;
        }
        if let Some(effect) = map.get("pet_effect").and_then(Value::as_str).and_then(EffectId::from_id) {
            settings.pet_effect = effect;
        }
        if let Some(roam) = map.get("pet_roam").and_then(Value::as_bool) {
            settings.pet_roam = roam;
        }
        if let Some(pos) = opt_pos(map, "pet_pos") {
            settings.pet_pos = Some(pos);
        }
        if let Some(no_hand_stop) = map.get("no_hand_stop").and_then(Value::as_bool) {
            settings.no_hand_stop = no_hand_stop;
        }
        settings.custom_tts_url = opt_nonempty_str(map, "custom_tts_url");
        settings.custom_tts_key = opt_nonempty_str(map, "custom_tts_key");
        settings.custom_tts_model = opt_nonempty_str(map, "custom_tts_model");
        settings.custom_tts_voice = opt_nonempty_str(map, "custom_tts_voice");
        settings.custom_asr_url = opt_nonempty_str(map, "custom_asr_url");
        settings.custom_asr_key = opt_nonempty_str(map, "custom_asr_key");
        settings.custom_asr_model = opt_nonempty_str(map, "custom_asr_model");
        settings.custom_asr_lang = opt_nonempty_str(map, "custom_asr_lang");

        settings
    }

    /// Serialize settings into a JSON object.
    pub fn to_json(&self) -> Value {
        let mut map = Map::new();
        map.insert("voice".into(), Value::String(self.voice.id().into()));
        map.insert("tts_enabled".into(), Value::Bool(self.tts_enabled));
        map.insert("pet_outfit".into(), Value::String(self.pet_outfit.id().into()));
        map.insert("pet_effect".into(), Value::String(self.pet_effect.id().into()));
        map.insert("pet_roam".into(), Value::Bool(self.pet_roam));
        if let Some((x, y)) = self.pet_pos {
            map.insert("pet_pos".into(), Value::Array(vec![Value::from(x), Value::from(y)]));
        }
        map.insert("no_hand_stop".into(), Value::Bool(self.no_hand_stop));
        for (key, val) in [
            ("custom_tts_url", &self.custom_tts_url),
            ("custom_tts_key", &self.custom_tts_key),
            ("custom_tts_model", &self.custom_tts_model),
            ("custom_tts_voice", &self.custom_tts_voice),
            ("custom_asr_url", &self.custom_asr_url),
            ("custom_asr_key", &self.custom_asr_key),
            ("custom_asr_model", &self.custom_asr_model),
            ("custom_asr_lang", &self.custom_asr_lang),
        ] {
            if let Some(ref s) = val {
                if !s.trim().is_empty() {
                    map.insert(key.into(), Value::String(s.trim().into()));
                }
            }
        }
        Value::Object(map)
    }

    /// Load settings from `path`, recovering cleanly to defaults on missing,
    /// corrupted, or unknown fields.
    pub fn load(path: &Path) -> CompanionSettings {
        let Ok(bytes) = fs::read(path) else {
            return Self::default();
        };
        let Ok(value) = serde_json::from_slice::<Value>(&bytes) else {
            return Self::default();
        };
        Self::from_json(&value)
    }

    /// Atomically persist settings to `path` with private file permissions on Unix.
    pub fn save(&self, path: &Path) -> io::Result<()> {
        static TMP_SEQ: AtomicU64 = AtomicU64::new(0);
        let parent = path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        places::private_folder(parent)?;

        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "companion.json".into());
        let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = path.with_file_name(format!("{name}.{}.{seq}.tmp", std::process::id()));

        let mut payload = serde_json::to_string_pretty(&self.to_json())
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
        payload.push('\n');

        let mut open = OpenOptions::new();
        open.write(true).create(true).truncate(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut open, 0o600);

        let write_result = (|| -> io::Result<()> {
            let mut file = open.open(&tmp)?;
            file.write_all(payload.as_bytes())?;
            file.sync_all()
        })();

        if let Err(err) = write_result {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        if let Err(err) = fs::rename(&tmp, path) {
            let _ = fs::remove_file(&tmp);
            return Err(err);
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_config_path(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("finny_companion_test_{}_{}_{}", std::process::id(), tag, id))
            .join("companion.json")
    }

    #[test]
    fn test_store_roundtrip_and_corrupted_json_recovery() {
        let path = temp_config_path("roundtrip");

        // Missing file recovers cleanly to defaults
        let initial = CompanionSettings::load(&path);
        assert_eq!(initial, CompanionSettings::default());
        assert_eq!(initial.voice, VoicePersona::FemaleCute);
        assert_eq!(initial.pet_outfit, OutfitId::Ocean);
        assert_eq!(initial.pet_effect, EffectId::Aura);
        assert!(initial.tts_enabled);
        assert!(initial.pet_roam);
        assert!(initial.no_hand_stop);

        // Valid roundtrip
        let custom = CompanionSettings {
            voice: VoicePersona::MaleCool,
            tts_enabled: false,
            pet_outfit: OutfitId::Sakura,
            pet_effect: EffectId::Sparkle,
            pet_roam: false,
            pet_pos: Some((320, 640)),
            no_hand_stop: false,
            custom_tts_url: Some("http://127.0.0.1:8080/v1/audio/speech".into()),
            custom_tts_key: Some("secret-key".into()),
            custom_tts_model: Some("cosyvoice".into()),
            custom_tts_voice: Some("finny".into()),
            custom_asr_url: Some("https://api.siliconflow.cn/v1/audio/transcriptions".into()),
            custom_asr_key: Some("asr-key".into()),
            custom_asr_model: Some("FunAudioLLM/SenseVoiceSmall".into()),
            custom_asr_lang: Some("zh".into()),
        };
        custom.save(&path).expect("save should succeed");
        let reloaded = CompanionSettings::load(&path);
        assert_eq!(reloaded, custom);

        // Corrupted JSON recovers cleanly to defaults without panic
        fs::write(&path, "{broken json").expect("write broken json");
        let broken_loaded = CompanionSettings::load(&path);
        assert_eq!(broken_loaded, CompanionSettings::default());

        // Unknown preset IDs and unknown future fields recover cleanly without panic
        fs::write(
            &path,
            r#"{
                "voice": "nonexistent",
                "pet_outfit": "unknown_outfit",
                "pet_effect": "unknown_effect",
                "pet_pos": [123, "bad"],
                "pet_roam": false,
                "future_field": [1, 2, 3]
            }"#,
        )
        .expect("write unknown presets");
        let recovered = CompanionSettings::load(&path);
        assert_eq!(recovered.voice, VoicePersona::FemaleCute);
        assert_eq!(recovered.pet_outfit, OutfitId::Ocean);
        assert_eq!(recovered.pet_effect, EffectId::Aura);
        assert_eq!(recovered.pet_pos, None);
        assert!(!recovered.pet_roam);

        // Non-object JSON recovers cleanly to defaults
        fs::write(&path, "[]").expect("write array json");
        assert_eq!(CompanionSettings::load(&path), CompanionSettings::default());

        assert_eq!(
            default_path().file_name().and_then(|s| s.to_str()),
            Some("companion.json")
        );

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
