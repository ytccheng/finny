//! Finny native Windows layered desktop pet window (`WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE`).
//!
//! Renders the `crate::pet::PetState` vector whale-maid via `tiny-skia` into a 32-bit premultiplied BGRA DIB,
//! composites crisp UTF-16 CJK speech bubble text with Win32 GDI coverage (`paint::Gdi`), presents atomically with
//! `UpdateLayeredWindow(..., ULW_ALPHA)`, excludes itself from screenshots (`WDA_EXCLUDEFROMCAPTURE`), lets
//! automated clicks pass through (`stand_aside` / `hand_back`), and provides hover controls & native Win32 popup
//! menus for voices, outfits, effects, roaming, chat panel, stop, and quit.

use super::paint::{put, Gdi};
use super::panel;
use super::screen::{scale, Dib};
use super::ui;
use crate::agent::Agent;
use crate::chat::Letters;
use crate::mark::Shape;
use crate::pet::{HitZone, PetEffect, PetMood, PetOutfit, PetState, Rect, CANVAS_H, CANVAS_W};
use crate::settings::{normalize_voice, DEFAULT_VOICE, VOICE_PRESETS};
use crate::wire::{monotonic, Json};
use serde_json::{json, Value};
use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use windows::core::{w, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetCapture, ReleaseCapture, SetCapture, TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MOUSELEAVE: u32 = 0x02A3; // WinUser.h
const WM_PET_SHOW: u32 = WM_APP + 30;
const WM_PET_WAKE: u32 = WM_APP + 31;

const ANIM_TIMER: usize = 1;
const QUIT_TIMER: usize = 2;
const QUIT_FLUSH_MS: u32 = 250;
const DRAG_THRESHOLD_SQ: i32 = 16; // > 4px movement switches click -> drag

/// Initial configuration passed when creating the pet window.
#[derive(Clone, Debug)]
pub struct PetInit {
    pub outfit: String,
    pub effect: String,
    pub roam: bool,
    pub pos: Option<[f64; 2]>,
    pub voice: String,
    pub muted: bool,
}

struct Runtime {
    pet: PetState,
    base_mood: PetMood,
    voice: String,
    muted: bool,
    recording: bool,
    hovering: bool,
    tracking_leave: bool,
    pressed_zone: HitZone,
    press_screen: (i32, i32),
    drag_offset: (f64, f64),
    dragging: bool,
    last_tick: f64,
    timer_fps: u32,
    pending_panel: Option<bool>,
    pending_settings_sync: bool,
}

struct Host {
    agent: OnceLock<Arc<Agent>>,
    rt: Mutex<Option<Runtime>>,
    hwnd: AtomicIsize,
    aside: AtomicBool,
    resting: AtomicBool,
    voice_level: AtomicU64,
}

fn host() -> &'static Host {
    static H: OnceLock<Host> = OnceLock::new();
    H.get_or_init(|| Host {
        agent: OnceLock::new(),
        rt: Mutex::new(None),
        hwnd: AtomicIsize::new(0),
        aside: AtomicBool::new(false),
        resting: AtomicBool::new(false),
        voice_level: AtomicU64::new(0.0_f64.to_bits()),
    })
}

fn hwnd() -> Option<HWND> {
    let h = host().hwnd.load(Ordering::Relaxed);
    (h != 0).then_some(HWND(h as *mut _))
}

fn post_msg(msg: u32) {
    if let Some(h) = hwnd() {
        unsafe {
            let _ = PostMessageW(Some(h), msg, WPARAM(0), LPARAM(0));
        }
    }
}

fn post_inbox(event: Value) {
    if let Some(agent) = host().agent.get() {
        if let Value::Object(map) = event {
            agent.inbox.post(map);
        }
    }
}

/// Primary monitor work area converted to logical DIPs.
fn work_area_logical() -> Rect {
    let s = scale().max(0.5);
    unsafe {
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut info = MONITORINFO {
            cbSize: std::mem::size_of::<MONITORINFO>() as u32,
            ..Default::default()
        };
        if GetMonitorInfoW(mon, &mut info).as_bool() {
            let r = info.rcWork;
            return Rect::new(
                r.left as f64 / s,
                r.top as f64 / s,
                ((r.right - r.left) as f64 / s).max(CANVAS_W),
                ((r.bottom - r.top) as f64 / s).max(CANVAS_H),
            );
        }
    }
    let (w, h) = super::screen::logical();
    Rect::new(0.0, 0.0, w.max(CANVAS_W), h.max(CANVAS_H))
}

fn set_transparent(on: bool) {
    let Some(h) = hwnd() else { return };
    if host().aside.swap(on, Ordering::Relaxed) == on {
        return;
    }
    unsafe {
        let ex = GetWindowLongPtrW(h, GWL_EXSTYLE);
        let t = WS_EX_TRANSPARENT.0 as isize;
        SetWindowLongPtrW(h, GWL_EXSTYLE, if on { ex | t } else { ex & !t });
    }
}

/// Automated desktop actions pass straight through the pet window. Safe from any thread.
pub fn stand_aside() {
    set_transparent(true);
}

