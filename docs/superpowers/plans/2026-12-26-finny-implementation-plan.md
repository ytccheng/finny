# Finny Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build **Finny** (小鳍), a Windows x64 fork of `anycua/kalino` featuring a Q-chibi whale-maid floating desktop pet (6 color outfits, 5 dynamic effects, run/jump/drag physics, clean pet mode), 6 neural voice personas (3F + 3M × cute/cool/warm) with non-interrupting real-time side-channel voice feedback, explicit-stop-only control (no mouse/keyboard/Esc auto-pause), and modular upstream-sync architecture pushed to `ytccheng/finny`.

**Architecture:** Isolate 95%+ of new code in two self-contained units: a new workspace crate `crates/companion` (personas, persistent store, dual-engine Edge/SAPI5 TTS, interruptible player, local command matcher, side-channel progress router) and standalone Windows pet modules `client/win/src/pet.rs` + `client/win/src/win/pet_window.rs` (pure-Rust `tiny-skia` Q-chibi renderer + Win32 layered window with `WDA_EXCLUDEFROMCAPTURE` and `stand_aside`/`hand_back`). Upstream files (`crates/Cargo.toml`, `planner`, `engine/live.rs`, `agent/agent.rs`, `kalino`, `client/win/src/win/{ui,mod}.rs`) receive only thin, feature-gated hooks so future `git merge upstream/main` stays near-zero conflict.

**Tech Stack:** Rust 2021 (`cargo`, `rustls`, `tungstenite`, `sha2`, `serde_json`, `tiny-skia`), Win32 API via `windows = "0.101"` (`UpdateLayeredWindow`, `WDA_EXCLUDEFROMCAPTURE`, `waveOut`, SAPI5), `x86_64-pc-windows-gnu` (`mingw-w64`) cross-compilation, GitHub CLI (`gh`).

