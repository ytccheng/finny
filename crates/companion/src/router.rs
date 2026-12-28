//! Zero-latency local command matcher (negation-aware stop & companion controls)
//! and side-channel LLM prompt builder / reply parser.

use crate::persona::{EffectId, OutfitId, VoicePersona};
use crate::snapshot::ProgressSnapshot;
use kalino_base::lexicon;

/// Commands handled locally with zero LLM latency (both idle and while working).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LocalCommand {
    Stop,
    SetVoice(VoicePersona),
    SetOutfit(OutfitId),
    SetEffect(EffectId),
    SetRoam(bool),
    SetMute(bool),
    Screenshot,
    StartRecord,
    StopRecord,
    CycleVoice,
}

/// Classification outcome from the mid-task side-channel LLM router.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SideRoute {
    Feedback(String),
    Modify { ack: String, text: String },
    Ignore,
}

const ZH_NEGATION_PREFIXES: &[&str] = &[
    "千万不要",
    "一定不要",
    "不需要",
    "千万别",
    "一定别",
    "可别",
    "不要再",
    "不用再",
    "不要",
    "不用",
    "不必",
    "不许",
    "无需",
    "无须",
    "别再",
    "别",
    "莫",
    "勿",
];

const ZH_STOP_STEMS: &[&str] = &[
    "取消当前任务",
    "全部停止",
    "停止执行",
    "停止任务",
    "停掉任务",
    "取消任务",
    "中止任务",
    "停下来",
    "停一下",
    "停一停",
    "停止",
    "停下",
    "停手",
    "停掉",
    "暂停",
    "取消",
    "中止",
    "停住",
    "停吧",
    "停了",
    "停停",
    "停",
];

const EN_NEGATED_STOPS: &[&str] = &[
    "please don't stop",
    "please do not stop",
    "please don't pause",
    "please do not pause",
    "please don't cancel",
    "please do not cancel",
    "no need to stop",
    "no need to pause",
    "no need to cancel",
    "don't cancel task",
    "do not cancel task",
    "don't stop",
    "dont stop",
    "do not stop",
    "don't pause",
    "dont pause",
    "do not pause",
    "don't cancel",
    "dont cancel",
    "do not cancel",
    "don't wait",
    "dont wait",
    "do not wait",
    "never stop",
    "never pause",
    "never cancel",
];

fn normalize_lower(text: &str) -> String {
    text.to_lowercase().replace(['\u{2019}', '\u{2018}'], "'")
}

fn blank_phrase(haystack: &str, needle: &str) -> String {
    if !haystack.contains(needle) {
        return haystack.to_string();
    }
    let spaces = " ".repeat(needle.chars().count());
    haystack.replace(needle, &spaces)
}

/// Blank out Chinese and English negated stop phrases (e.g. `"别停"`, `"don't stop"`)
/// while preserving genuine stop commands such as `"别动"` and `"停止"`.
fn strip_negated_stops(text: &str) -> String {
    let mut out = normalize_lower(text);
    for &phrase in EN_NEGATED_STOPS {
        out = blank_phrase(&out, phrase);
    }
    for &prefix in ZH_NEGATION_PREFIXES {
        for &stem in ZH_STOP_STEMS {
            let pat = format!("{prefix}{stem}");
            out = blank_phrase(&out, &pat);
        }
    }
    out
}

fn has_ascii_word(lower: &str, word: &str) -> bool {
    lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .any(|tok| tok == word)
}

fn contains_any(text: &str, patterns: &[&str]) -> bool {
    patterns.iter().any(|p| text.contains(p))
}

fn match_roam(lower: &str, bare: &str) -> Option<bool> {
    const ROAM_OFF_ZH: &[&str] = &[
        "原地待机",
        "停在原地",
        "固定位置",
        "别乱跑",
        "不要乱跑",
        "不要走动",
        "停止跑动",
        "关闭跑动",
        "安静待着",
        "乖乖待着",
    ];
    const ROAM_OFF_EN: &[&str] = &[
        "stay still",
        "stop roaming",
        "stay put",
        "disable roam",
        "roam off",
    ];
    const ROAM_ON_ZH: &[&str] = &[
        "自由跑动",
        "自由活动",
        "自由巡逻",
        "开始跑动",
        "打开跑动",
        "开启跑动",
        "到处走走",
    ];
    const ROAM_ON_EN: &[&str] = &[
        "start roaming",
        "roam freely",
        "enable roam",
        "roam on",
        "free roam",
    ];

    if contains_any(bare, ROAM_OFF_ZH)
        || contains_any(lower, ROAM_OFF_EN)
        || matches!(bare, "别跑了" | "不要跑" | "不要跑了")
    {
        return Some(false);
    }
    if contains_any(bare, ROAM_ON_ZH)
        || contains_any(lower, ROAM_ON_EN)
        || matches!(bare, "随便跑" | "可以跑了")
    {
        return Some(true);
    }
    None
}

