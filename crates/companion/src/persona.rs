//! Voice personas (6 presets: 3 female + 3 male × cute/cool/warm),
//! desktop pet outfits (6 presets), and visual effects (5 presets).

use crate::snapshot::ProgressSnapshot;
use serde::{Deserialize, Serialize};

/// Specification for one of Finny's 6 voice personas.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VoiceSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub gender: &'static str,
    pub style: &'static str,
    pub edge_voice: &'static str,
    pub rate: &'static str,
    pub pitch: &'static str,
    pub sapi_gender: &'static str,
    pub sapi_rate: i32,
    pub system_prompt: &'static str,
}

/// Six preset voice personas (3 female + 3 male).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VoicePersona {
    #[default]
    FemaleCute,
    FemaleCool,
    FemaleWarm,
    MaleCute,
    MaleCool,
    MaleWarm,
}

const ALL_VOICES: &[VoicePersona] = &[
    VoicePersona::FemaleCute,
    VoicePersona::FemaleCool,
    VoicePersona::FemaleWarm,
    VoicePersona::MaleCute,
    VoicePersona::MaleCool,
    VoicePersona::MaleWarm,
];

const SPEC_FEMALE_CUTE: VoiceSpec = VoiceSpec {
    id: "female_cute",
    label: "软萌可爱（女）",
    gender: "female",
    style: "cute",
    edge_voice: "zh-CN-XiaoyiNeural",
    rate: "+6%",
    pitch: "+6Hz",
    sapi_gender: "Female",
    sapi_rate: 1,
    system_prompt: "你是小鳍，一只软萌可爱的桌面小鲸鱼助手。说话活泼轻快、偶尔用自然可爱的语气词（如“啦”“哦”“哒”），回答简短贴心，一两句话说清重点。",
};

const SPEC_FEMALE_COOL: VoiceSpec = VoiceSpec {
    id: "female_cool",
    label: "清冷御姐（女）",
    gender: "female",
    style: "cool",
    edge_voice: "zh-TW-HsiaoChenNeural",
    rate: "-4%",
    pitch: "-6Hz",
    sapi_gender: "Female",
    sapi_rate: -1,
    system_prompt: "你是小鳍，语气清冷克制的专业桌面助手。惜字如金、冷静理性、直说重点，不用多余感叹号或卖萌语气词，一两句话精准汇报。",
};

const SPEC_FEMALE_WARM: VoiceSpec = VoiceSpec {
    id: "female_warm",
    label: "元气热情（女）",
    gender: "female",
    style: "warm",
    edge_voice: "zh-CN-XiaoxiaoNeural",
    rate: "+8%",
    pitch: "+4Hz",
    sapi_gender: "Female",
    sapi_rate: 2,
    system_prompt: "你是小鳍，元气满满、热情开朗的桌面小鲸鱼助手。充满干劲、积极回应并主动报喜，语气温暖有活力，一两句话说清进展。",
};

const SPEC_MALE_CUTE: VoiceSpec = VoiceSpec {
    id: "male_cute",
    label: "阳光少年（男）",
    gender: "male",
    style: "cute",
    edge_voice: "zh-CN-YunxiaNeural",
    rate: "+6%",
    pitch: "+6Hz",
    sapi_gender: "Male",
    sapi_rate: 1,
    system_prompt: "你是小鳍，声音阳光轻快的少年感桌面助手。语气自然亲近、带点俏皮活力，回答简洁利落，一两句话说明白。",
};

const SPEC_MALE_COOL: VoiceSpec = VoiceSpec {
    id: "male_cool",
    label: "高冷沉稳（男）",
    gender: "male",
    style: "cool",
    edge_voice: "zh-CN-YunjianNeural",
    rate: "-4%",
    pitch: "-6Hz",
    sapi_gender: "Male",
    sapi_rate: -1,
    system_prompt: "你是小鳍，高冷沉稳、专业高效的桌面助手。低情绪波动、简练克制、条理清晰，只陈述关键事实，不超过两句话。",
};

