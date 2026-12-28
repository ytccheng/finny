//! Integration tests for Finny Task 4: `Planner::side_reply`, dual-channel engine routing,
//! explicit-stop-only hooks (`no_hand_stop`), `pet_stop`, and companion TTS/pet state sync.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use kalino_base::protocol::{Action, Decision, Observation, Plan, Screen, Step};
use kalino_companion::{
    AudioClip, AudioSink, CompanionRuntime, CompanionSettings, TtsBackend, TtsEngine, VoicePersona,
};
use kalino_desktop::drive::{done, Desktop, Outcome, Trouble};
use kalino_engine::live::{live_core, live_voice_core, Live, Setup};
use kalino_engine::machine::{Core, CoreConfig};
use kalino_planner::brief::{Call, Failed, Planner};
use serde_json::{json, Value};

fn temp_dir_for(tag: &str) -> PathBuf {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = std::env::temp_dir().join(format!(
        "finny_engine_test_{}_{}_{}",
        std::process::id(),
        tag,
        n
    ));
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// Recording TTS backend that captures every synthesized (text, persona) pair without network/audio.
struct RecordingTts {
    spoken: Arc<Mutex<Vec<(String, VoicePersona)>>>,
    cvar: Arc<(Mutex<usize>, Condvar)>,
}

impl RecordingTts {
    fn new() -> (Arc<Self>, Arc<Mutex<Vec<(String, VoicePersona)>>>, Arc<(Mutex<usize>, Condvar)>) {
        let spoken = Arc::new(Mutex::new(Vec::new()));
        let cvar = Arc::new((Mutex::new(0usize), Condvar::new()));
        (
            Arc::new(Self {
                spoken: Arc::clone(&spoken),
                cvar: Arc::clone(&cvar),
            }),
            spoken,
            cvar,
        )
    }
}

impl TtsBackend for RecordingTts {
    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        self.spoken.lock().unwrap().push((text.to_string(), persona));
        let (lock, cond) = &*self.cvar;
        *lock.lock().unwrap() += 1;
        cond.notify_all();
        Ok(AudioClip {
            sample_rate: 24_000,
            channels: 1,
            pcm_i16: vec![1, 2, 3, 4],
        })
    }
}

struct SilentSink;

impl AudioSink for SilentSink {
    fn play(&self, _clip: &AudioClip, _is_cancelled: &dyn Fn() -> bool) -> Result<(), String> {
        Ok(())
    }
}

fn make_test_companion(
    dir: &PathBuf,
) -> (
    Arc<CompanionRuntime>,
    Arc<Mutex<Vec<(String, VoicePersona)>>>,
    Arc<(Mutex<usize>, Condvar)>,
) {
    let (tts, spoken, cvar) = RecordingTts::new();
    let rt = Arc::new(CompanionRuntime::with_components(
        dir.join("companion.json"),
        CompanionSettings::default(),
        Arc::new(TtsEngine::with_backend(tts)),
        Arc::new(SilentSink),
    ));
    (rt, spoken, cvar)
}

fn wait_for_spoken(
    spoken: &Arc<Mutex<Vec<(String, VoicePersona)>>>,
    cvar: &Arc<(Mutex<usize>, Condvar)>,
    needle: &str,
    timeout: Duration,
) -> bool {
    let deadline = Instant::now() + timeout;
    let (lock, cond) = &**cvar;
    let mut guard = lock.lock().unwrap();
    loop {
        if spoken.lock().unwrap().iter().any(|(t, _)| t.contains(needle)) {
            return true;
        }
        let now = Instant::now();
        if now >= deadline {
            return false;
        }
        let (next, _) = cond.wait_timeout(guard, deadline - now).unwrap();
        guard = next;
    }
}

/// Configurable fake desktop for engine integration tests.
struct FakeDesktop {
    execute_gate: Option<Arc<(Mutex<bool>, Condvar)>>,
    executed_started: Arc<(Mutex<bool>, Condvar)>,
    execute_count: Arc<AtomicUsize>,
    emit_hand_and_esc: bool,
    hand_calls: AtomicI64,
    esc_calls: AtomicI64,
    pet_payloads: Arc<Mutex<Vec<Value>>>,
    screenshot_calls: Arc<AtomicUsize>,
    record_actions: Arc<Mutex<Vec<String>>>,
}

impl FakeDesktop {
    fn new(execute_gate: Option<Arc<(Mutex<bool>, Condvar)>>, emit_hand_and_esc: bool) -> Arc<Self> {
        Arc::new(Self {
            execute_gate,
            executed_started: Arc::new((Mutex::new(false), Condvar::new())),
            execute_count: Arc::new(AtomicUsize::new(0)),
            emit_hand_and_esc,
            hand_calls: AtomicI64::new(0),
            esc_calls: AtomicI64::new(0),
            pet_payloads: Arc::new(Mutex::new(Vec::new())),
            screenshot_calls: Arc::new(AtomicUsize::new(0)),
            record_actions: Arc::new(Mutex::new(Vec::new())),
        })
    }

