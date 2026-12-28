//! Finny companion crate: voice personas, outfits/effects, persistent settings,
//! read-only progress snapshot, zero-latency / side-channel speech router,
//! dual-engine TTS, and interruptible audio player.

pub mod asr;
pub mod memory;
pub mod persona;
pub mod player;
pub mod router;
pub mod snapshot;
pub mod store;
pub mod tts;

pub use asr::{encode_wav_pcm, strip_asr_tags, CloudAsrClient};
pub use memory::{ExperienceEntry, MemoryData, MemoryEntry, MemoryStore, TurnSummary};
pub use persona::{EffectId, OutfitId, VoicePersona, VoiceSpec};
pub use player::{
    default_audio_sink, text_resembles_spoken, AudioSink, SpeakEvent, SpeakingCallback,
    SpeechPlayer,
};
pub use router::{
    build_idle_gate_prompt, build_lesson_prompt, build_side_prompt, looks_like_direct_desktop_task,
    match_local_command, parse_idle_gate_reply, parse_lesson_reply, parse_side_reply, IdleRoute,
    LocalCommand, SideRoute,
};
pub use snapshot::{ProgressSnapshot, SnapshotBox};
pub use store::{default_path, CompanionSettings};
pub use tts::{
    build_edge_ssml, decode_audio_bytes, format_edge_js_timestamp, parse_http_date_unix,
    parse_mp3_header, parse_wav_pcm, sec_ms_gec, AudioClip, CustomHttpTts, EdgeTts, FallbackTts,
    Mp3HeaderInfo, SapiTts, TtsBackend, TtsEngine,
};

use std::io;
use std::path::PathBuf;
use std::sync::{Arc, RwLock};

/// Thread-safe companion runtime coordinating persisted settings, long-term memory,
/// progress snapshots, and interruptible TTS playback for the engine and desktop pet.
pub struct CompanionRuntime {
    settings_path: PathBuf,
    settings: RwLock<CompanionSettings>,
    pub snapshot: Arc<SnapshotBox>,
    pub memory: Arc<MemoryStore>,
    tts: Arc<TtsEngine>,
    player: SpeechPlayer,
}

impl CompanionRuntime {
    /// Load settings from `~/.config/kalino/companion.json` and initialize default TTS & sink.
    pub fn load_default() -> Self {
        Self::load_from(store::default_path())
    }

    /// Load settings from a custom config file path and initialize default TTS & sink.
    pub fn load_from(path: PathBuf) -> Self {
        let settings = CompanionSettings::load(&path);
        let tts = Arc::new(TtsEngine::from_settings(&settings));
        let sink = player::default_audio_sink();
        Self::with_components(path, settings, tts, sink)
    }

    /// Construct a runtime with explicit TTS engine and audio sink (ideal for tests).
    pub fn with_components(
        path: PathBuf,
        settings: CompanionSettings,
        tts: Arc<TtsEngine>,
        sink: Arc<dyn AudioSink>,
    ) -> Self {
        let player = SpeechPlayer::new(tts.clone(), sink);
        let memory_path = path.with_file_name("memory.json");
        let memory = Arc::new(MemoryStore::load(memory_path));
        Self {
            settings_path: path,
            settings: RwLock::new(settings),
            snapshot: Arc::new(SnapshotBox::new()),
            memory,
            tts,
            player,
        }
    }

