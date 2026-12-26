//! Q-chibi whale-maid desktop pet engine (`client/win/src/pet.rs`):
//! - 2-head-tall layered vector character rendered via `tiny-skia` (platform-independent)
//! - 6 switchable color outfits (`PetOutfit`) & 5 dynamic visual effects (`PetEffect`)
//! - Autonomous edge-roaming, edge flipping, jump/double-jump gravity, drag clamping,
//!   speech bubble layout hook, and compact pill control bar with hit-testing.

use std::f64::consts::PI;
use tiny_skia::{
    Color, FillRule, GradientStop, LineCap, LineJoin, LinearGradient, Paint, Path, PathBuilder,
    Pixmap, Point, RadialGradient, SpreadMode, Stroke, Transform,
};

/// Logical canvas width in DIPs (device-independent pixels).
#[allow(dead_code)]
pub const CANVAS_W: f64 = 200.0;
/// Logical canvas height in DIPs (includes top bubble area, jump headroom, character, and bottom bar).
#[allow(dead_code)]
pub const CANVAS_H: f64 = 228.0;

const CHAR_CX: f64 = 100.0;
const GROUND_Y: f64 = 184.0;
const GRAVITY: f64 = 780.0;
const WALK_SPEED: f64 = 56.0;
const RUN_SPEED: f64 = 96.0;
const BAR_HIDE_DELAY: f64 = 1.5;

/// Logical 2D rectangle used for screen work area, speech bubble, and hit-test zones.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

#[allow(dead_code)]
impl Rect {
    pub const fn new(x: f64, y: f64, w: f64, h: f64) -> Self {
        Self { x, y, w, h }
    }

    pub fn right(&self) -> f64 {
        self.x + self.w
    }

    pub fn bottom(&self) -> f64 {
        self.y + self.h
    }

    pub fn contains(&self, px: f64, py: f64) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }

    fn sanitized(self) -> Self {
        let x = if self.x.is_finite() { self.x } else { 0.0 };
        let y = if self.y.is_finite() { self.y } else { 0.0 };
        let w = if self.w.is_finite() && self.w > 0.0 {
            self.w
        } else {
            0.0
        };
        let h = if self.h.is_finite() && self.h > 0.0 {
            self.h
        } else {
            0.0
        };
        Self { x, y, w, h }
    }
}

/// RGB color triplet (0..=255 per channel).
pub type Rgb = (u8, u8, u8);

/// Complete outfit color palette for the whale-maid character.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Palette {
    pub hair_top: Rgb,
    pub hair_mid: Rgb,
    pub hair_bottom: Rgb,
    pub hair_shine: Rgb,
    pub dress_dark: Rgb,
    pub dress_light: Rgb,
    pub lace: Rgb,
    pub lace_shadow: Rgb,
    pub ribbon: Rgb,
    pub ear_ribbon: Rgb,
    pub gem: Rgb,
    pub eye_top: Rgb,
    pub eye_bottom: Rgb,
    pub tail_main: Rgb,
    pub tail_belly: Rgb,
    pub blush: Rgb,
    pub accent: Rgb,
    pub gold_trim: Rgb,
    pub outline: Rgb,
}

/// Six switchable color outfits matching the design specification.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PetOutfit {
    Ocean,
    Sakura,
    Mint,
    Lavender,
    Honey,
    Noir,
}

#[allow(dead_code)]
impl PetOutfit {
    pub const ALL: [PetOutfit; 6] = [
        Self::Ocean,
        Self::Sakura,
        Self::Mint,
        Self::Lavender,
        Self::Honey,
        Self::Noir,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Ocean => "ocean",
            Self::Sakura => "sakura",
            Self::Mint => "mint",
            Self::Lavender => "lavender",
            Self::Honey => "honey",
            Self::Noir => "noir",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Ocean => "深海蓝鲸",
            Self::Sakura => "樱花粉甜心",
            Self::Mint => "薄荷海盐苏打",
            Self::Lavender => "星空薰衣草",
            Self::Honey => "奶油布丁金",
            Self::Noir => "暗夜哥特黑",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "ocean" => Some(Self::Ocean),
            "sakura" => Some(Self::Sakura),
            "mint" => Some(Self::Mint),
            "lavender" => Some(Self::Lavender),
            "honey" => Some(Self::Honey),
            "noir" => Some(Self::Noir),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Ocean => Self::Sakura,
            Self::Sakura => Self::Mint,
            Self::Mint => Self::Lavender,
            Self::Lavender => Self::Honey,
            Self::Honey => Self::Noir,
            Self::Noir => Self::Ocean,
        }
    }

    pub const fn palette(self) -> Palette {
        match self {
            Self::Ocean => Palette {
                hair_top: (42, 92, 214),
                hair_mid: (74, 146, 240),
                hair_bottom: (146, 218, 255),
                hair_shine: (206, 242, 255),
                dress_dark: (28, 42, 108),
                dress_light: (54, 78, 158),
                lace: (249, 251, 255),
                lace_shadow: (208, 222, 244),
                ribbon: (26, 40, 102),
                ear_ribbon: (64, 182, 246),
                gem: (76, 212, 255),
                eye_top: (22, 58, 168),
                eye_bottom: (116, 220, 255),
                tail_main: (42, 96, 206),
                tail_belly: (170, 212, 248),
                blush: (255, 158, 174),
                accent: (82, 192, 255),
                gold_trim: (234, 198, 126),
                outline: (34, 46, 92),
            },
            Self::Sakura => Palette {
                hair_top: (236, 126, 168),
                hair_mid: (250, 168, 198),
                hair_bottom: (255, 216, 226),
                hair_shine: (255, 242, 247),
                dress_dark: (182, 56, 106),
                dress_light: (224, 96, 146),
                lace: (255, 249, 252),
                lace_shadow: (240, 210, 224),
                ribbon: (212, 78, 132),
                ear_ribbon: (255, 156, 194),
                gem: (255, 178, 218),
                eye_top: (172, 48, 102),
                eye_bottom: (255, 170, 208),
                tail_main: (238, 118, 166),
                tail_belly: (255, 232, 240),
                blush: (255, 142, 166),
                accent: (255, 138, 186),
                gold_trim: (248, 214, 150),
                outline: (106, 44, 74),
            },
            Self::Mint => Palette {
                hair_top: (46, 178, 164),
                hair_mid: (102, 214, 202),
                hair_bottom: (198, 248, 244),
                hair_shine: (234, 255, 252),
                dress_dark: (28, 118, 118),
                dress_light: (58, 162, 158),
                lace: (248, 255, 254),
                lace_shadow: (202, 236, 232),
                ribbon: (26, 128, 124),
                ear_ribbon: (106, 228, 212),
                gem: (88, 242, 202),
                eye_top: (20, 122, 114),
                eye_bottom: (132, 244, 224),
                tail_main: (48, 182, 168),
                tail_belly: (214, 250, 246),
                blush: (255, 162, 172),
                accent: (82, 224, 204),
                gold_trim: (242, 216, 146),
                outline: (26, 74, 78),
            },
            Self::Lavender => Palette {
                hair_top: (128, 90, 212),
                hair_mid: (166, 128, 234),
                hair_bottom: (224, 188, 254),
                hair_shine: (244, 228, 255),
                dress_dark: (72, 46, 136),
                dress_light: (112, 78, 186),
                lace: (250, 248, 255),
                lace_shadow: (220, 210, 244),
                ribbon: (134, 96, 210),
                ear_ribbon: (196, 152, 252),
                gem: (212, 156, 255),
                eye_top: (82, 44, 168),
                eye_bottom: (200, 158, 255),
                tail_main: (132, 92, 212),
                tail_belly: (226, 212, 252),
                blush: (255, 154, 184),
                accent: (182, 134, 255),
                gold_trim: (244, 214, 148),
                outline: (56, 36, 98),
            },
            Self::Honey => Palette {
                hair_top: (226, 152, 48),
                hair_mid: (246, 186, 82),
                hair_bottom: (255, 226, 152),
                hair_shine: (255, 247, 210),
                dress_dark: (132, 70, 38),
                dress_light: (180, 108, 62),
                lace: (255, 248, 234),
                lace_shadow: (236, 214, 184),
                ribbon: (222, 120, 48),
                ear_ribbon: (254, 174, 74),
                gem: (255, 198, 64),
                eye_top: (152, 78, 24),
                eye_bottom: (255, 206, 94),
                tail_main: (234, 158, 62),
                tail_belly: (255, 238, 196),
                blush: (255, 150, 140),
                accent: (255, 182, 68),
                gold_trim: (255, 224, 136),
                outline: (86, 48, 28),
            },
            Self::Noir => Palette {
                hair_top: (218, 228, 244),
                hair_mid: (184, 204, 234),
                hair_bottom: (144, 174, 218),
                hair_shine: (248, 252, 255),
                dress_dark: (26, 26, 40),
                dress_light: (56, 58, 82),
                lace: (242, 236, 244),
                lace_shadow: (184, 174, 196),
                ribbon: (172, 28, 54),
                ear_ribbon: (204, 42, 72),
                gem: (242, 54, 86),
                eye_top: (156, 22, 48),
                eye_bottom: (254, 118, 146),
                tail_main: (36, 40, 64),
                tail_belly: (178, 188, 208),
                blush: (244, 142, 162),
                accent: (234, 64, 98),
                gold_trim: (212, 62, 88),
                outline: (22, 22, 36),
            },
        }
    }
}

/// Five switchable dynamic visual effects.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PetEffect {
    Aura,
    Sparkle,
    Cyber,
    Flame,
    Minimal,
}

#[allow(dead_code)]
impl PetEffect {
    pub const ALL: [PetEffect; 5] = [
        Self::Aura,
        Self::Sparkle,
        Self::Cyber,
        Self::Flame,
        Self::Minimal,
    ];

    pub const fn id(self) -> &'static str {
        match self {
            Self::Aura => "aura",
            Self::Sparkle => "sparkle",
            Self::Cyber => "cyber",
            Self::Flame => "flame",
            Self::Minimal => "minimal",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Aura => "声波光环",
            Self::Sparkle => "星光拖尾",
            Self::Cyber => "赛博脉冲",
            Self::Flame => "元气冲刺",
            Self::Minimal => "极简纯净",
        }
    }

    pub fn from_id(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "aura" => Some(Self::Aura),
            "sparkle" => Some(Self::Sparkle),
            "cyber" => Some(Self::Cyber),
            "flame" => Some(Self::Flame),
            "minimal" => Some(Self::Minimal),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Aura => Self::Sparkle,
            Self::Sparkle => Self::Cyber,
            Self::Cyber => Self::Flame,
            Self::Flame => Self::Minimal,
            Self::Minimal => Self::Aura,
        }
    }
}

/// Companion emotional / workflow state reflected by face, motion, and badges.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PetMood {
    Idle,
    Listening,
    Working,
    Speaking,
    Asking,
    Happy,
    Stopped,
}

/// Current physical action of the desktop pet.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum PetAction {
    Idle,
    Walk,
    Run,
    Jump,
    DoubleJump,
    Drag,
    Pat,
}

/// Interactive hit-test zones within the pet canvas.
#[allow(dead_code)]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HitZone {
    None,
    Body,
    StopBtn,
    VoiceBtn,
    OutfitBtn,
    EffectBtn,
    QuitBtn,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ParticleKind {
    Star,
    Bubble,
    FlameSpark,
    Heart,
}

#[derive(Debug, Clone, Copy)]
struct Particle {
    x: f64,
    y: f64,
    vx: f64,
    vy: f64,
    age: f64,
    life: f64,
    size: f64,
    kind: ParticleKind,
}

/// Full runtime state of the desktop pet (physics, animation, effects, bubble, and controls).
#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct PetState {
    pub x: f64,
    pub y: f64,
    pub vx: f64,
    pub jump_y: f64,
    pub jump_vy: f64,
    pub facing_right: bool,
    pub outfit: PetOutfit,
    pub effect: PetEffect,
    pub mood: PetMood,
    pub action: PetAction,
    pub roam_enabled: bool,
    pub hovering: bool,
    pub bar_pinned: bool,
    pub dragging: bool,
    pub speaking: bool,
    pub bubble_text: String,
    pub bubble_alpha: f64,
    work_area: Rect,
    fall_vy: f64,
    time: f64,
    walk_phase: f64,
    tail_phase: f64,
    ear_phase: f64,
    mouth_open: f64,
    blink_amount: f64,
    blink_timer: f64,
    look_x: f64,
    look_y: f64,
    squash_x: f64,
    squash_y: f64,
    loudness_smooth: f64,
    bar_hide_timer: f64,
    hop_cooldown: f64,
    pat_timer: f64,
    happy_timer: f64,
    double_jump_pending: bool,
    bubble_hold_timer: f64,
    particle_acc: f64,
    particles: Vec<Particle>,
    rng_state: u64,
}

#[allow(dead_code)]
impl PetState {
    /// Creates a new pet resting along the bottom edge of `work_area`.
    pub fn new(work_area: Rect) -> Self {
        let area = work_area.sanitized();
        let mut pet = Self {
            x: area.x + (area.w - CANVAS_W).max(0.0) * 0.78,
            y: area.y + (area.h - CANVAS_H).max(0.0),
            vx: -WALK_SPEED,
            jump_y: 0.0,
            jump_vy: 0.0,
            facing_right: false,
            outfit: PetOutfit::Ocean,
            effect: PetEffect::Aura,
            mood: PetMood::Idle,
            action: PetAction::Walk,
            roam_enabled: true,
            hovering: false,
            bar_pinned: false,
            dragging: false,
            speaking: false,
            bubble_text: String::new(),
            bubble_alpha: 0.0,
            work_area: area,
            fall_vy: 0.0,
            time: 0.0,
            walk_phase: 0.0,
            tail_phase: 0.0,
            ear_phase: 0.0,
            mouth_open: 0.0,
            blink_amount: 0.0,
            blink_timer: 2.6,
            look_x: -0.25,
            look_y: 0.0,
            squash_x: 1.0,
            squash_y: 1.0,
            loudness_smooth: 0.0,
            bar_hide_timer: 0.0,
            hop_cooldown: 4.5,
            pat_timer: 0.0,
            happy_timer: 0.0,
            double_jump_pending: false,
            bubble_hold_timer: 0.0,
            particle_acc: 0.0,
            particles: Vec::with_capacity(32),
            rng_state: 0x517C_C1B7_2722_0A95,
        };
        pet.clamp_position();
        pet
    }

    /// Updates the allowed monitor work area and re-clamps the pet inside it.
    pub fn set_work_area(&mut self, area: Rect) {
        self.work_area = area.sanitized();
        self.clamp_position();
    }

    pub fn set_outfit(&mut self, outfit: PetOutfit) {
        self.outfit = outfit;
    }

    pub fn set_effect(&mut self, effect: PetEffect) {
        self.effect = effect;
    }