    fn wait_execute_started(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let (lock, cond) = &*self.executed_started;
        let mut guard = lock.lock().unwrap();
        while !*guard {
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let (next, _) = cond.wait_timeout(guard, deadline - now).unwrap();
            guard = next;
        }
        true
    }
}

impl Desktop for FakeDesktop {
    fn observe(&self, obs_id: &str, t: f64) -> Result<Observation, Trouble> {
        Ok(Observation {
            obs_id: obs_id.to_string(),
            t: t.into(),
            clock: String::new(),
            tz: String::new(),
            frontmost: "TestApp".into(),
            focused: "w1".into(),
            windows: Vec::new(),
            elements: Vec::new(),
            screen: Screen {
                width: 1280.0.into(),
                height: 720.0.into(),
                scale: 1.0.into(),
                origin: "top-left".into(),
            },
            image: String::new(),
        })
    }

    fn focused_id(&self) -> Result<String, Trouble> {
        Ok("w1".into())
    }

    fn execute(&self, _a: &Action, _rest: bool) -> Result<Outcome, Trouble> {
        self.execute_count.fetch_add(1, Ordering::SeqCst);
        {
            let (lock, cond) = &*self.executed_started;
            *lock.lock().unwrap() = true;
            cond.notify_all();
        }
        if let Some(gate) = &self.execute_gate {
            let (lock, cond) = &**gate;
            let mut guard = lock.lock().unwrap();
            let deadline = Instant::now() + Duration::from_secs(5);
            while !*guard && Instant::now() < deadline {
                let left = deadline.saturating_duration_since(Instant::now());
                let (next, _) = cond.wait_timeout(guard, left).unwrap();
                guard = next;
            }
        }
        Ok(done())
    }

    fn serves(&self, name: &str) -> bool {
        matches!(name, "user_hand" | "user_escapes" | "show")
    }

    fn user_hand(&self, after: i64) -> Result<Option<(i64, i64)>, Trouble> {
        if !self.emit_hand_and_esc {
            thread::sleep(Duration::from_millis(50));
            return Ok(Some((0, 0)));
        }
        if after < 0 {
            return Ok(Some((0, 0)));
        }
        thread::sleep(Duration::from_millis(15));
        let n = self.hand_calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some((n, n)))
    }

    fn user_escapes(&self, after: i64) -> Result<Option<(i64, i64)>, Trouble> {
        if !self.emit_hand_and_esc {
            thread::sleep(Duration::from_millis(50));
            return Ok(Some((0, 0)));
        }
        if after < 0 {
            return Ok(Some((0, 0)));
        }
        thread::sleep(Duration::from_millis(15));
        let n = self.esc_calls.fetch_add(1, Ordering::SeqCst) + 1;
        Ok(Some((n, n)))
    }

    fn pet(&self, fields: &Value) {
        self.pet_payloads.lock().unwrap().push(fields.clone());
    }

    fn finny_screenshot(&self) -> Result<Value, Trouble> {
        self.screenshot_calls.fetch_add(1, Ordering::SeqCst);
        Ok(json!({
            "ok": true,
            "path": "C:\\Users\\test\\Desktop\\Finny截图\\Finny_20261228_120000.png",
            "clipboard": true,
        }))
    }

    fn finny_record(&self, action: &str) -> Result<Value, Trouble> {
        self.record_actions.lock().unwrap().push(action.to_string());
        if action == "start" {
            Ok(json!({
                "ok": true,
                "recording": true,
                "already_recording": false,
                "path": "C:\\Users\\test\\Desktop\\Finny录屏\\Finny_rec_20261228_120000.avi",
            }))
        } else {
            Ok(json!({
                "ok": true,
                "recording": false,
                "was_recording": true,
                "path": "C:\\Users\\test\\Desktop\\Finny录屏\\Finny_rec_20261228_120000.avi",
                "seconds": 8.0,
                "frames": 80,
            }))
        }
    }
}

/// Scripted mock planner supporting `plan` and `side_reply`.
struct MockPlanner {
    plan_count: AtomicUsize,
    side_reply_response: Mutex<Result<String, String>>,
    side_prompts: Arc<Mutex<Vec<String>>>,
    plan_transcripts: Arc<Mutex<Vec<String>>>,
    say_on_second: Option<String>,
}

impl MockPlanner {
    fn new(side_reply: &str) -> Arc<Self> {
        Arc::new(Self {
            plan_count: AtomicUsize::new(0),
            side_reply_response: Mutex::new(Ok(side_reply.to_string())),
            side_prompts: Arc::new(Mutex::new(Vec::new())),
            plan_transcripts: Arc::new(Mutex::new(Vec::new())),
            say_on_second: None,
        })
    }
}

