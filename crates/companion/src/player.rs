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

/// Compute a ~40ms chunk length in samples, always aligned to full multi-channel frames.
#[cfg(any(windows, test))]
fn waveout_chunk_samples(sample_rate: u32, channels: u16) -> usize {
    let frames = ((sample_rate as usize).saturating_mul(40) / 1000).max(1);
    frames.saturating_mul(usize::from(channels.max(1)))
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

        struct ActiveSlot {
            // Raw allocations exclusively owned by `ActiveSlot`; reclaimed via `Box::from_raw`
            // ONLY after `waveOutUnprepareHeader` completes so winmm never sees a dangling
            // pointer and Rust never forms an aliasing `&WAVEHDR` while the OS driver writes it.
            hdr: *mut WAVEHDR,
            pcm_buf: *mut [u8],
            prepared: bool,
        }

        impl ActiveSlot {
            unsafe fn free_unprepared(self) {
                // SAFETY: Caller guarantees `winmm` is no longer referencing `hdr` or `pcm_buf`
                // (header was never prepared, or `waveOutUnprepareHeader` has already completed).
                unsafe {
                    drop(Box::from_raw(self.hdr));
                    drop(Box::from_raw(self.pcm_buf));
                }
            }
        }

        /// Single RAII session owning both the `HWAVEOUT` handle and all in-flight slots.
        /// Guarantees drop order: `waveOutReset` -> `waveOutUnprepareHeader` -> free buffers -> `waveOutClose`,
        /// even on early return or panic unwind.
        struct WaveOutSession {
            handle: HWAVEOUT,
            slots: [Option<ActiveSlot>; 2],
        }

        impl WaveOutSession {
            fn open(fmt: &WAVEFORMATEX) -> Result<Self, String> {
                let mut raw_handle: HWAVEOUT = ptr::null_mut();
                // SAFETY: Passing valid pointers to stack `raw_handle` and `fmt` with `CALLBACK_NULL`.
                let open_res = unsafe {
                    waveOutOpen(
                        addr_of_mut!(raw_handle),
                        WAVE_MAPPER,
                        addr_of!(*fmt),
                        0,
                        0,
                        CALLBACK_NULL,
                    )
                };
                if open_res != MMSYSERR_NOERROR || raw_handle.is_null() {
                    return Err(format!("waveOutOpen failed with code {open_res}"));
                }
                Ok(Self { handle: raw_handle, slots: [None, None] })
            }

            fn reset_and_unprepare(&mut self) {
                if !self.handle.is_null() {
                    // SAFETY: `self.handle` is a valid open HWAVEOUT; reset marks all queued
                    // buffers WHDR_DONE and halts OS driver access to headers and PCM memory.
                    unsafe {
                        let _ = waveOutReset(self.handle);
                    }
                }
                for slot in &mut self.slots {
                    if let Some(mut active) = slot.take() {
                        if active.prepared && !self.handle.is_null() {
                            // SAFETY: Header was prepared on `self.handle` and reset above.
                            unsafe {
                                let _ = waveOutUnprepareHeader(
                                    self.handle,
                                    active.hdr,
                                    size_of::<WAVEHDR>() as u32,
                                );
                            }
                            active.prepared = false;
                        }
                        // SAFETY: Header is unprepared and driver access has ceased.
                        unsafe {
                            active.free_unprepared();
                        }
                    }
                }
            }

            fn wait_slot(&mut self, idx: usize, is_cancelled: &dyn Fn() -> bool) -> bool {
                let Some(hdr_ptr) = self.slots[idx].as_ref().map(|s| s.hdr) else {
                    return false;
                };
                loop {
                    // SAFETY: `hdr_ptr` points to a live heap `WAVEHDR` owned by `self.slots[idx]`;
                    // reading `dwFlags` through raw pointer + `read_volatile` avoids creating an
                    // aliasing `&WAVEHDR` while the Windows audio driver mutates `dwFlags`.
                    let flags = unsafe { ptr::read_volatile(addr_of!((*hdr_ptr).dwFlags)) };
                    if (flags & WHDR_DONE) != 0 {
                        break;
                    }
                    if is_cancelled() {
                        return true;
                    }
                    thread::sleep(Duration::from_millis(5));
                }
                if let Some(mut active) = self.slots[idx].take() {
                    if active.prepared {
                        // SAFETY: `WHDR_DONE` was observed and header was prepared on `self.handle`.
                        unsafe {
                            let _ = waveOutUnprepareHeader(
                                self.handle,
                                active.hdr,
                                size_of::<WAVEHDR>() as u32,
                            );
                        }
                        active.prepared = false;
                    }
                    // SAFETY: Header has been unprepared; no driver references remain.
                    unsafe {
                        active.free_unprepared();
                    }
                }
                false
            }

            fn submit_slot(&mut self, idx: usize, pcm_bytes: Vec<u8>) -> Result<(), String> {
                let buf_len = match u32::try_from(pcm_bytes.len()) {
                    Ok(n) => n,
                    Err(_) => {
                        self.reset_and_unprepare();
                        return Err("audio chunk exceeds u32 length".into());
                    }
                };

                let pcm_buf = Box::into_raw(pcm_bytes.into_boxed_slice());
                let hdr = Box::into_raw(Box::new(WAVEHDR {
                    lpData: pcm_buf as *mut u8,
                    dwBufferLength: buf_len,
                    dwBytesRecorded: 0,
                    dwUser: 0,
                    dwFlags: 0,
                    dwLoops: 0,
                    lpNext: ptr::null_mut(),
                    reserved: 0,
                }));

                // Register slot immediately so any error or unwind frees allocations safely.
                self.slots[idx] = Some(ActiveSlot { hdr, pcm_buf, prepared: false });

                // SAFETY: `hdr` and `pcm_buf` are heap-allocated raw pointers owned by `self.slots[idx]`.
                let prep = unsafe {
                    waveOutPrepareHeader(self.handle, hdr, size_of::<WAVEHDR>() as u32)
                };
                if prep != MMSYSERR_NOERROR {
                    self.reset_and_unprepare();
                    return Err(format!("waveOutPrepareHeader failed with code {prep}"));
                }
                if let Some(slot) = self.slots[idx].as_mut() {
                    slot.prepared = true;
                }

                // SAFETY: `hdr` was successfully prepared above.
                let written =
                    unsafe { waveOutWrite(self.handle, hdr, size_of::<WAVEHDR>() as u32) };
                if written != MMSYSERR_NOERROR {
                    self.reset_and_unprepare();
                    return Err(format!("waveOutWrite failed with code {written}"));
                }
                Ok(())
            }
        }

        impl Drop for WaveOutSession {
            fn drop(&mut self) {
                self.reset_and_unprepare();
                if !self.handle.is_null() {
                    // SAFETY: All prepared headers have been reset, unprepared, and freed above.
                    unsafe {
                        let _ = waveOutClose(self.handle);
                    }
                    self.handle = ptr::null_mut();
                }
            }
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

        let mut session = WaveOutSession::open(&fmt)?;
        let chunk_samples = waveout_chunk_samples(clip.sample_rate, clip.channels);
        let mut slot_idx = 0usize;
        let mut cancelled = false;

        for chunk in clip.pcm_i16.chunks(chunk_samples) {
            if is_cancelled() {
                cancelled = true;
                break;
            }
            if session.wait_slot(slot_idx, is_cancelled) {
                cancelled = true;
                break;
            }

            let mut pcm_bytes = Vec::with_capacity(chunk.len() * 2);
            for &sample in chunk {
                pcm_bytes.extend_from_slice(&sample.to_le_bytes());
            }
            session.submit_slot(slot_idx, pcm_bytes)?;
            slot_idx = 1 - slot_idx;
        }

        if cancelled {
            session.reset_and_unprepare();
            return Ok(());
        }

        // Drain any remaining in-flight buffers while still polling for barge-in cancellation.
        for idx in [slot_idx, 1 - slot_idx] {
            if session.wait_slot(idx, is_cancelled) {
                session.reset_and_unprepare();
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

struct EchoMemory {
    speaking: bool,
    last_text: String,
    last_ended: Option<std::time::Instant>,
}

/// Normalize text to lowercase alphanumeric / CJK characters for echo similarity checks.
fn normalize_echo_chars(text: &str) -> Vec<char> {
    text.chars()
        .filter(|c| c.is_alphanumeric() || ('\u{4E00}'..='\u{9FFF}').contains(c))
        .flat_map(|c| c.to_lowercase())
        .collect()
}

/// Returns true if `heard` strongly overlaps with Finny's own recent TTS output.
pub fn text_resembles_spoken(heard: &str, spoken: &str) -> bool {
    let h = normalize_echo_chars(heard);
    let s = normalize_echo_chars(spoken);
    if h.len() < 2 || s.is_empty() {
        return false;
    }
    let h_str: String = h.iter().collect();
    let s_str: String = s.iter().collect();
    if s_str.contains(&h_str) {
        return true;
    }
    let matched = h.iter().filter(|ch| s.contains(ch)).count();
    matched * 100 >= h.len() * 75
}

/// Single-worker interruptible speech player with atomic generation-based barge-in.
pub struct SpeechPlayer {
    gen: Arc<AtomicU64>,
    queue: Arc<SharedQueue>,
    on_speaking: Arc<RwLock<Option<SpeakingCallback>>>,
    speaking_state: Arc<Mutex<bool>>,
    echo: Arc<Mutex<EchoMemory>>,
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
        let echo = Arc::new(Mutex::new(EchoMemory {
            speaking: false,
            last_text: String::new(),
            last_ended: None,
        }));

        let w_gen = Arc::clone(&gen);
        let w_queue = Arc::clone(&queue);
        let w_cb = Arc::clone(&on_speaking);
        let w_speaking = Arc::clone(&speaking_state);
        let w_echo = Arc::clone(&echo);

        let worker = thread::Builder::new()
            .name("finny-speech-player".into())
            .spawn(move || {
                worker_loop(tts, sink, w_gen, w_queue, w_cb, w_speaking, w_echo);
            })
            .expect("failed to spawn finny-speech-player worker thread");

        Self {
            gen,
            queue,
            on_speaking,
            speaking_state,
            echo,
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
        self.speak_with_ticket(ticket, text, persona);
    }

    fn speak_with_ticket(&self, ticket: u64, text: String, persona: VoicePersona) {
        {
            let mut is_speaking = self.speaking_state.lock().unwrap_or_else(|e| e.into_inner());
            if self.gen.load(Ordering::SeqCst) == ticket && *is_speaking {
                *is_speaking = false;
                let mut em = self.echo.lock().unwrap_or_else(|e| e.into_inner());
                em.speaking = false;
                em.last_ended = Some(std::time::Instant::now());
                drop(em);
                emit_speaking_locked(&self.on_speaking, false, "");
            }
        }
        let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
        if state.shutdown {
            return;
        }
        if self.gen.load(Ordering::SeqCst) == ticket
            && state.pending.as_ref().is_none_or(|p| ticket > p.gen)
        {
            state.pending = Some(SpeakRequest { gen: ticket, text, persona });
            self.queue.cvar.notify_all();
        }
    }

    /// Immediately cancel active synthesis/playback and emit `speaking(false, "")`.
    pub fn cancel(&self) {
        let cancel_gen = self.gen.fetch_add(1, Ordering::SeqCst) + 1;
        self.cancel_with_gen(cancel_gen);
    }

    fn cancel_with_gen(&self, cancel_gen: u64) {
        {
            let mut state = self.queue.state.lock().unwrap_or_else(|e| e.into_inner());
            if state.pending.as_ref().is_some_and(|p| p.gen < cancel_gen) {
                state.pending = None;
                self.queue.cvar.notify_all();
            }
        }
        let mut is_speaking = self.speaking_state.lock().unwrap_or_else(|e| e.into_inner());
        if self.gen.load(Ordering::SeqCst) == cancel_gen {
            if *is_speaking {
                let mut em = self.echo.lock().unwrap_or_else(|e| e.into_inner());
                em.speaking = false;
                em.last_ended = Some(std::time::Instant::now());
            }
            *is_speaking = false;
            emit_speaking_locked(&self.on_speaking, false, "");
        }
    }

    /// Returns true if `heard` looks like speaker echo of Finny's own current or just-finished TTS.
    pub fn is_likely_self_echo(&self, heard: &str, tail_ms: u64) -> bool {
        let em = self.echo.lock().unwrap_or_else(|e| e.into_inner());
        if em.last_text.is_empty() {
            return false;
        }
        let in_window = em.speaking
            || em
                .last_ended
                .is_some_and(|t| t.elapsed() <= std::time::Duration::from_millis(tail_ms));
        if !in_window {
            return false;
        }
        text_resembles_spoken(heard, &em.last_text)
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
    echo: Arc<Mutex<EchoMemory>>,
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
            {
                let mut em = echo.lock().unwrap_or_else(|e| e.into_inner());
                em.speaking = true;
                em.last_text = req.text.clone();
                em.last_ended = None;
            }
            emit_speaking_locked(&on_speaking, true, &req.text);
        }

        let req_gen = req.gen;
        let is_cancelled = || gen.load(Ordering::SeqCst) != req_gen;
        let _ = sink.play(&clip, &is_cancelled);

        {
            let mut is_speaking = speaking_state.lock().unwrap_or_else(|e| e.into_inner());
            if gen.load(Ordering::SeqCst) == req_gen && *is_speaking {
                *is_speaking = false;
                {
                    let mut em = echo.lock().unwrap_or_else(|e| e.into_inner());
                    em.speaking = false;
                    em.last_ended = Some(std::time::Instant::now());
                }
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

    #[test]
    fn test_waveout_chunk_samples_always_frame_aligned() {
        for (rate, channels) in [
            (24_000, 1),
            (24_000, 2),
            (11_025, 2),
            (44_100, 2),
            (48_000, 6),
            (8_000, 3),
            (10, 2),
        ] {
            let samples = waveout_chunk_samples(rate, channels);
            assert!(samples >= usize::from(channels));
            assert_eq!(
                samples % usize::from(channels),
                0,
                "chunk_samples={samples} not aligned to channels={channels} at rate={rate}"
            );
        }
    }

    #[test]
    fn test_stale_cancel_does_not_wipe_newer_speak_or_clear_speaking() {
        struct GateTts {
            block_first: Arc<(Mutex<bool>, Condvar)>,
            first_entered: Arc<(Mutex<bool>, Condvar)>,
        }
        impl TtsBackend for GateTts {
            fn synthesize(&self, text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                if text == "blocker" {
                    {
                        let (lock, cvar) = &*self.first_entered;
                        *lock.lock().unwrap() = true;
                        cvar.notify_all();
                    }
                    let (lock, cvar) = &*self.block_first;
                    let mut guard = lock.lock().unwrap();
                    while *guard {
                        guard = cvar.wait(guard).unwrap();
                    }
                }
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![text.len() as i16; 16],
                })
            }
        }

        struct HoldPlaySink {
            playing_newer: Arc<(Mutex<bool>, Condvar)>,
            hold_newer: Arc<(Mutex<bool>, Condvar)>,
            played_markers: Arc<Mutex<Vec<i16>>>,
            done: Arc<(Mutex<bool>, Condvar)>,
        }
        impl AudioSink for HoldPlaySink {
            fn play(&self, clip: &AudioClip, is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
                let marker = clip.pcm_i16[0];
                if marker == 9 {
                    // "newer_msg"
                    {
                        let (lock, cvar) = &*self.playing_newer;
                        *lock.lock().unwrap() = true;
                        cvar.notify_all();
                    }
                    let (lock, cvar) = &*self.hold_newer;
                    let mut guard = lock.lock().unwrap();
                    while *guard && !is_cancelled() {
                        let (g, _) = cvar.wait_timeout(guard, Duration::from_millis(5)).unwrap();
                        guard = g;
                    }
                    if !is_cancelled() {
                        self.played_markers.lock().unwrap().push(marker);
                    }
                    let (lock, cvar) = &*self.done;
                    *lock.lock().unwrap() = true;
                    cvar.notify_all();
                }
                Ok(())
            }
        }

        let block_first = Arc::new((Mutex::new(true), Condvar::new()));
        let first_entered = Arc::new((Mutex::new(false), Condvar::new()));
        let playing_newer = Arc::new((Mutex::new(false), Condvar::new()));
        let hold_newer = Arc::new((Mutex::new(true), Condvar::new()));
        let played_markers = Arc::new(Mutex::new(Vec::new()));
        let done = Arc::new((Mutex::new(false), Condvar::new()));
        let events: Arc<Mutex<Vec<SpeakEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let last_speaking = Arc::new(AtomicBool::new(false));

        let events_cb = Arc::clone(&events);
        let last_cb = Arc::clone(&last_speaking);
        let player = SpeechPlayer::with_on_speaking(
            Arc::new(GateTts {
                block_first: Arc::clone(&block_first),
                first_entered: Arc::clone(&first_entered),
            }),
            Arc::new(HoldPlaySink {
                playing_newer: Arc::clone(&playing_newer),
                hold_newer: Arc::clone(&hold_newer),
                played_markers: Arc::clone(&played_markers),
                done: Arc::clone(&done),
            }),
            Arc::new(move |speaking, text| {
                last_cb.store(speaking, Ordering::SeqCst);
                events_cb
                    .lock()
                    .unwrap()
                    .push(SpeakEvent { speaking, text: text.to_string() });
            }),
        );

        // Hold worker busy in gen 1 so gen 3 stays queued while we simulate preempted gen 2 cancel.
        player.speak("blocker", VoicePersona::FemaleCute);
        {
            let (lock, cvar) = &*first_entered;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }

        // Simulate a preempted cancel() and preempted speak() that both fetched older generations
        // before a newer speak("newer_msg") ran.
        let stale_cancel_gen = player.gen.fetch_add(1, Ordering::SeqCst) + 1;
        let stale_speak_ticket = player.gen.fetch_add(1, Ordering::SeqCst) + 1;
        player.speak("newer_msg", VoicePersona::FemaleWarm); // len == 9

        // Preempted cancel() resumes while "newer_msg" is still queued: must NOT wipe pending!
        player.cancel_with_gen(stale_cancel_gen);
        // Preempted speak() resumes while "newer_msg" is queued: must NOT overwrite pending!
        player.speak_with_ticket(stale_speak_ticket, "stale_msg".into(), VoicePersona::MaleCool);

        // Release blocker so worker proceeds to "newer_msg".
        {
            let (lock, cvar) = &*block_first;
            *lock.lock().unwrap() = false;
            cvar.notify_all();
        }

        // Wait until "newer_msg" is actively playing (speaking == true).
        {
            let (lock, cvar) = &*playing_newer;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }
        assert!(last_speaking.load(Ordering::SeqCst), "newer_msg should be actively speaking");

        // Preempted cancel() and preempted speak() resuming now must NOT clear speaking=true!
        player.cancel_with_gen(stale_cancel_gen);
        player.speak_with_ticket(stale_speak_ticket, "stale_msg".into(), VoicePersona::MaleCool);
        assert!(
            last_speaking.load(Ordering::SeqCst),
            "stale cancel/speak must not overwrite active newer speaking state"
        );

        // Allow "newer_msg" to finish naturally.
        {
            let (lock, cvar) = &*hold_newer;
            *lock.lock().unwrap() = false;
            cvar.notify_all();
        }
        {
            let (lock, cvar) = &*done;
            let mut guard = lock.lock().unwrap();
            while !*guard {
                guard = cvar.wait(guard).unwrap();
            }
        }
        // Give worker a moment to emit final speaking=false after sink.play returns.
        thread::sleep(Duration::from_millis(30));

        assert_eq!(*played_markers.lock().unwrap(), vec![9]);
        assert!(!last_speaking.load(Ordering::SeqCst));
        let recorded = events.lock().unwrap();
        assert_eq!(
            recorded.as_slice(),
            &[
                SpeakEvent { speaking: true, text: "newer_msg".into() },
                SpeakEvent { speaking: false, text: String::new() },
            ]
        );
    }

    #[test]
    fn test_text_resembles_spoken_detects_self_echo() {
        assert!(text_resembles_spoken("好哒，已经帮你停下来啦", "好哒，已经帮你停下来啦！"));
        assert!(text_resembles_spoken("正在帮你点", "正在帮你点击输入框哦"));
        assert!(!text_resembles_spoken("把这段话放到对话框里", "好哒，已经帮你停下来啦！"));
        assert!(!text_resembles_spoken("停", "停下来啦")); // single char ignored
    }
}
