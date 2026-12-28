# Finny（小鳍）— Windows Q 版蓝鲸女仆悬浮桌宠与实时语音执行助手

> **Finny（小鳍）** 是基于开源项目 [`anycua/kalino`](https://github.com/anycua/kalino)（Apache-2.0）深度进化的 Windows 桌面陪伴式语音执行助手。在保留 Kalino 极速本地语音识别、全双工回声消除与跨应用桌面操控能力的同时，打造了**边执行边语音对话不打断**、**6 种男女风格语音**、**显式停止防误触**与**能跑能跳、可换装、可切特效的 Q 版鲸鱼女仆悬浮桌宠**。

## 核心亮点

- **边后台执行、边实时语音反馈（双通道不中断）**：执行任务时你可以随时开口问“进行到哪一步了？”或闲聊，Finny 会立刻用语音告诉你当前进度，同时后台动作持续推进、绝不打断；只有明确提出修改任务需求时才会平滑调整。
- **空闲态智能“意图门卫” + 长期记忆 + 举一反三**：
  - **夸奖闲聊不误重跑**：任务完成后你随口夸一句“你表现得还可以挺不错的”或随便聊两句，小鳍会直接用人设声音开心回应你，绝不再把闲聊误当新任务或把上个任务重跑一遍。
  - **长期记忆库（`%USERPROFILE%\.config\kalino\memory.json`）**：语音说“记住，以后发微信默认发给文件传输助手”即可永久记住你的习惯，重启不丢失；说“忘掉关于微信的记忆”或“清空记忆”可随时删除。
  - **任务经验沉淀与举一反三**：每次任务完成后后台自动提炼可复用的操作经验，下次遇到类似任务自动回忆并注入规划模型，越用越聪明。
- **6 种人设语音（3 女 3 男 × 可爱 / 冷淡 / 热情）**：
  - 女声：`female_cute`（软萌可爱）/ `female_cool`（清冷御姐）/ `female_warm`（元气热情）
  - 男声：`male_cute`（阳光少年）/ `male_cool`（高冷沉稳）/ `male_warm`（热情开朗）
  - 内置升级版 **Microsoft Edge Neural TTS（Sec-MS-GEC v2 协议）**（原生真人神经语音 + 自动读取 Windows 系统代理/`HTTPS_PROXY` 隧道 + Windows 原生 `msacm32` MP3 解码）+ **纯进程内 Win32 COM SAPI5** 离线兜底（彻底零 PowerShell/CMD 弹窗）；并支持在 `companion.json` 中一键接入 **OpenAI 兼容 / 硅基流动 CosyVoice / 火山豆包** 等超拟真云端语音。
- **原生一键截屏 + 屏幕录制（零弹窗、零延迟、不打断任务）**：
  - **一键截屏**：语音说“截图 / 帮我截个图 / 截屏”，或在桌宠右键菜单点击「一键截图」，毫秒级原声 GDI 静默抓屏（桌宠自动隐身），自动无损 PNG 保存到 `桌面\Finny截图\` **并同步复制到剪贴板**（可直接 Ctrl+V 粘贴到微信/QQ/飞书），绝不再乱开 PowerShell、相机或文件夹。
  - **原生录屏**：语音说“开始录屏 / 停止录屏”，或点击桌宠右键菜单「开始录屏 / 停止录屏」，纯 Rust 后台录制标准 Motion-JPEG `.avi` 视频到 `桌面\Finny录屏\`，无需 ffmpeg 或第三方录屏软件，Windows 原生直接播放；说“停止录屏”不会误停正在执行的后台任务。
- **高准确语音识别 + 精准屏幕点击**：
  - 默认开启**整句识别确认（`wait_final`）**、中文桌面高频热词、**扬声器自回声过滤**与桌宠实时回显「听到：xxx / 执行：xxx」；支持一键接入 **硅基流动 SenseVoiceSmall / OpenAI Whisper** 云端高精识别（断网自动回落本地 Qwen3-ASR）。
  - 默认关闭盲跑批处理（`blind: false`）、开启无损 PNG 截图、放宽 Windows UI Automation 超时并开启任务完成复核（`check_done: 1`），大幅提升对话框/输入框定位准确率。
- **只认语音停止与主动按钮，动键鼠不再误停**：关闭鼠标移动/点击/滚动与 Esc 自动暂停；只有在你说出停止词（“停止 / 停下 / 别动 / stop / wait”）或点击桌宠「⏹ 停止 / ✕ 关闭」按钮时才会停止。
- **二头身超萌 Q 版鲸鱼女仆悬浮桌宠（原生 Win32 分层透明窗）**：
  - **能跑能跳可拖拽**：沿任务栏上方自主奔跑巡逻、随语音弹跳、任务完成开心二段跳、点击互动、任意拖拽，可一键切换「自由跑动 / 原地待机」。
  - **6 套颜色装扮一键换装**：深海蓝鲸（`ocean`）、樱花粉甜心（`sakura`）、薄荷海盐（`mint`）、星空薰衣草（`lavender`）、奶油布丁金（`honey`）、暗夜哥特黑（`noir`）。
  - **5 套动态视觉特效**：声波光环（`aura`）、星光拖尾（`sparkle`）、赛博脉冲（`cyber`）、元气冲刺（`flame`）、极简纯净（`minimal`）。
  - **清爽桌宠模式 & 截图隐身**：默认隐藏原版右侧大聊天面板与上下重复字幕条（可随时从桌宠/托盘一键展开），原生 `WDA_EXCLUDEFROMCAPTURE` 对 AI 截图完全隐身、执行点击时自动鼠标穿透。
- **低侵入模块化架构，轻松同步上游更新**：95%+ 自定义代码位于独立模块（`crates/companion` 与 `client/win/src/pet*`），详见 [docs/UPSTREAM_SYNC.md](docs/UPSTREAM_SYNC.md)。

## Windows 快速使用

### 1. 直接下载（推荐，免编译）

前往本仓库 **[Releases](https://github.com/ytccheng/finny/releases)** 页面下载最新版 `finny-windows-x64.zip`（由 GitHub Actions 自动使用原生 MSVC 编译打包），解压到**纯英文路径**（例如 `C:\Finny\`）即可直接运行。

如需自行在 Windows 本机从源码编译，请务必将仓库放在**纯英文路径**（例如 `C:\src\finny`），并使用原生 **MSVC 工具链**（`x86_64-pc-windows-msvc`，避免 MinGW 缺少 `dlltool`/`gcc` 及中文路径报错）：

```powershell
cargo build --release --manifest-path crates/Cargo.toml --bin kalino
cargo build --release --manifest-path client/win/Cargo.toml --bin kalino-agent
```

（Linux / WSL 交叉编译可执行 `bash scripts/build-windows.sh`。）

### 2. 启动 Finny

确保 `finny.exe` 与 `kalino-agent.exe` 在同一目录，在 PowerShell 中运行：

```powershell
# 首次登录模型（支持 ChatGPT / DeepSeek / Claude / Gemini / 本地 Ollama 等）
.\finny.exe login

# 直接启动 Finny（默认开启 Q 版桌宠 + 真人神经语音 + 精准点击模式）
.\finny.exe --lang zh
```

### 3. 可选：接入高准确率云端语音识别（ASR）与超拟真云端配音（TTS）

默认开箱即用、零 Key 免费。如果你想进一步提升中文口语识别率或换用自定义真人音色，可在配置文件 `%USERPROFILE%\.config\kalino\companion.json`（Linux/macOS 同为 `~/.config/kalino/companion.json`）中添加以下可选字段（以硅基流动为例，也兼容 OpenAI / Groq 等任意 OpenAI 协议接口）：

```json
{
  "custom_asr_url": "https://api.siliconflow.cn/v1/audio/transcriptions",
  "custom_asr_key": "sk-你的Key",
  "custom_asr_model": "FunAudioLLM/SenseVoiceSmall",
  "custom_asr_lang": "zh",
  "custom_tts_url": "https://api.siliconflow.cn/v1/audio/speech",
  "custom_tts_key": "sk-你的Key",
  "custom_tts_model": "FunAudioLLM/CosyVoice2-0.5B",
  "custom_tts_voice": "FunAudioLLM/CosyVoice2-0.5B:anna"
}
```

> 也可通过环境变量 `FINNY_ASR_URL` / `FINNY_ASR_KEY` / `FINNY_ASR_MODEL` 和 `FINNY_TTS_URL` / `FINNY_TTS_KEY` / `FINNY_TTS_MODEL` / `FINNY_TTS_VOICE` 临时指定；网络异常时会自动无缝回落到本地语音识别和 Edge / Windows 语音。

### 常用启动参数

| 参数 | 说明 |
|---|---|
| `--voice <id>` | 启动音色：`female_cute` / `female_cool` / `female_warm` / `male_cute` / `male_cool` / `male_warm` |
| `--outfit <id>` | 启动装扮：`ocean` / `sakura` / `mint` / `lavender` / `honey` / `noir` |
| `--effect <id>` | 启动特效：`aura` / `sparkle` / `cyber` / `flame` / `minimal` |
| `--no-tts` | 关闭语音播报（仅保留文字气泡） |
| `--no-pet` | 关闭桌宠，退回原版右侧聊天面板界面 |
| `--hand-stop` | 恢复原版“动鼠标/按键即自动暂停”行为 |
| `--fast-partial` | 开启半句抢跑模式（追求极速响应，可能略降识别准确度） |
| `--jpeg` | 使用压缩 JPEG 截图（带宽较慢时可选，默认无损 PNG 更清晰） |

### 语音快捷口令

随时说出以下口令即可零延迟生效（执行任务期间也不会打断后台动作）：
- 停止任务：“停止”、“停下”、“别动”、“暂停”
- 截屏录屏：“截图 / 帮我截个图 / 截屏”、“开始录屏 / 帮我录一下屏”、“停止录屏 / 结束录屏 / 录完了”
- 长期记忆：“记住，以后……”、“忘掉关于……的记忆”、“清空记忆”
- 切换音色：“换可爱女声”、“换冷淡男声”、“换热情女声”、“换个声音”等
- 切换装扮：“换樱花粉装扮”、“换薄荷装扮”、“换星空紫装扮”、“换奶油金装扮”、“换暗夜黑装扮”、“换深海蓝装扮”
- 切换特效：“换星光特效”、“换赛博特效”、“换火焰特效”、“换光环特效”、“换极简特效”
- 桌宠动作：“原地待机”、“自由跑动”、“静音”、“开启语音”

## 开源致谢与协议

Finny 基于 [`anycua/kalino`](https://github.com/anycua/kalino) 进行二次开发，遵循相同的 **Apache-2.0** 开源协议。感谢 Kalino 团队打造的优秀本地语音与计算机操作核心！