/// Restores mouse interaction on the pet when the user's pointer enters it.
pub fn hand_back() {
    set_transparent(false);
}

/// Whether the pet window is currently visible.
pub fn shown() -> bool {
    hwnd().is_some_and(|h| unsafe { IsWindowVisible(h).as_bool() })
}

/// Show or hide the pet window on the agent's UI thread.
pub fn show(on: bool) {
    let Some(h) = hwnd() else { return };
    unsafe {
        if on {
            if let Ok(mut guard) = host().rt.lock() {
                if let Some(rt) = guard.as_mut() {
                    rt.timer_fps = 0;
                    rt.last_tick = monotonic();
                }
            }
            render(h);
            let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
            sync_timer(h);
        } else {
            let _ = KillTimer(Some(h), ANIM_TIMER);
            host().resting.store(false, Ordering::Release);
            if let Ok(mut guard) = host().rt.lock() {
                if let Some(rt) = guard.as_mut() {
                    rt.timer_fps = 0;
                }
            }
            let _ = ShowWindow(h, SW_HIDE);
        }
    }
}

/// Whether screen pixel `(x, y)` hits the visible pet character, its hover control bar, or an active drag.
/// Called from the low-level mouse hook (`WH_MOUSE_LL`), so it uses `try_lock` to never block.
pub fn contains(x: i32, y: i32) -> bool {
    let Some(h) = hwnd() else { return false };
    if !unsafe { IsWindowVisible(h).as_bool() } {
        return false;
    }
    let mut r = RECT::default();
    if unsafe { GetWindowRect(h, &mut r) }.is_err() {
        return false;
    }
    if let Ok(guard) = host().rt.try_lock() {
        if let Some(rt) = guard.as_ref() {
            if rt.dragging {
                return true;
            }
            if !(r.left..r.right).contains(&x) || !(r.top..r.bottom).contains(&y) {
                return false;
            }
            let s = scale().max(0.5);
            let lx = (x - r.left) as f64 / s;
            let ly = (y - r.top) as f64 / s;
            if rt.pet.hit_test(lx, ly) != HitZone::None {
                return true;
            }
            // Keep the narrow bridge between body and hover control bar interactive while visible.
            if rt.pet.control_bar_visible()
                && (20.0..=180.0).contains(&lx)
                && (184.0..=222.0).contains(&ly)
            {
                return true;
            }
            return false;
        }
    }
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

/// Live microphone loudness update (0.0..=1.0) from the audio stream thread.
pub fn on_voice(level: f64) {
    let clamped = if level.is_finite() { level.clamp(0.0, 1.0) } else { 0.0 };
    host().voice_level.store(clamped.to_bits(), Ordering::Relaxed);
    if clamped > 0.04
        && host()
            .resting
            .compare_exchange(true, false, Ordering::AcqRel, Ordering::Relaxed)
            .is_ok()
    {
        post_msg(WM_PET_WAKE);
    }
}

fn parse_mood(s: &str) -> Option<PetMood> {
    match s.trim().to_ascii_lowercase().as_str() {
        "idle" => Some(PetMood::Idle),
        "listening" => Some(PetMood::Listening),
        "working" => Some(PetMood::Working),
        "speaking" => Some(PetMood::Speaking),
        "asking" => Some(PetMood::Asking),
        "happy" => Some(PetMood::Happy),
        "stopped" => Some(PetMood::Stopped),
        _ => None,
    }
}

/// Applies `/show` pet companion fields (`pet_state`, `pet_speaking`, `pet_text`, `pet_voice`,
/// `pet_outfit`, `pet_effect`, `pet_roam`, `pet_mute`, `pet_panel`). Safe from any thread.
pub fn apply_show(what: &Json) {
    let now = monotonic();
    let mut changed = false;
    if let Ok(mut guard) = host().rt.lock() {
        if let Some(rt) = guard.as_mut() {
            if let Some(state_str) = what.get("pet_state").and_then(Value::as_str) {
                if let Some(mood) = parse_mood(state_str) {
                    if mood != PetMood::Speaking {
                        rt.base_mood = mood;
                    }
                    if !rt.pet.speaking
                        || matches!(mood, PetMood::Stopped | PetMood::Happy | PetMood::Speaking)
                    {
                        rt.pet.set_mood(mood, now);
                    }
                    changed = true;
                }
            }
            let pet_speaking = what.get("pet_speaking").and_then(Value::as_bool);
            if let Some(speaking) = pet_speaking {
                if speaking {
                    rt.pet.set_mood(PetMood::Speaking, now);
                } else {
                    rt.pet.speaking = false;
                    if rt.pet.mood == PetMood::Speaking {
                        rt.pet.set_mood(rt.base_mood, now);
                    }
                }
                changed = true;
            }
            if let Some(text) = what.get("pet_text").and_then(Value::as_str) {
                if !text.trim().is_empty() {
                    rt.pet.set_bubble(text, 4.5);
                    changed = true;
                } else if pet_speaking != Some(false) {
                    rt.pet.set_bubble("", 0.0);
                    changed = true;
                }
            }
            if let Some(voice_str) = what.get("pet_voice").and_then(Value::as_str) {
                if let Some(norm) = normalize_voice(voice_str) {
                    if rt.voice != norm {
                        rt.voice = norm.to_string();
                        rt.pending_settings_sync = true;
                    }
                    changed = true;
                }
            }
            if let Some(outfit_str) = what.get("pet_outfit").and_then(Value::as_str) {
                if let Some(outfit) = PetOutfit::from_id(outfit_str) {
                    if rt.pet.outfit != outfit {
                        rt.pet.set_outfit(outfit);
                        rt.pending_settings_sync = true;
                    }
                    changed = true;
                }
            }
            if let Some(effect_str) = what.get("pet_effect").and_then(Value::as_str) {
                if let Some(effect) = PetEffect::from_id(effect_str) {
                    if rt.pet.effect != effect {
                        rt.pet.set_effect(effect);
                        rt.pending_settings_sync = true;
                    }
                    changed = true;
                }
            }
            if let Some(roam) = what.get("pet_roam").and_then(Value::as_bool) {
                if rt.pet.roam_enabled != roam {
                    rt.pet.set_roam(roam);
                    rt.pending_settings_sync = true;
                }
                changed = true;
            }
            if let Some(muted) = what.get("pet_mute").and_then(Value::as_bool) {
                if rt.muted != muted {
                    rt.muted = muted;
                    rt.pending_settings_sync = true;
                }
                changed = true;
            }
            if let Some(panel_on) = what.get("pet_panel").and_then(Value::as_bool) {
                rt.pending_panel = Some(panel_on);
                changed = true;
            }
            if let Some(rec) = what.get("pet_recording").and_then(Value::as_bool) {
                rt.recording = rec;
                changed = true;
            }
        }
    }
    if changed {
        post_msg(WM_PET_SHOW);
    }
}

/// Creates and shows the native layered desktop pet window on the agent's UI thread.
pub fn create(agent: Arc<Agent>, initial: PetInit) {
    let _ = host().agent.set(agent);
    let area = work_area_logical();
    let mut pet = PetState::new(area);
    pet.set_outfit(PetOutfit::from_id(&initial.outfit).unwrap_or(PetOutfit::Ocean));
    pet.set_effect(PetEffect::from_id(&initial.effect).unwrap_or(PetEffect::Aura));
    pet.set_roam(initial.roam);
    if let Some([px, py]) = initial.pos {
        if px.is_finite() && py.is_finite() {
            if !initial.roam {
                pet.drag_to(px, py);
                pet.release_drag();
            } else {
                pet.x = px;
                pet.set_work_area(area);
            }
        }
    }
    let voice = normalize_voice(&initial.voice).unwrap_or(DEFAULT_VOICE).to_string();
    let init_fps = pet.recommended_fps().max(1);
    let init_x = (pet.x * scale()).round() as i32;
    let init_y = (pet.y * scale()).round() as i32;
    let init_w = (CANVAS_W * scale()).round().max(1.0) as i32;
    let init_h = (CANVAS_H * scale()).round().max(1.0) as i32;

    *host().rt.lock().unwrap() = Some(Runtime {
        pet,
        base_mood: PetMood::Idle,
        voice,
        muted: initial.muted,
        recording: false,
        hovering: false,
        tracking_leave: false,
        pressed_zone: HitZone::None,
        press_screen: (0, 0),
        drag_offset: (0.0, 0.0),
        dragging: false,
        last_tick: monotonic(),
        timer_fps: init_fps,
        pending_panel: None,
        pending_settings_sync: false,
    });

    unsafe {
        let instance: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(proc_),
            hInstance: instance,
            lpszClassName: w!("FinnyPet"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(h) = CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            w!("FinnyPet"),
            w!("Finny"),
            WS_POPUP,
            init_x,
            init_y,
            init_w,
            init_h,
            None,
            None,
            Some(instance),
            None,
        ) else {
            crate::place::log("finny pet window could not be created");
            return;
        };
        if let Err(e) = SetWindowDisplayAffinity(h, WDA_EXCLUDEFROMCAPTURE) {
            crate::place::log(&format!("finny pet may show in captures: {e}"));
        }
        let _ = SetPropW(h, w!("NonRudeHWND"), Some(HANDLE(std::ptr::without_provenance_mut(1))));
        host().hwnd.store(h.0 as isize, Ordering::Relaxed);
        render(h);
        let _ = ShowWindow(h, SW_SHOWNOACTIVATE);
        host().resting.store(init_fps < 30, Ordering::Release);
        SetTimer(Some(h), ANIM_TIMER, (1000 / init_fps).max(16), None);
    }
}

// ------------------------------------------------------------------ rendering & CJK speech bubble

struct BubbleCache {
    text: String,
    bw: i32,
    bh: i32,
    font_px: i32,
    shape: Option<Shape>,
}

thread_local! {
    static PET_DIB: RefCell<Option<Dib>> = const { RefCell::new(None) };
    static BUBBLE_CACHE: RefCell<Option<BubbleCache>> = const { RefCell::new(None) };
}

/// Rasterizes UTF-16 CJK bubble text into a coverage `Shape` that fits within `(bw, bh)`, truncating with `…` if needed.
fn fit_bubble_text(text: &str, font_px: i32, bw: i32, bh: i32) -> Option<Shape> {
    if text.is_empty() || bw <= 0 || bh <= 0 {
        return None;
    }
    BUBBLE_CACHE.with(|cache| {
        let mut cache = cache.borrow_mut();
        if let Some(c) = cache.as_ref() {
            if c.text == text && c.bw == bw && c.bh == bh && c.font_px == font_px {
                return c.shape.clone();
            }
        }
        let gdi = Gdi;
        let shape = match gdi.wrapped(text, font_px, bw, false) {
            Some(s) if s.h <= bh => Some(s),
            _ => {
                // Binary search longest prefix + "…" that fits within bubble height.
                let chars: Vec<char> = text.chars().collect();
                let mut lo = 1usize;
                let mut hi = chars.len();
                let mut best: Option<Shape> = None;
                while lo <= hi {
                    let mid = (lo + hi) / 2;
                    let candidate: String = chars[..mid].iter().collect::<String>() + "…";
                    match gdi.wrapped(&candidate, font_px, bw, false) {
                        Some(s) if s.h <= bh => {
                            best = Some(s);
                            lo = mid + 1;
                        }
                        _ => {
                            if mid == 0 {
                                break;
                            }
                            hi = mid - 1;
                        }
                    }
                }
                best.or_else(|| gdi.wrapped("…", font_px, bw, false))
            }
        };
        *cache = Some(BubbleCache {
            text: text.to_string(),
            bw,
            bh,
            font_px,
            shape: shape.clone(),
        });
        shape
    })
}

/// Composites a GDI coverage `Shape` onto premultiplied BGRA pixels with `alpha` scaling and strict clipping.
#[allow(clippy::too_many_arguments)]
fn blend_shape_clipped(
    canvas: &mut [u8],
    cw: i32,
    ch: i32,
    shape: &Shape,
    x: i32,
    y: i32,
    clip: (i32, i32, i32, i32),
    color: (u8, u8, u8),
    alpha: f64,
) {
    let (cx0, cy0, cx1, cy1) = (clip.0.max(0), clip.1.max(0), clip.2.min(cw), clip.3.min(ch));
    let alpha = alpha.clamp(0.0, 1.0);
    if alpha <= 0.0 || cx0 >= cx1 || cy0 >= cy1 {
        return;
    }
    for j in 0..shape.h {
        let py = y + j;
        if py < cy0 || py >= cy1 {
            continue;
        }
        for i in 0..shape.w {
            let px = x + i;
            if px < cx0 || px >= cx1 {
                continue;
            }
            let c = shape.cover[(j * shape.w + i) as usize] as f64 / 255.0;
            let a = c * alpha;
            if a <= 0.0 {
                continue;
            }
            let o = ((py * cw + px) * 4) as usize;
            let under = &mut canvas[o..o + 4];
            let inv = 1.0 - a;
            under[0] = (color.2 as f64 * a + under[0] as f64 * inv).round().clamp(0.0, 255.0) as u8;
            under[1] = (color.1 as f64 * a + under[1] as f64 * inv).round().clamp(0.0, 255.0) as u8;
            under[2] = (color.0 as f64 * a + under[2] as f64 * inv).round().clamp(0.0, 255.0) as u8;
            under[3] = (255.0 * a + under[3] as f64 * inv).round().clamp(0.0, 255.0) as u8;
        }
    }
}

fn render(h: HWND) {
    let s = scale().max(0.5);
    let snapshot = {
        let guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_ref() else { return };
        let (pw, ph, bgra) = rt.pet.render_bgra(s);
        let pos_x = (rt.pet.x * s).round() as i32;
        let pos_y = (rt.pet.y * s).round() as i32;
        let bubble = rt
            .pet
            .bubble_rect()
            .map(|rect| (rect, rt.pet.bubble_text.clone(), rt.pet.bubble_alpha));
        (pw as i32, ph as i32, bgra, pos_x, pos_y, bubble)
    };
    let (pw, ph, mut bgra, pos_x, pos_y, bubble) = snapshot;

    if let Some((rect, text, alpha)) = bubble {
        if !text.is_empty() && alpha > 0.02 {
            let pad_x = (8.0 * s).round() as i32;
            let pad_y = (4.0 * s).round() as i32;
            let bx = (rect.x * s).round() as i32 + pad_x;
            let by = (rect.y * s).round() as i32 + pad_y;
            let bw = ((rect.w * s).round() as i32 - pad_x * 2).max(1);
            let bh = ((rect.h * s).round() as i32 - pad_y * 2).max(1);
            let font_px = (12.0 * s).round().max(10.0) as i32;
            if let Some(shape) = fit_bubble_text(&text, font_px, bw, bh) {
                let tx = bx + ((bw - shape.w) / 2).max(0);
                let ty = by + ((bh - shape.h) / 2).max(0);
                blend_shape_clipped(
                    &mut bgra,
                    pw,
                    ph,
                    &shape,
                    tx,
                    ty,
                    (bx, by, bx + bw, by + bh),
                    (28, 34, 52),
                    alpha,
                );
            }
        }
    }

    PET_DIB.with(|slot| {
        let mut slot = slot.borrow_mut();
        if slot.as_ref().is_none_or(|d| d.w != pw || d.h != ph) {
            *slot = None;
            *slot = Dib::new(pw, ph).ok();
        }
        let Some(dib) = slot.as_ref() else { return };
        let dst = dib.pixels();
        if dst.len() == bgra.len() {
            dst.copy_from_slice(&bgra);
            put(h, dib, (pos_x, pos_y));
        }
    });
}

fn sync_timer(h: HWND) {
    sync_timer_min(h, 1);
}

fn sync_timer_min(h: HWND, min_fps: u32) {
    if !unsafe { IsWindowVisible(h).as_bool() } {
        host().resting.store(false, Ordering::Release);
        return;
    }
    let (update, is_resting) = {
        let mut guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_mut() else { return };
        let target = rt.pet.recommended_fps().max(min_fps).max(1);
        let upd = if target != rt.timer_fps {
            rt.timer_fps = target;
            Some((1000 / target).max(16))
        } else {
            None
        };
        (upd, rt.timer_fps < 30)
    };
    host().resting.store(is_resting, Ordering::Release);
    if let Some(ms) = update {
        unsafe {
            SetTimer(Some(h), ANIM_TIMER, ms, None);
        }
    }
}

fn flush_pending_ui_actions() {
    let (panel_toggle, settings_sync) = {
        let mut guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_mut() else { return };
        let p = rt.pending_panel.take();
        let sync = if rt.pending_settings_sync {
            rt.pending_settings_sync = false;
            Some((
                rt.voice.clone(),
                rt.pet.outfit.id().to_string(),
                rt.pet.effect.id().to_string(),
                rt.pet.roam_enabled,
                rt.muted,
            ))
        } else {
            None
        };
        (p, sync)
    };
    if let Some(on) = panel_toggle {
        ui::set_panel(on);
    }
    if let Some((voice, outfit, effect, roam, muted)) = settings_sync {
        ui::update_settings(|s| {
            s.voice = voice;
            s.pet_outfit = outfit;
            s.pet_effect = effect;
            s.pet_roam = roam;
            s.muted = muted;
        });
    }
}

fn tick_frame(h: HWND) {
    tick_frame_with_min_fps(h, 1);
}

fn tick_frame_with_min_fps(h: HWND, min_fps: u32) {
    let now = monotonic();
    let live_loud = f64::from_bits(host().voice_level.load(Ordering::Relaxed));
    let agent_loud = host().agent.get().map_or(0.0, |a| a.loudness.now());
    let loudness = live_loud.max(agent_loud);
    // Decay the voice peak snapshot so it settles once audio goes quiet.
    if live_loud > agent_loud {
        host().voice_level.store(agent_loud.to_bits(), Ordering::Relaxed);
    }
    {
        let mut guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_mut() else { return };
        let dt = (now - rt.last_tick).clamp(0.0, 0.1);
        rt.last_tick = now;
        let hov = rt.hovering;
        rt.pet.tick(dt, now, loudness, hov);
    }
    render(h);
    sync_timer_min(h, min_fps);
}

// ------------------------------------------------------------------ native Win32 popup menus

/// RAII wrapper ensuring every `CreatePopupMenu` handle is destroyed with `DestroyMenu`.
struct PopupMenu(HMENU);

impl PopupMenu {
    fn new() -> Option<Self> {
        unsafe { CreatePopupMenu().ok().map(Self) }
    }

    fn append(&self, flags: MENU_ITEM_FLAGS, id: usize, text: &str) -> bool {
        unsafe { AppendMenuW(self.0, flags, id, &HSTRING::from(text)).is_ok() }
    }

    fn append_separator(&self) {
        unsafe {
            let _ = AppendMenuW(self.0, MF_SEPARATOR, 0, None);
        }
    }

    fn track(&self, hwnd: HWND) -> usize {
        unsafe {
            let mut p = POINT::default();
            let _ = GetCursorPos(&mut p);
            let _ = SetForegroundWindow(hwnd);
            let id = TrackPopupMenu(
                self.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON,
                p.x,
                p.y,
                None,
                hwnd,
                None,
            )
            .0 as usize;
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            id
        }
    }
}

impl Drop for PopupMenu {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyMenu(self.0);
        }
    }
}