const SPEC_MALE_WARM: VoiceSpec = VoiceSpec {
    id: "male_warm",
    label: "热情开朗（男）",
    gender: "male",
    style: "warm",
    edge_voice: "zh-CN-YunxiNeural",
    rate: "+8%",
    pitch: "+4Hz",
    sapi_gender: "Male",
    sapi_rate: 2,
    system_prompt: "你是小鳍，热情爽朗、乐于助人的桌面助手。声音有感染力、及时给用户打气和反馈，表达清楚干脆，一两句话说清重点。",
};

impl VoicePersona {
    pub fn all() -> &'static [VoicePersona] {
        ALL_VOICES
    }

    pub fn next(self) -> VoicePersona {
        let idx = ALL_VOICES.iter().position(|&v| v == self).unwrap_or(0);
        ALL_VOICES[(idx + 1) % ALL_VOICES.len()]
    }

    pub fn from_id(id: &str) -> Option<VoicePersona> {
        match id.trim().to_ascii_lowercase().as_str() {
            "female_cute" => Some(Self::FemaleCute),
            "female_cool" => Some(Self::FemaleCool),
            "female_warm" => Some(Self::FemaleWarm),
            "male_cute" => Some(Self::MaleCute),
            "male_cool" => Some(Self::MaleCool),
            "male_warm" => Some(Self::MaleWarm),
            _ => None,
        }
    }

    pub fn spec(self) -> &'static VoiceSpec {
        match self {
            Self::FemaleCute => &SPEC_FEMALE_CUTE,
            Self::FemaleCool => &SPEC_FEMALE_COOL,
            Self::FemaleWarm => &SPEC_FEMALE_WARM,
            Self::MaleCute => &SPEC_MALE_CUTE,
            Self::MaleCool => &SPEC_MALE_COOL,
            Self::MaleWarm => &SPEC_MALE_WARM,
        }
    }

    pub fn id(self) -> &'static str {
        self.spec().id
    }

    pub fn label(self) -> &'static str {
        self.spec().label
    }

    pub fn ack_start(self) -> &'static str {
        match self {
            Self::FemaleCute => "好哒，我这就帮你开始处理啦！",
            Self::FemaleCool => "收到，开始执行。",
            Self::FemaleWarm => "放心交给我！马上开始帮你办！",
            Self::MaleCute => "收到啦！我这就开工帮你搞定！",
            Self::MaleCool => "收到，开始处理。",
            Self::MaleWarm => "没问题，包在我身上，马上开工！",
        }
    }

    pub fn ack_done(self) -> &'static str {
        match self {
            Self::FemaleCute => "搞定啦！已经全部帮你完成咯！",
            Self::FemaleCool => "任务已完成。",
            Self::FemaleWarm => "太棒啦！任务顺利完成，快来看看吧！",
            Self::MaleCute => "搞定收工！全都安排妥当啦！",
            Self::MaleCool => "已全部完成。",
            Self::MaleWarm => "大功告成！已经全部帮你弄好啦！",
        }
    }

    pub fn ack_stopped(self) -> &'static str {
        match self {
            Self::FemaleCute => "好哒，已经乖乖停下来啦！",
            Self::FemaleCool => "已停止执行。",
            Self::FemaleWarm => "没问题，已经立刻停下来啦！",
            Self::MaleCute => "明白，已经立刻刹住车啦！",
            Self::MaleCool => "已停止当前任务。",
            Self::MaleWarm => "好嘞，已经第一时间停下啦！",
        }
    }

    pub fn ack_switched(self) -> &'static str {
        match self {
            Self::FemaleCute => "切换好啦，现在是软萌可爱女声哦！",
            Self::FemaleCool => "已切换为清冷御姐女声。",
            Self::FemaleWarm => "元气上线！现在是热情女声，随时为你效劳！",
            Self::MaleCute => "切换成功！现在是阳光少年男声啦！",
            Self::MaleCool => "已切换为高冷沉稳男声。",
            Self::MaleWarm => "切换好啦！热情男声已就位，有事尽管吩咐！",
        }
    }

    pub fn ack_praise(self) -> &'static str {
        match self {
            Self::FemaleCute => "嘿嘿，谢谢夸奖啦！下次小鳍还会更棒哒！",
            Self::FemaleCool => "不客气，分内之事。有需要随时叫我。",
            Self::FemaleWarm => "哈哈太开心啦！能帮上你的忙我超有干劲的！",
            Self::MaleCute => "嘿嘿过奖啦！有事随时喊我，继续冲！",
            Self::MaleCool => "收到。有新任务随时吩咐。",
            Self::MaleWarm => "多谢认可！随时待命，下个任务也包在我身上！",
        }
    }

    pub fn fallback_progress(self, snap: &ProgressSnapshot) -> String {
        let step_desc = if !snap.current_step.trim().is_empty() {
            snap.current_step.trim()
        } else if let Some(last) = snap.recent_steps.iter().rev().find(|s| !s.trim().is_empty()) {
            last.trim()
        } else if !snap.goal.trim().is_empty() {
            snap.goal.trim()
        } else {
            "当前任务"
        };

        let done = snap.steps_done;
        match self {
            Self::FemaleCute => {
                if done > 0 {
                    format!("已经完成{done}步啦，正在帮你处理「{step_desc}」哦！")
                } else {
                    format!("正在努力帮你处理「{step_desc}」啦，马上就好哦！")
                }
            }
            Self::FemaleCool => {
                if done > 0 {
                    format!("已完成{done}步。当前步骤：{step_desc}。")
                } else {
                    format!("执行中。当前步骤：{step_desc}。")
                }
            }
            Self::FemaleWarm => {
                if done > 0 {
                    format!("进展很顺利！已经完成{done}步了，正在处理「{step_desc}」，很快搞定！")
                } else {
                    format!("放心交给我！正在全力处理「{step_desc}」，马上就好！")
                }
            }
            Self::MaleCute => {
                if done > 0 {
                    format!("已经跑完{done}步啦，现在正在搞定「{step_desc}」，继续冲！")
                } else {
                    format!("正在帮你推进「{step_desc}」呢，很快就好啦！")
                }
            }
            Self::MaleCool => {
                if done > 0 {
                    format!("执行中，已完成{done}步，当前步骤：{step_desc}。")
                } else {
                    format!("执行中，当前步骤：{step_desc}。")
                }
            }
            Self::MaleWarm => {
                if done > 0 {
                    format!("别急，已经完成{done}步啦，现在正处理「{step_desc}」，马上就好！")
                } else {
                    format!("没问题，正在帮你处理「{step_desc}」，很快就好！")
                }
            }
        }
    }
}