impl Planner for MockPlanner {
    fn plan(&self, req: &Plan) -> Result<Decision, Failed> {
        let joined: String = req.transcript.iter().map(|w| w.text.as_str()).collect::<Vec<_>>().join(" | ");
        self.plan_transcripts.lock().unwrap().push(joined);
        let n = self.plan_count.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            let mut args = kalino_base::protocol::Json::new();
            args.insert("x".into(), json!(100));
            args.insert("y".into(), json!(100));
            args.insert("button".into(), json!("left"));
            args.insert("count".into(), json!(1));
            Ok(Decision {
                kind: "act".into(),
                step: Some(Step {
                    kind: "click".into(),
                    args,
                    label: "整理第二步表格".into(),
                    ..Step::default()
                }),
                ..Decision::default()
            })
        } else if let Some(ref say) = self.say_on_second {
            Ok(Decision {
                kind: "say".into(),
                text: say.clone(),
                ..Decision::default()
            })
        } else {
            Ok(Decision {
                kind: "done".into(),
                text: "done".into(),
                ..Decision::default()
            })
        }
    }

    fn side_reply(&self, prompt: &str) -> Result<String, Failed> {
        self.side_prompts.lock().unwrap().push(prompt.to_string());
        match &*self.side_reply_response.lock().unwrap() {
            Ok(s) => Ok(s.clone()),
            Err(e) => Err(Failed::Runtime(e.clone())),
        }
    }

    fn calls(&self) -> Vec<Call> {
        Vec::new()
    }
}