fn match_mute(lower: &str, bare: &str) -> Option<bool> {
    const UNMUTE_ZH: &[&str] = &[
        "取消静音",
        "解除静音",
        "关闭静音",
        "不要静音",
        "别静音",
        "不用静音",
        "打开声音",
        "开启声音",
        "打开语音",
        "开启语音",
        "恢复语音",
        "恢复声音",
        "继续说话",
        "可以说话了",
        "开声音",
    ];
    const UNMUTE_EN: &[&str] = &[
        "don't mute",
        "dont mute",
        "do not mute",
        "never mute",
        "turn on voice",
        "enable voice",
        "enable tts",
        "sound on",
    ];
    if contains_any(bare, UNMUTE_ZH)
        || contains_any(lower, UNMUTE_EN)
        || has_ascii_word(lower, "unmute")
    {
        return Some(false);
    }

    const MUTE_ZH: &[&str] = &[
        "开启静音",
        "打开静音",
        "先静音",
        "静音",
        "关闭声音",
        "关掉声音",
        "关闭语音",
        "关掉语音",
        "别说话",
        "不要说话",
        "闭嘴",
    ];
    const MUTE_EN: &[&str] = &[
        "mute voice",
        "turn off voice",
        "disable voice",
        "disable tts",
        "be quiet",
        "shut up",
    ];
    if contains_any(bare, MUTE_ZH)
        || contains_any(lower, MUTE_EN)
        || has_ascii_word(lower, "mute")
    {
        return Some(true);
    }
    None
}

fn is_stop_command(text: &str) -> bool {
    let sanitized = strip_negated_stops(text);
    if lexicon::count_stops(&sanitized) > 0 {
        return true;
    }

    let bare_sanitized = lexicon::bare(&sanitized);
    const EXPLICIT_TASK_STOPS_ZH: &[&str] = &[
        "停止任务",
        "停止执行",
        "停掉任务",
        "取消当前任务",
        "中止任务",
        "全部停止",
    ];
    if contains_any(&bare_sanitized, EXPLICIT_TASK_STOPS_ZH) {
        return true;
    }

    matches!(
        bare_sanitized.as_str(),
        "pause" | "pauseit" | "pausenow" | "stoptask" | "stopnow" | "canceltask"
    )
}

fn match_voice(lower: &str, bare: &str) -> Option<VoicePersona> {
    let has_voice_noun = contains_any(
        bare,
        &[
            "男声", "女声", "男音", "女音", "音色", "声音", "声线", "语音", "配音", "御姐音",
            "御姐声", "少年音", "少年声",
        ],
    ) || contains_any(lower, &["voice", "persona"]);
    let has_switch_verb = contains_any(bare, &["换", "切", "改", "用", "变成", "调成", "设成"])
        || contains_any(lower, &["switch", "change", "set"]);

    // Direct preset ID match (standalone or with switch/voice context)
    for &persona in VoicePersona::all() {
        let id = persona.id();
        if lower.trim() == id || ((has_voice_noun || has_switch_verb) && lower.contains(id)) {
            return Some(persona);
        }
    }

    // Require an explicit voice noun / voice shorthand so normal desktop tasks
    // mentioning gender + style (e.g. wallpapers or clothing) are never hijacked.
    if !has_voice_noun {
        return None;
    }

    // Explicit persona names or iconic voice shorthands
    if contains_any(bare, &["清冷御姐", "御姐音", "御姐声"]) {
        return Some(VoicePersona::FemaleCool);
    }
    if contains_any(bare, &["阳光少年", "少年音", "少年声"]) {
        return Some(VoicePersona::MaleCute);
    }
    if contains_any(bare, &["高冷沉稳"]) {
        return Some(VoicePersona::MaleCool);
    }

    let is_male = contains_any(bare, &["男声", "男生", "男音", "少年", "小哥哥", "大叔", "帅哥", "男"])
        || has_ascii_word(lower, "male")
        || has_ascii_word(lower, "boy")
        || has_ascii_word(lower, "man");
    let is_female = contains_any(bare, &["女声", "女生", "女音", "妹子", "小姐姐", "御姐", "萝莉", "少女", "萌妹", "女"])
        || has_ascii_word(lower, "female")
        || has_ascii_word(lower, "girl")
        || has_ascii_word(lower, "woman");

    let is_cute = contains_any(bare, &["可爱", "软萌", "萌", "甜", "俏皮", "活泼"])
        || has_ascii_word(lower, "cute")
        || has_ascii_word(lower, "sweet");
    let is_cool = contains_any(bare, &["冷淡", "高冷", "清冷", "沉稳", "冷静", "冰冷", "冷酷", "酷"])
        || has_ascii_word(lower, "cool")
        || has_ascii_word(lower, "calm")
        || has_ascii_word(lower, "cold");
    let is_warm = contains_any(bare, &["热情", "元气", "开朗", "温暖", "爽朗", "热心"])
        || has_ascii_word(lower, "warm")
        || has_ascii_word(lower, "energetic")
        || has_ascii_word(lower, "cheerful");

    match (is_female, is_male, is_cute, is_cool, is_warm) {
        (true, false, true, _, _) => Some(VoicePersona::FemaleCute),
        (true, false, _, true, _) => Some(VoicePersona::FemaleCool),
        (true, false, _, _, true) => Some(VoicePersona::FemaleWarm),
        (false, true, true, _, _) => Some(VoicePersona::MaleCute),
        (false, true, _, true, _) => Some(VoicePersona::MaleCool),
        (false, true, _, _, true) => Some(VoicePersona::MaleWarm),
        // Explicit full Chinese style + voice noun without gender defaults to female for cute/warm
        (false, false, true, false, false) if contains_any(bare, &["软萌可爱"]) => {
            Some(VoicePersona::FemaleCute)
        }
        (false, false, false, false, true) if contains_any(bare, &["元气热情"]) => {
            Some(VoicePersona::FemaleWarm)
        }
        _ => None,
    }
}