**Spec:** [2026-12-26-kalino-companion-pet-design.md](file:///home/antigravity/.gemini/jetski/brain/v1/default/jetski_remote_agents_3p_devbox/ed656d15-f13c-4780-b6f6-06dae28d6349/2026-12-26-kalino-companion-pet-design.md) (branded as **Finny** / `ytccheng/finny` per user confirmation).

## Global Constraints

- **Target OS:** Windows x64 primary (`kalino-agent.exe`, `kalino.exe` / `finny.exe` cross-compiled via `x86_64-pc-windows-gnu`); core workspace crates must also build & pass tests on Linux.
- **Branding:** External brand, GitHub repo (`ytccheng/finny`), README, tray/window/pet titles, and docs use **Finny (小鳍)**; internal upstream crate names remain compatible with `anycua/kalino` for painless `upstream` merges.
- **Workspace Layering:** `crates/Cargo.toml` members order is preserved (`base`, `desktop`, `models`, `judge`, `planner`, `companion`, `engine`, `kalino`), single workspace version source preserved.
- **No Unapproved Side Effects on Existing UX:** Clean Pet Mode (Option A) hides `panel.rs` and redundant top/bottom overlay text by default while keeping the blue click-target ring; `--no-pet` and `--hand-stop` restore upstream behavior.
- **Exact Preset IDs:**
  - Voices (6): `female_cute`, `female_cool`, `female_warm`, `male_cute`, `male_cool`, `male_warm` (default `female_cute`).
  - Outfits (6): `ocean`, `sakura`, `mint`, `lavender`, `honey`, `noir` (default `ocean`).
  - Effects (5): `aura`, `sparkle`, `cyber`, `flame`, `minimal` (default `aura`).
  - `/inbox` events: `pet_stop`, `pet_quit`, `pet_voice`, `pet_outfit`, `pet_effect`, `pet_roam`, `pet_mute`, `pet_panel`.
- **Zero Blocking & Zero Self-Trigger:** TTS synthesis/playback never blocks the engine tick loop; audio goes through standard Windows output (cancelled by existing WASAPI loopback + AEC3) and cancels within <50ms on barge-in.

## Review Focus

1. **Negated stop phrase mid-task** (e.g. `"别停，现在进行到哪一步了？"`): must NOT trigger a stop; must route to `FEEDBACK` and keep execution running. (Pinned in Task 2)
2. **TTS network failure / timeout / malformed Edge frame**: must seamlessly fall back to offline engine without panicking, hanging, or blocking the engine thread. (Pinned in Task 3)
3. **Barge-in race during TTS playback**: user speaks right as synthesis finishes -> stale audio chunk must be discarded by generation token and must not leave `pet_speaking = true` stuck on the pet. (Pinned in Task 3)
4. **Corrupted or unknown fields in `companion.json`**: invalid JSON or deprecated preset IDs must recover cleanly to defaults without crashing startup. (Pinned in Task 2)
5. **Pet dragged or work-area resized out of bounds (or zero-size rect)**: pet coordinates and speech bubble must clamp cleanly inside the visible work area with no NaN or panic. (Pinned in Task 5)

---

### Task 1: Workspace Setup, Finny Branding & Cross-Compile Toolchain

**Files:**
- Create: `/home/antigravity/finny` (cloned from `https://github.com/anycua/kalino.git`, `upstream` remote set)
- Create: `docs/superpowers/specs/2026-12-26-finny-design.md`
- Create: `docs/superpowers/plans/2026-12-26-finny-implementation-plan.md`
- Create: `docs/UPSTREAM_SYNC.md`
- Modify: `README.md` (add Finny intro banner, feature overview, Windows quick start, and attribution to upstream `anycua/kalino`)

**Interfaces:**
- Produces: Clean git repository at `/home/antigravity/finny` on branch `main` with `upstream` pointing to `anycua/kalino`, passing baseline tests, and working `x86_64-pc-windows-gnu` Rust target + `x86_64-w64-mingw32-gcc`.

- [ ] **Step 1: Clone `anycua/kalino` to `/home/antigravity/finny` and configure remotes**
  Clone `https://github.com/anycua/kalino.git` into `/home/antigravity/finny`, rename `origin` to `upstream`, and verify `git log -n 3` shows `v0.2.1`.

- [ ] **Step 2: Install Windows cross-compilation toolchain**
  Run `sudo apt-get update && sudo apt-get install -y gcc-mingw-w64-x86-64` and `rustup target add x86_64-pc-windows-gnu`.
  Verify `x86_64-w64-mingw32-gcc --version` and `rustup target list --installed` includes `x86_64-pc-windows-gnu`.

- [ ] **Step 3: Verify baseline tests compile and pass**
  Run: `cargo test --manifest-path crates/Cargo.toml --lib`
  Expected: PASS (exit 0).

- [ ] **Step 4: Add Finny docs (`docs/superpowers/specs/`, `docs/superpowers/plans/`, `docs/UPSTREAM_SYNC.md`) and update `README.md`**
  Copy the finalized design spec and this plan into `docs/superpowers/`, write `docs/UPSTREAM_SYNC.md` documenting the 6 thin upstream hook points and the exact `git fetch upstream && git merge upstream/main` procedure, and add Finny branding to `README.md` with clear Apache-2.0 upstream attribution.

- [ ] **Step 5: Commit**
  ```bash
  git add docs/ README.md
  git commit -m "docs: initialize Finny branding, design spec, plan, and upstream sync guide"
  ```

---

### Task 2: `crates/companion` — Personas, Persistent Store, Progress Snapshot & Speech Router

**Files:**
- Create: `crates/companion/Cargo.toml`
- Create: `crates/companion/src/lib.rs`
- Create: `crates/companion/src/persona.rs`
- Create: `crates/companion/src/store.rs`
- Create: `crates/companion/src/snapshot.rs`
- Create: `crates/companion/src/router.rs`
- Modify: `crates/Cargo.toml:7` (add `"companion"` between `"planner"` and `"engine"`)

**Interfaces:**
- Consumes: `kalino_base::lexicon` (`count_stops`, `bare`, `says_nothing`), `kalino_base::places::config`.
- Produces:
  - `VoicePersona` enum + `VoiceSpec` (`id`, `label`, `gender`, `style`, `edge_voice`, `rate`, `pitch`, `sapi_gender`, `sapi_rate`, `system_prompt`) with `VoicePersona::all() -> &'static [VoicePersona]`, `from_id(&str) -> Option<VoicePersona>`, milestone templates `ack_start()`, `ack_done()`, `ack_stopped()`, `ack_switched()`, `fallback_progress(&ProgressSnapshot) -> String`.
  - `OutfitId` (`ocean`, `sakura`, `mint`, `lavender`, `honey`, `noir`) & `EffectId` (`aura`, `sparkle`, `cyber`, `flame`, `minimal`) with `from_id`/`id`/`label`.
  - `CompanionSettings` + `CompanionSettings::load(path: &Path) -> CompanionSettings` / `save(path: &Path) -> io::Result<()>`.
  - `ProgressSnapshot` (`goal: String`, `status: String`, `steps_done: usize`, `recent_steps: Vec<String>`, `current_step: String`, `updated_at: f64`) + thread-safe `SnapshotBox`.
  - `LocalCommand` enum (`Stop`, `SetVoice(VoicePersona)`, `SetOutfit(OutfitId)`, `SetEffect(EffectId)`, `SetRoam(bool)`, `SetMute(bool)`).
  - `SideRoute` enum (`Feedback(String)`, `Modify { ack: String, text: String }`, `Ignore`).
  - `match_local_command(text: &str) -> Option<LocalCommand>` (zero-latency stop & companion command matcher, respecting Chinese/English negation like `"别停"`).
  - `build_side_prompt(persona: VoicePersona, snap: &ProgressSnapshot, user_text: &str) -> String` and `parse_side_reply(raw: &str, persona: VoicePersona, snap: &ProgressSnapshot, user_text: &str) -> SideRoute`.

- [ ] **Step 1: Scaffold `crates/companion/Cargo.toml` and register in `crates/Cargo.toml`**
  Create `crates/companion/Cargo.toml` using `version.workspace = true`, `edition = "2021"`, depending on `kalino-base`, `serde`, `serde_json`, `sha2`, `rustls`, `rustls-platform-verifier`, `tungstenite` (matching exact workspace versions). Add `"companion"` to `crates/Cargo.toml` members after `"planner"`.

- [ ] **Step 2: Write failing unit tests in `crates/companion/src/{persona,store,router}.rs`**
  Tests to include:
  - `test_six_voice_personas_distinct_and_roundtrip`: verifies all 6 IDs (`female_cute`..`male_warm`), 3 female + 3 male, unique Edge voices, non-empty prompts/templates.
  - `test_store_roundtrip_and_corrupted_json_recovery` *(Review Focus #4)*: writes valid settings and reloads; then writes `"{broken json"` and unknown preset IDs (`"voice": "nonexistent"`) and asserts clean default recovery without panic.
  - `test_negated_stop_does_not_stop` *(Review Focus #1)*: asserts `match_local_command("别停，现在进行到哪一步了？")` is `None`, while `match_local_command("停止")` and `"先停一下"` return `Some(LocalCommand::Stop)`.
  - `test_local_voice_outfit_effect_commands`: asserts `"换个冷淡男声"` -> `SetVoice(MaleCool)`, `"换樱花粉装扮"` -> `SetOutfit(Sakura)`, `"切换星光特效"` -> `SetEffect(Sparkle)`, `"原地待机"` -> `SetRoam(false)`, `"静音"` -> `SetMute(true)`.
  - `test_parse_side_reply_modes_and_fallback`: parses `FEEDBACK|正在整理第二步啦`, `MODIFY|收到，马上改！`, `IGNORE|`, and malformed/empty output falling back to `Feedback(persona.fallback_progress(&snap))`.

- [ ] **Step 3: Run tests to verify failure**
  Run: `cargo test --manifest-path crates/Cargo.toml -p kalino-companion`
  Expected: FAIL (unimplemented stubs / missing items).

- [ ] **Step 4: Implement `persona.rs`, `store.rs`, `snapshot.rs`, `router.rs`, and `lib.rs`**
  Implement exact 6 voice personas, 6 outfits, 5 effects, atomic JSON persistence, thread-safe `SnapshotBox`, negation-aware stop + Chinese/English local command matcher, and side-channel prompt/parser.

- [ ] **Step 5: Run tests to verify pass**
  Run: `cargo test --manifest-path crates/Cargo.toml -p kalino-companion`
  Expected: PASS (all tests green).

- [ ] **Step 6: Commit**
  ```bash
  git add crates/Cargo.toml crates/companion/
  git commit -m "feat(companion): add 6 voice personas, outfits/effects store, snapshot, and speech router"
  ```

---

### Task 3: `crates/companion` — Dual-Engine TTS (Edge Neural WS + Windows SAPI5 Fallback) & Interruptible Player

**Files:**
- Create: `crates/companion/src/tts.rs`
- Create: `crates/companion/src/player.rs`
- Modify: `crates/companion/src/lib.rs` (export `CompanionRuntime`, `SpeakEvent`, `TtsEngine`)

**Interfaces:**
- Consumes: `VoicePersona`, `VoiceSpec`, `CompanionSettings` from Task 2.
- Produces:
  - `AudioClip` (`sample_rate: u32`, `channels: u16`, `pcm_i16: Vec<i16>`).
  - `TtsBackend` trait (`fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String>`).
  - `EdgeTts`: builds `Sec-MS-GEC` SHA-256 token + SSML (`<prosody rate="..." pitch="...">`) over `rustls` + `tungstenite`, requests `riff-24khz-16bit-mono-pcm`, strips RIFF/WAV header into `AudioClip` (with 2.5s connect/read timeout).
  - `SapiTts` (Windows: `ISpVoice` / Win32 SAPI5 or hidden PowerShell `System.Speech.Synthesis.SpeechSynthesizer` generating WAV into temp/pipe with matching gender & rate; non-Windows: clean no-op/error fallback).
  - `CustomHttpTts`: optional OpenAI-compatible `/v1/audio/speech` (`response_format: "wav"`).
  - `FallbackTts`: tries Custom (if configured) -> Edge -> SAPI5.
  - `SpeechPlayer`: single background worker thread + `AtomicU64` generation counter:
    - `speak(&self, text: String, persona: VoicePersona)` — bumps generation, cancels active audio, synthesizes & plays asynchronously.
    - `cancel(&self)` — bumps generation, aborts active playback (<50ms) and immediately emits `speaking(false, "")`.
    - `on_speaking` callback `Arc<dyn Fn(bool, &str) + Send + Sync>` to drive the desktop pet mouth & bubble.
  - Windows PCM output via Win32 `waveOutOpen`/`waveOutWrite`/`waveOutReset` (using `windows-sys` `Win32_Media_Audio`, zero extra C++ deps; stubbed cleanly on Linux for unit tests).

- [ ] **Step 1: Write failing unit tests in `crates/companion/src/{tts,player}.rs`**
  Tests to include:
  - `test_edge_ssml_escapes_xml_and_sets_prosody`: verifies `<`, `&`, `>` are XML-escaped and voice/rate/pitch attributes match `VoicePersona::FemaleCute`.
  - `test_sec_ms_gec_token_is_64_hex_upper`: verifies deterministic SHA-256 hex token generation for a fixed timestamp.
  - `test_wav_pcm_parser_extracts_samples_and_rejects_garbage`: parses valid 24kHz 16-bit mono RIFF WAV and rejects truncated/non-RIFF bytes.
  - `test_fallback_tts_recovers_when_primary_fails` *(Review Focus #2)*: injects failing primary backend + succeeding fallback backend and asserts `FallbackTts` returns fallback audio without panicking.
  - `test_barge_in_cancels_stale_synthesis_and_clears_speaking` *(Review Focus #3)*: starts slow synthesis on gen 1, calls `cancel()` before it finishes, verifies audio sink never plays gen 1 and final `on_speaking` state is `false`.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test --manifest-path crates/Cargo.toml -p kalino-companion`
  Expected: FAIL.

- [ ] **Step 3: Implement `tts.rs`, `player.rs`, and `CompanionRuntime` in `crates/companion/src/lib.rs`**
  Add `windows-sys` (`Win32_Media_Audio`, `Win32_Foundation`) under `[target.'cfg(windows)'.dependencies]` in `crates/companion/Cargo.toml`. Implement Edge WS client, RIFF/WAV parser, Windows SAPI5 fallback, Windows `waveOut` interruptible chunked playback (chunked every 40ms checking generation token so `cancel()` stops within <50ms), and `SpeechPlayer`.

- [ ] **Step 4: Run tests to verify pass**
  Run: `cargo test --manifest-path crates/Cargo.toml -p kalino-companion`
  Expected: PASS.

- [ ] **Step 5: Commit**
  ```bash
  git add crates/companion/
  git commit -m "feat(companion): add Edge Neural TTS, Windows SAPI5 fallback, and interruptible waveOut player"
  ```

---

### Task 4: `Planner::side_reply`, Dual-Channel Engine Routing & Explicit-Stop-Only Hooks

**Files:**
- Modify: `crates/planner/src/brief.rs` (add default `fn side_reply(&self, prompt: &str) -> Result<String, Failed>`)
- Modify: `crates/planner/src/hosted.rs` (implement `side_reply` via existing `format.question`)
- Modify: `crates/planner/src/vlm.rs` (implement `side_reply` via existing `shared.question`)
- Modify: `crates/engine/Cargo.toml` (add `kalino-companion = { path = "../companion" }`)
- Modify: `crates/engine/src/live.rs` (add thin companion & `no_hand_stop` hooks)
- Modify: `crates/agent/src/agent.rs:514-535` (skip `check_input` when `KALINO_NO_HAND_STOP=1`)
- Modify: `crates/kalino/Cargo.toml` (add `kalino-companion`)
- Modify: `crates/kalino/src/{session.rs,cli.rs,live.rs,menu.rs,start.rs}` (wire CLI flags `--hand-stop`, `--no-tts`, `--voice`, `--outfit`, `--effect`, `--no-pet`; pass `KALINO_NO_HAND_STOP=1` and `KALINO_PET=1` to agent; route `/inbox` `pet_*` events to `Live`)

**Interfaces:**
- Consumes: `kalino_companion::{CompanionRuntime, LocalCommand, ProgressSnapshot, SideRoute, match_local_command, build_side_prompt, parse_side_reply}`.
- Produces:
  - `Planner::side_reply(&self, prompt: &str) -> Result<String, Failed>`.
  - `Setup` fields in `crates/engine/src/live.rs`: `pub no_hand_stop: bool`, `pub companion: Option<Arc<CompanionRuntime>>`.
  - `Live` control methods: `pub fn pet_stop(&self)`, `pub fn pet_quit(&self)`, `pub fn set_voice(&self, id: &str)`, `pub fn set_outfit(&self, id: &str)`, `pub fn set_effect(&self, id: &str)`, `pub fn set_roam(&self, on: bool)`, `pub fn set_mute(&self, muted: bool)`.
  - `Desktop::show` companion payload fields: `pet_speaking`, `pet_text`, `pet_state`, `pet_voice`, `pet_outfit`, `pet_effect`, `pet_roam`, `pet_mute`.

- [ ] **Step 1: Write failing integration tests in `crates/engine/src/live.rs` (unit test module)**
  Tests to include:
  - `test_no_hand_stop_ignores_mouse_presses_and_esc`: drives `Live` with a fake desktop that emits mouse presses & Esc while `working`, with `no_hand_stop = true`, and verifies `Core` never pauses/stops.
  - `test_pet_stop_halts_active_task`: drives `Live` while `working`, invokes `pet_stop()`, and verifies gate closes and task stops with spoken confirmation.
  - `test_busy_speech_routes_side_channel_without_interrupting_core`: while `Core` is `working`, delivers `Event::Speech` `"进行到哪一步了？"` (partial then final) with a mock `Planner::side_reply` returning `"FEEDBACK|正在整理第二步啦！"`; verifies `Core.version` is NOT bumped, active action continues, and `CompanionRuntime` speaks `"正在整理第二步啦！"`.
  - `test_busy_stop_phrase_stops_immediately`: while `working`, delivers partial speech `"停止"` and verifies immediate pause/stop.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test --manifest-path crates/Cargo.toml -p kalino-engine`
  Expected: FAIL.

- [ ] **Step 3: Implement `Planner::side_reply` in `brief.rs`, `hosted.rs`, `vlm.rs`**
  Reuse existing `question` helpers (`effort: LEAST` / `enable_thinking: false`, max ~128 tokens) with zero extra dependencies or API keys.

- [ ] **Step 4: Wire thin hooks in `crates/engine/src/live.rs`, `crates/agent/src/agent.rs`, and `crates/kalino/src/`**
  - Mark every hook block clearly with `// [finny hook]` comments for future upstream sync clarity!
  - In `live.rs`: update `ProgressSnapshot` on dispatch/executed/status change; bypass `watch_hand`/`watch_esc`/`wait_hand_rest` when `no_hand_stop`; intercept `Event::Speech` via companion router before `core.handle`; speak `Effect::Say` verbatim and milestones via persona templates; sync pet state to `/show`.
  - In `agent.rs`: read `KALINO_NO_HAND_STOP` once (`OnceLock<bool>`) and skip `check_input` when enabled.
  - In `kalino`: wire `Options` & CLI flags, launch agent with `KALINO_NO_HAND_STOP=1` (unless `--hand-stop`) and `KALINO_PET=1` (unless `--no-pet`), and route `/inbox` `pet_*` events from `menu.rs` into `Live`.

- [ ] **Step 5: Run full workspace tests to verify pass**
  Run: `cargo test --manifest-path crates/Cargo.toml`
  Expected: PASS (all upstream + new Finny tests green).

- [ ] **Step 6: Commit**
  ```bash
  git add crates/planner/ crates/engine/ crates/agent/ crates/kalino/
  git commit -m "feat(engine): add side-channel voice feedback, Planner::side_reply, and explicit-stop-only hooks"
  ```

---

### Task 5: Q-Chibi Whale-Maid Desktop Pet Engine (`client/win/src/pet.rs`) — Physics, 6 Outfits, 5 Dynamic Effects & Visual Preview

**Files:**
- Create: `client/win/src/pet.rs`
- Modify: `client/win/Cargo.toml` (ensure `tiny-skia` is accessible directly or re-exported from `kalino-agent-core`, plus `png` dev-dependency for preview verification)

**Interfaces:**
- Consumes: `tiny_skia`, `serde_json`.
- Produces:
  - `PetOutfit` enum (`Ocean`, `Sakura`, `Mint`, `Lavender`, `Honey`, `Noir`) + `Palette` struct (hair top/bottom, dress dark/light, lace, ribbon, gem, eye top/bottom, tail main/belly, blush, accent).
  - `PetEffect` enum (`Aura`, `Sparkle`, `Cyber`, `Flame`, `Minimal`).
  - `PetMood` enum (`Idle`, `Listening`, `Working`, `Speaking`, `Asking`, `Happy`, `Stopped`).
  - `PetAction` enum (`Idle`, `Walk`, `Run`, `Jump`, `DoubleJump`, `Drag`, `Pat`).
  - `PetState` struct:
    - `new(work_area: Rect) -> PetState`
    - `tick(&mut self, dt: f64, now: f64, loudness: f64, hovering: bool)` — updates autonomous roaming along bottom edge, edge flip, jump/gravity physics, wagging whale tail, flapping fin-ears, eye blink/glance, talking mouth phase, particle system, and bubble fade.
    - `drag_to(&mut self, x: f64, y: f64)`, `release_drag(&mut self)`, `pat(&mut self, now: f64)`, `set_mood(&mut self, mood: PetMood, now: f64)`, `set_work_area(&mut self, area: Rect)`.
    - `render_rgba(&self, scale: f64) -> (u32, u32, Vec<u8>)` — renders premultiplied RGBA canvas of the 2-head-tall Q-chibi whale-maid character + active dynamic visual effect + speech bubble backdrop + compact control bar hit zones (`HitZone`: `Body`, `StopBtn`, `VoiceBtn`, `OutfitBtn`, `EffectBtn`, `QuitBtn`).
    - `hit_test(&self, local_x: f64, local_y: f64) -> HitZone`.

- [ ] **Step 1: Write failing unit tests in `client/win/src/pet.rs`**
  Tests to include:
  - `test_all_six_outfits_and_five_effects_render_non_empty_pixels`: renders all 6 outfits × 5 effects and asserts non-zero alpha pixels and distinct RGB signatures per outfit.
  - `test_roaming_moves_and_flips_at_edges`: steps `tick()` across work-area edges and verifies x advances, faces direction of motion, and reverses cleanly without leaving bounds.
  - `test_jump_and_gravity_return_to_ground`: triggers `pat()` and `Happy` double-jump, steps physics, verifies `jump_y > 0` mid-air and returns cleanly to `0.0`.
  - `test_drag_clamps_to_work_area_and_handles_zero_rect` *(Review Focus #5)*: drags to `(-5000.0, 99999.0)` and tests zero-sized work area; asserts finite clamped coordinates with no NaN/panic.
  - `test_control_bar_hit_zones`: verifies `hit_test` returns `StopBtn`, `VoiceBtn`, `OutfitBtn`, `EffectBtn`, `QuitBtn`, and `Body` at expected regions.

- [ ] **Step 2: Run tests to verify failure**
  Run: `cargo test --manifest-path client/win/Cargo.toml pet`
  Expected: FAIL.

- [ ] **Step 3: Implement `client/win/src/pet.rs`**
  Craft high-detail 2-head-tall Q-chibi whale-maid layered vector drawing in `tiny-skia`:
  - Soft ground shadow & active dynamic visual effect layer behind/around character (`Aura` concentric pulsing rings, `Sparkle` floating stars & bubbles, `Cyber` orbiting neon nodes, `Flame` warm sprint ribbons & sparks, `Minimal` subtle shadow).
  - Wagging layered whale tail with belly stripe; bouncy gradient back-hair; cute kicking chibi legs in frilly white socks; puffy lace-trimmed maid dress + scalloped white apron with mini spouting whale emblem + chest ribbon bow & sparkling gem + animated waving chibi arms; round chibi head with soft blush, big multi-stop gradient anime eyes + double star highlights + smooth blinking + happy `^ ^` arcs, animated mouth; bangs + twin side curls; white frilly maid headdress; flapping whale-fin ears with dual ribbon bows!
  - Render speech bubble panel & bottom pill control bar cleanly (with crisp vector icons for ⏹ / 🎙 / 👗 / ✨ / ✕, red alert badge while working).

- [ ] **Step 4: Run tests & generate visual preview sheet of all 6 outfits**
  Run: `cargo test --manifest-path client/win/Cargo.toml pet`
  Write a `#[ignore]` helper test `export_outfit_previews` that renders all 6 outfits (`ocean`, `sakura`, `mint`, `lavender`, `honey`, `noir`) + jumping/speaking poses into PNGs in scratch/artifacts, inspect them via `view_file` to verify visual cuteness and refine proportions/colors until she looks genuinely adorable!

- [ ] **Step 5: Commit**
  ```bash
  git add client/win/Cargo.toml client/win/src/pet.rs
  git commit -m "feat(win): add Q-chibi whale-maid pet renderer with 6 outfits, 5 effects, and run/jump physics"
  ```

---

### Task 6: Windows Native Layered Pet Window (`client/win/src/win/pet_window.rs`) & Clean Pet Mode Integration

**Files:**
- Create: `client/win/src/win/pet_window.rs`
- Modify: `client/win/src/main.rs` (declare `mod pet;`)
- Modify: `client/win/src/settings.rs` (add `pet_mode`, `pet_outfit`, `pet_effect`, `pet_roam`, `pet_pos`, `voice`, `muted`; default `panel = false` when `pet_mode == true`)
- Modify: `client/win/src/win/mod.rs` (declare `mod pet_window;`; call `pet_window::stand_aside()` alongside `panel::stand_aside()` in `perform`, `near`, `element_at`)
- Modify: `client/win/src/win/ui.rs` (thin hooks: create pet window, suppress redundant top/bottom overlay pills in pet mode while keeping click ring, call `pet_window::hand_back()` in `seen_mouse`, forward `/show` pet fields & loudness to pet, Finny tray/window title, add pet controls to tray menu)

**Interfaces:**
- Consumes: `crate::pet::{PetState, PetOutfit, PetEffect, PetMood, HitZone}` from Task 5; `crate::agent::Agent` (`inbox.post`, `loudness`).
- Produces:
  - `pet_window::create(agent: Arc<Agent>, initial: PetInit)`
  - `pet_window::stand_aside()` / `pet_window::hand_back()` / `pet_window::contains(x: i32, y: i32) -> bool`
  - `pet_window::apply_show(what: &Json)` — updates pet mood, speaking state, speech bubble text, outfit/effect/voice/roam sync.
  - `pet_window::on_voice(level: f64)` — triggers live hop & aura pulse.
  - Native Win32 popup menus for 6 voices, 6 outfits, 5 effects, roam toggle, and chat panel toggle, posting `pet_*` events to `agent.inbox`.

- [ ] **Step 1: Add unit tests for `client/win/src/settings.rs` pet defaults & Clean Pet Mode**
  Test `Settings::of(&Value::Null)` has `pet_mode == true`, `panel == false` in pet mode (or respects explicit user `"panel": true`), default outfit `"ocean"`, effect `"aura"`, voice `"female_cute"`, roam `true`.

- [ ] **Step 2: Run unit tests on Linux host to verify failure**
  Run: `cargo test --manifest-path client/win/Cargo.toml settings`
  Expected: FAIL.

- [ ] **Step 3: Implement `client/win/src/win/pet_window.rs` and thin hooks in `settings.rs`, `mod.rs`, `ui.rs`**
  - Create Win32 layered window (`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`), set `WDA_EXCLUDEFROMCAPTURE`, draw via `UpdateLayeredWindow` (`ULW_ALPHA`, premultiplied BGRA) + Win32 GDI text rendering for crisp CJK speech bubble text on top of the `tiny-skia` RGBA buffer.
  - Drive 30fps timer while moving/speaking/hovered and throttle to 10fps when resting.
  - Handle left-click drag, click pat, hover control bar, red stop button -> `inbox.post({"kind": "pet_stop"})`, close button -> `inbox.post({"kind": "pet_quit"})` + graceful exit, voice/outfit/effect popup menus -> `inbox.post(...)` + persist in `settings.json`.
  - In `ui.rs`: when `pet_mode` is active (`KALINO_PET != "0"`), hide top status & bottom caption in `overlay` while keeping the blue click ring; update tray tooltip & titles to `Finny`.

- [ ] **Step 4: Cross-compile `client/win` for Windows x64 (`x86_64-pc-windows-gnu`) and run host tests**
  Run:
  ```bash
  cargo test --manifest-path client/win/Cargo.toml
  cargo build --manifest-path client/win/Cargo.toml --release --target x86_64-pc-windows-gnu
  ```
  Expected: PASS and `client/win/target/x86_64-pc-windows-gnu/release/kalino-agent.exe` built cleanly with zero errors!

- [ ] **Step 5: Commit**
  ```bash
  git add client/win/
  git commit -m "feat(win): add Finny native layered pet window, clean pet mode, and hover controls"
  ```

---

### Task 7: Full Windows Build Verification, Code Review & GitHub Sync (`ytccheng/finny`)

**Files:**
- Modify: `crates/kalino/Cargo.toml` (add `[[bin]] name = "finny"` entry pointing to `src/main.rs` alongside `kalino` so users can run either `finny` or `kalino`!)
- Create: `scripts/build-windows.sh` (one-command build script producing `dist/finny-windows-x64/{finny.exe,kalino-agent.exe,README.txt}`)
- Verify: All workspace tests, Windows cross-compile of both `finny.exe` and `kalino-agent.exe`, visual check of rendered Q-chibi outfit previews.

**Interfaces:**
- Produces: Verified Windows x64 binaries (`finny.exe` + `kalino-agent.exe`), clean `ytccheng/finny` GitHub repository pushed and synced with `upstream` pointing to `anycua/kalino`.

- [ ] **Step 1: Add `finny` binary target and `scripts/build-windows.sh`**
  Add `[[bin]] name = "finny"` in `crates/kalino/Cargo.toml` (keeping `kalino` binary for upstream test compatibility). Write `scripts/build-windows.sh` to build both `finny.exe` and `kalino-agent.exe` for `x86_64-pc-windows-gnu`.

- [ ] **Step 2: Run full test suite & Windows x64 release cross-compilation**
  Run:
  ```bash
  cargo test --manifest-path crates/Cargo.toml
  cargo test --manifest-path client/win/Cargo.toml
  cargo build --manifest-path crates/Cargo.toml --bin finny --release --target x86_64-pc-windows-gnu
  cargo build --manifest-path client/win/Cargo.toml --release --target x86_64-pc-windows-gnu
  ```
  Expected: All unit & integration tests PASS, both Windows `.exe` binaries compile cleanly with zero errors.

- [ ] **Step 3: Perform full-branch code review & verify upstream sync cleanliness**
  Inspect `git diff upstream/main --stat` to confirm upstream edits are strictly limited to the documented thin hooks, no secrets/temp files are tracked, and every Review Focus test is passing.

- [ ] **Step 4: Create `ytccheng/finny` on GitHub and push**
  Use `gh repo create ytccheng/finny --public --description "Finny (小鳍) - Q-chibi whale-maid Windows floating desktop pet & real-time voice companion built on Kalino"` (or check if already exists), set `origin` to `https://github.com/ytccheng/finny.git` (keeping `upstream` as `https://github.com/anycua/kalino.git`), push `main`, and verify via `gh repo view ytccheng/finny`.
