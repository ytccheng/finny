//! Interruptible background speech player with generation-based barge-in cancellation
//! and Win32 `waveOut` chunked playback.

use crate::persona::VoicePersona;
use crate::tts::{AudioClip, TtsBackend};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};

/// Callback signature notified whenever speech starts (`true, text`) or stops (`false, ""`).
pub type SpeakingCallback = Arc<dyn Fn(bool, &str) + Send + Sync>;

/// Speaking state event emitted for UI animation (mouth/bubble).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeakEvent {
    pub speaking: bool,
    pub text: String,
}

/// Output sink for decoded PCM audio clips.
pub trait AudioSink: Send + Sync {
    fn play(&self, clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String>;
}

/// Platform default audio sink (`waveOut` on Windows, no-op stub on non-Windows).
pub fn default_audio_sink() -> Arc<dyn AudioSink> {
    #[cfg(windows)]
    {
        Arc::new(WinWaveOutSink)
    }
    #[cfg(not(windows))]
    {
        Arc::new(NullAudioSink)
    }
}

/// No-op audio sink for non-Windows hosts and headless tests.
#[cfg(not(windows))]
#[derive(Debug, Default)]
pub struct NullAudioSink;

#[cfg(not(windows))]
impl AudioSink for NullAudioSink {
    fn play(&self, clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        if clip.is_empty() || is_cancelled() {
            return Ok(());
        }
        Ok(())
    }
}

/// Win32 `waveOut` interruptible PCM sink.
///
/// Streams audio in ~40ms chunks using double buffering and checks `is_cancelled()` every 5ms,
/// calling `waveOutReset` immediately on barge-in so playback stops within <50ms with all
/// headers unprepared and handles closed.
#[cfg(windows)]
#[derive(Debug, Default)]
pub struct WinWaveOutSink;

#[cfg(windows)]
impl AudioSink for WinWaveOutSink {
    fn play(&self, clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        use std::mem::size_of;
        use std::ptr::{self, addr_of, addr_of_mut};
        use std::time::Duration;
        use windows_sys::Win32::Media::Audio::{
            waveOutClose, waveOutOpen, waveOutPrepareHeader, waveOutReset, waveOutUnprepareHeader,
            waveOutWrite, CALLBACK_NULL, HWAVEOUT, WAVEFORMATEX, WAVEHDR, WAVE_FORMAT_PCM,
            WAVE_MAPPER, WHDR_DONE,
        };
        use windows_sys::Win32::Media::MMSYSERR_NOERROR;

        if clip.is_empty() || is_cancelled() {
            return Ok(());
        }
        if clip.sample_rate == 0 || clip.channels == 0 {
            return Err("invalid AudioClip format for waveOut".into());
        }

        struct WaveOutHandle(HWAVEOUT);
        impl Drop for WaveOutHandle {
            fn drop(&mut self) {
                if !self.0.is_null() {
                    // SAFETY: `self.0` is a valid open HWAVEOUT handle owned exclusively by this guard.
                    unsafe {
                        let _ = waveOutReset(self.0);
                        let _ = waveOutClose(self.0);
                    }
                }
            }
        }

        struct ActiveSlot {
            _pcm_bytes: Vec<u8>,
            hdr: Box<WAVEHDR>,
            prepared: bool,
        }

        let block_align = clip.channels.saturating_mul(2);
        let avg_bytes_per_sec = clip.sample_rate.saturating_mul(u32::from(block_align));
        let fmt = WAVEFORMATEX {
            wFormatTag: WAVE_FORMAT_PCM as u16,
            nChannels: clip.channels,
            nSamplesPerSec: clip.sample_rate,
            nAvgBytesPerSec: avg_bytes_per_sec,
            nBlockAlign: block_align,
            wBitsPerSample: 16,
            cbSize: 0,
        };

        let mut raw_handle: HWAVEOUT = ptr::null_mut();
        // SAFETY: Passing valid pointers to stack `raw_handle` and `fmt` with `CALLBACK_NULL`.
        let open_res = unsafe {
            waveOutOpen(
                addr_of_mut!(raw_handle),
                WAVE_MAPPER,
                addr_of!(fmt),
                0,
                0,
                CALLBACK_NULL,
            )
        };
        if open_res != MMSYSERR_NOERROR || raw_handle.is_null() {
            return Err(format!("waveOutOpen failed with code {open_res}"));
        }
        let handle = WaveOutHandle(raw_handle);

        let chunk_samples = ((clip.sample_rate as usize)
            .saturating_mul(usize::from(clip.channels))
            .saturating_mul(40)
            / 1000)
            .max(usize::from(clip.channels));

        let mut slots: [Option<ActiveSlot>; 2] = [None, None];
        let mut slot_idx = 0usize;
        let mut cancelled = false;

        let cleanup_slots = |slots: &mut [Option<ActiveSlot>; 2], hwo: HWAVEOUT, do_reset: bool| {
            if do_reset {
                // SAFETY: `hwo` is valid; resetting marks all queued buffers WHDR_DONE immediately.
                unsafe {
                    let _ = waveOutReset(hwo);
                }
            }
            for slot in slots.iter_mut() {
                if let Some(mut active) = slot.take() {
                    if active.prepared {
                        // SAFETY: Header was prepared on `hwo` and either finished or was reset above.
                        unsafe {
                            let _ = waveOutUnprepareHeader(
                                hwo,
                                active.hdr.as_mut(),
                                size_of::<WAVEHDR>() as u32,
                            );
                        }
                        active.prepared = false;
                    }
                }
            }
        };

        let wait_slot = |slot: &mut Option<ActiveSlot>, hwo: HWAVEOUT| -> bool {
            let Some(active) = slot.as_mut() else {
                return false;
            };
            loop {
                // SAFETY: Win32 audio driver updates `dwFlags` asynchronously; volatile read avoids caching.
                let flags = unsafe { ptr::read_volatile(addr_of!(active.hdr.dwFlags)) };
                if (flags & WHDR_DONE) != 0 {
                    break;
                }
                if is_cancelled() {
                    return true;
                }
                thread::sleep(Duration::from_millis(5));
            }
            if active.prepared {
                // SAFETY: Header is done and prepared on `hwo`.
                unsafe {
                    let _ = waveOutUnprepareHeader(
                        hwo,
                        active.hdr.as_mut(),
                        size_of::<WAVEHDR>() as u32,
                    );
                }
                active.prepared = false;
            }
            *slot = None;
            false
        };

        for chunk in clip.pcm_i16.chunks(chunk_samples) {
            if is_cancelled() {
                cancelled = true;
                break;
            }
            if wait_slot(&mut slots[slot_idx], handle.0) {
                cancelled = true;
                break;
            }

            let mut pcm_bytes = Vec::with_capacity(chunk.len() * 2);
            for &sample in chunk {
                pcm_bytes.extend_from_slice(&sample.to_le_bytes());
            }
            let buf_len = match u32::try_from(pcm_bytes.len()) {
                Ok(n) => n,
                Err(_) => {
                    cleanup_slots(&mut slots, handle.0, true);
                    return Err("audio chunk exceeds u32 length".into());
                }
            };

            let mut hdr = Box::new(WAVEHDR {
                lpData: pcm_bytes.as_mut_ptr(),
                dwBufferLength: buf_len,
                dwBytesRecorded: 0,
                dwUser: 0,
                dwFlags: 0,
                dwLoops: 0,
                lpNext: ptr::null_mut(),
                reserved: 0,
            });

            // SAFETY: `hdr` and `pcm_bytes` stay heap-pinned inside `ActiveSlot` until unprepared.
            let prep = unsafe {
                waveOutPrepareHeader(handle.0, hdr.as_mut(), size_of::<WAVEHDR>() as u32)
            };
            if prep != MMSYSERR_NOERROR {
                cleanup_slots(&mut slots, handle.0, true);
                return Err(format!("waveOutPrepareHeader failed with code {prep}"));
            }

            // SAFETY: `hdr` was successfully prepared above.
            let written = unsafe {
                waveOutWrite(handle.0, hdr.as_mut(), size_of::<WAVEHDR>() as u32)
            };
            if written != MMSYSERR_NOERROR {
                unsafe {
                    let _ = waveOutUnprepareHeader(
                        handle.0,
                        hdr.as_mut(),
                        size_of::<WAVEHDR>() as u32,
                    );
                }
                cleanup_slots(&mut slots, handle.0, true);
                return Err(format!("waveOutWrite failed with code {written}"));
            }

            slots[slot_idx] = Some(ActiveSlot {
                _pcm_bytes: pcm_bytes,
                hdr,
                prepared: true,
            });
            slot_idx = 1 - slot_idx;
        }

        if cancelled {
            cleanup_slots(&mut slots, handle.0, true);
            return Ok(());
        }

        // Drain any remaining in-flight buffers while still polling for barge-in cancellation.
        for idx in [slot_idx, 1 - slot_idx] {
            if wait_slot(&mut slots[idx], handle.0) {
                cleanup_slots(&mut slots, handle.0, true);
                return Ok(());
            }
        }

        Ok(())
    }
}

struct SpeakRequest {
    gen: u64,
    text: String,
    persona: VoicePersona,
}

#[derive(Default)]
struct QueueState {
    pending: Option<SpeakRequest>,
    shutdown: bool,
}

struct SharedQueue {
    state: Mutex<QueueState>,
    cvar: Condvar,
}

/// Single-worker interruptible speech player with atomic generation-based barge-in.
pub struct SpeechPlayer {
    gen: Arc<AtomicU64>,
    queue: Arc<SharedQueue>,
    on_speaking: Arc<RwLock<Option<SpeakingCallback>>>,
    speaking_state: Arc<Mutex<bool>>,
    worker: Option<JoinHandle<()>>,
}

impl SpeechPlayer {
    /// Create a player with no initial `on_speaking` callback.
    pub fn new(tts: Arc<dyn TtsBackend>, sink: Arc<dyn AudioSink>) -> Self {
        Self::spawn(tts, sink, None)
    }