fn pin_bar(pinned: bool) {
    if let Ok(mut guard) = host().rt.lock() {
        if let Some(rt) = guard.as_mut() {
            rt.pet.bar_pinned = pinned;
        }
    }
}

fn open_voice_menu(h: HWND) {
    let (current_voice, muted) = {
        let guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_ref() else { return };
        (rt.voice.clone(), rt.muted)
    };
    let Some(menu) = PopupMenu::new() else { return };
    menu.append(MF_STRING | MF_GRAYED, 0, "语音音色");
    menu.append_separator();
    for (idx, (id, label)) in VOICE_PRESETS.iter().enumerate() {
        let flags = MF_STRING | if current_voice == *id { MF_CHECKED } else { MF_UNCHECKED };
        menu.append(flags, 100 + idx, label);
    }
    menu.append_separator();
    let mute_label = if muted { "开启语音" } else { "静音" };
    menu.append(MF_STRING | if muted { MF_CHECKED } else { MF_UNCHECKED }, 200, mute_label);

    pin_bar(true);
    let picked = menu.track(h);
    pin_bar(false);

    if (100..100 + VOICE_PRESETS.len()).contains(&picked) {
        let (id, label) = VOICE_PRESETS[picked - 100];
        if let Ok(mut guard) = host().rt.lock() {
            if let Some(rt) = guard.as_mut() {
                rt.voice = id.to_string();
                rt.pet.set_bubble(format!("音色：{label}"), 2.5);
            }
        }
        ui::update_settings(|s| s.voice = id.to_string());
        post_inbox(json!({"kind": "pet_voice", "value": id}));
        render(h);
        sync_timer(h);
    } else if picked == 200 {
        let next_muted = !muted;
        if let Ok(mut guard) = host().rt.lock() {
            if let Some(rt) = guard.as_mut() {
                rt.muted = next_muted;
                rt.pet.set_bubble(if next_muted { "已静音" } else { "语音已开启" }, 2.5);
            }
        }
        ui::update_settings(|s| s.muted = next_muted);
        post_inbox(json!({"kind": "pet_mute", "value": next_muted}));
        render(h);
        sync_timer(h);
    }
}

