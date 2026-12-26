#!/usr/bin/env bash
set -euo pipefail

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TARGET="x86_64-pc-windows-gnu"
DIST_DIR="$REPO_ROOT/dist/finny-windows-x64"

if ! command -v cargo >/dev/null 2>&1; then
  echo "error: cargo not found in PATH" >&2
  exit 1
fi

if ! command -v x86_64-w64-mingw32-gcc >/dev/null 2>&1; then
  echo "error: x86_64-w64-mingw32-gcc not found (install gcc-mingw-w64-x86-64)" >&2
  exit 1
fi

if command -v rustup >/dev/null 2>&1; then
  if ! rustup target list --installed | grep -qx "$TARGET"; then
    echo "error: Rust target '$TARGET' is not installed (run: rustup target add $TARGET)" >&2
    exit 1
  fi
fi

export CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER="${CARGO_TARGET_X86_64_PC_WINDOWS_GNU_LINKER:-x86_64-w64-mingw32-gcc}"

echo "==> [1/3] Building finny.exe ($TARGET, release)..."
cargo build \
  --manifest-path "$REPO_ROOT/crates/Cargo.toml" \
  --bin finny \
  --release \
  --target "$TARGET"

echo "==> [2/3] Building kalino-agent.exe ($TARGET, release)..."
cargo build \
  --manifest-path "$REPO_ROOT/client/win/Cargo.toml" \
  --release \
  --target "$TARGET"

FINNY_BIN="$REPO_ROOT/crates/target/$TARGET/release/finny.exe"
AGENT_BIN="$REPO_ROOT/client/win/target/$TARGET/release/kalino-agent.exe"

for bin in "$FINNY_BIN" "$AGENT_BIN"; do
  if [[ ! -f "$bin" ]]; then
    echo "error: expected build artifact not found: $bin" >&2
    exit 1
  fi
done

echo "==> [3/3] Staging portable package in $DIST_DIR..."
rm -rf "$DIST_DIR"
mkdir -p "$DIST_DIR"
cp "$FINNY_BIN" "$DIST_DIR/finny.exe"
cp "$AGENT_BIN" "$DIST_DIR/kalino-agent.exe"

cat > "$DIST_DIR/README.txt" <<'EOF'
Finny (小鳍) — Windows x64 Portable Quick-Start / 便携版快速上手
================================================================

[中文快速开始]
1. 请将 finny.exe 与 kalino-agent.exe 保留在同一个文件夹中（不要拆开）。
2. 在当前文件夹打开 PowerShell，首次使用先登录模型：
     .\finny.exe login
3. 启动 Finny（默认开启 Q 版鲸鱼女仆悬浮桌宠 + 实时语音反馈 + 禁用键鼠误停）：
     .\finny.exe --lang zh

常用启动参数：
  --voice <id>    启动音色：female_cute / female_cool / female_warm /
                           male_cute / male_cool / male_warm
  --outfit <id>   启动装扮：ocean / sakura / mint / lavender / honey / noir
  --effect <id>   启动特效：aura / sparkle / cyber / flame / minimal
  --no-tts        关闭语音播报（仅保留文字气泡）
  --no-pet        关闭桌宠，退回原版右侧聊天面板界面
  --hand-stop     恢复原版“动鼠标/按键即自动暂停”行为

常用语音口令（执行任务期间随时开口，不打断后台执行）：
  - 停止任务：  “停止”、“停下”、“别动”、“暂停”、“stop”、“wait”
  - 切换音色：  “换可爱女声”、“换冷淡男声”、“换热情女声” 等
  - 切换装扮：  “换深海蓝装扮”、“换樱花粉装扮”、“换薄荷装扮”、
               “换星空紫装扮”、“换奶油金装扮”、“换暗夜黑装扮”
  - 切换特效：  “换光环特效”、“换星光特效”、“换赛博特效”、
               “换火焰特效”、“换极简特效”
  - 桌宠与语音：“自由跑动”、“原地待机”、“静音”、“开启语音”

桌宠悬浮操作（鼠标悬停在桌宠身上显示快捷控制栏）：
  - ⏹ 停止按钮：      立即停止当前任务（任务执行中常驻快捷停止按钮）
  - 🎙 音色按钮：      弹出 6 种语音人设与语音播报开关菜单
  - 👗 装扮按钮：      弹出 6 套颜色装扮一键换装菜单
  - ✨ 特效与模式按钮：切换 5 种视觉特效、自由跑动/原地待机、显示/隐藏对话面板
  - ✕ 关闭按钮：      退出 Finny
  - 点击/拖拽桌宠：   轻点互动弹跳，按住拖动可自由调整位置

----------------------------------------------------------------

[English Quick Start]
1. Keep finny.exe and kalino-agent.exe in the same directory.
2. Open PowerShell in this directory and sign in to your model provider once:
     .\finny.exe login
3. Launch Finny (Q-chibi desktop pet + live voice companion + explicit-stop mode):
     .\finny.exe --lang zh
   (or .\finny.exe for default language)

CLI Options:
  --voice <id>    female_cute | female_cool | female_warm |
                  male_cute | male_cool | male_warm
  --outfit <id>   ocean | sakura | mint | lavender | honey | noir
  --effect <id>   aura | sparkle | cyber | flame | minimal
  --no-tts        Disable TTS speech output (keep text bubbles)
  --no-pet        Disable desktop pet and use the classic side chat panel
  --hand-stop     Restore classic mouse/keyboard auto-pause behavior

Voice Commands (instant, non-interrupting while tasks run):
  - Stop task:      "stop", "wait", "停止", "停下", "别动", "暂停"
  - Switch voice:   "switch to cute female voice", "换可爱女声", etc.
  - Switch outfit:  "sakura outfit", "ocean outfit", "换樱花粉装扮", etc.
  - Switch effect:  "sparkle effect", "cyber effect", "换星光特效", etc.
  - Pet & audio:    "free roam", "stay still", "mute", "unmute"

Pet Hover Buttons (hover over Finny to reveal the control bar):
  - Stop (⏹):     Stop the current task immediately (also pinned while busy)
  - Voice (🎙):   Choose from 6 voice personas or toggle TTS mute
  - Outfit (👗):  Switch between 6 whale-maid color outfits
  - Effect (✨):  Switch 5 visual effects, toggle free-roam/stay, or toggle chat panel
  - Quit (✕):     Exit Finny
  - Click / Drag: Tap Finny to bounce; drag anywhere on screen to reposition
EOF

echo "==> Package ready: $DIST_DIR"
ls -lh "$DIST_DIR"