    /// Read a snapshot of the current companion settings.
    pub fn settings(&self) -> CompanionSettings {
        self.settings.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// Atomically mutate, persist, and apply companion settings.
    pub fn update_settings<F: FnOnce(&mut CompanionSettings)>(
        &self,
        f: F,
    ) -> io::Result<CompanionSettings> {
        let (updated, muted_now) = {
            let mut guard = self.settings.write().unwrap_or_else(|e| e.into_inner());
            let prev_custom = (
                guard.custom_tts_url.clone(),
                guard.custom_tts_key.clone(),
                guard.custom_tts_model.clone(),
                guard.custom_tts_voice.clone(),
            );
            let mut next = guard.clone();
            f(&mut next);
            let next_custom = (
                next.custom_tts_url.clone(),
                next.custom_tts_key.clone(),
                next.custom_tts_model.clone(),
                next.custom_tts_voice.clone(),
            );
            next.save(&self.settings_path)?;
            let muted_now = !next.tts_enabled;
            *guard = next.clone();
            if prev_custom != next_custom {
                self.tts.reload(&next);
            }
            (next, muted_now)
        };
        if muted_now {
            self.player.cancel();
        }
        Ok(updated)
    }

    /// Change and persist the active voice persona.
    pub fn set_voice(&self, voice: VoicePersona) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.voice = voice)
    }

    /// Change and persist the desktop pet outfit.
    pub fn set_outfit(&self, outfit: OutfitId) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.pet_outfit = outfit)
    }

    /// Change and persist the desktop pet visual effect.
    pub fn set_effect(&self, effect: EffectId) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.pet_effect = effect)
    }

    /// Enable or disable autonomous desktop roaming and persist.
    pub fn set_roam(&self, roam: bool) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.pet_roam = roam)
    }

    /// Persist the desktop pet's last dragged position.
    pub fn set_pet_pos(&self, pos: Option<(i32, i32)>) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.pet_pos = pos)
    }

    /// Mute (`muted = true`) or unmute (`muted = false`) speech output and persist.
    /// Muting immediately cancels any in-flight speech.
    pub fn set_mute(&self, muted: bool) -> io::Result<CompanionSettings> {
        self.update_settings(|s| s.tts_enabled = !muted)
    }

    /// Speak text using the currently configured voice persona (no-op if muted or blank).
    pub fn speak(&self, text: impl Into<String>) {
        let current = self.settings();
        if !current.tts_enabled {
            return;
        }
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.player.speak(text, current.voice);
    }

    /// Speak text using an explicit voice persona (no-op if muted or blank).
    pub fn speak_with(&self, text: impl Into<String>, persona: VoicePersona) {
        if !self.settings().tts_enabled {
            return;
        }
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        self.player.speak(text, persona);
    }

    /// Instantly cancel any in-flight synthesis or active playback.
    pub fn cancel_speech(&self) {
        self.player.cancel();
    }

    /// Returns true if `heard` strongly resembles Finny's own currently playing or just-ended TTS.
    pub fn is_likely_self_echo(&self, heard: &str, tail_ms: u64) -> bool {
        self.player.is_likely_self_echo(heard, tail_ms)
    }

    /// Register or replace the callback notified on speaking state transitions.
    pub fn set_on_speaking(&self, cb: SpeakingCallback) {
        self.player.set_on_speaking(cb);
    }

    /// Access the underlying reloadable TTS engine.
    pub fn tts(&self) -> &Arc<TtsEngine> {
        &self.tts
    }

    /// Access the underlying interruptible speech player.
    pub fn player(&self) -> &SpeechPlayer {
        &self.player
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Condvar, Mutex};

    fn temp_runtime_path(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir()
            .join(format!("finny_runtime_test_{}_{}_{}", std::process::id(), tag, id))
            .join("companion.json")
    }

    #[test]
    fn test_companion_runtime_persists_settings_and_respects_mute() {
        struct MockTts {
            last_persona: Arc<Mutex<Option<VoicePersona>>>,
        }
        impl TtsBackend for MockTts {
            fn synthesize(&self, _text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
                *self.last_persona.lock().unwrap() = Some(persona);
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![1, 2, 3, 4],
                })
            }
        }

        struct NotifySink {
            plays: Arc<AtomicUsize>,
            cvar: Arc<(Mutex<usize>, Condvar)>,
        }
        impl AudioSink for NotifySink {
            fn play(&self, _clip: &AudioClip, _is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
                self.plays.fetch_add(1, Ordering::SeqCst);
                let (lock, cvar) = &*self.cvar;
                *lock.lock().unwrap() += 1;
                cvar.notify_all();
                Ok(())
            }
        }

        let path = temp_runtime_path("settings");
        let last_persona = Arc::new(Mutex::new(None));
        let plays = Arc::new(AtomicUsize::new(0));
        let cvar = Arc::new((Mutex::new(0usize), Condvar::new()));

        let runtime = CompanionRuntime::with_components(
            path.clone(),
            CompanionSettings::default(),
            Arc::new(TtsEngine::with_backend(Arc::new(MockTts {
                last_persona: Arc::clone(&last_persona),
            }))),
            Arc::new(NotifySink {
                plays: Arc::clone(&plays),
                cvar: Arc::clone(&cvar),
            }),
        );

        runtime.set_voice(VoicePersona::MaleWarm).unwrap();
        runtime.set_outfit(OutfitId::Sakura).unwrap();
        runtime.set_effect(EffectId::Sparkle).unwrap();
        runtime.set_roam(false).unwrap();

        let reloaded = CompanionSettings::load(&path);
        assert_eq!(reloaded.voice, VoicePersona::MaleWarm);
        assert_eq!(reloaded.pet_outfit, OutfitId::Sakura);
        assert_eq!(reloaded.pet_effect, EffectId::Sparkle);
        assert!(!reloaded.pet_roam);

        runtime.speak("你好");
        {
            let (lock, cond) = &*cvar;
            let mut guard = lock.lock().unwrap();
            while *guard < 1 {
                guard = cond.wait(guard).unwrap();
            }
        }
        assert_eq!(plays.load(Ordering::SeqCst), 1);
        assert_eq!(*last_persona.lock().unwrap(), Some(VoicePersona::MaleWarm));

        // Muting suppresses subsequent speak calls
        runtime.set_mute(true).unwrap();
        assert!(!runtime.settings().tts_enabled);
        runtime.speak("静音时不应发声");
        std::thread::sleep(std::time::Duration::from_millis(30));
        assert_eq!(plays.load(Ordering::SeqCst), 1);

        let _ = fs::remove_dir_all(path.parent().unwrap());
    }
}