fn match_outfit(lower: &str, bare: &str) -> Option<OutfitId> {
    let has_outfit_noun = contains_any(
        bare,
        &[
            "装扮", "皮肤", "衣服", "换装", "配色", "裙子", "套装", "外观", "造型",
        ],
    ) || contains_any(lower, &["outfit", "skin", "dress", "costume", "theme"]);
    let has_switch_verb = contains_any(bare, &["换", "切", "穿", "用"])
        || contains_any(lower, &["switch", "change", "wear", "set"]);

    // Distinctive outfit names match with either outfit noun or switch verb
    if has_outfit_noun || has_switch_verb {
        if contains_any(bare, &["深海蓝鲸", "深海蓝", "蓝鲸", "经典蓝"]) || has_ascii_word(lower, "ocean") {
            return Some(OutfitId::Ocean);
        }
        if contains_any(bare, &["樱花粉甜心", "樱花粉", "樱花", "甜心粉", "蜜桃粉"]) || has_ascii_word(lower, "sakura") {
            return Some(OutfitId::Sakura);
        }
        if contains_any(bare, &["薄荷海盐苏打", "薄荷海盐", "薄荷青", "薄荷绿", "薄荷", "海盐苏打"])
            || has_ascii_word(lower, "mint")
        {
            return Some(OutfitId::Mint);
        }
        if contains_any(bare, &["星空薰衣草", "薰衣草", "香芋紫", "星空紫"])
            || has_ascii_word(lower, "lavender")
        {
            return Some(OutfitId::Lavender);
        }
        if contains_any(bare, &["奶油布丁金", "奶油布丁", "布丁金", "蜜糖金", "奶油金", "焦糖"])
            || has_ascii_word(lower, "honey")
        {
            return Some(OutfitId::Honey);
        }
        if contains_any(bare, &["暗夜哥特黑", "暗夜哥特", "哥特黑", "哥特", "暗夜", "曜黑"])
            || has_ascii_word(lower, "noir")
        {
            return Some(OutfitId::Noir);
        }
    }

    // Generic color words only match when paired with an explicit outfit noun
    if has_outfit_noun {
        if contains_any(bare, &["默认装扮", "海蓝", "蓝色", "蓝"]) {
            return Some(OutfitId::Ocean);
        }
        if contains_any(bare, &["粉红", "粉色", "粉"]) {
            return Some(OutfitId::Sakura);
        }
        if contains_any(bare, &["浅绿", "绿色", "绿"]) {
            return Some(OutfitId::Mint);
        }
        if contains_any(bare, &["紫色", "紫"]) {
            return Some(OutfitId::Lavender);
        }
        if contains_any(bare, &["金色", "黄色", "金"]) {
            return Some(OutfitId::Honey);
        }
        if contains_any(bare, &["黑色", "黑"]) {
            return Some(OutfitId::Noir);
        }
    }

    None
}

fn match_effect(lower: &str, bare: &str) -> Option<EffectId> {
    // Explicit self-contained English pet-effect disable phrases (never generic "no effect")
    const DISABLE_EN_PET_EFFECT: &[&str] = &[
        "turn off pet effect",
        "turn off pet effects",
        "disable pet effect",
        "disable pet effects",
    ];
    if contains_any(lower, DISABLE_EN_PET_EFFECT) {
        return Some(EffectId::Minimal);
    }

    let has_disable_effect_target = contains_any(
        bare,
        &[
            "特效", "光效", "粒子", "光环", "拖尾", "星光", "赛博脉冲", "元气冲刺", "声波光环",
        ],
    ) || has_ascii_word(lower, "vfx")
        || has_ascii_word(lower, "fx");
    let has_disable_verb = contains_any(
        bare,
        &[
            "关闭", "关掉", "取消", "不要", "不用", "别开", "别用", "无特效", "没特效", "去特效",
            "去掉",
        ],
    ) || contains_any(lower, &["turn off", "disable"]);

    if has_disable_effect_target && has_disable_verb {
        return Some(EffectId::Minimal);
    }

    let has_effect_noun = contains_any(bare, &["特效", "光效", "粒子", "光环", "拖尾"])
        || has_ascii_word(lower, "effect")
        || has_ascii_word(lower, "effects")
        || has_ascii_word(lower, "vfx")
        || has_ascii_word(lower, "fx");

    if !has_effect_noun {
        return None;
    }

    if contains_any(bare, &["极简纯净", "极简", "纯净"]) || has_ascii_word(lower, "minimal") {
        return Some(EffectId::Minimal);
    }
    if contains_any(bare, &["星光拖尾", "星光", "星星", "闪星", "泡泡"])
        || has_ascii_word(lower, "sparkle")
    {
        return Some(EffectId::Sparkle);
    }
    if contains_any(bare, &["赛博脉冲", "赛博", "霓虹", "脉冲", "科技"])
        || has_ascii_word(lower, "cyber")
    {
        return Some(EffectId::Cyber);
    }
    if contains_any(bare, &["元气冲刺", "火焰", "冲刺", "火花", "流光"])
        || has_ascii_word(lower, "flame")
    {
        return Some(EffectId::Flame);
    }
    if contains_any(bare, &["声波光环", "声波", "光环", "默认特效"])
        || has_ascii_word(lower, "aura")
    {
        return Some(EffectId::Aura);
    }

    None
}