#[test]
fn test_no_hand_stop_ignores_mouse_presses_and_esc() {
    let dir = temp_dir_for("no_hand_stop");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), true);
    let planner = MockPlanner::new("FEEDBACK|一切顺利");
    let (companion, _, _) = make_test_companion(&dir);

    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", live_core(), None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion),
            ..Setup::default()
        },
    )
    .unwrap();

    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let releaser = thread::spawn(move || {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));
        // Hold action open long enough for aggressive mouse/Esc events to fire if enabled
        thread::sleep(Duration::from_millis(120));
        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
    });

    let res = live.run("帮我整理桌面", 5.0, &[], 0.0, None);
    releaser.join().unwrap();

    assert_eq!(res.status, "done", "task must finish without pausing or stopping");
    assert_eq!(res.hand, 0, "hand takeover count must remain 0 when no_hand_stop=true");
    assert_eq!(desktop.execute_count.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_pet_stop_halts_active_task() {
    let dir = temp_dir_for("pet_stop");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = MockPlanner::new("FEEDBACK|进行中");
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", live_core(), None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();
    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let stopper = thread::spawn(move || {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));
        shared.pet_stop();
        // Release execute so worker finishes promptly
        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
    });

    let res = live.run("帮我整理文档", 5.0, &[], 0.0, None);
    stopper.join().unwrap();

    assert!(
        matches!(res.status.as_str(), "stopped" | "cancelled"),
        "expected stopped/cancelled after pet_stop, got {}",
        res.status
    );
    assert!(
        live.s.controlled().iter().any(|(_, kind)| kind == "stop"),
        "gate must record stop control"
    );
    let ack = VoicePersona::FemaleCute.ack_stopped();
    assert!(
        wait_for_spoken(&spoken, &spoken_cvar, ack, Duration::from_secs(2)),
        "expected spoken stop confirmation '{ack}', got {:?}",
        *spoken.lock().unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_busy_speech_routes_side_channel_without_interrupting_core() {
    let dir = temp_dir_for("busy_side");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = MockPlanner::new("FEEDBACK|正在整理第二步啦！");
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner.clone(),
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let spoken_ref = Arc::clone(&spoken);
    let spoken_cv_ref = Arc::clone(&spoken_cvar);
    let shared_for_check = live.s.clone();
    let version_before = Arc::new(AtomicI64::new(-1));
    let version_after = Arc::new(AtomicI64::new(-1));
    let vb = Arc::clone(&version_before);
    let va = Arc::clone(&version_after);

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));
        vb.store(shared_for_check.core_state().version, Ordering::SeqCst);

        // Deliver partial then final speech while Core is busy executing
        let mut u = begin();
        (u.heard)("进行到哪", false, false);
        thread::sleep(Duration::from_millis(30));
        (u.heard)("进行到哪一步了？", true, false);
        (u.done)(Default::default());

        assert!(
            wait_for_spoken(&spoken_ref, &spoken_cv_ref, "正在整理第二步啦！", Duration::from_secs(3)),
            "expected side-channel feedback to be spoken, got {:?}",
            *spoken_ref.lock().unwrap()
        );

        va.store(shared_for_check.core_state().version, Ordering::SeqCst);

        // Allow the active desktop action to finish naturally
        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
        Ok(())
    });

    let res = live.run("整理季度报表", 5.0, &[], 0.0, Some(listen));

    assert_eq!(res.status, "done", "active task should complete uninterrupted");
    assert_eq!(
        version_before.load(Ordering::SeqCst),
        version_after.load(Ordering::SeqCst),
        "Core.version must NOT be bumped by side-channel busy speech"
    );
    assert!(
        !planner.side_prompts.lock().unwrap().is_empty(),
        "Planner::side_reply must be invoked for busy final speech"
    );
    let payloads = desktop.pet_payloads.lock().unwrap();
    assert!(
        payloads.iter().any(|p| {
            p.get("pet_text").and_then(Value::as_str) == Some("正在整理第二步啦！")
        }),
        "Desktop::pet must receive pet_text for side-channel reply: {payloads:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_busy_stop_phrase_stops_immediately() {
    let dir = temp_dir_for("busy_stop");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = MockPlanner::new("FEEDBACK|不会走到旁路");
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner.clone(),
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion),
            ..Setup::default()
        },
    )
    .unwrap();

    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let shared_ref = live.s.clone();
    let stopped_on_partial = Arc::new(AtomicBool::new(false));
    let sop = Arc::clone(&stopped_on_partial);

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));

        let mut u = begin();
        (u.heard)("停止", false, false);
        // Wait briefly for main loop to process partial stop
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if shared_ref.status() == "stopped" {
                sop.store(true, Ordering::SeqCst);
                break;
            }
            thread::sleep(Duration::from_millis(10));
        }
        // Final of the same utterance must not double-speak or restart
        (u.heard)("停止", true, false);
        (u.done)(Default::default());

        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
        Ok(())
    });

    let res = live.run("整理季度报表", 5.0, &[], 0.0, Some(listen));

    assert!(stopped_on_partial.load(Ordering::SeqCst), "partial '停止' must stop immediately");
    assert_eq!(res.status, "stopped", "session must remain stopped after stop phrase");
    assert!(
        planner.side_prompts.lock().unwrap().is_empty(),
        "stop phrase must be handled locally with zero LLM latency"
    );
    let ack = VoicePersona::FemaleCute.ack_stopped();
    assert!(wait_for_spoken(&spoken, &spoken_cvar, ack, Duration::from_secs(2)));
    let ack_count = spoken
        .lock()
        .unwrap()
        .iter()
        .filter(|(t, _)| t == ack)
        .count();
    assert_eq!(ack_count, 1, "stop confirmation must be spoken exactly once per utterance");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn test_local_commands_modify_and_verbatim_say() {
    let dir = temp_dir_for("local_and_modify");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = Arc::new(MockPlanner {
        plan_count: AtomicUsize::new(0),
        side_reply_response: Mutex::new(Ok("MODIFY|收到，马上改成发给李四！".into())),
        side_prompts: Arc::new(Mutex::new(Vec::new())),
        plan_transcripts: Arc::new(Mutex::new(Vec::new())),
        say_on_second: Some("确认要发送邮件给李四吗？".into()),
    });
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    // Direct Live control methods exist and persist settings
    live.set_outfit("sakura");
    live.set_effect("sparkle");
    live.set_roam(false);
    assert_eq!(companion.settings().pet_outfit.id(), "sakura");
    assert_eq!(companion.settings().pet_effect.id(), "sparkle");
    assert!(!companion.settings().pet_roam);

    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let shared_ref = live.s.clone();
    let comp_ref = companion.clone();
    let version_before_voice_cmd = Arc::new(AtomicI64::new(-1));
    let version_after_voice_cmd = Arc::new(AtomicI64::new(-1));
    let vbv = Arc::clone(&version_before_voice_cmd);
    let vav = Arc::clone(&version_after_voice_cmd);
    let spoken_ref = Arc::clone(&spoken);
    let spoken_cv_ref = Arc::clone(&spoken_cvar);

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));
        vbv.store(shared_ref.core_state().version, Ordering::SeqCst);

        // Local voice switch command while busy must NOT interrupt Core
        let mut u1 = begin();
        (u1.heard)("换个冷淡男声", false, false);
        thread::sleep(Duration::from_millis(20));
        (u1.heard)("换个冷淡男声", true, false);
        (u1.done)(Default::default());

        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline && comp_ref.settings().voice != VoicePersona::MaleCool {
            thread::sleep(Duration::from_millis(10));
        }
        vav.store(shared_ref.core_state().version, Ordering::SeqCst);

        // Side-channel MODIFY should speak ack and inject Typed (bumping version)
        let mut u2 = begin();
        (u2.heard)("改发给李四", true, false);
        (u2.done)(Default::default());

        assert!(wait_for_spoken(
            &spoken_ref,
            &spoken_cv_ref,
            "收到，马上改成发给李四！",
            Duration::from_secs(3),
        ));

        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
        Ok(())
    });

    let res = live.run("发邮件给张三", 5.0, &[], 0.0, Some(listen));

    assert_eq!(companion.settings().voice, VoicePersona::MaleCool);
    assert_eq!(
        version_before_voice_cmd.load(Ordering::SeqCst),
        version_after_voice_cmd.load(Ordering::SeqCst),
        "local voice command must not bump Core.version"
    );
    assert_eq!(res.status, "replied");
    assert!(
        wait_for_spoken(
            &spoken,
            &spoken_cvar,
            "确认要发送邮件给李四吗？",
            Duration::from_secs(2),
        ),
        "Effect::Say must be spoken verbatim: {:?}",
        *spoken.lock().unwrap()
    );
    let _ = std::fs::remove_dir_all(&dir);
}