    pub fn set_roam(&mut self, enabled: bool) {
        self.roam_enabled = enabled;
        if enabled && self.vx.abs() < 1.0 {
            self.vx = if self.facing_right {
                WALK_SPEED
            } else {
                -WALK_SPEED
            };
        }
    }

    /// Sets the speech bubble text and makes it visible for `hold_secs`.
    pub fn set_bubble(&mut self, text: impl Into<String>, hold_secs: f64) {
        let s = text.into();
        let trimmed = s.trim();
        if trimmed.is_empty() {
            self.bubble_text.clear();
            self.bubble_alpha = 0.0;
            self.bubble_hold_timer = 0.0;
        } else {
            self.bubble_text = trimmed.to_string();
            self.bubble_alpha = 1.0;
            self.bubble_hold_timer = if hold_secs.is_finite() {
                hold_secs.max(0.5)
            } else {
                4.0
            };
        }
    }

    /// Updates mood; `PetMood::Happy` triggers a celebratory double-jump and sparkles.
    pub fn set_mood(&mut self, mood: PetMood, _now: f64) {
        let changed = self.mood != mood;
        self.mood = mood;
        self.speaking = mood == PetMood::Speaking;
        if mood == PetMood::Happy && (changed || self.jump_y <= 0.01) {
            self.jump_y = self.jump_y.max(1.0);
            self.jump_vy = 245.0;
            self.double_jump_pending = true;
            self.happy_timer = 2.4;
            self.action = PetAction::DoubleJump;
            self.squash_x = 0.88;
            self.squash_y = 1.14;
            self.spawn_burst(ParticleKind::Heart, 3);
            self.spawn_burst(ParticleKind::Star, 4);
        }
    }

    /// Interactive pat/click on the pet: triggers a cheerful hop, smiling eyes, and hearts.
    pub fn pat(&mut self, _now: f64) {
        self.jump_y = self.jump_y.max(1.0);
        self.jump_vy = 225.0;
        self.pat_timer = 1.3;
        self.action = PetAction::Pat;
        self.squash_x = 0.88;
        self.squash_y = 1.14;
        self.spawn_burst(ParticleKind::Heart, 4);
        self.spawn_burst(ParticleKind::Star, 3);
    }

    /// Drags the pet window to `(x, y)` in screen coordinates, clamping cleanly to `work_area`.
    pub fn drag_to(&mut self, x: f64, y: f64) {
        self.dragging = true;
        self.action = PetAction::Drag;
        self.jump_y = 0.0;
        self.jump_vy = 0.0;
        self.double_jump_pending = false;
        self.fall_vy = 0.0;
        if x.is_finite() {
            self.x = x;
        }
        if y.is_finite() {
            self.y = y;
        }
        self.clamp_position();
    }

    /// Releases a drag; if roaming is enabled, the pet gently falls back to the bottom edge.
    pub fn release_drag(&mut self) {
        self.dragging = false;
        self.fall_vy = 0.0;
        if !self.roam_enabled {
            self.action = PetAction::Idle;
        }
        self.clamp_position();
    }

    /// Whether the bottom pill control bar is currently shown.
    pub fn control_bar_visible(&self) -> bool {
        self.hovering || self.bar_pinned || self.bar_hide_timer > 0.0
    }

    /// Whether the compact red quick-stop badge should be shown when the full bar is hidden.
    pub fn quick_stop_visible(&self) -> bool {
        !self.control_bar_visible() && matches!(self.mood, PetMood::Working | PetMood::Asking)
    }

    /// Bounding rectangle for the speech bubble text region (used by Win32 GDI text painting).
    pub fn bubble_rect(&self) -> Option<Rect> {
        if self.bubble_alpha > 0.02 && !self.bubble_text.is_empty() {
            Some(Rect::new(10.0, 4.0, CANVAS_W - 20.0, 42.0))
        } else {
            None
        }
    }

    /// Exact logical rectangle for a control button or quick-stop badge, when visible.
    pub fn button_rect(&self, zone: HitZone) -> Option<Rect> {
        if self.control_bar_visible() {
            let cy = 206.0;
            let bw = 26.0;
            let bh = 24.0;
            let cx = match zone {
                HitZone::StopBtn => 38.0,
                HitZone::VoiceBtn => 69.0,
                HitZone::OutfitBtn => 100.0,
                HitZone::EffectBtn => 131.0,
                HitZone::QuitBtn => 162.0,
                _ => return None,
            };
            Some(Rect::new(cx - bw * 0.5, cy - bh * 0.5, bw, bh))
        } else if self.quick_stop_visible() && zone == HitZone::StopBtn {
            Some(Rect::new(CHAR_CX - 26.0, 194.0, 52.0, 22.0))
        } else {
            None
        }
    }

    /// Hit-tests local canvas coordinates `(local_x, local_y)` against controls and pet body.
    pub fn hit_test(&self, local_x: f64, local_y: f64) -> HitZone {
        if !local_x.is_finite() || !local_y.is_finite() {
            return HitZone::None;
        }
        for zone in [
            HitZone::StopBtn,
            HitZone::VoiceBtn,
            HitZone::OutfitBtn,
            HitZone::EffectBtn,
            HitZone::QuitBtn,
        ] {
            if let Some(r) = self.button_rect(zone) {
                if r.contains(local_x, local_y) {
                    return zone;
                }
            }
        }
        // Check character silhouette bounding box (shifted up by current jump height).
        let jy = self.visual_jump_y();
        let body = Rect::new(CHAR_CX - 48.0, GROUND_Y - 114.0 - jy, 96.0, 118.0);
        if body.contains(local_x, local_y) {
            return HitZone::Body;
        }
        HitZone::None
    }

    /// Suggested animation refresh rate (30fps when active, 10fps when quietly idle).
    pub fn recommended_fps(&self) -> u32 {
        let active = self.dragging
            || self.hovering
            || self.speaking
            || self.jump_y > 0.01
            || self.pat_timer > 0.0
            || self.happy_timer > 0.0
            || self.loudness_smooth > 0.04
            || !self.particles.is_empty()
            || matches!(
                self.mood,
                PetMood::Working | PetMood::Listening | PetMood::Speaking | PetMood::Happy
            )
            || matches!(self.action, PetAction::Walk | PetAction::Run)
            || self.fall_vy.abs() > 0.01;
        if active {
            30
        } else {
            10
        }
    }

    /// Advances physics, roaming, facial animation, particles, and bubble fade by `dt` seconds.
    pub fn tick(&mut self, dt: f64, now: f64, loudness: f64, hovering: bool) {
        let dt = if dt.is_finite() && dt > 0.0 {
            dt.min(0.1)
        } else {
            0.0
        };
        let loudness = if loudness.is_finite() {
            loudness.clamp(0.0, 1.0)
        } else {
            0.0
        };
        let _ = now;

        self.time += dt;
        self.hovering = hovering;
        if hovering {
            self.bar_hide_timer = BAR_HIDE_DELAY;
        } else if self.bar_hide_timer > 0.0 {
            self.bar_hide_timer = (self.bar_hide_timer - dt).max(0.0);
        }

        self.loudness_smooth += (loudness - self.loudness_smooth) * (dt * 12.0).min(1.0);
        self.pat_timer = (self.pat_timer - dt).max(0.0);
        self.happy_timer = (self.happy_timer - dt).max(0.0);
        if self.mood == PetMood::Happy && self.happy_timer <= 0.0 && self.jump_y <= 0.01 {
            self.mood = PetMood::Idle;
        }

        // Elastic recovery for squash & stretch
        let spring = (dt * 11.0).min(1.0);
        self.squash_x += (1.0 - self.squash_x) * spring;
        self.squash_y += (1.0 - self.squash_y) * spring;

        // Jump & gravity physics
        if !self.dragging {
            if self.jump_y > 0.0 || self.jump_vy > 0.0 {
                self.jump_y += self.jump_vy * dt;
                self.jump_vy -= GRAVITY * dt;
                if self.double_jump_pending && self.jump_vy <= 25.0 {
                    self.double_jump_pending = false;
                    self.jump_vy = 235.0;
                    self.action = PetAction::DoubleJump;
                    self.squash_x = 0.87;
                    self.squash_y = 1.15;
                    self.spawn_burst(ParticleKind::Star, 4);
                }
                if self.jump_y <= 0.0 {
                    self.jump_y = 0.0;
                    self.jump_vy = 0.0;
                    self.double_jump_pending = false;
                    self.squash_x = 1.13;
                    self.squash_y = 0.87;
                }
            }

            // Gentle drop back to bottom edge after dragging when roaming is enabled
            let ground_win_y = self.ground_window_y();
            if self.roam_enabled && self.y < ground_win_y - 0.5 {
                self.fall_vy += GRAVITY * 0.7 * dt;
                self.y += self.fall_vy * dt;
                if self.y >= ground_win_y {
                    self.y = ground_win_y;
                    self.fall_vy = 0.0;
                    self.squash_x = 1.14;
                    self.squash_y = 0.86;
                }
            } else {
                self.fall_vy = 0.0;
            }

            // Horizontal roaming along work area bottom edge
            let can_roam = self.roam_enabled
                && !self.hovering
                && !matches!(self.mood, PetMood::Stopped | PetMood::Asking)
                && self.work_area.w > CANVAS_W + 2.0;

            if can_roam {
                let target_speed = if self.mood == PetMood::Working {
                    RUN_SPEED
                } else {
                    WALK_SPEED
                };
                let dir = if self.vx >= 0.0 { 1.0 } else { -1.0 };
                self.vx = dir * target_speed;
                self.x += self.vx * dt;

                let min_x = self.work_area.x;
                let max_x = self.work_area.x + (self.work_area.w - CANVAS_W).max(0.0);
                if self.x <= min_x {
                    self.x = min_x;
                    self.vx = target_speed;
                } else if self.x >= max_x {
                    self.x = max_x;
                    self.vx = -target_speed;
                }
                self.facing_right = self.vx > 0.0;
                self.walk_phase += dt * if self.mood == PetMood::Working { 13.0 } else { 8.5 };
            } else {
                // Smoothly decelerate gait phase when stopped or hovered
                if self.hovering || !self.roam_enabled {
                    self.walk_phase += dt * 1.2;
                }
            }

            // Playful audio-reactive or idle hop
            self.hop_cooldown = (self.hop_cooldown - dt).max(0.0);
            if self.jump_y <= 0.01 && self.hop_cooldown <= 0.0 {
                if matches!(self.mood, PetMood::Listening | PetMood::Speaking)
                    && self.loudness_smooth > 0.32
                {
                    self.jump_y = 0.5;
                    self.jump_vy = 145.0 + self.loudness_smooth * 75.0;
                    self.hop_cooldown = 0.55;
                    self.squash_x = 0.91;
                    self.squash_y = 1.10;
                } else if self.mood == PetMood::Idle && can_roam {
                    self.jump_y = 0.5;
                    self.jump_vy = 165.0;
                    self.hop_cooldown = 5.5 + self.next_rand() * 4.5;
                    self.squash_x = 0.90;
                    self.squash_y = 1.12;
                }
            }

            // Update high-level PetAction label
            if self.pat_timer > 0.0 {
                self.action = PetAction::Pat;
            } else if self.jump_y > 0.01 {
                if self.action != PetAction::DoubleJump {
                    self.action = PetAction::Jump;
                }
            } else if can_roam {
                self.action = if self.mood == PetMood::Working {
                    PetAction::Run
                } else {
                    PetAction::Walk
                };
            } else {
                self.action = PetAction::Idle;
            }
        } else {
            // Dangling feet gently kick while dragged
            self.walk_phase += dt * 7.5;
        }

        // Wagging whale tail & flapping fin-ears
        let excitement = match self.mood {
            PetMood::Happy => 1.9,
            PetMood::Working | PetMood::Speaking => 1.5,
            PetMood::Listening => 1.25,
            _ if self.pat_timer > 0.0 => 2.0,
            _ => 1.0,
        };
        self.tail_phase += dt * 4.6 * excitement;
        self.ear_phase += dt * 3.2 * excitement;

        // Eye blink state machine
        self.blink_timer -= dt;
        if self.blink_timer <= 0.0 {
            let phase = -self.blink_timer;
            if phase < 0.07 {
                self.blink_amount = (phase / 0.07).clamp(0.0, 1.0);
            } else if phase < 0.15 {
                self.blink_amount = (1.0 - (phase - 0.07) / 0.08).clamp(0.0, 1.0);
            } else {
                self.blink_amount = 0.0;
                self.blink_timer = 2.6 + self.next_rand() * 2.4;
            }
        } else {
            self.blink_amount = 0.0;
        }

        // Subtle eye gaze target
        let target_look_x = if self.hovering {
            0.0
        } else if self.facing_right {
            0.22
        } else {
            -0.22
        };
        self.look_x += (target_look_x - self.look_x) * (dt * 6.0).min(1.0);
        let target_look_y = if self.jump_y > 4.0 { -0.18 } else { 0.0 };
        self.look_y += (target_look_y - self.look_y) * (dt * 6.0).min(1.0);

        // Mouth opening driven by speaking / loudness
        let target_mouth = if self.speaking || self.mood == PetMood::Speaking {
            let syllable = (self.time * 15.0).sin() * 0.5 + 0.5;
            (0.25 + syllable * 0.55 + self.loudness_smooth * 0.35).clamp(0.0, 1.0)
        } else if self.loudness_smooth > 0.18 && self.mood == PetMood::Listening {
            self.loudness_smooth * 0.35
        } else {
            0.0
        };
        self.mouth_open += (target_mouth - self.mouth_open) * (dt * 18.0).min(1.0);

        // Speech bubble hold & fade
        if !self.bubble_text.is_empty() {
            if matches!(
                self.mood,
                PetMood::Speaking | PetMood::Working | PetMood::Asking
            ) {
                self.bubble_alpha = (self.bubble_alpha + dt * 6.0).min(1.0);
            } else if self.bubble_hold_timer > 0.0 {
                self.bubble_hold_timer = (self.bubble_hold_timer - dt).max(0.0);
                self.bubble_alpha = (self.bubble_alpha + dt * 6.0).min(1.0);
            } else {
                self.bubble_alpha = (self.bubble_alpha - dt * 1.4).max(0.0);
                if self.bubble_alpha <= 0.01 {
                    self.bubble_text.clear();
                }
            }
        } else {
            self.bubble_alpha = 0.0;
        }

        // Dynamic effect particles
        self.update_particles(dt);
        self.clamp_position();
    }

    fn visual_jump_y(&self) -> f64 {
        self.jump_y.clamp(0.0, 36.0)
    }

    /// Character-local horizontal iris offset; compensates for `flip_x` in `draw_character`
    /// so positive `look_x` always shifts pupils rightward in screen space.
    fn local_gaze_offset_x(&self) -> f32 {
        let flip_x = if self.facing_right { -1.0_f32 } else { 1.0_f32 };
        self.look_x as f32 * 2.1 * flip_x
    }

