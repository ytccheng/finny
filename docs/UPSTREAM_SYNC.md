# Upstream Sync Guide (`anycua/kalino` → `finny`)

**Finny (小鳍)** is built on top of [`anycua/kalino`](https://github.com/anycua/kalino) (Apache-2.0) using a **modular, low-intrusion architecture** so pulling upstream releases stays fast and low-conflict.

## Where Finny's Custom Code Lives

95%+ of Finny's custom features live in **brand-new files** that upstream will never touch:
- `crates/companion/` — 6 voice personas (3F + 3M × cute/cool/warm), Edge Neural TTS + Windows SAPI5 fallback, interruptible audio player, progress snapshot, persistent `companion.json` store, and side-channel voice feedback router.
- `client/win/src/pet.rs` — Q-chibi whale-maid layered vector renderer (`tiny-skia`), 6 color outfits, 5 dynamic visual effects, and run/jump/drag physics.
- `client/win/src/win/pet_window.rs` — Win32 layered topmost floating pet window (`WDA_EXCLUDEFROMCAPTURE`, click-through `stand_aside`/`hand_back`, speech bubble, hover control bar, popup menus).
- `scripts/build-windows.sh` — Windows x64 cross-compilation & packaging script.
- `docs/UPSTREAM_SYNC.md` and `docs/superpowers/`.

## The 6 Thin Upstream Hook Points (`// [finny hook]`)

Every custom edit inside an upstream file is clearly marked with `// [finny hook]`:
1. `crates/Cargo.toml` — registers `"companion"` in workspace `members` (between `"planner"` and `"engine"`).
2. `crates/planner/src/{brief.rs,hosted.rs,vlm.rs}` — adds optional `Planner::side_reply(&self, prompt: &str)` reusing existing lightweight text queries.
3. `crates/engine/src/live.rs` — adds `no_hand_stop` + `companion` fields on `Setup`, bypasses mouse/keyboard/Esc auto-pause when enabled, routes speech through `crates/companion` while busy, speaks `Effect::Say` and milestones, and handles `pet_*` control actions.
4. `crates/agent/src/agent.rs` — skips `check_input` abort when `KALINO_NO_HAND_STOP=1`.
5. `crates/kalino/src/{session.rs,cli.rs,live.rs,menu.rs,start.rs}` + `crates/kalino/Cargo.toml` — adds CLI switches (`--hand-stop`, `--no-tts`, `--voice`, `--outfit`, `--effect`, `--no-pet`), `finny` binary alias, passes `KALINO_NO_HAND_STOP`/`KALINO_PET` to agent, and forwards `/inbox` `pet_*` events to `Live`.
6. `client/win/src/{main.rs,settings.rs,win/mod.rs,win/ui.rs}` — boots `pet_window`, enables Clean Pet Mode by default (`panel = false`, hides redundant top/bottom overlay pills while keeping the blue click ring), wires `stand_aside`/`hand_back`, and syncs `/show` & mic loudness to the pet.

## How to Sync a New Upstream Release

```bash
# 1. Ensure upstream remote exists (one-time)
git remote add upstream https://github.com/anycua/kalino.git 2>/dev/null || true

# 2. Fetch latest upstream commits
git fetch upstream

# 3. Create a merge branch and merge upstream/main
git checkout -b sync/upstream-$(date +%Y%m%d)
git merge upstream/main

# 4. If any conflict appears, it will be limited to the // [finny hook] markers above.
#    Resolve those small blocks, then verify all tests & Windows builds:
cargo test --manifest-path crates/Cargo.toml
cargo test --manifest-path client/win/Cargo.toml
bash scripts/build-windows.sh

# 5. Merge back into main and push to origin
git checkout main
git merge --no-ff sync/upstream-$(date +%Y%m%d)
git push origin main
```