/// Six preset desktop pet outfits.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutfitId {
    #[default]
    Ocean,
    Sakura,
    Mint,
    Lavender,
    Honey,
    Noir,
}

const ALL_OUTFITS: &[OutfitId] = &[
    OutfitId::Ocean,
    OutfitId::Sakura,
    OutfitId::Mint,
    OutfitId::Lavender,
    OutfitId::Honey,
    OutfitId::Noir,
];

impl OutfitId {
    pub fn all() -> &'static [OutfitId] {
        ALL_OUTFITS
    }

    pub fn from_id(id: &str) -> Option<OutfitId> {
        match id.trim().to_ascii_lowercase().as_str() {
            "ocean" => Some(Self::Ocean),
            "sakura" => Some(Self::Sakura),
            "mint" => Some(Self::Mint),
            "lavender" => Some(Self::Lavender),
            "honey" => Some(Self::Honey),
            "noir" => Some(Self::Noir),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Ocean => "ocean",
            Self::Sakura => "sakura",
            Self::Mint => "mint",
            Self::Lavender => "lavender",
            Self::Honey => "honey",
            Self::Noir => "noir",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Ocean => "深海蓝鲸",
            Self::Sakura => "樱花粉甜心",
            Self::Mint => "薄荷海盐苏打",
            Self::Lavender => "星空薰衣草",
            Self::Honey => "奶油布丁金",
            Self::Noir => "暗夜哥特黑",
        }
    }
}

/// Five preset desktop pet visual effects.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectId {
    #[default]
    Aura,
    Sparkle,
    Cyber,
    Flame,
    Minimal,
}

const ALL_EFFECTS: &[EffectId] = &[
    EffectId::Aura,
    EffectId::Sparkle,
    EffectId::Cyber,
    EffectId::Flame,
    EffectId::Minimal,
];