fn wait_until(timeout: Duration, mut pred: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        if pred() {
            return true;
        }
        thread::sleep(Duration::from_millis(10));
    }
    pred()
}

fn click_decision(label: &str) -> Decision {
    let mut args = kalino_base::protocol::Json::new();
    args.insert("x".into(), json!(120));
    args.insert("y".into(), json!(120));
    args.insert("button".into(), json!("left"));
    args.insert("count".into(), json!(1));
    Decision {
        kind: "act".into(),
        step: Some(Step {
            kind: "click".into(),
            args,
            label: label.into(),
            ..Step::default()
        }),
        ..Decision::default()
    }
}

/// Regression test (Critical #1a):
/// Under default voice config (`commit = "partial"`), an idle utterance whose first partial
/// does not match a local command (`"请帮我换个"`) enters `Core::spoken` (`speaking = true`,
/// speculative `"working"`). When its final matches a local command (`"请帮我换个冷淡男声"`),
/// `Live::intercept_speech` must close the open `Core` utterance so `core.speaking == false`
/// and status returns to `"listening"`, and a subsequent real spoken task executes normally.
#[test]
fn test_idle_incremental_partial_then_local_command_final_cleans_core_utterance() {
    let dir = temp_dir_for("idle_partial_local_cmd");
    let desktop = FakeDesktop::new(None, false);
    let planner = MockPlanner::new("FEEDBACK|进行中");
    let (companion, _, _) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();
    let comp_ref = companion.clone();
    let post_cmd_clean = Arc::new(AtomicBool::new(false));
    let pcc = Arc::clone(&post_cmd_clean);

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        // Wait for live loop to be listening
        assert!(wait_until(Duration::from_secs(2), || shared.status() == "listening"));

        // Utterance 1: non-matching partial leaks into Core (`speaking = true`), then final matches SetVoice
        let mut u1 = begin();
        (u1.heard)("请帮我换个", false, false);
        assert!(
            wait_until(Duration::from_secs(2), || shared.core_state().speaking),
            "expected partial to reach Core and set core.speaking=true"
        );
        (u1.heard)("请帮我换个冷淡男声", true, false);
        (u1.done)(Default::default());

        assert!(
            wait_until(Duration::from_secs(2), || {
                comp_ref.settings().voice == VoicePersona::MaleCool
                    && !shared.core_state().speaking
                    && shared.status() == "listening"
            }),
            "expected voice switch + clean Core state (speaking={}, status={})",
            shared.core_state().speaking,
            shared.status()
        );
        pcc.store(true, Ordering::SeqCst);

        // Utterance 2: subsequent real spoken task must execute cleanly to done
        let mut u2 = begin();
        (u2.heard)("帮我打开计算器", false, false);
        thread::sleep(Duration::from_millis(20));
        (u2.heard)("帮我打开计算器", true, false);
        (u2.done)(Default::default());

        assert!(
            wait_until(Duration::from_secs(3), || shared.status() == "done"),
            "subsequent spoken task did not complete, status={}",
            shared.status()
        );
        Ok(())
    });

    let res = live.run("", 5.0, &[], 0.0, Some(listen));

    assert!(post_cmd_clean.load(Ordering::SeqCst));
    assert_eq!(companion.settings().voice, VoicePersona::MaleCool);
    assert_eq!(res.status, "done");
    assert_eq!(desktop.execute_count.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression test (Critical #1b):
/// If partial 1 (`"打开"`) reaches `Core` (`core.speaking = true`) and partial 2 (`"打开，算了，停止"`)
/// triggers `LocalCommand::Stop`, `Core::stop()` sets `self.void = true`. When the final arrives and
/// is intercepted, `Live` must deliver a synthetic empty final so `core.void` and `core.speaking`
/// clear, allowing the next real spoken utterance to execute normally instead of being dropped.
#[test]
fn test_mid_utterance_stop_clears_core_void_so_next_utterance_runs() {
    let dir = temp_dir_for("mid_utterance_stop_void");
    let desktop = FakeDesktop::new(None, false);
    let planner = MockPlanner::new("FEEDBACK|进行中");
    let (companion, _, _) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(wait_until(Duration::from_secs(2), || shared.status() == "listening"));

        // Utterance 1: partial 1 reaches Core (speaking=true, status=working), partial 2 stops mid-utterance
        let mut u1 = begin();
        (u1.heard)("打开", false, false);
        assert!(
            wait_until(Duration::from_secs(2), || shared.core_state().speaking),
            "expected partial 1 to set core.speaking=true"
        );
        (u1.heard)("打开，算了，停止", false, false);
        assert!(
            wait_until(Duration::from_secs(2), || shared.status() == "stopped"),
            "expected mid-utterance stop to transition Core to stopped, got {}",
            shared.status()
        );
        // Final of the stopped utterance must clear core.void & core.speaking
        (u1.heard)("打开，算了，停止", true, false);
        (u1.done)(Default::default());

        assert!(
            wait_until(Duration::from_secs(2), || !shared.core_state().speaking),
            "expected synthetic empty final to clear core.speaking"
        );

        // Utterance 2: next real spoken task MUST NOT be swallowed by a dangling core.void
        let mut u2 = begin();
        (u2.heard)("帮我打开计算器", false, false);
        thread::sleep(Duration::from_millis(20));
        (u2.heard)("帮我打开计算器", true, false);
        (u2.done)(Default::default());

        assert!(
            wait_until(Duration::from_secs(3), || shared.status() == "done"),
            "next spoken task was dropped or stuck (status={})",
            shared.status()
        );
        Ok(())
    });

    let res = live.run("", 5.0, &[], 0.0, Some(listen));

    assert_eq!(res.status, "done");
    assert_eq!(desktop.execute_count.load(Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&dir);
}

struct ChoosingPlanner {
    plan_count: AtomicUsize,
}

impl Planner for ChoosingPlanner {
    fn plan(&self, _req: &Plan) -> Result<Decision, Failed> {
        match self.plan_count.fetch_add(1, Ordering::SeqCst) {
            0 => Ok(click_decision("第一步打开表格")),
            1 => Ok(Decision {
                kind: "choose".into(),
                text: "请选择要导出的文件".into(),
                candidates: vec!["报表A".into(), "报表B".into()],
                ..Decision::default()
            }),
            2 => Ok(click_decision("第二步导出报表A")),
            _ => Ok(Decision {
                kind: "done".into(),
                text: String::new(),
                ..Decision::default()
            }),
        }
    }

    fn calls(&self) -> Vec<Call> {
        Vec::new()
    }
}

/// Regression test (Important #1):
/// Moving `working -> choosing -> working` must NOT wipe `ProgressSnapshot` (`steps_done` / `recent_steps`)
/// and must NOT re-speak `ack_start()`; also same-tick `Effect::Dispatch` must keep its `current_step`,
/// and `ack_done()` must still speak when the task completes without a final `Effect::Say`.
#[test]
fn test_choosing_preserves_progress_snapshot_and_single_ack_start() {
    let dir = temp_dir_for("choosing_preserves_snapshot");
    let desktop = FakeDesktop::new(None, false);
    let planner = Arc::new(ChoosingPlanner {
        plan_count: AtomicUsize::new(0),
    });
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();
    let comp_ref = companion.clone();
    let steps_at_choosing = Arc::new(AtomicUsize::new(0));
    let sac = Arc::clone(&steps_at_choosing);

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(
            wait_until(Duration::from_secs(3), || shared.status() == "choosing"),
            "expected Core to enter choosing, got {}",
            shared.status()
        );
        sac.store(comp_ref.snapshot.read().steps_done, Ordering::SeqCst);

        // User answers the choice prompt by voice
        let mut u = begin();
        (u.heard)("选第一个报表A", true, false);
        (u.done)(Default::default());

        assert!(
            wait_until(Duration::from_secs(3), || shared.status() == "done"),
            "expected task to complete after choice, got {}",
            shared.status()
        );
        Ok(())
    });

    let res = live.run("帮我导出报表", 5.0, &[], 0.0, Some(listen));

    assert_eq!(res.status, "done");
    assert_eq!(steps_at_choosing.load(Ordering::SeqCst), 1);
    let final_snap = companion.snapshot.read();
    assert_eq!(
        final_snap.steps_done, 2,
        "steps_done must accumulate across working -> choosing -> working (not reset to 0)"
    );
    assert_eq!(
        final_snap.recent_steps.len(),
        2,
        "recent_steps must retain pre-choosing step: {:?}",
        final_snap.recent_steps
    );
    assert_eq!(final_snap.current_step, "第二步导出报表A");

    let ack_start = VoicePersona::FemaleCute.ack_start();
    let ack_done = VoicePersona::FemaleCute.ack_done();
    assert!(wait_for_spoken(&spoken, &spoken_cvar, ack_done, Duration::from_secs(2)));
    let spoken_list = spoken.lock().unwrap();
    let start_count = spoken_list.iter().filter(|(t, _)| t == ack_start).count();
    assert_eq!(
        start_count, 1,
        "ack_start must be spoken exactly once across choosing, got {spoken_list:?}"
    );
    assert!(
        spoken_list.iter().any(|(t, _)| t == "请选择要导出的文件"),
        "choosing prompt must be spoken verbatim: {spoken_list:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

struct OfflinePlanner;

impl Planner for OfflinePlanner {
    fn plan(&self, _req: &Plan) -> Result<Decision, Failed> {
        Err(Failed::CutOff)
    }

    fn calls(&self) -> Vec<Call> {
        Vec::new()
    }
}

/// Regression test (Important #2):
/// When `Core` is in `"offline"` backoff, `LocalCommand::Stop` (`"停止"`) must treat it as
/// `under_way()`, stop cleanly to `"stopped"`, speak `ack_stopped()` once, and suppress Core's
/// duplicate `"Okay, stopped."` TTS.
#[test]
fn test_stop_phrase_while_offline_stops_cleanly_without_double_say() {
    let dir = temp_dir_for("offline_stop");
    let desktop = FakeDesktop::new(None, false);
    let planner = Arc::new(OfflinePlanner);
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let cfg = CoreConfig {
        session: true,
        backoff: vec![5.0.into()],
        ..live_voice_core()
    };
    let mut live = Live::new(
        desktop,
        planner,
        Box::new(Core::new("test", cfg, None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();

    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(
            wait_until(Duration::from_secs(3), || shared.status() == "offline"),
            "expected Core to enter offline after CutOff, got {}",
            shared.status()
        );

        let mut u = begin();
        (u.heard)("停止", false, false);
        assert!(
            wait_until(Duration::from_secs(2), || shared.status() == "stopped"),
            "expected '停止' to stop Core from offline state, got {}",
            shared.status()
        );
        (u.heard)("停止", true, false);
        (u.done)(Default::default());
        Ok(())
    });

    let res = live.run("帮我打开记事本", 5.0, &[], 0.0, Some(listen));

    assert_eq!(res.status, "stopped");
    let ack = VoicePersona::FemaleCute.ack_stopped();
    assert!(wait_for_spoken(&spoken, &spoken_cvar, ack, Duration::from_secs(2)));
    let core_stop_say = kalino_base::lang::tr("Okay, stopped.", &[]);
    let spoken_list = spoken.lock().unwrap();
    let ack_count = spoken_list.iter().filter(|(t, _)| t == ack).count();
    assert_eq!(ack_count, 1, "ack_stopped must be spoken once: {spoken_list:?}");
    assert!(
        !spoken_list.iter().any(|(t, _)| t == &core_stop_say),
        "Core's duplicate 'Okay, stopped.' must be suppressed: {spoken_list:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression test: quitting via `pet_quit` while a task is active must not synthesize
/// Core's `"Okay, stopped."` or `ack_done()` during shutdown.
#[test]
fn test_pet_quit_does_not_trigger_spurious_tts_on_shutdown() {
    let dir = temp_dir_for("pet_quit_no_tts");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = MockPlanner::new("FEEDBACK|进行中");
    let (companion, spoken, _spoken_cvar) = make_test_companion(&dir);

    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", live_core(), None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();
    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let quitter = thread::spawn(move || {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));
        shared.pet_quit();
        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
    });

    let _res = live.run("帮我打开记事本", 5.0, &[], 0.0, None);
    quitter.join().unwrap();

    // Give the speech worker a brief window in case a spurious speak() had been enqueued.
    thread::sleep(Duration::from_millis(50));
    let core_stop_say = kalino_base::lang::tr("Okay, stopped.", &[]);
    let ack_done = VoicePersona::FemaleCute.ack_done();
    let spoken_list = spoken.lock().unwrap();
    assert!(
        !spoken_list.iter().any(|(t, _)| t == &core_stop_say),
        "pet_quit must not speak Core's 'Okay, stopped.' during shutdown: {spoken_list:?}"
    );
    assert!(
        !spoken_list.iter().any(|(t, _)| t == ack_done),
        "pet_quit must not speak ack_done during shutdown: {spoken_list:?}"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression test: native screenshot, start recording, and stop recording voice commands execute
/// directly against `Desktop::finny_screenshot`/`finny_record` with zero LLM call and without
/// stopping an active background task (even when saying "停止录屏").
#[test]
fn test_mid_task_screenshot_and_screen_recording_do_not_interrupt_task() {
    let dir = temp_dir_for("native_media_mid_task");
    let gate = Arc::new((Mutex::new(false), Condvar::new()));
    let desktop = FakeDesktop::new(Some(Arc::clone(&gate)), false);
    let planner = MockPlanner::new("FEEDBACK|进行中");
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", live_core(), None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion),
            ..Setup::default()
        },
    )
    .unwrap();

    let desk_wait = desktop.clone();
    let release = Arc::clone(&gate);
    let spoken_c = Arc::clone(&spoken);
    let cvar_c = Arc::clone(&spoken_cvar);
    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(desk_wait.wait_execute_started(Duration::from_secs(3)));

        let mut u1 = begin();
        (u1.heard)("帮我截个图", true, false);
        (u1.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "截好图", Duration::from_secs(3)));

        let mut u2 = begin();
        (u2.heard)("开始录屏", true, false);
        (u2.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "开始录屏", Duration::from_secs(3)));

        let mut u3 = begin();
        (u3.heard)("停止录屏", true, false);
        (u3.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "8秒", Duration::from_secs(3)));

        let (lock, cond) = &*release;
        *lock.lock().unwrap() = true;
        cond.notify_all();
        Ok(())
    });

    let res = live.run("帮我整理文档", 5.0, &[], 0.0, Some(listen));

    assert_eq!(res.status, "done", "background task must complete normally without being stopped by 停止录屏");
    assert_eq!(desktop.screenshot_calls.load(Ordering::SeqCst), 1);
    assert_eq!(*desktop.record_actions.lock().unwrap(), vec!["start".to_string(), "stop".to_string()]);
    let _ = std::fs::remove_dir_all(&dir);
}