    /// Create a player with an `on_speaking` callback for pet animation / captions.
    pub fn with_on_speaking(
        tts: Arc<dyn TtsBackend>,
        sink: Arc<dyn AudioSink>,
        on_speaking: SpeakingCallback,
    ) -> Self {
        Self::spawn(tts, sink, Some(on_speaking))
    }

    fn spawn(
        tts: Arc<dyn TtsBackend>,
        sink: Arc<dyn AudioSink>,
        initial_cb: Option<SpeakingCallback>,
    ) -> Self {
        let gen = Arc::new(AtomicU64::new(0));
        let queue = Arc::new(SharedQueue {
            state: Mutex::new(QueueState::default()),
            cvar: Condvar::new(),
        });
        let on_speaking = Arc::new(RwLock::new(initial_cb));
        let speaking_state = Arc::new(Mutex::new(false));

        let w_gen = Arc::clone(&gen);
        let w_queue = Arc::clone(&queue);
        let w_cb = Arc::clone(&on_speaking);
        let w_speaking = Arc::clone(&speaking_state);

        let worker = thread::Builder::new()
            .name("finny-speech-player".into())
            .spawn(move || {
                worker_loop(tts, sink, w_gen, w_queue, w_cb, w_speaking);
            })
            .expect("failed to spawn finny-speech-player worker thread");

        Self {
            gen,
            queue,
            on_speaking,
            speaking_state,
            worker: Some(worker),
        }
    }