fn match_record(lower: &str, bare: &str) -> Option<LocalCommand> {
    const STOP_REC_ZH: &[&str] = &[
        "停止录屏",
        "停掉录屏",
        "结束录屏",
        "关闭录屏",
        "关掉录屏",
        "停止录制",
        "结束录制",
        "停掉录制",
        "停止录像",
        "结束录像",
        "录屏停止",
        "录屏结束",
        "别录屏了",
        "不要录屏了",
        "不录屏了",
        "别录了",
        "不录了",
        "录好了",
        "录完了",
    ];
    const STOP_REC_EN: &[&str] = &[
        "stop recording",
        "end recording",
        "finish recording",
        "stop screen recording",
        "stop screen record",
    ];
    if contains_any(bare, STOP_REC_ZH) || contains_any(lower, STOP_REC_EN) {
        return Some(LocalCommand::StopRecord);
    }

    // Negation guard for starting a recording
    const NEGATED_REC_ZH: &[&str] = &[
        "别录屏",
        "不要录屏",
        "不用录屏",
        "不要开始录屏",
        "别开始录屏",
        "不用开始录屏",
        "不要录制",
        "别录制",
    ];
    const NEGATED_REC_EN: &[&str] = &[
        "don't record",
        "dont record",
        "do not record",
        "no recording",
    ];
    if contains_any(bare, NEGATED_REC_ZH) || contains_any(lower, NEGATED_REC_EN) {
        return None;
    }

    // Compound workflow guard (e.g. "把录屏发给小明" / "打开录屏文件夹")
    const COMPOUND_REC_ZH: &[&str] = &[
        "发给", "发送", "传给", "分享", "上传", "打开", "播放", "查看", "删除", "删掉", "剪辑",
        "编辑", "重命名", "刚才", "那个", "这段", "文件夹", "目录", "软件",
    ];
    const COMPOUND_REC_EN: &[&str] = &[
        "send", "share", "upload", "open", "play", "delete", "edit", "folder", "last recording",
    ];
    if contains_any(bare, COMPOUND_REC_ZH) || contains_any(lower, COMPOUND_REC_EN) {
        return None;
    }

    const START_REC_ZH: &[&str] = &[
        "开始录屏",
        "启动录屏",
        "开启录屏",
        "录屏",
        "录个屏",
        "录一下屏",
        "录制屏幕",
        "开始录制屏幕",
        "录一下屏幕",
        "开始录像",
    ];
    const START_REC_EN: &[&str] = &[
        "start recording",
        "record screen",
        "record my screen",
        "start screen recording",
        "screen record",
    ];
    if contains_any(bare, START_REC_ZH) || contains_any(lower, START_REC_EN) {
        return Some(LocalCommand::StartRecord);
    }
    None
}

fn match_screenshot(lower: &str, bare: &str) -> Option<LocalCommand> {
    const NEGATED_SHOT_ZH: &[&str] = &[
        "别截图",
        "不要截图",
        "不用截图",
        "别截屏",
        "不要截屏",
        "不用截屏",
        "别截",
        "不要截",
    ];
    const NEGATED_SHOT_EN: &[&str] = &[
        "don't screenshot",
        "dont screenshot",
        "do not screenshot",
        "don't take a screenshot",
        "do not take a screenshot",
        "no screenshot",
    ];
    if contains_any(bare, NEGATED_SHOT_ZH) || contains_any(lower, NEGATED_SHOT_EN) {
        return None;
    }

    // Compound workflow guard: multi-step tasks involving an image/screenshot go to the planner
    const COMPOUND_SHOT_ZH: &[&str] = &[
        "发给", "发送", "传给", "分享", "粘贴到", "放到", "放进", "拖到", "上传", "打开", "查看",
        "看看", "删除", "删掉", "编辑", "裁剪", "标注", "翻译", "识别", "分析", "刚才", "那张",
        "这张", "文件夹", "目录", "工具",
    ];
    const COMPOUND_SHOT_EN: &[&str] = &[
        "send", "share", "paste", "upload", "open", "delete", "crop", "edit", "translate",
        "folder", "that screenshot", "last screenshot", "previous screenshot",
    ];
    if contains_any(bare, COMPOUND_SHOT_ZH) || contains_any(lower, COMPOUND_SHOT_EN) {
        return None;
    }

    const SHOT_ZH: &[&str] = &[
        "截图",
        "截屏",
        "截个图",
        "截个屏",
        "截一下图",
        "截一下屏",
        "截一张图",
        "截一张屏",
        "截张图",
        "截张屏",
        "拍个屏",
        "抓取屏幕",
        "截取屏幕",
    ];
    const SHOT_EN: &[&str] = &[
        "screenshot",
        "take a screenshot",
        "capture screen",
        "capture the screen",
        "screen capture",
        "screen shot",
    ];
    if contains_any(bare, SHOT_ZH) || contains_any(lower, SHOT_EN) {
        return Some(LocalCommand::Screenshot);
    }
    None
}