    fn ground_window_y(&self) -> f64 {
        self.work_area.y + (self.work_area.h - CANVAS_H).max(0.0)
    }

    fn clamp_position(&mut self) {
        let min_x = self.work_area.x;
        let max_x = self.work_area.x + (self.work_area.w - CANVAS_W).max(0.0);
        let min_y = self.work_area.y;
        let max_y = self.work_area.y + (self.work_area.h - CANVAS_H).max(0.0);

        if !self.x.is_finite() {
            self.x = min_x;
        }
        if !self.y.is_finite() {
            self.y = max_y;
        }
        self.x = self.x.clamp(min_x, max_x);
        self.y = self.y.clamp(min_y, max_y);
    }

    fn next_rand(&mut self) -> f64 {
        // Simple deterministic xorshift64* PRNG (zero extra crate dependencies)
        let mut x = self.rng_state;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng_state = x;
        let v = x.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 11;
        (v as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    fn spawn_burst(&mut self, kind: ParticleKind, count: usize) {
        let jy = self.visual_jump_y();
        for _ in 0..count {
            if self.particles.len() >= 36 {
                self.particles.remove(0);
            }
            let rx = (self.next_rand() - 0.5) * 62.0;
            let ry = (self.next_rand() - 0.5) * 32.0;
            let vx = (self.next_rand() - 0.5) * 44.0;
            let vy = -28.0 - self.next_rand() * 38.0;
            let size = match kind {
                ParticleKind::Heart => 4.2 + self.next_rand() * 2.2,
                ParticleKind::Star => 3.5 + self.next_rand() * 2.8,
                ParticleKind::Bubble => 3.2 + self.next_rand() * 3.4,
                ParticleKind::FlameSpark => 3.0 + self.next_rand() * 2.8,
            };
            let life = 0.75 + self.next_rand() * 0.55;
            let p = Particle {
                x: CHAR_CX + rx,
                y: GROUND_Y - 78.0 - jy + ry,
                vx,
                vy,
                age: 0.0,
                life,
                size,
                kind,
            };
            self.particles.push(p);
        }
    }

    fn update_particles(&mut self, dt: f64) {
        let jy = self.visual_jump_y();
        let trail_dir = if self.facing_right { -1.0 } else { 1.0 };

        match self.effect {
            PetEffect::Sparkle => {
                self.particle_acc += dt * if self.action == PetAction::Run { 11.0 } else { 6.5 };
                while self.particle_acc >= 1.0 {
                    self.particle_acc -= 1.0;
                    if self.particles.len() < 32 {
                        let is_bubble = self.next_rand() > 0.58;
                        let kind = if is_bubble {
                            ParticleKind::Bubble
                        } else {
                            ParticleKind::Star
                        };
                        let x = CHAR_CX + trail_dir * (18.0 + self.next_rand() * 34.0)
                            + (self.next_rand() - 0.5) * 26.0;
                        let y = GROUND_Y - 22.0 - jy - self.next_rand() * 74.0;
                        let vx = trail_dir * (14.0 + self.next_rand() * 22.0);
                        let vy = -16.0 - self.next_rand() * 24.0;
                        let life = 0.85 + self.next_rand() * 0.65;
                        let size = if is_bubble {
                            3.0 + self.next_rand() * 3.8
                        } else {
                            3.2 + self.next_rand() * 3.0
                        };
                        self.particles.push(Particle {
                            x,
                            y,
                            vx,
                            vy,
                            age: 0.0,
                            life,
                            size,
                            kind,
                        });
                    }
                }
            }
            PetEffect::Flame => {
                self.particle_acc += dt * if self.mood == PetMood::Working { 15.0 } else { 9.0 };
                while self.particle_acc >= 1.0 {
                    self.particle_acc -= 1.0;
                    if self.particles.len() < 32 {
                        let x = CHAR_CX + trail_dir * (14.0 + self.next_rand() * 32.0);
                        let y = GROUND_Y - 16.0 - jy - self.next_rand() * 58.0;
                        let vx = trail_dir * (22.0 + self.next_rand() * 34.0);
                        let vy = -26.0 - self.next_rand() * 36.0;
                        let life = 0.55 + self.next_rand() * 0.45;
                        let size = 2.8 + self.next_rand() * 3.2;
                        self.particles.push(Particle {
                            x,
                            y,
                            vx,
                            vy,
                            age: 0.0,
                            life,
                            size,
                            kind: ParticleKind::FlameSpark,
                        });
                    }
                }
            }
            _ => {
                self.particle_acc = 0.0;
            }
        }

        for p in &mut self.particles {
            p.age += dt;
            p.x += p.vx * dt;
            p.y += p.vy * dt;
            if p.kind == ParticleKind::Bubble {
                p.x += (p.age * 5.0).sin() * 8.0 * dt;
            }
        }
        self.particles.retain(|p| p.age < p.life);
    }

    /// Renders the pet canvas into premultiplied RGBA8 bytes at the given DPI `scale`.
    pub fn render_rgba(&self, scale: f64) -> (u32, u32, Vec<u8>) {
        let s = if scale.is_finite() && scale > 0.0 {
            scale.clamp(0.5, 4.0)
        } else {
            1.0
        };
        let pw = (CANVAS_W * s).round().max(1.0) as u32;
        let ph = (CANVAS_H * s).round().max(1.0) as u32;
        let mut pixmap = match Pixmap::new(pw, ph) {
            Some(p) => p,
            None => return (1, 1, vec![0, 0, 0, 0]),
        };

        let base_xf = Transform::from_scale(s as f32, s as f32);
        let pal = self.outfit.palette();

        // 1. Ground shadow (shrinks & softens smoothly as jump_y rises)
        self.draw_ground_shadow(&mut pixmap, base_xf, &pal);

        // 2. Background dynamic visual effect layer (behind character)
        self.draw_effect_back(&mut pixmap, base_xf, &pal);

        // 3. Q-chibi whale-maid layered character
        self.draw_character(&mut pixmap, base_xf, &pal);

        // 4. Foreground particles / effect accents (stars, bubbles, hearts, sparks)
        self.draw_effect_front(&mut pixmap, base_xf, &pal);

        // 5. Speech bubble backdrop (when text is active)
        self.draw_speech_bubble(&mut pixmap, base_xf, &pal);

        // 6. Compact pill control bar (hovered/pinned) or quick-stop red alert badge
        self.draw_controls(&mut pixmap, base_xf, &pal);

        (pw, ph, pixmap.take())
    }

    /// Renders premultiplied BGRA8 bytes directly compatible with Win32 `UpdateLayeredWindow`.
    pub fn render_bgra(&self, scale: f64) -> (u32, u32, Vec<u8>) {
        let (w, h, mut buf) = self.render_rgba(scale);
        for px in buf.as_chunks_mut::<4>().0 {
            px.swap(0, 2);
        }
        (w, h, buf)
    }

    // -------------------------------------------------------------------------
    // Layered Vector Artwork
    // -------------------------------------------------------------------------

    fn draw_ground_shadow(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette) {
        let jy = self.visual_jump_y();
        let factor = (1.0 - jy / 64.0).clamp(0.42, 1.0) as f32;
        let rx = 31.0 * factor;
        let ry = 7.2 * factor;
        let alpha = (0.26 * factor).clamp(0.08, 0.28);

        if let Some(path) = ellipse_path(CHAR_CX as f32, (GROUND_Y + 1.5) as f32, rx, ry) {
            let mut paint = Paint {
                anti_alias: true,
                ..Paint::default()
            };
            paint.set_color(rgba(pal.outline, alpha));
            pm.fill_path(&path, &paint, FillRule::Winding, xf, None);
        }
    }

    fn draw_effect_back(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette) {
        let jy = self.visual_jump_y() as f32;
        let cx = CHAR_CX as f32;
        let cy = (GROUND_Y - 56.0) as f32 - jy;
        let t = self.time as f32;
        let pulse = 0.5 + 0.5 * (t * 3.4).sin();
        let loud = self.loudness_smooth as f32;

        match self.effect {
            PetEffect::Aura => {
                // Soft inner radial glow
                if let Some(glow) = circle_path(cx, cy, 62.0 + loud * 12.0) {
                    if let Some(shader) = RadialGradient::new(
                        Point::from_xy(cx, cy),
                        Point::from_xy(cx, cy),
                        62.0 + loud * 12.0,
                        vec![
                            GradientStop::new(0.0, rgba(pal.accent, 0.24 + loud * 0.16)),
                            GradientStop::new(0.6, rgba(pal.gem, 0.10 + loud * 0.08)),
                            GradientStop::new(1.0, rgba(pal.accent, 0.0)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let mut paint = Paint {
                            shader,
                            anti_alias: true,
                            ..Paint::default()
                        };
                        pm.fill_path(&glow, &paint, FillRule::Winding, xf, None);
                        paint.set_color(Color::TRANSPARENT);
                    }
                }
                // 3 concentric sound-wave rings
                for i in 0..3 {
                    let phase = (t * 0.72 + i as f32 * 0.333).fract();
                    let r = 36.0 + phase * (38.0 + loud * 16.0);
                    let a = (1.0 - phase) * (0.58 + loud * 0.30);
                    if let Some(ring) = circle_path(cx, cy, r) {
                        stroke_solid(
                            pm,
                            &ring,
                            xf,
                            rgba(if i % 2 == 0 { pal.accent } else { pal.gem }, a),
                            2.6 - phase * 1.1,
                        );
                    }
                }
            }
            PetEffect::Sparkle => {
                // Soft dreamy starlight mist halo
                if let Some(halo) = circle_path(cx, cy, 56.0) {
                    if let Some(shader) = RadialGradient::new(
                        Point::from_xy(cx, cy),
                        Point::from_xy(cx, cy),
                        56.0,
                        vec![
                            GradientStop::new(0.0, rgba(pal.hair_shine, 0.24)),
                            GradientStop::new(0.65, rgba(pal.accent, 0.10)),
                            GradientStop::new(1.0, rgba(pal.accent, 0.0)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let paint = Paint {
                            shader,
                            anti_alias: true,
                            ..Paint::default()
                        };
                        pm.fill_path(&halo, &paint, FillRule::Winding, xf, None);
                    }
                }
                // Ambient decorative stars & bubble even before many ticks elapse
                let bubble_x = cx + 49.0;
                let bubble_y = cy + 6.0 + (t * 2.2).sin() * 4.0;
                draw_bubble(pm, xf, bubble_x, bubble_y, 8.5, pal.hair_shine, 0.80);
                draw_four_point_star(
                    pm,
                    xf,
                    cx - 48.0,
                    cy - 22.0 + (t * 2.7).cos() * 3.5,
                    6.2 + pulse * 1.6,
                    rgba(pal.hair_shine, 0.90),
                );
                draw_four_point_star(
                    pm,
                    xf,
                    cx + 46.0,
                    cy - 34.0 + (t * 3.1).sin() * 3.0,
                    4.8,
                    rgba(pal.accent, 0.86),
                );
            }
            PetEffect::Cyber => {
                // Neon tech rings + glowing pulse arcs
                if let Some(outer) = circle_path(cx, cy, 60.0 + pulse * 3.0) {
                    stroke_solid(pm, &outer, xf, rgba(pal.accent, 0.42), 1.5);
                }
                if let Some(inner) = ellipse_path(cx, cy + 4.0, 58.0, 26.0) {
                    stroke_solid(pm, &inner, xf, rgba(pal.gem, 0.58), 1.9);
                }
                // 4 orbiting neon diamond nodes
                for i in 0..4 {
                    let ang = t * 2.4 + i as f32 * (PI as f32 * 0.5);
                    let nx = cx + ang.cos() * 58.0;
                    let ny = cy + 4.0 + ang.sin() * 26.0;
                    let node_r = 4.4 + (i % 2) as f32 * 1.4;
                    if let Some(glow) = circle_path(nx, ny, node_r * 2.1) {
                        fill_solid(pm, &glow, xf, rgba(pal.accent, 0.30));
                    }
                    if let Some(d) = diamond_path(nx, ny, node_r) {
                        fill_solid(pm, &d, xf, rgba(pal.hair_shine, 0.94));
                        stroke_solid(pm, &d, xf, rgba(pal.accent, 0.96), 1.1);
                    }
                }
            }
            PetEffect::Flame => {
                // Warm radiant aura behind body
                if let Some(glow) = circle_path(cx, cy + 6.0, 56.0) {
                    if let Some(shader) = RadialGradient::new(
                        Point::from_xy(cx, cy + 6.0),
                        Point::from_xy(cx, cy + 6.0),
                        56.0,
                        vec![
                            GradientStop::new(0.0, rgba((255, 178, 82), 0.30)),
                            GradientStop::new(0.65, rgba((255, 108, 72), 0.14)),
                            GradientStop::new(1.0, rgba((255, 108, 72), 0.0)),
                        ],
                        SpreadMode::Pad,
                        Transform::identity(),
                    ) {
                        let paint = Paint {
                            shader,
                            anti_alias: true,
                            ..Paint::default()
                        };
                        pm.fill_path(&glow, &paint, FillRule::Winding, xf, None);
                    }
                }
                // Sleek tapered glowing golden-coral comet-tail ribbons behind her
                let dir = if self.facing_right { -1.0_f32 } else { 1.0_f32 };
                for i in 0..3 {
                    let offset = i as f32 * 16.0;
                    let wave = (t * 7.5 + i as f32 * 1.4).sin() * 5.0;
                    let base_w = 5.4 - i as f32 * 1.0;
                    let sx = cx + dir * 6.0;
                    let sy = cy + 24.0 - offset;
                    let ex = cx + dir * (66.0 - i as f32 * 4.0);
                    let ey = cy - 10.0 - offset + wave;
                    let mut pb = PathBuilder::new();
                    pb.move_to(sx, sy - base_w);
                    pb.cubic_to(
                        cx + dir * 28.0,
                        sy - base_w * 0.7 + wave * 0.6,
                        cx + dir * 50.0,
                        ey - base_w * 0.3 - wave * 0.4,
                        ex,
                        ey,
                    );
                    pb.cubic_to(
                        cx + dir * 50.0,
                        ey + base_w * 0.4 - wave * 0.4,
                        cx + dir * 28.0,
                        sy + base_w * 0.9 + wave * 0.6,
                        sx,
                        sy + base_w,
                    );
                    pb.close();
                    if let Some(path) = pb.finish() {
                        let col = if i == 0 {
                            (255, 114, 72)
                        } else if i == 1 {
                            (255, 174, 78)
                        } else {
                            (255, 228, 120)
                        };
                        fill_solid(pm, &path, xf, rgba(col, 0.72 - i as f32 * 0.12));
                    }
                }
            }
            PetEffect::Minimal => {}
        }
    }

    fn draw_effect_front(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette) {
        for p in &self.particles {
            let life_ratio = (1.0 - p.age / p.life).clamp(0.0, 1.0) as f32;
            let px = p.x as f32;
            let py = p.y as f32;
            let sz = (p.size as f32) * (0.55 + 0.45 * life_ratio);
            match p.kind {
                ParticleKind::Star => {
                    draw_four_point_star(
                        pm,
                        xf,
                        px,
                        py,
                        sz,
                        rgba(pal.hair_shine, 0.92 * life_ratio),
                    );
                }
                ParticleKind::Bubble => {
                    draw_bubble(pm, xf, px, py, sz, pal.hair_shine, 0.80 * life_ratio);
                }
                ParticleKind::FlameSpark => {
                    if let Some(c) = circle_path(px, py, sz * 0.85) {
                        fill_solid(pm, &c, xf, rgba((255, 198, 88), 0.88 * life_ratio));
                    }
                    if let Some(core) = circle_path(px, py, sz * 0.42) {
                        fill_solid(pm, &core, xf, rgba((255, 248, 210), 0.95 * life_ratio));
                    }
                }
                ParticleKind::Heart => {
                    draw_heart(pm, xf, px, py, sz, rgba((255, 118, 162), 0.95 * life_ratio));
                }
            }
        }
    }

    fn draw_character(&self, pm: &mut Pixmap, base_xf: Transform, pal: &Palette) {
        let jy = self.visual_jump_y() as f32;
        let moving = matches!(self.action, PetAction::Walk | PetAction::Run);
        let bounce = if moving && self.jump_y <= 0.01 {
            (self.walk_phase * 2.0).sin().abs() as f32 * 3.2
        } else if !self.dragging && self.jump_y <= 0.01 {
            (self.time * 2.4).sin() as f32 * 1.1
        } else {
            0.0
        };

        let sx = self.squash_x as f32;
        let sy = self.squash_y as f32;
        let flip_x = if self.facing_right { -1.0_f32 } else { 1.0_f32 };

        // Local character transform: (0,0) = feet center on ground, y negative = upward
        let char_xf = base_xf
            .pre_translate(CHAR_CX as f32, GROUND_Y as f32 - jy - bounce)
            .pre_scale(flip_x * sx, sy);

        let outline = rgba(pal.outline, 0.92);
        let hair_sway = (self.tail_phase * 0.65).sin() as f32 * 2.4
            + if moving { 3.2 } else { 0.0 }
            + (self.jump_vy as f32 * 0.012).clamp(-3.0, 3.0);

        // Layer 1: Big curved wagging whale tail behind her hip
        self.draw_whale_tail(pm, char_xf, pal, outline);

        // Layer 2: Flowing wavy gradient back hair
        self.draw_back_hair(pm, char_xf, pal, outline, hair_sway);

        // Layer 3: Cute kicking chibi legs, frilly socks & Mary Jane shoes
        self.draw_legs(pm, char_xf, pal, outline);

        // Layer 4: Puffy A-line maid dress, lace petticoat, gold trim, hem bows, ruffled apron + mini whale emblem, chest bow + gem
        self.draw_dress_and_apron(pm, char_xf, pal, outline);

        // Layer 5: Animated little sleeves & white gloved chibi arms
        self.draw_arms(pm, char_xf, pal, outline);

        // Layer 6: White scalloped maid headdress (crown arc behind front bangs)
        self.draw_headdress(pm, char_xf, pal, outline);

        // Layer 7: Flapping whale-fin ears with scalloped white undersides
        self.draw_fin_ears(pm, char_xf, pal, outline);

        // Layer 8: Soft chibi head, rosy blush, sparkling eyes & expressive mouth
        self.draw_head_and_face(pm, char_xf, pal, outline);

        // Layer 9: Front layered bangs, anime shine highlight & twin curled side locks
        self.draw_front_hair(pm, char_xf, pal, outline, hair_sway);

        // Layer 10: Signature twin ribbon bows perched atop the whale-fin ears
        self.draw_ear_bows(pm, char_xf, pal, outline);
    }

    fn draw_whale_tail(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let wag = (self.tail_phase.sin() as f32) * 5.6;
        let tip_y = -46.0 + wag;

        // Graceful sweeping whale tail emerging cleanly from behind her hip/skirt
        let mut pb = PathBuilder::new();
        pb.move_to(14.0, -25.0);
        pb.cubic_to(34.0, -20.0, 52.0, -25.0 + wag * 0.4, 57.0, tip_y);
        // Upper fluke fin
        pb.cubic_to(59.0, tip_y - 12.0, 68.0, tip_y - 17.5, 70.0, tip_y - 11.5);
        pb.cubic_to(71.0, tip_y - 4.0, 65.0, tip_y + 2.5, 60.5, tip_y + 4.5);
        // Lower fluke fin
        pb.cubic_to(68.0, tip_y + 8.5, 71.0, tip_y + 16.0, 65.5, tip_y + 18.0);
        pb.cubic_to(59.0, tip_y + 18.0, 53.5, tip_y + 11.0, 51.5, tip_y + 7.5);
        // Sweeping thick underside curving smoothly back under skirt
        pb.cubic_to(46.0, -11.0 + wag * 0.35, 29.0, -6.0, 11.0, -13.5);
        pb.close();

        if let Some(path) = pb.finish() {
            fill_linear_grad(
                pm,
                &path,
                xf,
                (14.0, -26.0),
                (66.0, tip_y),
                pal.tail_main,
                pal.hair_mid,
            );
            stroke_solid(pm, &path, xf, outline, 1.5);
        }

        // Pale curved whale belly stripe along lower underside of the tail
        let mut belly = PathBuilder::new();
        belly.move_to(14.0, -15.5);
        belly.cubic_to(31.0, -10.5, 46.5, -16.0 + wag * 0.32, 52.0, tip_y + 6.5);
        belly.cubic_to(49.5, tip_y + 10.5, 43.0, -11.5 + wag * 0.32, 12.5, -13.0);
        belly.close();
        if let Some(bpath) = belly.finish() {
            fill_solid(pm, &bpath, xf, rgba(pal.tail_belly, 0.96));
            stroke_solid(pm, &bpath, xf, rgba(pal.outline, 0.45), 0.75);
        }
    }

    fn draw_back_hair(
        &self,
        pm: &mut Pixmap,
        xf: Transform,
        pal: &Palette,
        outline: Color,
        sway: f32,
    ) {
        let mut pb = PathBuilder::new();
        // Flowing voluminous wavy long back hair spreading gently on both sides
        pb.move_to(-26.0, -88.0);
        pb.cubic_to(-39.0, -70.0, -44.0 + sway * 0.4, -46.0, -38.0 + sway, -24.0);
        pb.cubic_to(-34.0 + sway, -14.0, -24.0 + sway * 0.7, -14.0, -20.0 + sway * 0.5, -22.0);
        pb.cubic_to(-14.0, -14.0, 14.0, -14.0, 20.0 + sway * 0.5, -22.0);
        pb.cubic_to(24.0 + sway * 0.7, -14.0, 34.0 + sway, -14.0, 38.0 + sway, -24.0);
        pb.cubic_to(44.0 + sway * 0.4, -46.0, 39.0, -70.0, 26.0, -88.0);
        pb.cubic_to(14.0, -104.0, -14.0, -104.0, -26.0, -88.0);
        pb.close();

        if let Some(path) = pb.finish() {
            fill_three_stop_grad(
                pm,
                &path,
                xf,
                (0.0, -100.0),
                (0.0, -16.0),
                pal.hair_top,
                pal.hair_mid,
                pal.hair_bottom,
            );
            stroke_solid(pm, &path, xf, outline, 1.5);
        }

        // Cute curled outer wavy tendrils on left and right
        for side in [-1.0_f32, 1.0_f32] {
            let mut curl = PathBuilder::new();
            curl.move_to(side * 32.0, -56.0);
            curl.cubic_to(
                side * 44.0 + sway * 0.5,
                -45.0,
                side * 47.0 + sway,
                -30.0,
                side * 39.0 + sway,
                -22.0,
            );
            curl.cubic_to(
                side * 35.0 + sway,
                -26.0,
                side * 37.0 + sway * 0.5,
                -37.0,
                side * 30.0,
                -44.0,
            );
            curl.close();
            if let Some(cpath) = curl.finish() {
                fill_linear_grad(
                    pm,
                    &cpath,
                    xf,
                    (side * 33.0, -56.0),
                    (side * 41.0, -22.0),
                    pal.hair_mid,
                    pal.hair_bottom,
                );
                stroke_solid(pm, &cpath, xf, outline, 1.2);
            }
        }
    }

    fn draw_legs(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let moving = matches!(self.action, PetAction::Walk | PetAction::Run) || self.dragging;
        let stride = if moving {
            (self.walk_phase.sin() as f32) * if self.action == PetAction::Run { 6.5 } else { 4.2 }
        } else {
            0.0
        };
        let jump_tuck = if self.jump_y > 2.0 { -3.5 } else { 0.0 };

        let skin = (255, 232, 214);
        let legs = [
            (-7.8_f32, stride, -stride.max(0.0) * 0.45 + jump_tuck),
            (7.8_f32, -stride, -(-stride).max(0.0) * 0.45 + jump_tuck),
        ];

        for (base_x, dx, lift) in legs {
            let fx = base_x + dx * 0.65;
            let fy = lift;

            // Little chibi leg (skin upper thigh)
            if let Some(leg) = rounded_rect_path(fx - 3.6, -18.5 + fy, 7.2, 11.0, 3.4) {
                fill_solid(pm, &leg, xf, rgba(skin, 1.0));
                stroke_solid(pm, &leg, xf, outline, 1.2);
            }
            // White sock
            if let Some(sock) = rounded_rect_path(fx - 3.9, -10.5 + fy, 7.8, 7.5, 2.8) {
                fill_solid(pm, &sock, xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &sock, xf, outline, 1.1);
            }
            // Frilly sock cuff scallops
            for k in -1..=1 {
                if let Some(puff) = circle_path(fx + k as f32 * 2.6, -10.5 + fy, 2.0) {
                    fill_solid(pm, &puff, xf, rgba(pal.lace, 1.0));
                }
            }
            // Cute Mary Jane shoe
            if let Some(shoe) = ellipse_path(fx - 0.6, -2.5 + fy, 5.2, 3.0) {
                fill_solid(pm, &shoe, xf, rgba(pal.dress_dark, 1.0));
                stroke_solid(pm, &shoe, xf, outline, 1.2);
            }
            if let Some(shine) = circle_path(fx - 2.0, -3.2 + fy, 1.0) {
                fill_solid(pm, &shine, xf, rgba((255, 255, 255), 0.72));
            }
        }
    }

    fn draw_dress_and_apron(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let sway = if matches!(self.action, PetAction::Walk | PetAction::Run) {
            (self.walk_phase.sin() as f32) * 1.8
        } else {
            0.0
        };

        // 1. Crisp scalloped white lace petticoat hem peeking beneath the skirt
        for i in 0..9 {
            let t = i as f32 / 8.0;
            let px = -24.5 + t * 49.0 + sway * 0.4;
            let py = -14.2 + ((t - 0.5) * PI as f32).cos() * 2.2;
            if let Some(c) = circle_path(px, py, 4.4) {
                fill_solid(pm, &c, xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &c, xf, rgba(pal.lace_shadow, 0.9), 0.9);
            }
        }

        // 2. Puffy flared A-line maid dress skirt
        let mut skirt = PathBuilder::new();
        skirt.move_to(-12.5, -39.0);
        skirt.cubic_to(-21.0, -30.0, -28.0 + sway * 0.4, -22.0, -27.5 + sway * 0.5, -15.5);
        skirt.cubic_to(-14.0, -11.5, 14.0, -11.5, 27.5 + sway * 0.5, -15.5);
        skirt.cubic_to(28.0 + sway * 0.4, -22.0, 21.0, -30.0, 12.5, -39.0);
        skirt.close();
        if let Some(spath) = skirt.finish() {
            fill_linear_grad(
                pm,
                &spath,
                xf,
                (0.0, -40.0),
                (0.0, -13.0),
                pal.dress_light,
                pal.dress_dark,
            );
            stroke_solid(pm, &spath, xf, outline, 1.5);
        }

        // Golden filigree accent band near skirt hem
        let mut trim = PathBuilder::new();
        trim.move_to(-24.0 + sway * 0.4, -18.5);
        trim.cubic_to(-10.0, -15.0, 10.0, -15.0, 24.0 + sway * 0.4, -18.5);
        if let Some(tpath) = trim.finish() {
            stroke_solid(pm, &tpath, xf, rgba(pal.gold_trim, 0.88), 1.3);
        }

        // Two cute little skirt hem bows (left & right, just like reference photo!)
        draw_mini_bow(pm, xf, -18.0 + sway * 0.35, -19.0, 4.4, pal.ribbon, pal.gold_trim);
        draw_mini_bow(pm, xf, 18.0 + sway * 0.35, -19.0, 4.4, pal.ribbon, pal.gold_trim);

        // 3. Upper torso bodice
        let mut bodice = PathBuilder::new();
        bodice.move_to(-13.5, -52.0);
        bodice.line_to(13.5, -52.0);
        bodice.line_to(12.2, -37.0);
        bodice.line_to(-12.2, -37.0);
        bodice.close();
        if let Some(bpath) = bodice.finish() {
            fill_solid(pm, &bpath, xf, rgba(pal.dress_dark, 1.0));
            stroke_solid(pm, &bpath, xf, outline, 1.3);
        }

        // White pleated chest bib + ruffled shoulder wings
        for side in [-1.0_f32, 1.0_f32] {
            for k in 0..4 {
                let ry = -50.5 + k as f32 * 3.4;
                if let Some(frill) = circle_path(side * 10.5, ry, 3.0) {
                    fill_solid(pm, &frill, xf, rgba(pal.lace, 1.0));
                    stroke_solid(pm, &frill, xf, rgba(pal.lace_shadow, 0.85), 0.7);
                }
            }
        }
        if let Some(bib) = rounded_rect_path(-8.5, -53.0, 17.0, 14.5, 3.5) {
            fill_solid(pm, &bib, xf, rgba(pal.lace, 1.0));
            stroke_solid(pm, &bib, xf, rgba(pal.lace_shadow, 0.9), 0.9);
        }
        // Cute tiny chest buttons down bib center
        for by in [-45.5_f32, -41.5_f32] {
            if let Some(btn) = circle_path(0.0, by, 1.1) {
                fill_solid(pm, &btn, xf, rgba(pal.dress_dark, 0.9));
            }
        }

        // Fitted dark waistband with 4 tiny gold buttons
        if let Some(waist) = rounded_rect_path(-12.5, -39.5, 25.0, 5.2, 2.0) {
            fill_solid(pm, &waist, xf, rgba(pal.dress_dark, 1.0));
            stroke_solid(pm, &waist, xf, outline, 1.0);
        }
        for (bx, by) in [(-6.5, -38.0), (-6.5, -35.6), (6.5, -38.0), (6.5, -35.6)] {
            if let Some(btn) = circle_path(bx, by, 1.05) {
                fill_solid(pm, &btn, xf, rgba(pal.gold_trim, 1.0));
            }
        }

        // 4. White scalloped-lace apron over the skirt front
        let mut apron_frills = Vec::with_capacity(11);
        for i in 0..11 {
            let ang = 0.08 * PI as f32 + (i as f32 / 10.0) * (0.84 * PI as f32);
            let fx = ang.cos() * 16.0 + sway * 0.25;
            let fy = -34.0 + ang.sin() * 19.0;
            apron_frills.push((fx, fy));
        }
        for (fx, fy) in apron_frills {
            if let Some(c) = circle_path(fx, fy, 3.4) {
                fill_solid(pm, &c, xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &c, xf, rgba(pal.lace_shadow, 0.9), 0.75);
            }
        }
        let mut apron = PathBuilder::new();
        apron.move_to(-12.5, -35.0);
        apron.cubic_to(-17.0, -24.0, -11.5, -15.5, 0.0 + sway * 0.25, -15.5);
        apron.cubic_to(11.5, -15.5, 17.0, -24.0, 12.5, -35.0);
        apron.close();
        if let Some(apath) = apron.finish() {
            fill_linear_grad(
                pm,
                &apath,
                xf,
                (0.0, -35.0),
                (0.0, -15.5),
                pal.lace,
                (238, 244, 252),
            );
            stroke_solid(pm, &apath, xf, rgba(pal.lace_shadow, 0.95), 1.0);
        }

        // 5. Iconic mini spouting whale emblem on apron bottom-right corner!
        self.draw_apron_whale_emblem(pm, xf, 6.2 + sway * 0.2, -21.2, pal);

        // 6. Chest ribbon bow + gleaming ocean gem at collar
        let mut bow_l = PathBuilder::new();
        bow_l.move_to(0.0, -50.2);
        bow_l.cubic_to(-6.0, -54.5, -10.0, -52.5, -8.5, -48.0);
        bow_l.cubic_to(-7.0, -46.0, -3.0, -47.5, 0.0, -49.2);
        bow_l.close();
        let mut bow_r = PathBuilder::new();
        bow_r.move_to(0.0, -50.2);
        bow_r.cubic_to(6.0, -54.5, 10.0, -52.5, 8.5, -48.0);
        bow_r.cubic_to(7.0, -46.0, 3.0, -47.5, 0.0, -49.2);
        bow_r.close();
        // Hanging ribbon tails
        let mut tail_l = PathBuilder::new();
        tail_l.move_to(-1.5, -49.0);
        tail_l.line_to(-6.0, -42.0);
        tail_l.line_to(-3.2, -41.5);
        tail_l.line_to(0.0, -48.0);
        tail_l.close();
        let mut tail_r = PathBuilder::new();
        tail_r.move_to(1.5, -49.0);
        tail_r.line_to(6.0, -42.0);
        tail_r.line_to(3.2, -41.5);
        tail_r.line_to(0.0, -48.0);
        tail_r.close();

        for part in [tail_l, tail_r, bow_l, bow_r] {
            if let Some(p) = part.finish() {
                fill_solid(pm, &p, xf, rgba(pal.ribbon, 1.0));
                stroke_solid(pm, &p, xf, outline, 1.0);
            }
        }
        // Gleaming center round gem with highlight
        if let Some(g) = circle_path(0.0, -49.6, 2.7) {
            fill_solid(pm, &g, xf, rgba(pal.gem, 1.0));
            stroke_solid(pm, &g, xf, rgba(pal.gold_trim, 0.95), 0.9);
        }
        if let Some(gs) = circle_path(-0.8, -50.5, 0.95) {
            fill_solid(pm, &gs, xf, rgba((255, 255, 255), 0.92));
        }
    }

    fn draw_apron_whale_emblem(&self, pm: &mut Pixmap, xf: Transform, wx: f32, wy: f32, pal: &Palette) {
        let col = rgba(pal.dress_dark, 0.88);
        // Cute plump tiny whale body
        if let Some(body) = ellipse_path(wx, wy, 4.3, 2.7) {
            fill_solid(pm, &body, xf, col);
        }
        // Tiny upturned whale tail
        let mut tail = PathBuilder::new();
        tail.move_to(wx + 3.2, wy + 0.3);
        tail.cubic_to(wx + 5.2, wy - 0.5, wx + 6.4, wy - 2.3, wx + 5.8, wy - 3.1);
        tail.cubic_to(wx + 4.8, wy - 2.4, wx + 4.5, wy - 1.2, wx + 3.5, wy - 0.8);
        tail.close();
        if let Some(tp) = tail.finish() {
            fill_solid(pm, &tp, xf, col);
        }
        // Cute dot eye
        if let Some(eye) = circle_path(wx - 2.0, wy - 0.2, 0.55) {
            fill_solid(pm, &eye, xf, rgba(pal.lace, 0.95));
        }
        // Mini 2-arc water spout droplets above the tiny whale!
        let mut spout = PathBuilder::new();
        spout.move_to(wx - 0.8, wy - 3.0);
        spout.cubic_to(wx - 1.0, wy - 5.2, wx - 2.4, wy - 5.8, wx - 3.0, wy - 5.0);
        spout.move_to(wx - 0.6, wy - 3.0);
        spout.cubic_to(wx - 0.3, wy - 5.2, wx + 1.1, wy - 5.8, wx + 1.6, wy - 5.0);
        if let Some(sp) = spout.finish() {
            stroke_solid(pm, &sp, xf, rgba(pal.accent, 0.95), 0.85);
        }
    }

    fn draw_arms(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let cheer = self.jump_y > 3.0 || self.mood == PetMood::Happy || self.pat_timer > 0.0;
        let swing_deg = if matches!(self.action, PetAction::Walk | PetAction::Run) {
            (self.walk_phase.sin() as f32) * 18.0
        } else if self.speaking {
            (self.time * 7.0).sin() as f32 * 11.0
        } else {
            (self.time * 2.2).sin() as f32 * 3.5
        };

        // In screen coords (y-down), +deg rotates clockwise (leftward for a downward arm).
        // Therefore outward-down for left (-1) is +34 deg, for right (+1) is -34 deg.
        for (side, phase_sign) in [(-1.0_f32, 1.0_f32), (1.0_f32, -1.0_f32)] {
            let deg = if cheer {
                -side * 112.0 + swing_deg * 0.25
            } else if self.dragging {
                -side * 68.0 + swing_deg * 0.4
            } else if self.speaking {
                -side * 44.0 + swing_deg * phase_sign
            } else {
                -side * 34.0 + swing_deg * phase_sign
            };
            let arm_xf = xf
                .pre_translate(side * 12.2, -47.2)
                .pre_rotate(deg);

            // Puffy shoulder sleeve
            if let Some(puff) = circle_path(0.0, 1.2, 4.7) {
                fill_solid(pm, &puff, arm_xf, rgba(pal.dress_light, 1.0));
                stroke_solid(pm, &puff, arm_xf, outline, 1.2);
            }
            // Sleeve forearm
            if let Some(sleeve) = rounded_rect_path(-3.3, 1.8, 6.6, 11.6, 3.1) {
                fill_solid(pm, &sleeve, arm_xf, rgba(pal.dress_dark, 1.0));
                stroke_solid(pm, &sleeve, arm_xf, outline, 1.2);
            }
            // Golden cuff trim stripe
            if let Some(gold) = rounded_rect_path(-3.1, 10.8, 6.2, 1.5, 0.6) {
                fill_solid(pm, &gold, arm_xf, rgba(pal.gold_trim, 0.95));
            }
            // Crisp white frilly sleeve cuff
            if let Some(cuff) = rounded_rect_path(-4.0, 12.6, 8.0, 3.3, 1.5) {
                fill_solid(pm, &cuff, arm_xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &cuff, arm_xf, rgba(pal.lace_shadow, 0.95), 0.9);
            }
            // Cute rounded white-gloved chibi hand
            if let Some(hand) = circle_path(0.0, 17.0, 3.2) {
                fill_solid(pm, &hand, arm_xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &hand, arm_xf, outline, 1.1);
            }
        }
    }

    fn draw_headdress(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        // Dainty white scalloped frilly maid headdress arching gracefully across her crown
        let scallops = [
            (-23.5_f32, -92.5_f32, 3.9_f32),
            (-19.0, -98.0, 4.2),
            (-13.0, -102.2, 4.5),
            (-6.5, -104.8, 4.7),
            (0.0, -105.8, 4.9),
            (6.5, -104.8, 4.7),
            (13.0, -102.2, 4.5),
            (19.0, -98.0, 4.2),
            (23.5, -92.5, 3.9),
        ];
        for (sx, sy, r) in scallops {
            if let Some(c) = circle_path(sx, sy, r) {
                fill_solid(pm, &c, xf, rgba(pal.lace, 1.0));
                stroke_solid(pm, &c, xf, rgba(pal.lace_shadow, 0.95), 0.95);
            }
        }
        // Subtle inner headband ribbon edge
        let mut band = PathBuilder::new();
        band.move_to(-22.5, -91.5);
        band.cubic_to(-14.0, -103.5, 14.0, -103.5, 22.5, -91.5);
        if let Some(bp) = band.finish() {
            stroke_solid(pm, &bp, xf, rgba(pal.outline, 0.38), 1.15);
        }
        let _ = outline;
    }

    fn ear_flap_deg(&self) -> f32 {
        (self.ear_phase.sin() as f32) * 6.5 + if self.jump_y > 2.0 { -8.0 } else { 0.0 }
    }

    fn draw_fin_ears(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let flap = self.ear_flap_deg();

        for side in [-1.0_f32, 1.0_f32] {
            let ear_xf = xf
                .pre_translate(side * 24.5, -84.0)
                .pre_rotate(side * flap);

            // Whale-fin ear dorsal silhouette
            let mut fin = PathBuilder::new();
            fin.move_to(0.0, -4.5);
            fin.cubic_to(side * 10.5, -2.5, side * 19.5, 3.0, side * 27.5, 11.2);
            fin.cubic_to(side * 19.5, 13.8, side * 8.5, 12.2, -side * 1.0, 7.5);
            fin.close();
            if let Some(fpath) = fin.finish() {
                fill_linear_grad(
                    pm,
                    &fpath,
                    ear_xf,
                    (0.0, -4.0),
                    (side * 25.0, 11.0),
                    pal.dress_dark,
                    pal.dress_light,
                );
                stroke_solid(pm, &fpath, ear_xf, outline, 1.4);
            }

            // Iconic scalloped white whale-fin underside bumps (4 cute puffs!)
            for (bx, by, r) in [
                (side * 4.8, 9.2, 3.1),
                (side * 10.6, 10.6, 3.1),
                (side * 16.5, 11.5, 2.9),
                (side * 22.0, 11.6, 2.5),
            ] {
                if let Some(bump) = circle_path(bx, by, r) {
                    fill_solid(pm, &bump, ear_xf, rgba(pal.lace, 1.0));
                    stroke_solid(pm, &bump, ear_xf, rgba(pal.lace_shadow, 0.95), 0.8);
                }
            }
        }
    }

    fn draw_ear_bows(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        let flap = self.ear_flap_deg();
        for side in [-1.0_f32, 1.0_f32] {
            let bow_xf = xf
                .pre_translate(side * 24.5, -84.0)
                .pre_rotate(side * flap)
                .pre_translate(side * 4.5, -6.2)
                .pre_rotate(side * 22.0);

            // Cute dangling ribbon tails
            let mut tails = PathBuilder::new();
            tails.move_to(-1.2, 0.8);
            tails.line_to(-4.2, 6.2);
            tails.line_to(-1.6, 5.6);
            tails.line_to(0.0, 1.2);
            tails.line_to(1.6, 5.6);
            tails.line_to(4.2, 6.2);
            tails.line_to(1.2, 0.8);
            tails.close();
            if let Some(tp) = tails.finish() {
                fill_solid(pm, &tp, bow_xf, rgba(pal.ear_ribbon, 1.0));
                stroke_solid(pm, &tp, bow_xf, outline, 0.9);
            }

            // Plump twin anime bow loops
            let mut loops = PathBuilder::new();
            loops.move_to(0.0, 0.0);
            loops.cubic_to(-3.8, -5.8, -8.2, -2.8, -6.6, 1.8);
            loops.cubic_to(-5.2, 4.4, -2.0, 2.2, 0.0, 0.8);
            loops.cubic_to(2.0, 2.2, 5.2, 4.4, 6.6, 1.8);
            loops.cubic_to(8.2, -2.8, 3.8, -5.8, 0.0, 0.0);
            loops.close();
            if let Some(lp) = loops.finish() {
                fill_solid(pm, &lp, bow_xf, rgba(pal.ear_ribbon, 1.0));
                stroke_solid(pm, &lp, bow_xf, outline, 1.05);
            }

            // Center bow knot + specular highlight
            if let Some(knot) = circle_path(0.0, 0.4, 1.9) {
                fill_solid(pm, &knot, bow_xf, rgba(pal.hair_shine, 0.92));
                stroke_solid(pm, &knot, bow_xf, outline, 0.9);
            }
        }
    }

    fn draw_head_and_face(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette, outline: Color) {
        // Neck stub
        if let Some(neck) = rounded_rect_path(-4.5, -58.5, 9.0, 8.0, 3.0) {
            fill_solid(pm, &neck, xf, rgba((248, 218, 198), 1.0));
        }

        // Ultra-cute chubby-cheeked anime chibi head contour
        let mut face = PathBuilder::new();
        face.move_to(0.0, -98.0);
        face.cubic_to(17.5, -98.0, 26.8, -86.0, 25.8, -71.0);
        face.cubic_to(25.2, -59.5, 15.0, -53.6, 0.0, -53.4);
        face.cubic_to(-15.0, -53.6, -25.2, -59.5, -25.8, -71.0);
        face.cubic_to(-26.8, -86.0, -17.5, -98.0, 0.0, -98.0);
        face.close();
        if let Some(fpath) = face.finish() {
            fill_linear_grad(
                pm,
                &fpath,
                xf,
                (0.0, -96.0),
                (0.0, -53.5),
                (255, 242, 228),
                (255, 228, 212),
            );
            stroke_solid(pm, &fpath, xf, outline, 1.5);
        }

        // Rosy peach-pink cheek blushes
        let blush_alpha = if self.pat_timer > 0.0 || self.mood == PetMood::Happy {
            0.68
        } else {
            0.48
        };
        for side in [-1.0_f32, 1.0_f32] {
            if let Some(blush) = ellipse_path(side * 16.8, -63.0, 5.6, 3.0) {
                fill_solid(pm, &blush, xf, rgba(pal.blush, blush_alpha));
            }
            // Delicate anime cheek highlight ticks
            let mut tick = PathBuilder::new();
            tick.move_to(side * 15.2, -61.8);
            tick.line_to(side * 16.6, -63.8);
            tick.move_to(side * 17.6, -61.8);
            tick.line_to(side * 19.0, -63.8);
            if let Some(tp) = tick.finish() {
                stroke_solid(pm, &tp, xf, rgba((255, 118, 146), blush_alpha * 0.72), 0.85);
            }
        }

        // Big sparkling anime eyes! Positioned cleanly below the arched bangs.
        let happy_eyes = self.mood == PetMood::Happy || self.pat_timer > 0.0;
        let lx = self.local_gaze_offset_x();
        let ly = self.look_y as f32 * 1.6;

        for side in [-1.0_f32, 1.0_f32] {
            let ex = side * 10.9;
            let ey = -70.0;

            if happy_eyes {
                // Adorable curved ^ ^ smiling crescent eyes
                let mut arc = PathBuilder::new();
                arc.move_to(ex - 5.6, ey + 1.5);
                arc.cubic_to(ex - 2.6, ey - 5.4, ex + 2.6, ey - 5.4, ex + 5.6, ey + 1.5);
                if let Some(ap) = arc.finish() {
                    stroke_solid(pm, &ap, xf, outline, 2.5);
                }
            } else if self.blink_amount > 0.72 {
                // Soft closed curved eyelash line during blink
                let mut closed = PathBuilder::new();
                closed.move_to(ex - 5.8, ey + 0.6);
                closed.cubic_to(ex - 2.2, ey + 3.2, ex + 2.2, ey + 3.2, ex + 5.8, ey + 0.6);
                if let Some(cp) = closed.finish() {
                    stroke_solid(pm, &cp, xf, outline, 2.2);
                }
            } else {
                let open_scale = (1.0 - self.blink_amount as f32).clamp(0.22, 1.0);
                let eye_rx = 6.4;
                let eye_ry = 7.5 * open_scale;

                // Crisp white sclera
                if let Some(sclera) = ellipse_path(ex, ey, eye_rx + 0.6, eye_ry + 0.4) {
                    fill_solid(pm, &sclera, xf, rgba((255, 255, 255), 0.98));
                }

                // Multi-stop vertical gradient anime iris
                let ix = ex + lx;
                let iy = ey + ly * open_scale;
                let irx = 5.4;
                let iry = 6.6 * open_scale;
                if let Some(iris) = ellipse_path(ix, iy, irx, iry) {
                    fill_linear_grad(
                        pm,
                        &iris,
                        xf,
                        (ix, iy - iry),
                        (ix, iy + iry),
                        pal.eye_top,
                        pal.eye_bottom,
                    );
                }

                // Luminous glowing lower iris crescent
                if let Some(glow) = ellipse_path(ix, iy + iry * 0.36, irx * 0.70, iry * 0.35) {
                    fill_solid(pm, &glow, xf, rgba(pal.hair_shine, 0.80));
                }

                // Deep dark pupil in center-upper iris
                if let Some(pupil) = ellipse_path(ix, iy - iry * 0.08, 2.4, 2.9 * open_scale) {
                    fill_solid(pm, &pupil, xf, rgba(pal.outline, 0.94));
                }

                // Double crisp white starlight highlights!
                if let Some(hi1) = circle_path(ix - 2.2, iy - 2.6 * open_scale, 2.05 * open_scale.sqrt()) {
                    fill_solid(pm, &hi1, xf, rgba((255, 255, 255), 0.98));
                }
                if let Some(hi2) = circle_path(ix + 2.2, iy + 2.3 * open_scale, 1.1 * open_scale.sqrt()) {
                    fill_solid(pm, &hi2, xf, rgba((255, 255, 255), 0.94));
                }

                // Curved dark upper eyelash arch + cute outer wing flick
                let mut lash = PathBuilder::new();
                lash.move_to(ex - eye_rx - 0.8, ey - 1.0 * open_scale);
                lash.cubic_to(
                    ex - eye_rx * 0.5,
                    ey - eye_ry - 1.5,
                    ex + eye_rx * 0.5,
                    ey - eye_ry - 1.5,
                    ex + eye_rx + 0.8,
                    ey - 1.0 * open_scale,
                );
                if let Some(lp) = lash.finish() {
                    stroke_solid(pm, &lp, xf, outline, 2.4);
                }
                // Cute outer wing flick
                let mut flick = PathBuilder::new();
                flick.move_to(ex + side * (eye_rx + 0.2), ey - 1.6 * open_scale);
                flick.line_to(ex + side * (eye_rx + 2.7), ey - 3.6 * open_scale);
                if let Some(fp) = flick.finish() {
                    stroke_solid(pm, &fp, xf, outline, 1.65);
                }
            }

            // Expressive focused eyebrows for Working mood
            if self.mood == PetMood::Working {
                let mut brow = PathBuilder::new();
                brow.move_to(ex - side * 3.8, ey - 9.2);
                brow.line_to(ex + side * 3.6, ey - 10.6);
                if let Some(bp) = brow.finish() {
                    stroke_solid(pm, &bp, xf, rgba(pal.outline, 0.82), 1.35);
                }
            }
        }

        // Cute expressive mouth
        self.draw_mouth(pm, xf, outline);
    }

    fn draw_mouth(&self, pm: &mut Pixmap, xf: Transform, outline: Color) {
        let my = -59.8_f32;
        if self.mouth_open > 0.14 {
            // Animated talking rounded anime mouth with coral interior & tiny tongue
            let rx = 2.6 + self.mouth_open as f32 * 2.0;
            let ry = 1.6 + self.mouth_open as f32 * 3.0;
            if let Some(m) = ellipse_path(0.0, my + 0.5, rx, ry) {
                fill_solid(pm, &m, xf, rgba((204, 78, 96), 0.95));
                stroke_solid(pm, &m, xf, outline, 1.15);
            }
            if ry > 2.3 {
                if let Some(tongue) = ellipse_path(0.0, my + 0.5 + ry * 0.42, rx * 0.62, ry * 0.36) {
                    fill_solid(pm, &tongue, xf, rgba((255, 146, 162), 0.95));
                }
            }
        } else if self.mood == PetMood::Happy || self.pat_timer > 0.0 {
            // Super cute cat-smile `w`
            let mut w = PathBuilder::new();
            w.move_to(-4.2, my - 0.2);
            w.cubic_to(-2.6, my + 2.6, -0.8, my + 2.2, 0.0, my + 0.2);
            w.cubic_to(0.8, my + 2.2, 2.6, my + 2.6, 4.2, my - 0.2);
            if let Some(wp) = w.finish() {
                stroke_solid(pm, &wp, xf, outline, 1.45);
            }
        } else if self.mood == PetMood::Asking {
            if let Some(o) = circle_path(0.0, my + 0.4, 2.1) {
                fill_solid(pm, &o, xf, rgba((216, 94, 114), 0.92));
                stroke_solid(pm, &o, xf, outline, 1.1);
            }
        } else {
            // Sweet tiny smile
            let mut s = PathBuilder::new();
            s.move_to(-2.8, my);
            s.cubic_to(-1.2, my + 2.1, 1.2, my + 2.1, 2.8, my);
            if let Some(sp) = s.finish() {
                stroke_solid(pm, &sp, xf, outline, 1.35);
            }
        }
    }

    fn draw_front_hair(
        &self,
        pm: &mut Pixmap,
        xf: Transform,
        pal: &Palette,
        outline: Color,
        sway: f32,
    ) {
        // 1. Twin cheek-framing curved side locks (with luminous light-cyan tips!)
        for side in [-1.0_f32, 1.0_f32] {
            let mut lock = PathBuilder::new();
            lock.move_to(side * 22.5, -88.0);
            lock.cubic_to(
                side * 29.5,
                -74.0,
                side * 28.5 + sway * 0.25,
                -57.0,
                side * 16.5 + sway * 0.3,
                -49.0,
            );
            lock.cubic_to(
                side * 22.5 + sway * 0.2,
                -56.0,
                side * 22.5,
                -68.0,
                side * 18.5,
                -77.0,
            );
            lock.close();
            if let Some(lpath) = lock.finish() {
                fill_linear_grad(
                    pm,
                    &lpath,
                    xf,
                    (side * 22.5, -88.0),
                    (side * 17.0, -49.0),
                    pal.hair_mid,
                    pal.hair_bottom,
                );
                stroke_solid(pm, &lpath, xf, outline, 1.3);
            }
        }

        // 2. Lush arched anime bangs framing forehead cleanly ABOVE her sparkling eyes
        let mut bangs = PathBuilder::new();
        bangs.move_to(-26.5, -77.5);
        bangs.cubic_to(-28.0, -94.0, -16.0, -104.0, 0.0, -104.0);
        bangs.cubic_to(16.0, -104.0, 28.0, -94.0, 26.5, -77.5);
        // Right temple lock framing outer eye edge
        bangs.cubic_to(22.5, -83.0, 19.5, -80.5, 17.5, -79.5);
        // Right brow arch (cleanly clears top of right eye!)
        bangs.cubic_to(14.5, -84.0, 9.5, -83.5, 6.0, -81.0);
        // Delicate wispy center V-bang dipping softly between the two eyes
        bangs.cubic_to(3.2, -83.5, 1.5, -76.5, 0.0, -76.2);
        bangs.cubic_to(-1.5, -76.5, -3.2, -83.5, -6.0, -81.0);
        // Left brow arch (cleanly clears top of left eye!)
        bangs.cubic_to(-9.5, -83.5, -14.5, -84.0, -17.5, -79.5);
        // Left temple lock framing outer eye edge
        bangs.cubic_to(-19.5, -80.5, -22.5, -83.0, -26.5, -77.5);
        bangs.close();

        if let Some(bpath) = bangs.finish() {
            fill_three_stop_grad(
                pm,
                &bpath,
                xf,
                (0.0, -104.0),
                (0.0, -76.0),
                pal.hair_top,
                pal.hair_mid,
                pal.hair_bottom,
            );
            stroke_solid(pm, &bpath, xf, outline, 1.45);
        }

        // 3. Luminous anime crown hair-shine highlight band + sparkle dots!
        let mut shine = PathBuilder::new();
        shine.move_to(-17.0, -89.5);
        shine.cubic_to(-8.0, -95.5, 8.0, -95.5, 17.0, -89.5);
        if let Some(sp) = shine.finish() {
            stroke_solid(pm, &sp, xf, rgba(pal.hair_shine, 0.72), 2.8);
        }
        for (hx, hy, hr) in [(-11.5, -92.0, 1.5), (0.0, -94.0, 1.9), (11.5, -92.0, 1.5)] {
            if let Some(c) = circle_path(hx, hy, hr) {
                fill_solid(pm, &c, xf, rgba((255, 255, 255), 0.78));
            }
        }
    }

    fn draw_speech_bubble(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette) {
        let Some(rect) = self.bubble_rect() else {
            return;
        };
        let a = self.bubble_alpha.clamp(0.0, 1.0) as f32;
        let x = rect.x as f32;
        let y = rect.y as f32;
        let w = rect.w as f32;
        let h = rect.h as f32;

        // Soft drop shadow
        if let Some(sh) = rounded_rect_path(x + 1.5, y + 2.5, w, h, 12.0) {
            fill_solid(pm, &sh, xf, rgba(pal.outline, 0.16 * a));
        }
        // Frosted white rounded card
        if let Some(card) = rounded_rect_path(x, y, w, h, 12.0) {
            fill_solid(pm, &card, xf, rgba((252, 253, 255), 0.94 * a));
            stroke_solid(pm, &card, xf, rgba(pal.accent, 0.72 * a), 1.4);
        }
        // Speech pointer triangle pointing toward her headdress
        let mut tail = PathBuilder::new();
        tail.move_to(CHAR_CX as f32 - 6.0, y + h - 0.8);
        tail.line_to(CHAR_CX as f32, y + h + 6.2);
        tail.line_to(CHAR_CX as f32 + 6.0, y + h - 0.8);
        tail.close();
        if let Some(tp) = tail.finish() {
            fill_solid(pm, &tp, xf, rgba((252, 253, 255), 0.94 * a));
            stroke_solid(pm, &tp, xf, rgba(pal.accent, 0.65 * a), 1.2);
        }
    }

    fn draw_controls(&self, pm: &mut Pixmap, xf: Transform, pal: &Palette) {
        if self.control_bar_visible() {
            let bar_x = 22.0_f32;
            let bar_y = 192.0_f32;
            let bar_w = 156.0_f32;
            let bar_h = 28.0_f32;

            // Shadow + frosted dark glass pill
            if let Some(sh) = rounded_rect_path(bar_x, bar_y + 2.0, bar_w, bar_h, 14.0) {
                fill_solid(pm, &sh, xf, rgba((10, 14, 26), 0.25));
            }
            if let Some(pill) = rounded_rect_path(bar_x, bar_y, bar_w, bar_h, 14.0) {
                fill_solid(pm, &pill, xf, rgba((22, 28, 46), 0.88));
                stroke_solid(pm, &pill, xf, rgba((255, 255, 255), 0.24), 1.1);
            }

            let busy = matches!(self.mood, PetMood::Working | PetMood::Asking);

            // 1. Stop button (⏹)
            if let Some(r) = self.button_rect(HitZone::StopBtn) {
                let cx = (r.x + r.w * 0.5) as f32;
                let cy = (r.y + r.h * 0.5) as f32;
                if let Some(bg) = circle_path(cx, cy, 10.5) {
                    let col = if busy { (236, 72, 86) } else { (68, 76, 102) };
                    fill_solid(pm, &bg, xf, rgba(col, 0.95));
                }
                if let Some(sq) = rounded_rect_path(cx - 4.0, cy - 4.0, 8.0, 8.0, 1.5) {
                    fill_solid(pm, &sq, xf, rgba((255, 255, 255), 0.96));
                }
            }

            // 2. Voice button (🎙)
            if let Some(r) = self.button_rect(HitZone::VoiceBtn) {
                let cx = (r.x + r.w * 0.5) as f32;
                let cy = (r.y + r.h * 0.5) as f32;
                if let Some(bg) = circle_path(cx, cy, 10.5) {
                    fill_solid(pm, &bg, xf, rgba((54, 64, 92), 0.88));
                }
                if let Some(cap) = rounded_rect_path(cx - 2.6, cy - 5.8, 5.2, 7.6, 2.5) {
                    fill_solid(pm, &cap, xf, rgba((240, 246, 255), 0.96));
                }
                let mut cradle = PathBuilder::new();
                cradle.move_to(cx - 4.5, cy - 0.5);
                cradle.cubic_to(cx - 4.5, cy + 4.4, cx + 4.5, cy + 4.4, cx + 4.5, cy - 0.5);
                cradle.move_to(cx, cy + 3.4);
                cradle.line_to(cx, cy + 6.0);
                cradle.move_to(cx - 2.6, cy + 6.0);
                cradle.line_to(cx + 2.6, cy + 6.0);
                if let Some(cp) = cradle.finish() {
                    stroke_solid(pm, &cp, xf, rgba((240, 246, 255), 0.95), 1.3);
                }
            }

            // 3. Outfit button (👗)
            if let Some(r) = self.button_rect(HitZone::OutfitBtn) {
                let cx = (r.x + r.w * 0.5) as f32;
                let cy = (r.y + r.h * 0.5) as f32;
                if let Some(bg) = circle_path(cx, cy, 10.5) {
                    fill_solid(pm, &bg, xf, rgba((54, 64, 92), 0.88));
                }
                let mut dress = PathBuilder::new();
                dress.move_to(cx - 3.6, cy - 5.2);
                dress.cubic_to(cx - 1.5, cy - 3.4, cx + 1.5, cy - 3.4, cx + 3.6, cy - 5.2);
                dress.line_to(cx + 5.0, cy - 2.6);
                dress.line_to(cx + 2.4, cy - 1.0);
                dress.line_to(cx + 5.8, cy + 5.2);
                dress.cubic_to(cx + 2.0, cy + 6.0, cx - 2.0, cy + 6.0, cx - 5.8, cy + 5.2);
                dress.line_to(cx - 2.4, cy - 1.0);
                dress.line_to(cx - 5.0, cy - 2.6);
                dress.close();
                if let Some(dp) = dress.finish() {
                    fill_solid(pm, &dp, xf, rgba(pal.accent, 0.96));
                    stroke_solid(pm, &dp, xf, rgba((255, 255, 255), 0.92), 0.85);
                }
                if let Some(belt) = rounded_rect_path(cx - 2.5, cy - 1.5, 5.0, 1.3, 0.6) {
                    fill_solid(pm, &belt, xf, rgba((255, 255, 255), 0.95));
                }
            }

            // 4. Effect button (✨)
            if let Some(r) = self.button_rect(HitZone::EffectBtn) {
                let cx = (r.x + r.w * 0.5) as f32;
                let cy = (r.y + r.h * 0.5) as f32;
                if let Some(bg) = circle_path(cx, cy, 10.5) {
                    fill_solid(pm, &bg, xf, rgba((54, 64, 92), 0.88));
                }
                draw_four_point_star(pm, xf, cx - 1.2, cy - 0.5, 5.4, rgba((255, 224, 114), 0.98));
                draw_four_point_star(pm, xf, cx + 4.0, cy - 4.2, 2.6, rgba((255, 246, 200), 0.95));
            }

            // 5. Quit button (✕)
            if let Some(r) = self.button_rect(HitZone::QuitBtn) {
                let cx = (r.x + r.w * 0.5) as f32;
                let cy = (r.y + r.h * 0.5) as f32;
                if let Some(bg) = circle_path(cx, cy, 10.5) {
                    fill_solid(pm, &bg, xf, rgba((96, 44, 58), 0.90));
                }
                let mut x_mark = PathBuilder::new();
                x_mark.move_to(cx - 3.8, cy - 3.8);
                x_mark.line_to(cx + 3.8, cy + 3.8);
                x_mark.move_to(cx + 3.8, cy - 3.8);
                x_mark.line_to(cx - 3.8, cy + 3.8);
                if let Some(xp) = x_mark.finish() {
                    stroke_solid(pm, &xp, xf, rgba((255, 232, 236), 0.96), 1.8);
                }
            }
        } else if self.quick_stop_visible() {
            // Compact red quick-stop alert badge visible while working/asking
            if let Some(r) = self.button_rect(HitZone::StopBtn) {
                let x = r.x as f32;
                let y = r.y as f32;
                let w = r.w as f32;
                let h = r.h as f32;
                let pulse = (self.time * 4.5).sin() as f32 * 0.5 + 0.5;
                if let Some(glow) = rounded_rect_path(x - 2.0, y - 2.0, w + 4.0, h + 4.0, 13.0) {
                    fill_solid(pm, &glow, xf, rgba((244, 68, 88), 0.28 + pulse * 0.22));
                }
                if let Some(pill) = rounded_rect_path(x, y, w, h, 11.0) {
                    fill_solid(pm, &pill, xf, rgba((228, 56, 74), 0.95));
                    stroke_solid(pm, &pill, xf, rgba((255, 224, 228), 0.78), 1.1);
                }
                let cx = x + w * 0.5;
                let cy = y + h * 0.5;
                if let Some(sq) = rounded_rect_path(cx - 4.2, cy - 4.2, 8.4, 8.4, 1.6) {
                    fill_solid(pm, &sq, xf, rgba((255, 255, 255), 0.98));
                }
            }
        }
    }
}

// =============================================================================
// Drawing Helpers
// =============================================================================

fn rgba(rgb: Rgb, a: f32) -> Color {
    Color::from_rgba(
        rgb.0 as f32 / 255.0,
        rgb.1 as f32 / 255.0,
        rgb.2 as f32 / 255.0,
        a.clamp(0.0, 1.0),
    )
    .unwrap_or(Color::TRANSPARENT)
}

fn fill_solid(pm: &mut Pixmap, path: &Path, xf: Transform, color: Color) {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    pm.fill_path(path, &paint, FillRule::Winding, xf, None);
}

fn stroke_solid(pm: &mut Pixmap, path: &Path, xf: Transform, color: Color, width: f32) {
    let mut paint = Paint {
        anti_alias: true,
        ..Paint::default()
    };
    paint.set_color(color);
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pm.stroke_path(path, &paint, &stroke, xf, None);
}

fn fill_linear_grad(
    pm: &mut Pixmap,
    path: &Path,
    xf: Transform,
    p0: (f32, f32),
    p1: (f32, f32),
    c0: Rgb,
    c1: Rgb,
) {
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(p0.0, p0.1),
        Point::from_xy(p1.0, p1.1),
        vec![
            GradientStop::new(0.0, rgba(c0, 1.0)),
            GradientStop::new(1.0, rgba(c1, 1.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pm.fill_path(path, &paint, FillRule::Winding, xf, None);
    } else {
        fill_solid(pm, path, xf, rgba(c0, 1.0));
    }
}

#[allow(clippy::too_many_arguments)]
fn fill_three_stop_grad(
    pm: &mut Pixmap,
    path: &Path,
    xf: Transform,
    p0: (f32, f32),
    p1: (f32, f32),
    c0: Rgb,
    c1: Rgb,
    c2: Rgb,
) {
    if let Some(shader) = LinearGradient::new(
        Point::from_xy(p0.0, p0.1),
        Point::from_xy(p1.0, p1.1),
        vec![
            GradientStop::new(0.0, rgba(c0, 1.0)),
            GradientStop::new(0.55, rgba(c1, 1.0)),
            GradientStop::new(1.0, rgba(c2, 1.0)),
        ],
        SpreadMode::Pad,
        Transform::identity(),
    ) {
        let paint = Paint {
            shader,
            anti_alias: true,
            ..Paint::default()
        };
        pm.fill_path(path, &paint, FillRule::Winding, xf, None);
    } else {
        fill_solid(pm, path, xf, rgba(c1, 1.0));
    }
}

fn circle_path(cx: f32, cy: f32, r: f32) -> Option<Path> {
    PathBuilder::from_circle(cx, cy, r)
}

fn ellipse_path(cx: f32, cy: f32, rx: f32, ry: f32) -> Option<Path> {
    const K: f32 = 0.552_284_8;
    let kx = rx * K;
    let ky = ry * K;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - ry);
    pb.cubic_to(cx + kx, cy - ry, cx + rx, cy - ky, cx + rx, cy);
    pb.cubic_to(cx + rx, cy + ky, cx + kx, cy + ry, cx, cy + ry);
    pb.cubic_to(cx - kx, cy + ry, cx - rx, cy + ky, cx - rx, cy);
    pb.cubic_to(cx - rx, cy - ky, cx - kx, cy - ry, cx, cy - ry);
    pb.close();
    pb.finish()
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<Path> {
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let k = r * 0.552_284_8;
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    pb.cubic_to(x + w - r + k, y, x + w, y + r - k, x + w, y + r);
    pb.line_to(x + w, y + h - r);
    pb.cubic_to(x + w, y + h - r + k, x + w - r + k, y + h, x + w - r, y + h);
    pb.line_to(x + r, y + h);
    pb.cubic_to(x + r - k, y + h, x, y + h - r + k, x, y + h - r);
    pb.line_to(x, y + r);
    pb.cubic_to(x, y + r - k, x + r - k, y, x + r, y);
    pb.close();
    pb.finish()
}

fn diamond_path(cx: f32, cy: f32, r: f32) -> Option<Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.line_to(cx + r, cy);
    pb.line_to(cx, cy + r);
    pb.line_to(cx - r, cy);
    pb.close();
    pb.finish()
}

fn draw_four_point_star(pm: &mut Pixmap, xf: Transform, cx: f32, cy: f32, r: f32, color: Color) {
    let ir = r * 0.28;
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy - r);
    pb.cubic_to(cx + ir * 0.5, cy - ir, cx + ir, cy - ir * 0.5, cx + r, cy);
    pb.cubic_to(cx + ir, cy + ir * 0.5, cx + ir * 0.5, cy + ir, cx, cy + r);
    pb.cubic_to(cx - ir * 0.5, cy + ir, cx - ir, cy + ir * 0.5, cx - r, cy);
    pb.cubic_to(cx - ir, cy - ir * 0.5, cx - ir * 0.5, cy - ir, cx, cy - r);
    pb.close();
    if let Some(p) = pb.finish() {
        fill_solid(pm, &p, xf, color);
    }
}

fn draw_bubble(pm: &mut Pixmap, xf: Transform, cx: f32, cy: f32, r: f32, tint: Rgb, alpha: f32) {
    if let Some(body) = circle_path(cx, cy, r) {
        fill_solid(pm, &body, xf, rgba(tint, 0.22 * alpha));
        stroke_solid(pm, &body, xf, rgba((255, 255, 255), 0.85 * alpha), 1.2);
    }
    if let Some(hi) = circle_path(cx - r * 0.34, cy - r * 0.32, (r * 0.24).max(1.0)) {
        fill_solid(pm, &hi, xf, rgba((255, 255, 255), 0.92 * alpha));
    }
}

fn draw_heart(pm: &mut Pixmap, xf: Transform, cx: f32, cy: f32, s: f32, color: Color) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy + s * 0.72);
    pb.cubic_to(cx - s * 1.15, cy + s * 0.05, cx - s * 1.0, cy - s * 0.9, cx, cy - s * 0.25);
    pb.cubic_to(cx + s * 1.0, cy - s * 0.9, cx + s * 1.15, cy + s * 0.05, cx, cy + s * 0.72);
    pb.close();
    if let Some(p) = pb.finish() {
        fill_solid(pm, &p, xf, color);
    }
}

fn draw_mini_bow(
    pm: &mut Pixmap,
    xf: Transform,
    cx: f32,
    cy: f32,
    size: f32,
    fill: Rgb,
    rim: Rgb,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(cx, cy);
    pb.cubic_to(cx - size * 0.8, cy - size * 0.8, cx - size * 1.25, cy + size * 0.6, cx, cy + size * 0.2);
    pb.cubic_to(cx + size * 1.25, cy + size * 0.6, cx + size * 0.8, cy - size * 0.8, cx, cy);
    pb.close();
    if let Some(p) = pb.finish() {
        fill_solid(pm, &p, xf, rgba(fill, 1.0));
        stroke_solid(pm, &p, xf, rgba(rim, 0.88), 0.95);
    }
    if let Some(knot) = circle_path(cx, cy + size * 0.05, size * 0.24) {
        fill_solid(pm, &knot, xf, rgba(rim, 0.95));
    }
}

// =============================================================================
// Unit Tests & Visual Preview Contact Sheet
// =============================================================================

#[cfg(test)]
mod tests {
    use super::*;

    fn rgb_signature(rgba: &[u8]) -> (u64, u64, u64, usize) {
        let mut r_sum = 0u64;
        let mut g_sum = 0u64;
        let mut b_sum = 0u64;
        let mut opaque = 0usize;
        for px in rgba.as_chunks::<4>().0 {
            if px[3] > 0 {
                opaque += 1;
                r_sum += px[0] as u64;
                g_sum += px[1] as u64;
                b_sum += px[2] as u64;
            }
        }
        (r_sum, g_sum, b_sum, opaque)
    }

    #[test]
    fn test_all_six_outfits_and_five_effects_render_non_empty_pixels() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let mut outfit_sigs = Vec::new();

        for outfit in PetOutfit::ALL {
            for (idx, effect) in PetEffect::ALL.iter().copied().enumerate() {
                let mut pet = PetState::new(area);
                pet.outfit = outfit;
                pet.effect = effect;
                pet.tick(0.033, 1.0 + idx as f64 * 0.2, 0.45, false);
                let (w, h, rgba) = pet.render_rgba(1.0);
                assert!(w > 0 && h > 0, "rendered dimensions must be positive");
                assert_eq!(rgba.len(), (w * h * 4) as usize);
                let (r, g, b, opaque) = rgb_signature(&rgba);
                assert!(
                    opaque > 500,
                    "outfit {:?} + effect {:?} rendered too few pixels: {}",
                    outfit,
                    effect,
                    opaque
                );
                if effect == PetEffect::Minimal {
                    outfit_sigs.push((outfit, (r, g, b)));
                }
            }
        }

        for i in 0..outfit_sigs.len() {
            for j in (i + 1)..outfit_sigs.len() {
                assert_ne!(
                    outfit_sigs[i].1, outfit_sigs[j].1,
                    "outfits {:?} and {:?} must have distinct RGB signatures",
                    outfit_sigs[i].0, outfit_sigs[j].0
                );
            }
        }
    }

    #[test]
    fn test_roaming_moves_and_flips_at_edges() {
        let area = Rect::new(0.0, 0.0, 520.0, 400.0);
        let mut pet = PetState::new(area);
        let start_x = pet.x;
        let mut now = 0.0;
        let mut saw_left = false;
        let mut saw_right = false;
        let mut moved = false;

        for _ in 0..400 {
            let prev_x = pet.x;
            now += 0.05;
            pet.tick(0.05, now, 0.0, false);
            assert!(
                pet.x >= area.x - 1e-6 && pet.x + CANVAS_W <= area.x + area.w + 1e-6,
                "pet x={} escaped work area [{}, {}]",
                pet.x,
                area.x,
                area.x + area.w - CANVAS_W
            );
            let dx = pet.x - prev_x;
            let at_left = (pet.x - area.x).abs() < 1e-6;
            let at_right = (pet.x + CANVAS_W - (area.x + area.w)).abs() < 1e-6;
            if at_left {
                assert!(pet.facing_right, "should flip to face right at left edge");
            } else if at_right {
                assert!(!pet.facing_right, "should flip to face left at right edge");
            } else if dx.abs() > 0.01 {
                moved = true;
                if dx > 0.0 {
                    assert!(pet.facing_right, "should face right when moving right");
                    saw_right = true;
                } else {
                    assert!(!pet.facing_right, "should face left when moving left");
                    saw_left = true;
                }
            }
        }

        assert!(moved && (pet.x - start_x).abs() > 0.01 || (saw_left && saw_right));
        assert!(
            saw_left && saw_right,
            "pet should traverse and flip at both edges (saw_left={}, saw_right={})",
            saw_left,
            saw_right
        );
    }

    #[test]
    fn test_jump_and_gravity_return_to_ground() {
        let area = Rect::new(0.0, 0.0, 1280.0, 720.0);
        let mut pet = PetState::new(area);
        let mut now = 0.0;

        // Test pat() jump
        pet.pat(now);
        let mut max_pat_jump = 0.0_f64;
        for _ in 0..120 {
            now += 0.02;
            pet.tick(0.02, now, 0.0, true);
            max_pat_jump = max_pat_jump.max(pet.jump_y);
        }
        assert!(
            max_pat_jump > 5.0,
            "pat() should lift pet into the air, got max_pat_jump={}",
            max_pat_jump
        );
        assert!(
            pet.jump_y.abs() < 1e-6,
            "pet should land cleanly back on ground after pat(), got {}",
            pet.jump_y
        );

        // Test Happy double-jump
        pet.set_mood(PetMood::Happy, now);
        let mut max_happy_jump = 0.0_f64;
        for _ in 0..200 {
            now += 0.02;
            pet.tick(0.02, now, 0.0, true);
            max_happy_jump = max_happy_jump.max(pet.jump_y);
        }
        assert!(
            max_happy_jump > max_pat_jump * 0.8 && max_happy_jump > 10.0,
            "Happy double-jump should reach solid air height, got {}",
            max_happy_jump
        );
        assert!(
            pet.jump_y.abs() < 1e-6,
            "pet should return cleanly to 0.0 after Happy double-jump, got {}",
            pet.jump_y
        );
    }

    #[test]
    fn test_drag_clamps_to_work_area_and_handles_zero_rect() {
        let area = Rect::new(100.0, 50.0, 1000.0, 600.0);
        let mut pet = PetState::new(area);

        pet.drag_to(-5000.0, 99999.0);
        assert!(pet.x.is_finite() && pet.y.is_finite());
        assert!(pet.x >= area.x && pet.x <= area.x + area.w - CANVAS_W);
        assert!(pet.y >= area.y && pet.y <= area.y + area.h - CANVAS_H);

        pet.drag_to(f64::NAN, f64::INFINITY);
        assert!(pet.x.is_finite() && pet.y.is_finite());

        pet.release_drag();
        pet.tick(0.033, 1.0, 0.0, false);
        assert!(pet.x.is_finite() && pet.y.is_finite());

        // Zero-sized work area must never NaN or panic.
        let zero = Rect::new(0.0, 0.0, 0.0, 0.0);
        let mut tiny_pet = PetState::new(zero);
        tiny_pet.drag_to(-5000.0, 99999.0);
        tiny_pet.tick(0.033, 0.5, 0.2, false);
        tiny_pet.release_drag();
        tiny_pet.set_work_area(Rect::new(10.0, 20.0, -50.0, -10.0));
        tiny_pet.tick(0.033, 1.0, 0.0, false);
        assert!(tiny_pet.x.is_finite() && tiny_pet.y.is_finite());
        assert!(tiny_pet.jump_y.is_finite());
    }

    #[test]
    fn test_control_bar_hit_zones() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let mut pet = PetState::new(area);
        pet.tick(0.033, 1.0, 0.0, true); // hovering shows control bar

        for zone in [
            HitZone::StopBtn,
            HitZone::VoiceBtn,
            HitZone::OutfitBtn,
            HitZone::EffectBtn,
            HitZone::QuitBtn,
        ] {
            let rect = pet
                .button_rect(zone)
                .expect("hovered control bar button must have a rect");
            let cx = rect.x + rect.w * 0.5;
            let cy = rect.y + rect.h * 0.5;
            assert_eq!(
                pet.hit_test(cx, cy),
                zone,
                "center of {:?} rect {:?} should hit {:?}",
                zone,
                rect,
                zone
            );
        }

        // Character torso/head center should hit Body
        assert_eq!(pet.hit_test(CANVAS_W * 0.5, 130.0), HitZone::Body);
        // Far outside should hit None
        assert_eq!(pet.hit_test(-10.0, -10.0), HitZone::None);

        // When not hovered and Working, quick-stop badge should still hit StopBtn
        pet.bar_pinned = false;
        pet.hovering = false;
        pet.bar_hide_timer = 0.0;
        pet.set_mood(PetMood::Working, 2.0);
        assert!(pet.quick_stop_visible());
        let quick = pet
            .button_rect(HitZone::StopBtn)
            .expect("working quick-stop badge must exist");
        assert_eq!(
            pet.hit_test(quick.x + quick.w * 0.5, quick.y + quick.h * 0.5),
            HitZone::StopBtn
        );
    }

    #[test]
    fn test_eye_gaze_points_in_facing_direction() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let mut pet = PetState::new(area);

        // Moving left: screen-space gaze must point left (< 0)
        pet.facing_right = false;
        pet.vx = -WALK_SPEED;
        for i in 0..40 {
            pet.tick(0.05, i as f64 * 0.05, 0.0, false);
        }
        assert!(!pet.facing_right);
        let flip_left = if pet.facing_right { -1.0_f32 } else { 1.0_f32 };
        let screen_gaze_left = pet.local_gaze_offset_x() * flip_left;
        assert!(
            screen_gaze_left < -0.2,
            "facing left should shift pupils leftward in screen space, got {}",
            screen_gaze_left
        );
        assert!(
            pet.local_gaze_offset_x() < -0.2,
            "local gaze should point forward (-x) in character-local coords"
        );

        // Moving right: screen-space gaze must point right (> 0), NOT double-negated left!
        pet.x = 200.0;
        pet.facing_right = true;
        pet.vx = WALK_SPEED;
        for i in 40..80 {
            pet.tick(0.05, i as f64 * 0.05, 0.0, false);
        }
        assert!(pet.facing_right);
        let flip_right = if pet.facing_right { -1.0_f32 } else { 1.0_f32 };
        let screen_gaze_right = pet.local_gaze_offset_x() * flip_right;
        assert!(
            screen_gaze_right > 0.2,
            "facing right should shift pupils rightward in screen space, got {}",
            screen_gaze_right
        );
        assert!(
            pet.local_gaze_offset_x() < -0.2,
            "local gaze should still point forward (-x) before flip_x mirror"
        );

        // Hovering: gaze centers smoothly toward 0
        for i in 80..120 {
            pet.tick(0.05, i as f64 * 0.05, 0.0, true);
        }
        assert!(
            pet.local_gaze_offset_x().abs() < 0.02,
            "hovering should center eye gaze, got {}",
            pet.local_gaze_offset_x()
        );
    }

    #[test]
    fn test_recommended_fps_throttles_when_resting() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let mut pet = PetState::new(area);
        pet.set_effect(PetEffect::Minimal);

        // Walking along bottom edge => 30fps
        pet.tick(0.033, 0.1, 0.0, false);
        assert_eq!(pet.action, PetAction::Walk);
        assert_eq!(pet.recommended_fps(), 30);

        // Working / running => 30fps
        pet.set_mood(PetMood::Working, 0.2);
        pet.tick(0.033, 0.25, 0.0, false);
        assert_eq!(pet.action, PetAction::Run);
        assert_eq!(pet.recommended_fps(), 30);

        // Stopped with roam_enabled still true (stale non-zero vx) => must throttle to 10fps
        pet.set_mood(PetMood::Stopped, 0.3);
        pet.tick(0.033, 0.35, 0.0, false);
        assert_eq!(pet.action, PetAction::Idle);
        assert_eq!(
            pet.recommended_fps(),
            10,
            "Stopped pet should throttle to 10fps even with roam_enabled=true"
        );

        // Asking while stationary => 10fps
        pet.set_mood(PetMood::Asking, 0.4);
        pet.tick(0.033, 0.45, 0.0, false);
        assert_eq!(pet.action, PetAction::Idle);
        assert_eq!(
            pet.recommended_fps(),
            10,
            "Asking pet should throttle to 10fps when not moving"
        );

        // Pat jump while Stopped => 30fps mid-air, then 10fps after landing & particles fade
        pet.set_mood(PetMood::Stopped, 0.5);
        pet.pat(0.5);
        pet.tick(0.033, 0.55, 0.0, false);
        assert_eq!(pet.recommended_fps(), 30, "jumping pet must run at 30fps");
        for i in 1..100 {
            pet.tick(0.05, 0.55 + i as f64 * 0.05, 0.0, false);
        }
        assert_eq!(
            pet.recommended_fps(),
            10,
            "settled pet after pat jump should drop back to 10fps"
        );

        // Idle with roaming disabled => 10fps
        pet.set_mood(PetMood::Idle, 6.0);
        pet.set_roam(false);
        pet.tick(0.033, 6.05, 0.0, false);
        assert_eq!(pet.action, PetAction::Idle);
        assert_eq!(pet.recommended_fps(), 10);

        // Idle with roam enabled in narrow work area that cannot roam => 10fps
        pet.set_roam(true);
        pet.set_work_area(Rect::new(0.0, 0.0, CANVAS_W, CANVAS_H));
        pet.tick(0.033, 6.1, 0.0, false);
        assert_eq!(pet.action, PetAction::Idle);
        assert_eq!(pet.recommended_fps(), 10);
    }