/// Regression test:
/// 1. Remembering a preference via voice persists it in `MemoryStore` and injects it into future plans.
/// 2. Praising Finny after a task completes ("你表现得还可以挺不错的") replies warmly by voice and
///    NEVER re-executes the previous desktop task.
#[test]
fn test_idle_praise_does_not_repeat_task_and_memory_injects_into_planner() {
    let dir = temp_dir_for("idle_praise_and_memory");
    let desktop = FakeDesktop::new(None, false);
    let planner = MockPlanner::new("CHAT|嘿嘿谢谢你！");
    let transcripts = Arc::clone(&planner.plan_transcripts);
    let (companion, spoken, spoken_cvar) = make_test_companion(&dir);

    let mut live = Live::new(
        desktop.clone(),
        planner,
        Box::new(Core::new("test", live_voice_core(), None)),
        &dir.join("trace.jsonl"),
        Setup {
            no_hand_stop: true,
            companion: Some(companion.clone()),
            ..Setup::default()
        },
    )
    .unwrap();

    let shared = live.s.clone();
    let spoken_c = Arc::clone(&spoken);
    let cvar_c = Arc::clone(&spoken_cvar);
    let listen: kalino_engine::live::Listen = Box::new(move |begin| {
        assert!(wait_until(Duration::from_secs(2), || shared.status() == "listening"));

        // 1. Teach Finny a preference (zero desktop execution)
        let mut u1 = begin();
        (u1.heard)("记住，以后发微信默认发给文件传输助手", true, false);
        (u1.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "记住啦", Duration::from_secs(3)));

        // 2. Run a real desktop task — memory should be recalled & injected into Planner::plan
        let mut u2 = begin();
        (u2.heard)("帮我打开微信发送消息", true, false);
        (u2.done)(Default::default());
        assert!(wait_until(Duration::from_secs(3), || shared.status() == "done"));

        // 3. Praise Finny after completion — must speak praise reply and NEVER re-run the desktop task
        let mut u3 = begin();
        (u3.heard)("你表现得还可以挺不错的", true, false);
        (u3.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "谢谢夸奖", Duration::from_secs(3)));

        // 4. Ask a casual idle question — IdleGate answers CHAT| without touching desktop
        let mut u4 = begin();
        (u4.heard)("小鳍你刚才在干嘛呀", true, false);
        (u4.done)(Default::default());
        assert!(wait_for_spoken(&spoken_c, &cvar_c, "嘿嘿谢谢你", Duration::from_secs(3)));

        // End session cleanly
        shared.pet_quit();
        Ok(())
    });

    let _res = live.run("", 5.0, &[], 0.0, Some(listen));

    assert_eq!(
        desktop.execute_count.load(Ordering::SeqCst),
        1,
        "praise and idle chat must NOT re-execute the completed desktop task"
    );
    let seen_transcripts = transcripts.lock().unwrap();
    assert!(
        seen_transcripts.iter().any(|t| t.contains("文件传输助手")),
        "recalled preference must be injected into planner request: {seen_transcripts:?}"
    );
    assert_eq!(companion.memory.snapshot().preferences.len(), 1);
    let _ = std::fs::remove_dir_all(&dir);
}