fn match_cycle_voice(lower: &str, bare: &str) -> bool {
    // Do not hijack video/audio/file editing desktop tasks.
    const EXTERNAL_MEDIA_ZH: &[&str] = &[
        "剪映", "视频", "文件", "音乐", "录音", "配乐", "音频", "微信", "发给", "播放", "下载",
    ];
    const EXTERNAL_MEDIA_EN: &[&str] = &["video", "audio file", "music", "song", "record", "clip"];
    if contains_any(bare, EXTERNAL_MEDIA_ZH) || contains_any(lower, EXTERNAL_MEDIA_EN) {
        return false;
    }

    // Explicit generic voice-switch or "sound more human / less robotic" feedback about Finny itself
    const CYCLE_ZH: &[&str] = &[
        "换个声音",
        "换一个声音",
        "换一种声音",
        "换个音色",
        "换一种音色",
        "换个声线",
        "换个语音",
        "换个配音",
        "换个好听的声音",
        "换个正常的声音",
        "换个自然的声音",
        "声音像机器",
        "声音太机械",
        "机器的声音",
        "机器人声音",
        "机器声",
        "机器味",
        "太机械了",
        "像人一点",
        "像真人一点",
        "正常一点的声音",
        "自然一点的声音",
        "声音不好听",
        "声音太难听",
        "别用机器声",
    ];
    const CYCLE_EN: &[&str] = &[
        "change voice",
        "switch voice",
        "next voice",
        "another voice",
        "sound more human",
        "sound more natural",
        "less robotic",
    ];
    contains_any(bare, CYCLE_ZH) || contains_any(lower, CYCLE_EN)
}

/// Match zero-latency stop phrases and local companion control commands.
/// Respects Chinese and English negations such as `"别停"` and `"don't stop"`.
pub fn match_local_command(text: &str) -> Option<LocalCommand> {
    if lexicon::says_nothing(text) {
        return None;
    }

    let lower = normalize_lower(text);
    let bare = lexicon::bare(text);

    // Handle explicit roam-off and stop-recording phrases containing stop words before generic stop check
    if contains_any(&bare, &["停止跑动", "停在原地"]) || contains_any(&lower, &["stop roaming"]) {
        return Some(LocalCommand::SetRoam(false));
    }
    if let Some(rec) = match_record(&lower, &bare) {
        return Some(rec);
    }

    if is_stop_command(text) {
        return Some(LocalCommand::Stop);
    }
    if let Some(shot) = match_screenshot(&lower, &bare) {
        return Some(shot);
    }
    if let Some(muted) = match_mute(&lower, &bare) {
        return Some(LocalCommand::SetMute(muted));
    }
    if let Some(roam) = match_roam(&lower, &bare) {
        return Some(LocalCommand::SetRoam(roam));
    }
    if let Some(voice) = match_voice(&lower, &bare) {
        return Some(LocalCommand::SetVoice(voice));
    }
    if match_cycle_voice(&lower, &bare) {
        return Some(LocalCommand::CycleVoice);
    }
    if let Some(outfit) = match_outfit(&lower, &bare) {
        return Some(LocalCommand::SetOutfit(outfit));
    }
    if let Some(effect) = match_effect(&lower, &bare) {
        return Some(LocalCommand::SetEffect(effect));
    }

    None
}

/// Build the compact single-turn prompt sent to `Planner::side_reply` while a task is running.
pub fn build_side_prompt(
    persona: VoicePersona,
    snap: &ProgressSnapshot,
    user_text: &str,
) -> String {
    let spec = persona.spec();
    let recent = if snap.recent_steps.is_empty() {
        "无".to_string()
    } else {
        snap.recent_steps.join(" -> ")
    };
    let goal = if snap.goal.trim().is_empty() {
        "（未知目标）"
    } else {
        snap.goal.trim()
    };
    let status = if snap.status.trim().is_empty() {
        "working"
    } else {
        snap.status.trim()
    };
    let current_step = if snap.current_step.trim().is_empty() {
        "正在推进当前步骤"
    } else {
        snap.current_step.trim()
    };

    format!(
        "人设：{label}\n风格要求：{system_prompt}\n\n\
当前后台任务快照：\n\
- 任务目标：{goal}\n\
- 当前状态：{status}\n\
- 已完成步数：{steps_done}\n\
- 最近步骤：{recent}\n\
- 当前步骤：{current_step}\n\n\
用户刚才说：{user_text}\n\n\
请判断用户意图，并严格只输出单行结果（不要 Markdown 代码块或多余解释）：\n\
1. 询问进度、闲聊、问细节、或明确说别停：输出 FEEDBACK|<符合当前人设的简短口语回复，1-2句话>\n\
2. 明确要求修改当前任务目标/对象（如改发给别人、换个保存格式）：输出 MODIFY|<一句简短人设确认话术>\n\
3. 旁人对话、杂音或无意义语气词：输出 IGNORE|",
        label = spec.label,
        system_prompt = spec.system_prompt,
        steps_done = snap.steps_done,
        user_text = user_text.trim(),
    )
}

