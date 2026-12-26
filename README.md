# Finny（小鳍）— Windows Q 版蓝鲸女仆悬浮桌宠与实时语音执行助手

> **Finny（小鳍）** 是基于开源项目 [`anycua/kalino`](https://github.com/anycua/kalino)（Apache-2.0）深度进化的 Windows 桌面陪伴式语音执行助手。在保留 Kalino 极速本地语音识别、全双工回声消除与跨应用桌面操控能力的同时，打造了**边执行边语音对话不打断**、**6 种男女风格语音**、**显式停止防误触**与**能跑能跳、可换装、可切特效的 Q 版鲸鱼女仆悬浮桌宠**。

## 核心亮点

- **边后台执行、边实时语音反馈（双通道不中断）**：执行任务时你可以随时开口问“进行到哪一步了？”或闲聊，Finny 会立刻用语音告诉你当前进度，同时后台动作持续推进、绝不打断；只有明确提出修改任务需求时才会平滑调整。
- **6 种人设语音（3 女 3 男 × 可爱 / 冷淡 / 热情）**：
  - 女声：`female_cute`（软萌可爱）/ `female_cool`（清冷御姐）/ `female_warm`（元气热情）
  - 男声：`male_cute`（阳光少年）/ `male_cool`（高冷沉稳）/ `male_warm`（热情开朗）
  - 内置 **Edge Neural TTS** 神经语音 + **Windows SAPI5** 离线自动兜底，结合原生 WASAPI 回声消除与毫秒级插话打断（barge-in）。
- **只认语音停止与主动按钮，动键鼠不再误停**：关闭鼠标移动/点击/滚动与 Esc 自动暂停；只有在你说出停止词（“停止 / 停下 / 别动 / stop / wait”）或点击桌宠「⏹ 停止 / ✕ 关闭」按钮时才会停止。
- **二头身超萌 Q 版鲸鱼女仆悬浮桌宠（原生 Win32 分层透明窗）**：
  - **能跑能跳可拖拽**：沿任务栏上方自主奔跑巡逻、随语音弹跳、任务完成开心二段跳、点击互动、任意拖拽，可一键切换「自由跑动 / 原地待机」。
  - **6 套颜色装扮一键换装**：深海蓝鲸（`ocean`）、樱花粉甜心（`sakura`）、薄荷海盐（`mint`）、星空薰衣草（`lavender`）、奶油布丁金（`honey`）、暗夜哥特黑（`noir`）。
  - **5 套动态视觉特效**：声波光环（`aura`）、星光拖尾（`sparkle`）、赛博脉冲（`cyber`）、元气冲刺（`flame`）、极简纯净（`minimal`）。
  - **清爽桌宠模式 & 截图隐身**：默认隐藏原版右侧大聊天面板与上下重复字幕条（可随时从桌宠/托盘一键展开），原生 `WDA_EXCLUDEFROMCAPTURE` 对 AI 截图完全隐身、执行点击时自动鼠标穿透。
- **低侵入模块化架构，轻松同步上游更新**：95%+ 自定义代码位于独立模块（`crates/companion` 与 `client/win/src/pet*`），详见 [docs/UPSTREAM_SYNC.md](docs/UPSTREAM_SYNC.md)。

## Windows 快速使用

### 1. 构建 Windows 可执行文件

在 Linux / WSL 环境下安装 `gcc-mingw-w64-x86-64` 与 Rust `x86_64-pc-windows-gnu` 目标后，一键构建：

```bash
bash scripts/build-windows.sh
```

产物输出至 `dist/finny-windows-x64/`，包含：
- `finny.exe`（主程序，带语音识别、双通道反馈与 TTS）
- `kalino-agent.exe`（Windows 桌宠悬浮窗、桌面操作与音频采集代理）

### 2. 启动 Finny

将 `finny.exe` 与 `kalino-agent.exe` 放在同一文件夹下（例如 `%LOCALAPPDATA%\Finny\`），在 PowerShell 中运行：

```powershell
# 首次登录模型（支持 ChatGPT / DeepSeek / Claude / Gemini / 本地 Ollama 等）
.\finny.exe login

# 直接启动 Finny（默认开启 Q 版桌宠 + 实时语音反馈 + 禁用键鼠自动停止）
.\finny.exe --lang zh
```

### 常用启动参数

| 参数 | 说明 |
|---|---|
| `--voice <id>` | 启动音色：`female_cute` / `female_cool` / `female_warm` / `male_cute` / `male_cool` / `male_warm` |
| `--outfit <id>` | 启动装扮：`ocean` / `sakura` / `mint` / `lavender` / `honey` / `noir` |
| `--effect <id>` | 启动特效：`aura` / `sparkle` / `cyber` / `flame` / `minimal` |
| `--no-tts` | 关闭语音播报（仅保留文字气泡） |
| `--no-pet` | 关闭桌宠，退回原版右侧聊天面板界面 |
| `--hand-stop` | 恢复原版“动鼠标/按键即自动暂停”行为 |

### 语音快捷口令

随时说出以下口令即可零延迟生效（执行任务期间也不会打断后台动作）：
- 停止任务：“停止”、“停下”、“别动”、“暂停”
- 切换音色：“换可爱女声”、“换冷淡男声”、“换热情女声”等
- 切换装扮：“换樱花粉装扮”、“换薄荷装扮”、“换星空紫装扮”、“换奶油金装扮”、“换暗夜黑装扮”、“换深海蓝装扮”
- 切换特效：“换星光特效”、“换赛博特效”、“换火焰特效”、“换光环特效”、“换极简特效”
- 桌宠动作：“原地待机”、“自由跑动”、“静音”、“开启语音”

## 开源致谢与协议

Finny 基于 [`anycua/kalino`](https://github.com/anycua/kalino) 进行二次开发，遵循相同的 **Apache-2.0** 开源协议。感谢 Kalino 团队打造的优秀本地语音与计算机操作核心！