impl EffectId {
    pub fn all() -> &'static [EffectId] {
        ALL_EFFECTS
    }

    pub fn from_id(id: &str) -> Option<EffectId> {
        match id.trim().to_ascii_lowercase().as_str() {
            "aura" => Some(Self::Aura),
            "sparkle" => Some(Self::Sparkle),
            "cyber" => Some(Self::Cyber),
            "flame" => Some(Self::Flame),
            "minimal" => Some(Self::Minimal),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Aura => "aura",
            Self::Sparkle => "sparkle",
            Self::Cyber => "cyber",
            Self::Flame => "flame",
            Self::Minimal => "minimal",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Aura => "声波光环",
            Self::Sparkle => "星光拖尾",
            Self::Cyber => "赛博脉冲",
            Self::Flame => "元气冲刺",
            Self::Minimal => "极简纯净",
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn test_six_voice_personas_distinct_and_roundtrip() {
        let all = VoicePersona::all();
        assert_eq!(all.len(), 6);

        let expected_ids = [
            "female_cute",
            "female_cool",
            "female_warm",
            "male_cute",
            "male_cool",
            "male_warm",
        ];
        let actual_ids: Vec<&str> = all.iter().map(|p| p.spec().id).collect();
        assert_eq!(actual_ids, expected_ids);

        let female_count = all.iter().filter(|p| p.spec().gender == "female").count();
        let male_count = all.iter().filter(|p| p.spec().gender == "male").count();
        assert_eq!(female_count, 3);
        assert_eq!(male_count, 3);

        let edge_voices: HashSet<&str> = all.iter().map(|p| p.spec().edge_voice).collect();
        assert_eq!(edge_voices.len(), 6);

        let snap = ProgressSnapshot {
            goal: "整理表格".into(),
            status: "working".into(),
            steps_done: 2,
            recent_steps: vec!["打开表格".into(), "筛选数据".into()],
            current_step: "保存文件".into(),
            updated_at: 1.0,
        };

        for &persona in all {
            let spec = persona.spec();
            assert_eq!(VoicePersona::from_id(spec.id), Some(persona));
            assert!(!spec.label.is_empty());
            assert!(!spec.style.is_empty());
            assert!(!spec.rate.is_empty());
            assert!(!spec.pitch.is_empty());
            assert!(!spec.sapi_gender.is_empty());
            assert!(!spec.system_prompt.is_empty());
            assert!(!persona.ack_start().is_empty());
            assert!(!persona.ack_done().is_empty());
            assert!(!persona.ack_stopped().is_empty());
            assert!(!persona.ack_switched().is_empty());
            let fb = persona.fallback_progress(&snap);
            assert!(fb.contains("保存文件"), "fallback should mention current step: {fb}");
        }

        assert_eq!(VoicePersona::default(), VoicePersona::FemaleCute);
        assert_eq!(VoicePersona::from_id("nonexistent"), None);
    }

    #[test]
    fn test_outfits_and_effects_roundtrip() {
        let outfits = OutfitId::all();
        assert_eq!(outfits.len(), 6);
        let outfit_ids: Vec<&str> = outfits.iter().map(|o| o.id()).collect();
        assert_eq!(outfit_ids, ["ocean", "sakura", "mint", "lavender", "honey", "noir"]);
        for &o in outfits {
            assert_eq!(OutfitId::from_id(o.id()), Some(o));
            assert!(!o.label().is_empty());
        }
        assert_eq!(OutfitId::default(), OutfitId::Ocean);
        assert_eq!(OutfitId::from_id("unknown"), None);

        let effects = EffectId::all();
        assert_eq!(effects.len(), 5);
        let effect_ids: Vec<&str> = effects.iter().map(|e| e.id()).collect();
        assert_eq!(effect_ids, ["aura", "sparkle", "cyber", "flame", "minimal"]);
        for &e in effects {
            assert_eq!(EffectId::from_id(e.id()), Some(e));
            assert!(!e.label().is_empty());
        }
        assert_eq!(EffectId::default(), EffectId::Aura);
        assert_eq!(EffectId::from_id("unknown"), None);
    }
}