fn strip_tag_prefix<'a>(line: &'a str, tag: &str) -> Option<&'a str> {
    let head = line.get(..tag.len())?;
    if !head.eq_ignore_ascii_case(tag) {
        return None;
    }
    let rest = line.get(tag.len()..)?.trim_start();
    rest.strip_prefix('|').or_else(|| rest.strip_prefix('｜'))
}

/// Parse the LLM's side-channel reply into a [`SideRoute`], falling back to a persona-styled
/// progress report when the output is empty or malformed.
pub fn parse_side_reply(
    raw: &str,
    persona: VoicePersona,
    snap: &ProgressSnapshot,
    user_text: &str,
) -> SideRoute {
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("```") {
            continue;
        }
        if let Some(body) = strip_tag_prefix(trimmed, "FEEDBACK") {
            let msg = body.trim();
            return if msg.is_empty() {
                SideRoute::Feedback(persona.fallback_progress(snap))
            } else {
                SideRoute::Feedback(msg.to_string())
            };
        }
        if let Some(body) = strip_tag_prefix(trimmed, "MODIFY") {
            let ack = body.trim();
            let ack_text = if ack.is_empty() {
                "收到，马上调整！".to_string()
            } else {
                ack.to_string()
            };
            return SideRoute::Modify {
                ack: ack_text,
                text: user_text.trim().to_string(),
            };
        }
        if strip_tag_prefix(trimmed, "IGNORE").is_some() || trimmed.eq_ignore_ascii_case("IGNORE") {
            return SideRoute::Ignore;
        }
    }

    SideRoute::Feedback(persona.fallback_progress(snap))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_negated_stop_does_not_stop() {
        assert_eq!(match_local_command("别停，现在进行到哪一步了？"), None);
        assert_eq!(match_local_command("不要停，继续做完"), None);
        assert_eq!(match_local_command("别停下，告诉我进度"), None);
        assert_eq!(match_local_command("不用暂停，我就问一下"), None);
        assert_eq!(match_local_command("别再停了，继续吧"), None);
        assert_eq!(match_local_command("别取消当前任务"), None);
        assert_eq!(match_local_command("不要中止任务"), None);
        assert_eq!(match_local_command("不要全部停止"), None);
        assert_eq!(match_local_command("don't stop, what step are you on?"), None);
        assert_eq!(match_local_command("don\u{2019}t stop, keep going"), None);
        assert_eq!(match_local_command("do not pause"), None);
        assert_eq!(match_local_command("don't cancel"), None);
        assert_eq!(match_local_command("do not cancel"), None);
        assert_eq!(match_local_command("don\u{2019}t cancel task"), None);

        assert_eq!(match_local_command("停止"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("先停一下"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("停下"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("暂停"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("别动"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("stop"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("取消当前任务"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("中止任务"), Some(LocalCommand::Stop));
        assert_eq!(match_local_command("全部停止"), Some(LocalCommand::Stop));
    }

    #[test]
    fn test_local_voice_outfit_effect_commands() {
        assert_eq!(
            match_local_command("换个冷淡男声"),
            Some(LocalCommand::SetVoice(VoicePersona::MaleCool))
        );
        assert_eq!(
            match_local_command("切可爱女声"),
            Some(LocalCommand::SetVoice(VoicePersona::FemaleCute))
        );
        assert_eq!(
            match_local_command("换个御姐音"),
            Some(LocalCommand::SetVoice(VoicePersona::FemaleCool))
        );
        assert_eq!(
            match_local_command("switch to female warm voice"),
            Some(LocalCommand::SetVoice(VoicePersona::FemaleWarm))
        );
        assert_eq!(
            match_local_command("换个阳光少年音"),
            Some(LocalCommand::SetVoice(VoicePersona::MaleCute))
        );
        assert_eq!(
            match_local_command("换个热情男声"),
            Some(LocalCommand::SetVoice(VoicePersona::MaleWarm))
        );

        assert_eq!(
            match_local_command("换樱花粉装扮"),
            Some(LocalCommand::SetOutfit(OutfitId::Sakura))
        );
        assert_eq!(
            match_local_command("换薄荷海盐装扮"),
            Some(LocalCommand::SetOutfit(OutfitId::Mint))
        );
        assert_eq!(
            match_local_command("切换星空薰衣草皮肤"),
            Some(LocalCommand::SetOutfit(OutfitId::Lavender))
        );
        assert_eq!(
            match_local_command("换奶油布丁装扮"),
            Some(LocalCommand::SetOutfit(OutfitId::Honey))
        );
        assert_eq!(
            match_local_command("换暗夜哥特装扮"),
            Some(LocalCommand::SetOutfit(OutfitId::Noir))
        );
        assert_eq!(
            match_local_command("换深海蓝鲸装扮"),
            Some(LocalCommand::SetOutfit(OutfitId::Ocean))
        );

        assert_eq!(
            match_local_command("切换星光特效"),
            Some(LocalCommand::SetEffect(EffectId::Sparkle))
        );
        assert_eq!(
            match_local_command("切换赛博脉冲特效"),
            Some(LocalCommand::SetEffect(EffectId::Cyber))
        );
        assert_eq!(
            match_local_command("换火焰特效"),
            Some(LocalCommand::SetEffect(EffectId::Flame))
        );
        assert_eq!(
            match_local_command("关闭特效"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("关闭光环"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("关掉星光"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("不要特效"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("打开声波光环"),
            Some(LocalCommand::SetEffect(EffectId::Aura))
        );

        assert_eq!(match_local_command("原地待机"), Some(LocalCommand::SetRoam(false)));
        assert_eq!(match_local_command("停止跑动"), Some(LocalCommand::SetRoam(false)));
        assert_eq!(match_local_command("停在原地"), Some(LocalCommand::SetRoam(false)));
        assert_eq!(match_local_command("stop roaming"), Some(LocalCommand::SetRoam(false)));
        assert_eq!(match_local_command("自由跑动"), Some(LocalCommand::SetRoam(true)));
        assert_eq!(match_local_command("静音"), Some(LocalCommand::SetMute(true)));
        assert_eq!(match_local_command("取消静音"), Some(LocalCommand::SetMute(false)));
        assert_eq!(match_local_command("不要静音"), Some(LocalCommand::SetMute(false)));
        assert_eq!(match_local_command("don't mute"), Some(LocalCommand::SetMute(false)));
        assert_eq!(match_local_command("do not mute"), Some(LocalCommand::SetMute(false)));
        assert_eq!(match_local_command("don\u{2019}t mute"), Some(LocalCommand::SetMute(false)));
        assert_eq!(match_local_command("unmute"), Some(LocalCommand::SetMute(false)));

        assert_eq!(
            match_local_command("turn off pet effects"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("minimal effect"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );
        assert_eq!(
            match_local_command("minimal effects"),
            Some(LocalCommand::SetEffect(EffectId::Minimal))
        );

        // Normal desktop requests and mid-task feedback must NOT be hijacked as local commands
        assert_eq!(match_local_command("minimal effective dose"), None);
        assert_eq!(match_local_command("帮我打开浏览器查一下今天天气"), None);
        assert_eq!(match_local_command("把表格里的字体改成黑色"), None);
        assert_eq!(match_local_command("check my commute time"), None);
        assert_eq!(match_local_command("帮我换个可爱的女生壁纸"), None);
        assert_eq!(match_local_command("帮我把衣服换个酷一点的男款"), None);
        assert_eq!(match_local_command("不要跑这个测试"), None);
        assert_eq!(match_local_command("that click had no effect"), None);
        assert_eq!(match_local_command("this setting has no effect"), None);
        assert_eq!(match_local_command("把PPT里的动画效果去掉"), None);
        assert_eq!(match_local_command("取消图片阴影效果"), None);
        assert_eq!(match_local_command("不用看效果了，直接发出去"), None);
        assert_eq!(match_local_command("关闭过渡效果"), None);
        assert_eq!(match_local_command("disable the effective date filter"), None);
        assert_eq!(match_local_command("turn off sound effects"), None);
    }

    #[test]
    fn test_parse_side_reply_modes_and_fallback() {
        let persona = VoicePersona::FemaleCute;
        let snap = ProgressSnapshot {
            goal: "整理季度报表".into(),
            status: "working".into(),
            steps_done: 2,
            recent_steps: vec!["打开表格".into(), "整理第二步".into()],
            current_step: "核对汇总".into(),
            updated_at: 10.0,
        };

        assert_eq!(
            parse_side_reply("FEEDBACK|正在整理第二步啦", persona, &snap, "现在到哪一步了？"),
            SideRoute::Feedback("正在整理第二步啦".into())
        );

        assert_eq!(
            parse_side_reply("FEEDBACK | 正在处理第二步啦", persona, &snap, "现在到哪一步了？"),
            SideRoute::Feedback("正在处理第二步啦".into())
        );

        assert_eq!(
            parse_side_reply("```\nFEEDBACK｜正在核对汇总哦！\n```", persona, &snap, "进度呢"),
            SideRoute::Feedback("正在核对汇总哦！".into())
        );

        assert_eq!(
            parse_side_reply("MODIFY|收到，马上改！", persona, &snap, "别发给张三了改发李四"),
            SideRoute::Modify {
                ack: "收到，马上改！".into(),
                text: "别发给张三了改发李四".into(),
            }
        );

        assert_eq!(
            parse_side_reply("MODIFY ｜ 收到，马上改", persona, &snap, "改发李四"),
            SideRoute::Modify {
                ack: "收到，马上改".into(),
                text: "改发李四".into(),
            }
        );

        assert_eq!(
            parse_side_reply("IGNORE|", persona, &snap, "嗯哼"),
            SideRoute::Ignore
        );
        assert_eq!(
            parse_side_reply("IGNORE |", persona, &snap, "嗯哼"),
            SideRoute::Ignore
        );

        let expected_fallback = SideRoute::Feedback(persona.fallback_progress(&snap));
        assert_eq!(
            parse_side_reply("", persona, &snap, "进度如何"),
            expected_fallback
        );
        assert_eq!(
            parse_side_reply("FEEDBACK|   ", persona, &snap, "进度如何"),
            expected_fallback
        );
        assert_eq!(
            parse_side_reply("malformed output without prefix", persona, &snap, "进度如何"),
            expected_fallback
        );
    }

    #[test]
    fn test_build_side_prompt_includes_persona_snapshot_and_user_text() {
        let snap = ProgressSnapshot {
            goal: "发送周报".into(),
            status: "working".into(),
            steps_done: 1,
            recent_steps: vec!["打开邮件".into()],
            current_step: "填写正文".into(),
            updated_at: 42.0,
        };
        let prompt = build_side_prompt(VoicePersona::MaleWarm, &snap, "进行到哪了？");
        assert!(prompt.contains("热情开朗"));
        assert!(prompt.contains("发送周报"));
        assert!(prompt.contains("填写正文"));
        assert!(prompt.contains("进行到哪了？"));
        assert!(prompt.contains("FEEDBACK|"));
        assert!(prompt.contains("MODIFY|"));
        assert!(prompt.contains("IGNORE|"));
    }

    #[test]
    fn test_local_screenshot_and_record_commands() {
        // Direct screenshot requests
        assert_eq!(match_local_command("截图"), Some(LocalCommand::Screenshot));
        assert_eq!(match_local_command("帮我截个图"), Some(LocalCommand::Screenshot));
        assert_eq!(match_local_command("小鳍，截一下屏"), Some(LocalCommand::Screenshot));
        assert_eq!(match_local_command("take a screenshot"), Some(LocalCommand::Screenshot));
        assert_eq!(match_local_command("capture the screen"), Some(LocalCommand::Screenshot));

        // Negated or compound screenshot tasks must NOT be hijacked
        assert_eq!(match_local_command("别截图"), None);
        assert_eq!(match_local_command("不要截屏"), None);
        assert_eq!(match_local_command("don't take a screenshot"), None);
        assert_eq!(match_local_command("把刚才的截图发给小明"), None);
        assert_eq!(match_local_command("把截图放到对话框里"), None);
        assert_eq!(match_local_command("打开截图文件夹"), None);
        assert_eq!(match_local_command("send the screenshot to Alice"), None);

        // Direct screen recording start & stop (StopRecord must beat generic Stop!)
        assert_eq!(match_local_command("开始录屏"), Some(LocalCommand::StartRecord));
        assert_eq!(match_local_command("帮我录一下屏"), Some(LocalCommand::StartRecord));
        assert_eq!(match_local_command("start screen recording"), Some(LocalCommand::StartRecord));
        assert_eq!(match_local_command("record my screen"), Some(LocalCommand::StartRecord));

        assert_eq!(match_local_command("停止录屏"), Some(LocalCommand::StopRecord));
        assert_eq!(match_local_command("结束录屏"), Some(LocalCommand::StopRecord));
        assert_eq!(match_local_command("录完了"), Some(LocalCommand::StopRecord));
        assert_eq!(match_local_command("stop recording"), Some(LocalCommand::StopRecord));
        assert_eq!(match_local_command("stop screen recording"), Some(LocalCommand::StopRecord));

        // Negated or compound recording tasks must NOT be hijacked
        assert_eq!(match_local_command("不要录屏"), None);
        assert_eq!(match_local_command("别开始录屏"), None);
        assert_eq!(match_local_command("don't record"), None);
        assert_eq!(match_local_command("把刚才的录屏发给同事"), None);
        assert_eq!(match_local_command("打开录屏文件夹"), None);

        // Generic voice complaints / voice cycling must stay local and never launch desktop automation
        assert_eq!(
            match_local_command("你讲话的是机器的声音，把它变成正常的像人一点"),
            Some(LocalCommand::CycleVoice)
        );
        assert_eq!(match_local_command("换个声音"), Some(LocalCommand::CycleVoice));
        assert_eq!(match_local_command("声音太机械了，换个自然一点的声音"), Some(LocalCommand::CycleVoice));
        assert_eq!(match_local_command("sound more human"), Some(LocalCommand::CycleVoice));
        // Video/audio editing tasks must NOT be hijacked by CycleVoice
        assert_eq!(match_local_command("在剪映里给视频换个声音"), None);
        assert_eq!(match_local_command("给这个音频文件换个配音"), None);
    }
}