fn open_outfit_menu(h: HWND) {
    let current = {
        let guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_ref() else { return };
        rt.pet.outfit
    };
    let Some(menu) = PopupMenu::new() else { return };
    menu.append(MF_STRING | MF_GRAYED, 0, "装扮换色");
    menu.append_separator();
    for (idx, outfit) in PetOutfit::ALL.iter().enumerate() {
        let flags = MF_STRING | if *outfit == current { MF_CHECKED } else { MF_UNCHECKED };
        menu.append(flags, 300 + idx, outfit.label());
    }

    pin_bar(true);
    let picked = menu.track(h);
    pin_bar(false);

    if (300..300 + PetOutfit::ALL.len()).contains(&picked) {
        let outfit = PetOutfit::ALL[picked - 300];
        if let Ok(mut guard) = host().rt.lock() {
            if let Some(rt) = guard.as_mut() {
                rt.pet.set_outfit(outfit);
                rt.pet.set_bubble(format!("装扮：{}", outfit.label()), 2.5);
            }
        }
        ui::update_settings(|s| s.pet_outfit = outfit.id().to_string());
        post_inbox(json!({"kind": "pet_outfit", "value": outfit.id()}));
        render(h);
        sync_timer(h);
    }
}

fn open_effect_menu(h: HWND) {
    let (current, roam, recording) = {
        let guard = host().rt.lock().unwrap();
        let Some(rt) = guard.as_ref() else { return };
        (rt.pet.effect, rt.pet.roam_enabled, rt.recording)
    };
    let panel_on = panel::shown();
    let Some(menu) = PopupMenu::new() else { return };
    menu.append(MF_STRING | MF_GRAYED, 0, "快捷工具");
    menu.append(MF_STRING, 502, "一键截图（存桌面 + 剪贴板）");
    menu.append(
        MF_STRING | if recording { MF_CHECKED } else { MF_UNCHECKED },
        503,
        if recording { "停止录屏（保存视频到桌面）" } else { "开始录屏（保存视频到桌面）" },
    );
    menu.append_separator();
    menu.append(MF_STRING | MF_GRAYED, 0, "特效与模式");
    for (idx, effect) in PetEffect::ALL.iter().enumerate() {
        let flags = MF_STRING | if *effect == current { MF_CHECKED } else { MF_UNCHECKED };
        menu.append(flags, 400 + idx, effect.label());
    }
    menu.append_separator();
    menu.append(
        MF_STRING | if roam { MF_CHECKED } else { MF_UNCHECKED },
        500,
        if roam { "自由跑动（点击切换原地待机）" } else { "原地待机（点击开启自由跑动）" },
    );
    menu.append(
        MF_STRING | if panel_on { MF_CHECKED } else { MF_UNCHECKED },
        501,
        if panel_on { "隐藏对话记录面板" } else { "显示对话记录面板" },
    );

    pin_bar(true);
    let picked = menu.track(h);
    pin_bar(false);

    if (400..400 + PetEffect::ALL.len()).contains(&picked) {
        let effect = PetEffect::ALL[picked - 400];
        if let Ok(mut guard) = host().rt.lock() {
            if let Some(rt) = guard.as_mut() {
                rt.pet.set_effect(effect);
                rt.pet.set_bubble(format!("特效：{}", effect.label()), 2.5);
            }
        }
        ui::update_settings(|s| s.pet_effect = effect.id().to_string());
        post_inbox(json!({"kind": "pet_effect", "value": effect.id()}));
        render(h);
        sync_timer(h);
    } else if picked == 500 {
        let next_roam = !roam;
        let pos = {
            let mut guard = host().rt.lock().unwrap();
            let Some(rt) = guard.as_mut() else { return };
            rt.pet.set_roam(next_roam);
            rt.pet.set_bubble(
                if next_roam { "开始自由跑动啦！" } else { "先在原地待机～" },
                2.5,
            );
            (!next_roam).then_some([rt.pet.x, rt.pet.y])
        };
        ui::update_settings(|s| {
            s.pet_roam = next_roam;
            if let Some(p) = pos {
                s.pet_pos = Some(p);
            }
        });
        post_inbox(json!({"kind": "pet_roam", "value": next_roam}));
        render(h);
        sync_timer(h);
    } else if picked == 501 {
        let next_panel = !panel_on;
        ui::set_panel(next_panel);
        post_inbox(json!({"kind": "pet_panel", "value": next_panel}));
    } else if picked == 502 {
        post_inbox(json!({"kind": "pet_screenshot"}));
    } else if picked == 503 {
        post_inbox(json!({"kind": "pet_record_toggle"}));
    }
}