    #[test]
    #[ignore = "Visual verification helper: writes 3x2 contact sheet PNG (set FINNY_PREVIEW_OUT or defaults to temp dir)"]
    fn export_outfit_previews() {
        let area = Rect::new(0.0, 0.0, 1920.0, 1040.0);
        let scale = 2.0;
        let cell_w = (CANVAS_W * scale).round() as usize;
        let cell_h = (CANVAS_H * scale).round() as usize;
        let pad = 24usize;
        let cols = 3usize;
        let rows = 2usize;
        let sheet_w = cols * cell_w + (cols + 1) * pad;
        let sheet_h = rows * cell_h + (rows + 1) * pad;

        // Soft twilight backdrop so both light lace & dark gothic dresses pop crisply
        let mut sheet = vec![0u8; sheet_w * sheet_h * 4];
        for y in 0..sheet_h {
            let t = y as f32 / sheet_h as f32;
            let bg_r = (32.0 + t * 18.0) as u8;
            let bg_g = (34.0 + t * 16.0) as u8;
            let bg_b = (56.0 + t * 24.0) as u8;
            for x in 0..sheet_w {
                let o = (y * sheet_w + x) * 4;
                sheet[o] = bg_r;
                sheet[o + 1] = bg_g;
                sheet[o + 2] = bg_b;
                sheet[o + 3] = 255;
            }
        }

        let scenarios: [(PetOutfit, PetEffect, usize); 6] = [
            (PetOutfit::Ocean, PetEffect::Aura, 0),    // Classic Ocean + Aura + hovered control bar
            (PetOutfit::Sakura, PetEffect::Sparkle, 1), // Sakura + Sparkle + Happy double jump + hearts
            (PetOutfit::Mint, PetEffect::Sparkle, 2),  // Mint + Speaking + speech bubble
            (PetOutfit::Lavender, PetEffect::Cyber, 3), // Lavender + Cyber + Working + red quick-stop badge
            (PetOutfit::Honey, PetEffect::Flame, 4),   // Honey + Flame + brisk running right
            (PetOutfit::Noir, PetEffect::Minimal, 5),  // Noir + Minimal + pat jump + hovered bar
        ];

        for (idx, (outfit, effect, mode)) in scenarios.into_iter().enumerate() {
            let mut pet = PetState::new(area);
            pet.set_outfit(outfit);
            pet.set_effect(effect);

            match mode {
                0 => {
                    pet.tick(0.033, 1.2, 0.55, true);
                    pet.tick(0.033, 1.23, 0.55, true);
                }
                1 => {
                    pet.set_mood(PetMood::Happy, 0.0);
                    for i in 0..10 {
                        pet.tick(0.03, i as f64 * 0.03, 0.3, false);
                    }
                }
                2 => {
                    pet.set_mood(PetMood::Speaking, 0.0);
                    pet.set_bubble("好哒，已经在帮你处理啦！", 5.0);
                    for i in 0..12 {
                        pet.tick(0.03, i as f64 * 0.03, 0.65, false);
                    }
                }
                3 => {
                    pet.set_mood(PetMood::Working, 0.0);
                    pet.hovering = false;
                    pet.bar_hide_timer = 0.0;
                    for i in 0..15 {
                        pet.tick(0.03, i as f64 * 0.03, 0.25, false);
                    }
                }
                4 => {
                    pet.facing_right = true;
                    pet.vx = RUN_SPEED;
                    pet.set_mood(PetMood::Working, 0.0);
                    for i in 0..14 {
                        pet.tick(0.03, i as f64 * 0.03, 0.4, false);
                    }
                }
                _ => {
                    pet.pat(0.0);
                    for i in 0..6 {
                        pet.tick(0.03, i as f64 * 0.03, 0.0, true);
                    }
                }
            }

            let (w, h, rgba) = pet.render_rgba(scale);
            let col = idx % cols;
            let row = idx / cols;
            let ox = pad + col * (cell_w + pad);
            let oy = pad + row * (cell_h + pad);

            // Subtle card plate behind each cell
            for y in 0..h as usize {
                for x in 0..w as usize {
                    let dst_o = ((oy + y) * sheet_w + (ox + x)) * 4;
                    let src_o = (y * w as usize + x) * 4;
                    let sa = rgba[src_o + 3] as f32 / 255.0;
                    // Premultiplied alpha composite over sheet
                    let inv = 1.0 - sa;
                    let sr = rgba[src_o] as f32;
                    let sg = rgba[src_o + 1] as f32;
                    let sb = rgba[src_o + 2] as f32;
                    let card_r = (sheet[dst_o] as f32 + 12.0).min(255.0);
                    let card_g = (sheet[dst_o + 1] as f32 + 12.0).min(255.0);
                    let card_b = (sheet[dst_o + 2] as f32 + 18.0).min(255.0);
                    sheet[dst_o] = (sr + card_r * inv).round().clamp(0.0, 255.0) as u8;
                    sheet[dst_o + 1] = (sg + card_g * inv).round().clamp(0.0, 255.0) as u8;
                    sheet[dst_o + 2] = (sb + card_b * inv).round().clamp(0.0, 255.0) as u8;
                    sheet[dst_o + 3] = 255;
                }
            }
        }

        let out_path = std::env::var_os("FINNY_PREVIEW_OUT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("finny_pet_outfits_preview.png"));
        if let Some(parent) = out_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).expect("create preview dir");
            }
        }
        let file = std::fs::File::create(&out_path).expect("create preview PNG");
        let w = std::io::BufWriter::new(file);
        let mut encoder = png::Encoder::new(w, sheet_w as u32, sheet_h as u32);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().expect("write PNG header");
        writer.write_image_data(&sheet).expect("write PNG data");
    }
}