    /// Replace the `on_speaking` callback at runtime.
    pub fn set_on_speaking(&self, cb: SpeakingCallback) {
        *self.on_speaking.write().unwrap_or_else(|e| e.into_inner()) = Some(cb);
    }

    /// Clear any registered `on_speaking` callback.
    pub fn clear_on_speaking(&self) {
        *self.on_speaking.write().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Enqueue speech, superseding any active synthesis or playback.
    pub fn speak(&self, text: impl Into<String>, persona: VoicePersona) {
        let text = text.into();
        if text.trim().is_empty() {
            return;
        }
        let ticket = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        {
            let mut is_speaking = self.speaking_state.lock().unwrap_or_else(|e| e.into_inner());
            if *is_speaking {
                *is_speaking = false;
                emit_speaking_locked(&self.on_speaking, false, "");
            }
        }
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        if state.pending.as_ref().is_none_or(|p| ticket > p.gen) {
            state.pending = Some(SpeakRequest { gen: ticket, text, persona });
            self.queue.cvar.notify_all();
        }
    }

    /// Immediately cancel active synthesis/playback and emit `speaking(false, "")`.
    pub fn cancel(&self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        {
            let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = None;
            self.queue.cvar.notify_all();
        }
        let mut is_speaking = self.speaking_state.lock().unwrap_or_else(|e| e.into_inner());
        *is_speaking = false;
        emit_speaking_locked(&self.on_speaking, false, "");
    }

    /// Current generation counter (useful for diagnostics and tests).
    pub fn generation(&self) -> u64 {
        self.gen.load(Ordering::SeqCst)
    }
}

impl Drop for SpeechPlayer {
    fn drop(&mut self) {
        self.gen.fetch_add(1, Ordering::SeqCst);
        {
            let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            state.pending = None;
            state.shutdown = true;
            self.queue.cvar.notify_all();
        }
        if let Some(handle) = self.worker.take() {
            if thread::current().id() != handle.thread().id() {
                let _ = handle.join();
            }
        }
    }
}

fn emit_speaking_locked(
    slot: &RwLock<Option<SpeakingCallback>>,
    speaking: bool,
    text: &str,
) {
    let cb = slot.read().unwrap_or_else(|e| e.into_inner()).clone();
    if let Some(cb) = cb {
        cb(speaking, text);
    }
}

fn worker_loop(
    tts: Arc<dyn TtsBackend>,
    sink: Arc<dyn AudioSink>,
    gen: Arc<AtomicU64>,
    queue: Arc<SharedQueue>,
    on_speaking: Arc<RwLock<Option<SpeakingCallback>>>,
    speaking_state: Arc<Mutex<bool>>,
) {
    loop {
        let req = {
            let mut state = queue.state.lock().unwrap_or_else(|e| e.into_inner());
            while state.pending.is_none() && !state.shutdown {
                state = queue.cvar.wait(state).unwrap_or_else(|e| e.into_inner());
            }
            if state.shutdown {
                break;
            }
            state.pending.take()
        };

        let Some(req) = req else {
            continue;
        };

        if gen.load(Ordering::SeqCst) != req.gen {
            continue;
        }

        let clip = match tts.synthesize(&req.text, req.persona) {
            Ok(clip) if !clip.is_empty() => clip,
            _ => continue,
        };

        // Atomically check generation and emit speaking=true under `speaking_state` so
        // `cancel()` can never be overwritten by a stale `speaking(true)` event.
        {
            let mut is_speaking = speaking_state.lock().unwrap_or_else(|e| e.into_inner());
            if gen.load(Ordering::SeqCst) != req.gen {
                continue;
            }
            *is_speaking = true;
            emit_speaking_locked(&on_speaking, true, &req.text);
        }

        let req_gen = req.gen;
        let is_cancelled = || gen.load(Ordering::SeqCst) != req_gen;
        let _ = sink.play(&clip, &is_cancelled);

        {
            let mut is_speaking = speaking_state.lock().unwrap_or_else(|e| e.into_inner());
            if gen.load(Ordering::SeqCst) == req_gen && *is_speaking {
                *is_speaking = false;
                emit_speaking_locked(&on_speaking, false, "");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    use std::time::{Duration, Instant};

    #[test]
    fn test_barge_in_cancels_stale_synthesis_and_clears_speaking() {
        let synth_started = Arc::new((Mutex::new(false), Condvar::new()));
        let allow_synth_finish = Arc::new((Mutex::new(false), Condvar::new()));

        struct SlowTts {
            started: Arc<(Mutex<bool>, Condvar)>,
            release: Arc<(Mutex<bool>, Condvar)>,
        }

        impl TtsBackend for SlowTts {
            fn synthesize(&self, _text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                {
                    let (lock, cvar) = &*self.started;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                {
                    let (lock, cvar) = &*self.release;
                    let mut guard = lock.lock().unwrap();
                    while !*guard {
                        guard = cvar.wait(guard).unwrap();
                    }
                }
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![1, 2, 3, 4],
                })
            }
        }

        struct CountingSink {
            plays: Arc<AtomicUsize>,
        }

        impl AudioSink for CountingSink {
            fn play(&self, _clip: &AudioClip, _is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
                self.plays.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }
        }

        let plays = Arc::new(AtomicUsize::new(0));
        let events: Arc<Mutex<Vec<SpeakEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let last_speaking = Arc::new(AtomicBool::new(false));

        let events_cb = Arc::clone(&events);
        let last_cb = Arc::clone(&last_speaking);
        let player = SpeechPlayer::with_on_speaking(
            Arc::new(SlowTts {
                started: Arc::clone(&synth_started),
                release: Arc::clone(&allow_synth_finish),
            }),
            Arc::new(CountingSink { plays: Arc::clone(&plays) }),
            Arc::new(move |speaking, text| {
                last_cb.store(speaking, Ordering::SeqCst);
                events_cb.lock().unwrap().push(SpeakEvent {
                    speaking,
                    text: text.to_string(),
                });
            }),
        );

        // Start gen 1 slow synthesis
        player.speak("第一句话", VoicePersona::FemaleCute);

        // Wait until worker enters slow synthesis
        {
            let (lock, cvar) = &*synth_started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }

        // Barge-in cancel before synthesis completes
        player.cancel();

        // Allow gen 1 synthesis to complete now
        {
            let (lock, cvar) = &*allow_synth_finish;
            *lock.lock().unwrap() = true;
            cvar.notify_all();
        }

        // Give worker time to observe stale gen 1 completion
        thread::sleep(Duration::from_millis(60));

        assert_eq!(
            plays.load(Ordering::SeqCst),
            0,
            "stale gen 1 clip must never reach the audio sink"
        );
        assert!(
            !last_speaking.load(Ordering::SeqCst),
            "final speaking state must be false"
        );
        let recorded = events.lock().unwrap();
        assert!(
            recorded.iter().all(|e| !e.speaking),
            "gen 1 must never emit speaking=true after cancel: {recorded:?}"
        );
        assert_eq!(
            recorded.last(),
            Some(&SpeakEvent { speaking: false, text: String::new() })
        );
    }

    #[test]
    fn test_barge_in_aborts_active_playback_and_plays_latest() {
        struct FastTts;
        impl TtsBackend for FastTts {
            fn synthesize(&self, text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                let marker = text.len() as i16;
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![marker; 16],
                })
            }
        }

        struct InterruptibleMockSink {
            first_started: Arc<(Mutex<bool>, Condvar)>,
            first_aborted: Arc<AtomicBool>,
            completed_markers: Arc<Mutex<Vec<i16>>>,
            done_cvar: Arc<(Mutex<usize>, Condvar)>,
        }

        impl AudioSink for InterruptibleMockSink {
            fn play(&self, clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
                let marker = clip.pcm_i16[0];
                if marker == 5 {
                    {
                        let (lock, cvar) = &*self.first_started;
                        *lock.lock().unwrap() = true;
                        cvar.notify_all();
                    }
                    let start = Instant::now();
                    while start.elapsed() < Duration::from_secs(2) {
                        if is_cancelled() {
                            self.first_aborted.store(true, Ordering::SeqCst);
                            return Ok(());
                        }
                        thread::sleep(Duration::from_millis(5));
                    }
                }
                self.completed_markers.lock().unwrap().push(marker);
                let (lock, cvar) = &*self.done_cvar;
                *lock.lock().unwrap() += 1;
                cvar.notify_all();
                Ok(())
            }
        }

        let first_started = Arc::new((Mutex::new(false), Condvar::new()));
        let first_aborted = Arc::new(AtomicBool::new(false));
        let completed_markers = Arc::new(Mutex::new(Vec::new()));
        let done_cvar = Arc::new((Mutex::new(0usize), Condvar::new()));

        let player = SpeechPlayer::new(
            Arc::new(FastTts),
            Arc::new(InterruptibleMockSink {
                first_started: Arc::clone(&first_started),
                first_aborted: Arc::clone(&first_aborted),
                completed_markers: Arc::clone(&completed_markers),
                done_cvar: Arc::clone(&done_cvar),
            }),
        );

        player.speak("first", VoicePersona::FemaleCute); // len == 5
        {
            let (lock, cvar) = &*first_started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }

        let t0 = Instant::now();
        player.speak("second_msg", VoicePersona::MaleWarm); // len == 10

        {
            let (lock, cvar) = &*done_cvar;
            let mut guard = lock.lock().unwrap();
            while *guard < 1 {
                guard = cvar.wait(guard).unwrap();
            }
        }

        assert!(t0.elapsed() < Duration::from_millis(200), "barge-in took too long");
        assert!(first_aborted.load(Ordering::SeqCst), "active playback should abort on barge-in");
        assert_eq!(*completed_markers.lock().unwrap(), vec![10]);
    }

    #[test]
    fn test_barge_in_failed_replacement_clears_speaking() {
        struct FailSecondTts;
        impl TtsBackend for FailSecondTts {
            fn synthesize(&self, text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                if text == "fail" {
                    return Err("network offline".into());
                }
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![1; 16],
                })
            }
        }