fn handle_stop(h: HWND) {
    let now = monotonic();
    if let Ok(mut guard) = host().rt.lock() {
        if let Some(rt) = guard.as_mut() {
            rt.base_mood = PetMood::Stopped;
            rt.pet.set_mood(PetMood::Stopped, now);
            rt.pet.set_bubble("已停止～", 2.5);
        }
    }
    post_inbox(json!({"kind": "pet_stop"}));
    render(h);
    sync_timer(h);
}

fn handle_quit(h: HWND) {
    post_inbox(json!({"kind": "pet_quit"}));
    unsafe {
        let _ = KillTimer(Some(h), ANIM_TIMER);
        let _ = ShowWindow(h, SW_HIDE);
        panel::show(false);
        // Brief flush window so the core's long-polling GET /inbox receives pet_quit cleanly.
        SetTimer(Some(h), QUIT_TIMER, QUIT_FLUSH_MS, None);
    }
}

// ------------------------------------------------------------------ Win32 window procedure

fn lparam_point(l: LPARAM) -> (i32, i32) {
    ((l.0 & 0xFFFF) as i16 as i32, ((l.0 >> 16) & 0xFFFF) as i16 as i32)
}

unsafe extern "system" fn proc_(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
    match msg {
        WM_TIMER if w.0 == ANIM_TIMER => {
            tick_frame(h);
            LRESULT(0)
        }
        WM_TIMER if w.0 == QUIT_TIMER => {
            unsafe {
                let _ = KillTimer(Some(h), QUIT_TIMER);
            }
            ui::quit_now()
        }
        WM_PET_SHOW => {
            flush_pending_ui_actions();
            if unsafe { IsWindowVisible(h).as_bool() } {
                render(h);
                sync_timer(h);
            }
            LRESULT(0)
        }
        WM_PET_WAKE => {
            if unsafe { IsWindowVisible(h).as_bool() } {
                tick_frame_with_min_fps(h, 30);
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            let area = work_area_logical();
            if let Ok(mut guard) = host().rt.lock() {
                if let Some(rt) = guard.as_mut() {
                    rt.pet.set_work_area(area);
                }
            }
            if unsafe { IsWindowVisible(h).as_bool() } {
                render(h);
            }
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_SETCURSOR if (l.0 & 0xFFFF) as u32 == HTCLIENT => {
            let mut is_button = false;
            let mut pt = POINT::default();
            let mut r = RECT::default();
            if unsafe { GetCursorPos(&mut pt).is_ok() && GetWindowRect(h, &mut r).is_ok() } {
                let s = scale().max(0.5);
                let lx = (pt.x - r.left) as f64 / s;
                let ly = (pt.y - r.top) as f64 / s;
                if let Ok(guard) = host().rt.try_lock() {
                    if let Some(rt) = guard.as_ref() {
                        is_button = matches!(
                            rt.pet.hit_test(lx, ly),
                            HitZone::StopBtn
                                | HitZone::VoiceBtn
                                | HitZone::OutfitBtn
                                | HitZone::EffectBtn
                                | HitZone::QuitBtn
                        );
                    }
                }
            }
            unsafe {
                let id = if is_button { IDC_HAND } else { IDC_ARROW };
                if let Ok(cur) = LoadCursorW(None, id) {
                    SetCursor(Some(cur));
                }
            }
            LRESULT(1)
        }
        WM_MOUSEMOVE => {
            let s = scale().max(0.5);
            let (need_track, just_entered, became_drag) = {
                let mut guard = host().rt.lock().unwrap();
                let Some(rt) = guard.as_mut() else {
                    return LRESULT(0);
                };
                let need_track = !rt.tracking_leave;
                rt.tracking_leave = true;
                let just_entered = !rt.hovering;
                rt.hovering = true;
                if just_entered {
                    rt.pet.hovering = true;
                }

                let mut moved_drag = false;
                if rt.pressed_zone == HitZone::Body {
                    let mut pt = POINT::default();
                    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
                        let dx = pt.x - rt.press_screen.0;
                        let dy = pt.y - rt.press_screen.1;
                        if !rt.dragging && (dx * dx + dy * dy) > DRAG_THRESHOLD_SQ {
                            rt.dragging = true;
                        }
                        if rt.dragging {
                            let nx = pt.x as f64 / s - rt.drag_offset.0;
                            let ny = pt.y as f64 / s - rt.drag_offset.1;
                            rt.pet.drag_to(nx, ny);
                            moved_drag = true;
                        }
                    }
                }
                (need_track, just_entered, moved_drag)
            };

            if need_track {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: h,
                    dwHoverTime: 0,
                };
                unsafe {
                    let _ = TrackMouseEvent(&mut tme);
                }
            }
            if became_drag || just_entered {
                render(h);
                sync_timer(h);
            }
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            if let Ok(mut guard) = host().rt.lock() {
                if let Some(rt) = guard.as_mut() {
                    rt.tracking_leave = false;
                    rt.hovering = false;
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (cx, cy) = lparam_point(l);
            let s = scale().max(0.5);
            let lx = cx as f64 / s;
            let ly = cy as f64 / s;
            let mut pt = POINT::default();
            let _ = unsafe { GetCursorPos(&mut pt) };
            let capture = {
                let mut guard = host().rt.lock().unwrap();
                let Some(rt) = guard.as_mut() else {
                    return LRESULT(0);
                };
                let zone = rt.pet.hit_test(lx, ly);
                rt.pressed_zone = zone;
                rt.press_screen = (pt.x, pt.y);
                rt.drag_offset = (pt.x as f64 / s - rt.pet.x, pt.y as f64 / s - rt.pet.y);
                rt.dragging = false;
                zone != HitZone::None
            };
            if capture {
                unsafe {
                    SetCapture(h);
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (cx, cy) = lparam_point(l);
            let s = scale().max(0.5);
            let lx = cx as f64 / s;
            let ly = cy as f64 / s;

            enum ClickOutcome {
                Dragged { save_pos: Option<[f64; 2]> },
                Zone(HitZone),
                None,
            }

            let outcome = {
                let mut guard = host().rt.lock().unwrap();
                let Some(rt) = guard.as_mut() else {
                    return LRESULT(0);
                };
                let pressed = rt.pressed_zone;
                rt.pressed_zone = HitZone::None;
                if rt.dragging {
                    rt.dragging = false;
                    rt.pet.release_drag();
                    let save_pos = (!rt.pet.roam_enabled).then_some([rt.pet.x, rt.pet.y]);
                    ClickOutcome::Dragged { save_pos }
                } else {
                    let release_zone = rt.pet.hit_test(lx, ly);
                    if pressed == HitZone::Body {
                        ClickOutcome::Zone(HitZone::Body)
                    } else if pressed != HitZone::None && release_zone == pressed {
                        ClickOutcome::Zone(pressed)
                    } else {
                        ClickOutcome::None
                    }
                }
            };

            // Release capture AFTER capturing and clearing pressed_zone/dragging (and dropping host().rt),
            // because ReleaseCapture() synchronously sends WM_CAPTURECHANGED before returning.
            if unsafe { GetCapture() } == h {
                let _ = unsafe { ReleaseCapture() };
            }

            match outcome {
                ClickOutcome::Dragged { save_pos } => {
                    if let Some(pos) = save_pos {
                        ui::update_settings(|s| s.pet_pos = Some(pos));
                    }
                    render(h);
                    sync_timer(h);
                }
                ClickOutcome::Zone(HitZone::Body) => {
                    let now = monotonic();
                    if let Ok(mut guard) = host().rt.lock() {
                        if let Some(rt) = guard.as_mut() {
                            rt.pet.pat(now);
                        }
                    }
                    render(h);
                    sync_timer(h);
                }
                ClickOutcome::Zone(HitZone::StopBtn) => handle_stop(h),
                ClickOutcome::Zone(HitZone::VoiceBtn) => open_voice_menu(h),
                ClickOutcome::Zone(HitZone::OutfitBtn) => open_outfit_menu(h),
                ClickOutcome::Zone(HitZone::EffectBtn) => open_effect_menu(h),
                ClickOutcome::Zone(HitZone::QuitBtn) => handle_quit(h),
                ClickOutcome::Zone(HitZone::None) | ClickOutcome::None => {}
            }
            LRESULT(0)
        }
        WM_CAPTURECHANGED => {
            let mut needs_render = false;
            if let Ok(mut guard) = host().rt.lock() {
                if let Some(rt) = guard.as_mut() {
                    if rt.dragging {
                        rt.dragging = false;
                        rt.pet.release_drag();
                        needs_render = true;
                    }
                    rt.pressed_zone = HitZone::None;
                }
            }
            if needs_render {
                render(h);
                sync_timer(h);
            }
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            open_effect_menu(h);
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(h, msg, w, l) },
    }
}