        struct BlockingSink {
            started: Arc<(Mutex<bool>, Condvar)>,
        }
        impl AudioSink for BlockingSink {
            fn play(&self, _clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
                {
                    let (lock, cvar) = &*self.started;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                let start = Instant::now();
                while start.elapsed() < Duration::from_secs(2) && !is_cancelled() {
                    thread::sleep(Duration::from_millis(5));
                }
                Ok(())
            }
        }

        let started = Arc::new((Mutex::new(false), Condvar::new()));
        let last_speaking = Arc::new(AtomicBool::new(false));
        let last_cb = Arc::clone(&last_speaking);
        let player = SpeechPlayer::with_on_speaking(
            Arc::new(FailSecondTts),
            Arc::new(BlockingSink { started: Arc::clone(&started) }),
            Arc::new(move |speaking, _text| {
                last_cb.store(speaking, Ordering::SeqCst);
            }),
        );

        player.speak("playing", VoicePersona::FemaleCute);
        {
            let (lock, cvar) = &*started;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }
        assert!(last_speaking.load(Ordering::SeqCst));

        // Barge-in with a phrase whose synthesis fails must still leave speaking == false.
        player.speak("fail", VoicePersona::FemaleCute);
        thread::sleep(Duration::from_millis(60));
        assert!(!last_speaking.load(Ordering::SeqCst));
    }
}
