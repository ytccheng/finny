//! Dual-engine TTS backends: Edge Neural WebSocket TTS, Windows SAPI5 fallback,
//! and optional OpenAI-compatible HTTP TTS, unified behind [`FallbackTts`] and [`TtsEngine`].

use crate::persona::VoicePersona;
use crate::store::CompanionSettings;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::fmt::Write as _;
use std::io::{Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

/// Microsoft Edge ReadAloud trusted client token.
pub const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
/// Sec-MS-GEC protocol version header/query value.
pub const SEC_MS_GEC_VERSION: &str = "1-130.0.2849.68";
const EDGE_HOST: &str = "speech.platform.bing.com";
const EDGE_PORT: u16 = 443;
const WIN_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
const EDGE_OUTPUT_FORMAT: &str = "riff-24khz-16bit-mono-pcm";
const MAX_HTTP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// KSDATAFORMAT_SUBTYPE_PCM GUID (`00000001-0000-0010-8000-00aa00389b71`).
const KSDATAFORMAT_SUBTYPE_PCM: [u8; 16] = [
    0x01, 0x00, 0x00, 0x00, 0x00, 0x00, 0x10, 0x00, 0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71,
];

/// Decoded 16-bit PCM audio clip ready for playback.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AudioClip {
    pub sample_rate: u32,
    pub channels: u16,
    pub pcm_i16: Vec<i16>,
}

impl AudioClip {
    /// Returns true if the clip has no samples.
    pub fn is_empty(&self) -> bool {
        self.pcm_i16.is_empty()
    }

    /// Approximate duration of the clip in milliseconds.
    pub fn duration_ms(&self) -> u64 {
        let frames_per_sec = u64::from(self.sample_rate) * u64::from(self.channels.max(1));
        if frames_per_sec == 0 {
            return 0;
        }
        (self.pcm_i16.len() as u64).saturating_mul(1000) / frames_per_sec
    }
}

/// Pluggable TTS synthesis backend.
pub trait TtsBackend: Send + Sync {
    fn name(&self) -> &'static str {
        "tts"
    }

    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String>;
}

/// Compute the deterministic `Sec-MS-GEC` SHA-256 token for Microsoft Edge ReadAloud WS.
///
/// Converts `unix_secs` to Windows FILETIME ticks floored to a 5-minute (300s) boundary,
/// hashes `"{ticks}{TRUSTED_CLIENT_TOKEN}"` with SHA-256, and returns 64 uppercase hex chars.
pub fn sec_ms_gec(unix_secs: u64) -> String {
    let win_secs = unix_secs.saturating_add(WIN_EPOCH_OFFSET_SECS);
    let floored = win_secs - (win_secs % 300);
    let ticks = u128::from(floored) * 10_000_000;
    let payload = format!("{ticks}{TRUSTED_CLIENT_TOKEN}");
    let digest = Sha256::digest(payload.as_bytes());
    let mut hex = String::with_capacity(64);
    for byte in digest {
        let _ = write!(&mut hex, "{byte:02X}");
    }
    hex
}

/// Escape XML special characters and strip invalid XML 1.0 control characters.
fn escape_xml(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\t' | '\n' | '\r' => out.push(ch),
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Build an XML-escaped SSML payload matching the voice persona's prosody spec.
pub fn build_edge_ssml(text: &str, persona: VoicePersona) -> String {
    let spec = persona.spec();
    let escaped = escape_xml(text);
    format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='zh-CN'>\
         <voice name='{}'>\
         <prosody pitch='{}' rate='{}' volume='+0%'>{}</prosody>\
         </voice></speak>",
        spec.edge_voice, spec.pitch, spec.rate, escaped
    )
}

/// Parse a standard RIFF/WAVE 16-bit PCM buffer into an [`AudioClip`].
///
/// Skips unknown chunks (`LIST`, `fact`, `JUNK`, etc.) with proper RIFF 2-byte alignment,
/// validates PCM format (`1` or `0xFFFE` PCM extensible), 16-bit depth, non-zero sample rate
/// and channel count, and rejects truncated or non-RIFF inputs.
pub fn parse_wav_pcm(bytes: &[u8]) -> Result<AudioClip, String> {
    if bytes.len() < 12 {
        return Err("WAV buffer too short (< 12 bytes)".into());
    }
    if &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err("invalid WAV header: expected RIFF/WAVE".into());
    }

    let mut fmt_info: Option<(u32, u16)> = None;
    let mut data_slice: Option<&[u8]> = None;
    let mut offset = 12usize;

    while offset + 8 <= bytes.len() {
        let chunk_id = &bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        let body_start = offset + 8;
        let body_end = body_start
            .checked_add(chunk_size)
            .ok_or_else(|| "WAV chunk size overflow".to_string())?;
        if body_end > bytes.len() {
            return Err(format!(
                "WAV chunk truncated: declared {chunk_size} bytes, only {} remaining",
                bytes.len().saturating_sub(body_start)
            ));
        }

        let body = &bytes[body_start..body_end];
        if chunk_id == b"fmt " {
            if body.len() < 16 {
                return Err("WAV fmt chunk shorter than 16 bytes".into());
            }
            let audio_format = u16::from_le_bytes([body[0], body[1]]);
            let is_pcm = audio_format == 1
                || (audio_format == 0xFFFE
                    && body.len() >= 40
                    && body[24..40] == KSDATAFORMAT_SUBTYPE_PCM);
            if !is_pcm {
                return Err(format!("unsupported WAV audio format: {audio_format} (expected PCM)"));
            }
            let channels = u16::from_le_bytes([body[2], body[3]]);
            let sample_rate = u32::from_le_bytes([body[4], body[5], body[6], body[7]]);
            let bits_per_sample = u16::from_le_bytes([body[14], body[15]]);
            if channels == 0 {
                return Err("WAV channels must be > 0".into());
            }
            if sample_rate == 0 {
                return Err("WAV sample rate must be > 0".into());
            }
            if bits_per_sample != 16 {
                return Err(format!("unsupported WAV bit depth: {bits_per_sample} (expected 16)"));
            }
            fmt_info = Some((sample_rate, channels));
        } else if chunk_id == b"data" {
            data_slice = Some(body);
        }

        // RIFF chunks are padded to even byte boundaries.
        let pad = chunk_size & 1;
        offset = body_end.saturating_add(pad);
    }

    let (sample_rate, channels) =
        fmt_info.ok_or_else(|| "WAV missing required 'fmt ' chunk".to_string())?;
    let data = data_slice.ok_or_else(|| "WAV missing required 'data' chunk".to_string())?;
    if data.is_empty() {
        return Err("WAV 'data' chunk is empty".into());
    }
    let frame_bytes = usize::from(channels) * 2;
    if data.len() % frame_bytes != 0 {
        return Err(format!(
            "WAV PCM byte length {} is not aligned to {frame_bytes}-byte frames",
            data.len()
        ));
    }

    let (chunks, _) = data.as_chunks::<2>();
    let pcm_i16: Vec<i16> = chunks.iter().map(|&b| i16::from_le_bytes(b)).collect();

    Ok(AudioClip { sample_rate, channels, pcm_i16 })
}

/// Normalize streaming RIFF headers emitted by Edge TTS where `RIFF` or `data` sizes
/// are set to streaming sentinels (`0` or `0xFFFF_FFFF`).
fn normalize_streaming_wav(raw: &mut [u8]) {
    if raw.len() < 12 || &raw[0..4] != b"RIFF" || &raw[8..12] != b"WAVE" {
        return;
    }
    let mut offset = 12usize;
    while offset + 8 <= raw.len() {
        let id = [raw[offset], raw[offset + 1], raw[offset + 2], raw[offset + 3]];
        let declared =
            u32::from_le_bytes([raw[offset + 4], raw[offset + 5], raw[offset + 6], raw[offset + 7]]);
        let body_start = offset + 8;
        if &id == b"data" {
            let actual = raw.len().saturating_sub(body_start);
            if (declared == 0 || declared == u32::MAX) && actual > 0 {
                if let Ok(actual_u32) = u32::try_from(actual) {
                    raw[offset + 4..offset + 8].copy_from_slice(&actual_u32.to_le_bytes());
                }
                if let Ok(riff_u32) = u32::try_from(raw.len().saturating_sub(8)) {
                    raw[4..8].copy_from_slice(&riff_u32.to_le_bytes());
                }
            }
            break;
        }
        let size = declared as usize;
        let Some(next) = body_start.checked_add(size).and_then(|v| v.checked_add(size & 1)) else {
            break;
        };
        if next > raw.len() {
            break;
        }
        offset = next;
    }
}

fn tls_config() -> Result<Arc<ClientConfig>, String> {
    static TLS: OnceLock<Result<Arc<ClientConfig>, String>> = OnceLock::new();
    TLS.get_or_init(|| {
        use rustls_platform_verifier::BuilderVerifierExt;
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut config = ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .and_then(|b| b.with_platform_verifier())
            .map_err(|e| format!("TLS verifier init failed: {e}"))?
            .with_no_client_auth();
        config.alpn_protocols = vec![b"http/1.1".to_vec()];
        Ok(Arc::new(config))
    })
    .clone()
}

fn connect_tcp_with_timeout(host: &str, port: u16, timeout: Duration) -> Result<TcpStream, String> {
    let addrs: Vec<_> = (host, port)
        .to_socket_addrs()
        .map_err(|e| format!("DNS resolution failed for {host}:{port}: {e}"))?
        .collect();
    if addrs.is_empty() {
        return Err(format!("no addresses resolved for {host}:{port}"));
    }

    let deadline = Instant::now() + timeout;
    let mut last_err = String::from("connection timed out");
    for addr in addrs {
        let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
            break;
        };
        if remaining.is_zero() {
            break;
        }
        match TcpStream::connect_timeout(&addr, remaining) {
            Ok(stream) => {
                let _ = stream.set_nodelay(true);
                stream
                    .set_read_timeout(Some(timeout))
                    .map_err(|e| format!("failed to set read timeout: {e}"))?;
                stream
                    .set_write_timeout(Some(timeout))
                    .map_err(|e| format!("failed to set write timeout: {e}"))?;
                return Ok(stream);
            }
            Err(e) => {
                last_err = e.to_string();
            }
        }
    }
    Err(format!("TCP connect to {host}:{port} failed: {last_err}"))
}

fn generate_hex_id() -> String {
    static SEQ: AtomicU64 = AtomicU64::new(1);
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos());
    let seed = format!("{}:{}:{seq}", std::process::id(), nanos);
    let digest = Sha256::digest(seed.as_bytes());
    let mut out = String::with_capacity(32);
    for byte in &digest[..16] {
        let _ = write!(&mut out, "{byte:02x}");
    }
    out
}

fn format_utc_iso8601(unix_secs: u64) -> String {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Microsoft Edge ReadAloud Neural WebSocket TTS backend.
#[derive(Debug, Clone)]
pub struct EdgeTts {
    pub timeout: Duration,
}

impl Default for EdgeTts {
    fn default() -> Self {
        Self { timeout: Duration::from_millis(2500) }
    }
}

impl EdgeTts {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }
}

impl TtsBackend for EdgeTts {
    fn name(&self) -> &'static str {
        "edge"
    }

    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("empty text".into());
        }

        let unix_secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let gec = sec_ms_gec(unix_secs);
        let conn_id = generate_hex_id();
        let req_id = generate_hex_id();
        let url = format!(
            "wss://{EDGE_HOST}/consumer/speech/synthesize/readaloud/edge/v1\
             ?TrustedClientToken={TRUSTED_CLIENT_TOKEN}\
             &Sec-MS-GEC={gec}\
             &Sec-MS-GEC-Version={SEC_MS_GEC_VERSION}\
             &ConnectionId={conn_id}"
        );

        let tcp = connect_tcp_with_timeout(EDGE_HOST, EDGE_PORT, self.timeout)?;
        let tls = tls_config()?;
        let server_name = ServerName::try_from(EDGE_HOST.to_string())
            .map_err(|e| format!("invalid TLS host: {e}"))?;
        let conn = ClientConnection::new(tls, server_name)
            .map_err(|e| format!("TLS connection init failed: {e}"))?;
        let tls_stream = StreamOwned::new(conn, tcp);

        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| format!("invalid Edge TTS WS request: {e}"))?;
        {
            let headers = request.headers_mut();
            for (name, val) in [
                ("Origin", "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold"),
                ("Pragma", "no-cache"),
                ("Cache-Control", "no-cache"),
                (
                    "User-Agent",
                    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
                     (KHTML, like Gecko) Chrome/130.0.0.0 Safari/537.36 Edg/130.0.0.0",
                ),
                ("Accept-Language", "en-US,en;q=0.9"),
            ] {
                let parsed = val
                    .parse()
                    .map_err(|e| format!("invalid WS header {name}: {e}"))?;
                headers.insert(name, parsed);
            }
        }

        let ws_cfg = WebSocketConfig::default();
        let (mut ws, _resp) = tungstenite::client::client_with_config(request, tls_stream, Some(ws_cfg))
            .map_err(|e| format!("Edge TTS WebSocket handshake failed: {e}"))?;

        let ts = format_utc_iso8601(unix_secs);
        let speech_cfg = format!(
            "X-Timestamp:{ts}\r\n\
             Content-Type:application/json; charset=utf-8\r\n\
             Path:speech.config\r\n\r\n\
             {{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\
             \"sentenceBoundaryEnabled\":\"false\",\"wordBoundaryEnabled\":\"false\"}},\
             \"outputFormat\":\"{EDGE_OUTPUT_FORMAT}\"}}}}}}}}"
        );
        ws.send(Message::Text(speech_cfg.into()))
            .map_err(|e| format!("Edge TTS send speech.config failed: {e}"))?;

        let ssml = build_edge_ssml(trimmed, persona);
        let ssml_msg = format!(
            "X-RequestId:{req_id}\r\n\
             Content-Type:application/ssml+xml\r\n\
             X-Timestamp:{ts}\r\n\
             Path:ssml\r\n\r\n\
             {ssml}"
        );
        ws.send(Message::Text(ssml_msg.into()))
            .map_err(|e| format!("Edge TTS send ssml failed: {e}"))?;

        let mut acc = EdgeAudioAccumulator::new(MAX_HTTP_RESPONSE_BYTES);
        let overall_deadline = Instant::now() + self.timeout.saturating_mul(6);

        loop {
            if Instant::now() > overall_deadline {
                return Err("Edge TTS synthesis exceeded overall deadline".into());
            }
            match ws.read() {
                Ok(Message::Binary(bin)) => {
                    acc.push_binary(&bin)?;
                }
                Ok(Message::Text(txt)) => {
                    if acc.push_text(&txt) {
                        break;
                    }
                }
                Ok(Message::Ping(payload)) => {
                    let _ = ws.send(Message::Pong(payload));
                }
                Ok(Message::Close(_)) => break,
                Ok(Message::Pong(_) | Message::Frame(_)) => {}
                Err(tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed) => {
                    break;
                }
                Err(e) => {
                    return Err(format!("Edge TTS read failed: {e}"));
                }
            }
        }

        let _ = ws.close(None);
        acc.finish()
    }
}

struct EdgeAudioAccumulator {
    raw_audio: Vec<u8>,
    max_bytes: usize,
    turn_ended: bool,
}

impl EdgeAudioAccumulator {
    fn new(max_bytes: usize) -> Self {
        Self { raw_audio: Vec::new(), max_bytes, turn_ended: false }
    }

    fn push_binary(&mut self, bin: &[u8]) -> Result<(), String> {
        if bin.len() < 2 {
            return Ok(());
        }
        let header_len = u16::from_be_bytes([bin[0], bin[1]]) as usize;
        let audio_start = 2usize.saturating_add(header_len);
        if audio_start > bin.len() {
            return Ok(());
        }
        let header = &bin[2..audio_start];
        if header_contains_audio_path(header) {
            let chunk = &bin[audio_start..];
            if self.raw_audio.len().saturating_add(chunk.len()) > self.max_bytes {
                return Err("Edge TTS audio stream exceeded maximum allowed size".into());
            }
            self.raw_audio.extend_from_slice(chunk);
        }
        Ok(())
    }

    fn push_text(&mut self, txt: &str) -> bool {
        if txt.contains("Path:turn.end") {
            self.turn_ended = true;
            return true;
        }
        false
    }

    fn finish(mut self) -> Result<AudioClip, String> {
        if !self.turn_ended {
            return Err("Edge TTS stream closed before turn.end".into());
        }
        if self.raw_audio.is_empty() {
            return Err("Edge TTS returned no audio data".into());
        }
        normalize_streaming_wav(&mut self.raw_audio);
        parse_wav_pcm(&self.raw_audio)
    }
}

fn header_contains_audio_path(header: &[u8]) -> bool {
    let text = String::from_utf8_lossy(header);
    text.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower == "path:audio" || lower.starts_with("path:audio;")
    })
}

/// Windows SAPI5 local offline TTS fallback.
#[derive(Debug, Clone, Default)]
pub struct SapiTts;

#[cfg(windows)]
struct TempFileGuard(std::path::PathBuf);

#[cfg(windows)]
impl Drop for TempFileGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

impl TtsBackend for SapiTts {
    fn name(&self) -> &'static str {
        "sapi5"
    }

    #[cfg(windows)]
    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        use std::os::windows::process::CommandExt;
        use std::process::{Command, Stdio};

        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const SAPI_TIMEOUT: Duration = Duration::from_secs(15);

        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("empty text".into());
        }

        let spec = persona.spec();
        let wav_path = std::env::temp_dir().join(format!("finny_sapi_{}.wav", generate_hex_id()));
        let guard = TempFileGuard(wav_path.clone());

        let script = r#"
Add-Type -AssemblyName System.Speech
$s = New-Object System.Speech.Synthesis.SpeechSynthesizer
try {
    $gender = if ($env:FINNY_TTS_GENDER -eq 'Male') {
        [System.Speech.Synthesis.VoiceGender]::Male
    } else {
        [System.Speech.Synthesis.VoiceGender]::Female
    }
    try {
        $s.SelectVoiceByHints($gender, [System.Speech.Synthesis.VoiceAge]::NotSet, 0, [System.Globalization.CultureInfo]::GetCultureInfo('zh-CN'))
    } catch {
        try { $s.SelectVoiceByHints($gender) } catch {}
    }
    $rate = [int]$env:FINNY_TTS_RATE
    if ($rate -lt -10) { $rate = -10 }
    if ($rate -gt 10) { $rate = 10 }
    $s.Rate = $rate
    $s.SetOutputToWaveFile($env:FINNY_TTS_OUT)
    $s.Speak($env:FINNY_TTS_TEXT)
} finally {
    $s.Dispose()
}
"#;

        let mut child = Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-Command",
                script,
            ])
            .env("FINNY_TTS_TEXT", trimmed)
            .env("FINNY_TTS_OUT", &guard.0)
            .env("FINNY_TTS_GENDER", spec.sapi_gender)
            .env("FINNY_TTS_RATE", spec.sapi_rate.clamp(-10, 10).to_string())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("failed to launch Windows SAPI5 synthesizer: {e}"))?;

        let stderr_reader = child.stderr.take().map(|mut err_pipe| {
            std::thread::spawn(move || {
                let mut buf = String::new();
                let _ = err_pipe.read_to_string(&mut buf);
                buf
            })
        });

        let deadline = Instant::now() + SAPI_TIMEOUT;
        let status = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st,
                Ok(None) => {
                    if Instant::now() >= deadline {
                        let _ = child.kill();
                        let _ = child.wait();
                        if let Some(handle) = stderr_reader {
                            let _ = handle.join();
                        }
                        return Err("Windows SAPI5 synthesis timed out".into());
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    if let Some(handle) = stderr_reader {
                        let _ = handle.join();
                    }
                    return Err(format!("Windows SAPI5 wait failed: {e}"));
                }
            }
        };

        let stderr = stderr_reader
            .and_then(|handle| handle.join().ok())
            .unwrap_or_default();

        if !status.success() {
            return Err(format!(
                "Windows SAPI5 exited with status {status}: {}",
                stderr.trim()
            ));
        }

        let bytes = std::fs::read(&guard.0)
            .map_err(|e| format!("failed to read Windows SAPI5 WAV output: {e}"))?;
        parse_wav_pcm(&bytes)
    }

    #[cfg(not(windows))]
    fn synthesize(&self, _text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
        Err("Windows SAPI5 is only available on Windows".into())
    }
}

/// Optional OpenAI-compatible `/v1/audio/speech` HTTP/HTTPS TTS backend.
#[derive(Debug, Clone)]
pub struct CustomHttpTts {
    pub url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub voice_override: Option<String>,
    pub timeout: Duration,
}

impl CustomHttpTts {
    pub fn from_settings(settings: &CompanionSettings) -> Option<Self> {
        let url = settings.custom_tts_url.as_deref()?.trim();
        if url.is_empty() {
            return None;
        }
        let model = settings
            .custom_tts_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .unwrap_or("tts-1")
            .to_string();
        let api_key = settings
            .custom_tts_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);
        let voice_override = settings
            .custom_tts_voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned);

        Some(Self {
            url: url.to_string(),
            api_key,
            model,
            voice_override,
            timeout: Duration::from_millis(5000),
        })
    }
}

struct ParsedHttpUrl {
    https: bool,
    host: String,
    host_header: String,
    port: u16,
    path_and_query: String,
}

fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, String> {
    let trimmed = url.trim();
    if trimmed.contains(['\r', '\n']) {
        return Err("custom TTS URL contains invalid control characters".into());
    }
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("custom TTS URL must start with http:// or https://: {trimmed}"));
    };

    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) if rest.as_bytes()[idx] == b'?' => (&rest[..idx], format!("/{}", &rest[idx..])),
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("custom TTS URL missing host".into());
    }

    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open
            .find(']')
            .ok_or_else(|| "invalid IPv6 host in custom TTS URL".to_string())?;
        let host = after_open[..close].to_string();
        let rem = &after_open[close + 1..];
        let port = if let Some(p) = rem.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| format!("invalid port in URL: {p}"))?
        } else if rem.is_empty() {
            default_port
        } else {
            return Err("invalid authority in custom TTS URL".into());
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| format!("invalid port in URL: {p}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if host.is_empty() {
        return Err("custom TTS URL host is empty".into());
    }

    let host_header = if port == default_port {
        if host.contains(':') { format!("[{host}]") } else { host.clone() }
    } else if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    };

    Ok(ParsedHttpUrl { https, host, host_header, port, path_and_query })
}

fn read_bounded<R: Read>(reader: &mut R, limit: usize) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if out.len().saturating_add(n) > limit {
                    return Err("HTTP response exceeded maximum allowed size".into());
                }
                out.extend_from_slice(&buf[..n]);
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => {
                if out.is_empty() {
                    return Err(format!("HTTP read failed: {e}"));
                }
                // TLS peers sometimes close without close_notify after sending full body.
                if e.kind() == std::io::ErrorKind::UnexpectedEof {
                    break;
                }
                return Err(format!("HTTP read failed: {e}"));
            }
        }
    }
    Ok(out)
}

fn decode_chunked_body(mut body: &[u8]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    loop {
        let Some(crlf) = body.windows(2).position(|w| w == b"\r\n") else {
            return Err("malformed chunked HTTP response: missing chunk size CRLF".into());
        };
        let size_line = std::str::from_utf8(&body[..crlf])
            .map_err(|_| "invalid UTF-8 in chunk size".to_string())?;
        let hex_part = size_line.split(';').next().unwrap_or("").trim();
        let chunk_len = usize::from_str_radix(hex_part, 16)
            .map_err(|_| format!("invalid HTTP chunk size: {hex_part}"))?;
        body = &body[crlf + 2..];
        if chunk_len == 0 {
            break;
        }
        let Some(end) = chunk_len.checked_add(2) else {
            return Err("HTTP chunk size overflow".into());
        };
        if body.len() < end {
            return Err("truncated HTTP chunk body".into());
        }
        if &body[chunk_len..end] != b"\r\n" {
            return Err("malformed HTTP chunk terminator: expected CRLF".into());
        }
        if out.len().saturating_add(chunk_len) > MAX_HTTP_RESPONSE_BYTES {
            return Err("chunked HTTP response exceeded maximum allowed size".into());
        }
        out.extend_from_slice(&body[..chunk_len]);
        body = &body[end..];
    }
    Ok(out)
}

impl TtsBackend for CustomHttpTts {
    fn name(&self) -> &'static str {
        "custom_http"
    }

    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("empty text".into());
        }

        let parsed = parse_http_url(&self.url)?;
        let voice = self.voice_override.as_deref().unwrap_or_else(|| persona.id());
        let body = serde_json::to_vec(&json!({
            "model": self.model,
            "input": trimmed,
            "voice": voice,
            "response_format": "wav",
        }))
        .map_err(|e| format!("failed to serialize custom TTS request: {e}"))?;

        let mut req_head = format!(
            "POST {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Content-Type: application/json\r\n\
             Content-Length: {}\r\n\
             Accept: audio/wav, application/octet-stream\r\n\
             Connection: close\r\n",
            parsed.path_and_query,
            parsed.host_header,
            body.len()
        );
        if let Some(ref key) = self.api_key {
            if key.contains(['\r', '\n']) {
                return Err("custom TTS API key contains invalid control characters".into());
            }
            let _ = write!(&mut req_head, "Authorization: Bearer {key}\r\n");
        }
        req_head.push_str("\r\n");
        let mut req_buf = Vec::with_capacity(req_head.len() + body.len());
        req_buf.extend_from_slice(req_head.as_bytes());
        req_buf.extend_from_slice(&body);

        let tcp = connect_tcp_with_timeout(&parsed.host, parsed.port, self.timeout)?;
        let raw_response = if parsed.https {
            let tls = tls_config()?;
            let server_name = ServerName::try_from(parsed.host.clone())
                .map_err(|e| format!("invalid TLS host: {e}"))?;
            let conn = ClientConnection::new(tls, server_name)
                .map_err(|e| format!("TLS init failed: {e}"))?;
            let mut stream = StreamOwned::new(conn, tcp);
            stream
                .write_all(&req_buf)
                .and_then(|()| stream.flush())
                .map_err(|e| format!("custom TTS HTTPS write failed: {e}"))?;
            read_bounded(&mut stream, MAX_HTTP_RESPONSE_BYTES)?
        } else {
            let mut stream = tcp;
            stream
                .write_all(&req_buf)
                .and_then(|()| stream.flush())
                .map_err(|e| format!("custom TTS HTTP write failed: {e}"))?;
            read_bounded(&mut stream, MAX_HTTP_RESPONSE_BYTES)?
        };

        let header_end = raw_response
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .ok_or_else(|| "custom TTS response missing HTTP header terminator".to_string())?;
        let head_str = String::from_utf8_lossy(&raw_response[..header_end]);
        let status_line = head_str.lines().next().unwrap_or("");
        let status_code = status_line
            .split_whitespace()
            .nth(1)
            .and_then(|s| s.parse::<u16>().ok())
            .ok_or_else(|| format!("malformed HTTP status line: {status_line}"))?;
        if !(200..300).contains(&status_code) {
            return Err(format!("custom TTS HTTP error {status_code}"));
        }

        let is_chunked = head_str.lines().skip(1).any(|line| {
            line.split_once(':').is_some_and(|(k, v)| {
                k.trim().eq_ignore_ascii_case("transfer-encoding")
                    && v.to_ascii_lowercase().contains("chunked")
            })
        });

        let payload = &raw_response[header_end + 4..];
        let mut wav_bytes = if is_chunked {
            decode_chunked_body(payload)?
        } else {
            payload.to_vec()
        };

        normalize_streaming_wav(&mut wav_bytes);
        parse_wav_pcm(&wav_bytes)
    }
}

/// Ordered fallback chain: Custom HTTP (if configured) -> Edge Neural -> Windows SAPI5.
pub struct FallbackTts {
    backends: Vec<Arc<dyn TtsBackend>>,
}

impl FallbackTts {
    pub fn new(backends: Vec<Arc<dyn TtsBackend>>) -> Self {
        Self { backends }
    }

    pub fn from_settings(settings: &CompanionSettings) -> Self {
        let mut backends: Vec<Arc<dyn TtsBackend>> = Vec::with_capacity(3);
        if let Some(custom) = CustomHttpTts::from_settings(settings) {
            backends.push(Arc::new(custom));
        }
        backends.push(Arc::new(EdgeTts::default()));
        backends.push(Arc::new(SapiTts));
        Self { backends }
    }
}

impl TtsBackend for FallbackTts {
    fn name(&self) -> &'static str {
        "fallback"
    }

    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        if text.trim().is_empty() {
            return Err("empty speech text".into());
        }
        if self.backends.is_empty() {
            return Err("no TTS backends configured".into());
        }
        let mut errors = Vec::new();
        for backend in &self.backends {
            match backend.synthesize(text, persona) {
                Ok(clip) if !clip.is_empty() => return Ok(clip),
                Ok(_) => errors.push(format!("{}: returned empty audio clip", backend.name())),
                Err(err) => errors.push(format!("{}: {err}", backend.name())),
            }
        }
        Err(format!("all TTS backends failed: {}", errors.join("; ")))
    }
}

/// Reloadable TTS engine wrapping a [`TtsBackend`] (defaults to [`FallbackTts`]).
pub struct TtsEngine {
    inner: RwLock<Arc<dyn TtsBackend>>,
}

impl TtsEngine {
    pub fn from_settings(settings: &CompanionSettings) -> Self {
        Self::with_backend(Arc::new(FallbackTts::from_settings(settings)))
    }

    pub fn with_backend(backend: Arc<dyn TtsBackend>) -> Self {
        Self { inner: RwLock::new(backend) }
    }

    pub fn reload(&self, settings: &CompanionSettings) {
        let next: Arc<dyn TtsBackend> = Arc::new(FallbackTts::from_settings(settings));
        *self.inner.write().unwrap_or_else(|e| e.into_inner()) = next;
    }
}

impl TtsBackend for TtsEngine {
    fn name(&self) -> &'static str {
        "engine"
    }

    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        let backend = self.inner.read().unwrap_or_else(|e| e.into_inner()).clone();
        backend.synthesize(text, persona)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn build_test_wav(sample_rate: u32, channels: u16, samples: &[i16], extra_chunk: bool) -> Vec<u8> {
        let data_bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let mut body = Vec::new();
        body.extend_from_slice(b"WAVE");

        // fmt chunk (16 bytes PCM)
        body.extend_from_slice(b"fmt ");
        body.extend_from_slice(&16u32.to_le_bytes());
        body.extend_from_slice(&1u16.to_le_bytes()); // PCM
        body.extend_from_slice(&channels.to_le_bytes());
        body.extend_from_slice(&sample_rate.to_le_bytes());
        let byte_rate = sample_rate * u32::from(channels) * 2;
        body.extend_from_slice(&byte_rate.to_le_bytes());
        let block_align = channels * 2;
        body.extend_from_slice(&block_align.to_le_bytes());
        body.extend_from_slice(&16u16.to_le_bytes());

        if extra_chunk {
            // Odd-sized LIST chunk to test skipping and even-byte padding
            let list_payload = b"INFOnote!"; // 9 bytes (needs 1 pad byte)
            body.extend_from_slice(b"LIST");
            body.extend_from_slice(&(list_payload.len() as u32).to_le_bytes());
            body.extend_from_slice(list_payload);
            body.push(0); // pad byte
        }

        // data chunk
        body.extend_from_slice(b"data");
        body.extend_from_slice(&(data_bytes.len() as u32).to_le_bytes());
        body.extend_from_slice(&data_bytes);

        let mut wav = Vec::with_capacity(8 + body.len());
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(body.len() as u32).to_le_bytes());
        wav.extend_from_slice(&body);
        wav
    }

    #[test]
    fn test_edge_ssml_escapes_xml_and_sets_prosody() {
        let ssml = build_edge_ssml("1 < 2 & 3 > 0 \"ok\" 'hi'", VoicePersona::FemaleCute);
        let spec = VoicePersona::FemaleCute.spec();
        assert!(ssml.contains(spec.edge_voice), "missing voice in {ssml}");
        assert!(
            ssml.contains(&format!("rate='{}'", spec.rate))
                || ssml.contains(&format!("rate=\"{}\"", spec.rate)),
            "missing rate in {ssml}"
        );
        assert!(
            ssml.contains(&format!("pitch='{}'", spec.pitch))
                || ssml.contains(&format!("pitch=\"{}\"", spec.pitch)),
            "missing pitch in {ssml}"
        );
        assert!(ssml.contains("1 &lt; 2 &amp; 3 &gt; 0"), "missing XML escaping in {ssml}");
        assert!(!ssml.contains("1 < 2"), "raw '<' leaked into SSML: {ssml}");
        assert!(!ssml.contains("2 & 3"), "raw '&' leaked into SSML: {ssml}");
    }

    #[test]
    fn test_sec_ms_gec_token_is_64_hex_upper() {
        let token = sec_ms_gec(1_700_000_000);
        assert_eq!(token.len(), 64);
        assert!(
            token.bytes().all(|b| matches!(b, b'0'..=b'9' | b'A'..=b'F')),
            "token must be uppercase hex: {token}"
        );
        // 1_700_000_000 + 11_644_473_600 = 13_344_473_600; 13_344_473_600 % 300 = 200.
        // Same 5-minute window: [1_699_999_800, 1_700_000_099].
        assert_eq!(token, sec_ms_gec(1_700_000_099));
        assert_ne!(token, sec_ms_gec(1_700_000_100));
    }

    #[test]
    fn test_utc_iso8601_formatting() {
        assert_eq!(format_utc_iso8601(0), "1970-01-01T00:00:00.000Z");
        assert_eq!(format_utc_iso8601(1_700_000_000), "2023-11-14T22:13:20.000Z");
    }

    #[test]
    fn test_wav_pcm_parser_extracts_samples_and_rejects_garbage() {
        let samples = vec![0i16, 1200, -1200, i16::MAX, i16::MIN, 42];
        let wav = build_test_wav(24_000, 1, &samples, true);
        let clip = parse_wav_pcm(&wav).expect("valid 24kHz mono WAV should parse");
        assert_eq!(clip.sample_rate, 24_000);
        assert_eq!(clip.channels, 1);
        assert_eq!(clip.pcm_i16, samples);

        // Streaming RIFF sentinel normalization works for Edge TTS streams
        let mut streaming = build_test_wav(24_000, 1, &samples, false);
        streaming[4..8].copy_from_slice(&u32::MAX.to_le_bytes());
        streaming[40..44].copy_from_slice(&u32::MAX.to_le_bytes());
        assert!(parse_wav_pcm(&streaming).is_err(), "unnormalized streaming sentinel rejected by strict parser");
        normalize_streaming_wav(&mut streaming);
        assert_eq!(parse_wav_pcm(&streaming).unwrap().pcm_i16, samples);

        // Reject garbage, empty, non-RIFF, and truncated WAVs
        assert!(parse_wav_pcm(b"").is_err());
        assert!(parse_wav_pcm(b"not a wav file at all").is_err());
        assert!(parse_wav_pcm(&wav[..20]).is_err());
        assert!(parse_wav_pcm(&wav[..wav.len() - 3]).is_err());
    }

    #[test]
    fn test_fallback_tts_recovers_when_primary_fails() {
        struct FailBackend;
        impl TtsBackend for FailBackend {
            fn name(&self) -> &'static str {
                "failing_primary"
            }
            fn synthesize(&self, _text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                Err("simulated primary failure".into())
            }
        }

        struct OkBackend;
        impl TtsBackend for OkBackend {
            fn name(&self) -> &'static str {
                "ok_fallback"
            }
            fn synthesize(&self, _text: &str, _persona: VoicePersona) -> Result<AudioClip, String> {
                Ok(AudioClip {
                    sample_rate: 24_000,
                    channels: 1,
                    pcm_i16: vec![10, 20, 30, 40],
                })
            }
        }

        let chain = FallbackTts::new(vec![Arc::new(FailBackend), Arc::new(OkBackend)]);
        let clip = chain
            .synthesize("你好小鳍", VoicePersona::FemaleCute)
            .expect("fallback backend should recover");
        assert_eq!(clip.sample_rate, 24_000);
        assert_eq!(clip.pcm_i16, vec![10, 20, 30, 40]);
    }

    #[test]
    fn test_custom_http_tts_posts_json_and_decodes_wav() {
        let expected_samples = vec![100i16, -200, 300, -400];
        let wav = build_test_wav(24_000, 1, &expected_samples, false);
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let wav_for_server = wav.clone();
        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept client");
            let mut req = Vec::new();
            let mut tmp = [0u8; 1024];
            let mut expected_total: Option<usize> = None;
            loop {
                if let Some(total) = expected_total {
                    if req.len() >= total {
                        break;
                    }
                }
                let n = sock.read(&mut tmp).expect("read request");
                if n == 0 {
                    break;
                }
                req.extend_from_slice(&tmp[..n]);
                if expected_total.is_none() {
                    if let Some(header_end) = req.windows(4).position(|w| w == b"\r\n\r\n") {
                        let headers = String::from_utf8_lossy(&req[..header_end]);
                        let content_len = headers
                            .lines()
                            .skip(1)
                            .find_map(|line| {
                                let (k, v) = line.split_once(':')?;
                                if k.trim().eq_ignore_ascii_case("content-length") {
                                    v.trim().parse::<usize>().ok()
                                } else {
                                    None
                                }
                            })
                            .unwrap_or(0);
                        expected_total = Some(header_end + 4 + content_len);
                    }
                }
            }
            let req_text = String::from_utf8_lossy(&req).into_owned();
            assert!(req_text.starts_with("POST /v1/audio/speech HTTP/1.1\r\n"));
            assert!(req_text.contains("Authorization: Bearer test-token\r\n"));
            assert!(req_text.contains("\"response_format\":\"wav\""));
            assert!(req_text.contains("\"voice\":\"male_cool\""));
            assert!(req_text.contains("\"model\":\"cosyvoice\""));

            let resp_head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: audio/wav\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                wav_for_server.len()
            );
            sock.write_all(resp_head.as_bytes()).unwrap();
            sock.write_all(&wav_for_server).unwrap();
            sock.flush().unwrap();
        });

        let settings = CompanionSettings {
            custom_tts_url: Some(format!("http://{addr}/v1/audio/speech")),
            custom_tts_key: Some("test-token".into()),
            custom_tts_model: Some("cosyvoice".into()),
            custom_tts_voice: None,
            ..CompanionSettings::default()
        };
        let custom = CustomHttpTts::from_settings(&settings).expect("custom TTS built");
        let clip = custom
            .synthesize("测试语音", VoicePersona::MaleCool)
            .expect("custom HTTP TTS should decode WAV");
        assert_eq!(clip.sample_rate, 24_000);
        assert_eq!(clip.channels, 1);
        assert_eq!(clip.pcm_i16, expected_samples);
        server.join().unwrap();
    }

    fn build_edge_binary_frame(header: &str, payload: &[u8]) -> Vec<u8> {
        let header_bytes = header.as_bytes();
        let mut frame = Vec::with_capacity(2 + header_bytes.len() + payload.len());
        frame.extend_from_slice(&(header_bytes.len() as u16).to_be_bytes());
        frame.extend_from_slice(header_bytes);
        frame.extend_from_slice(payload);
        frame
    }

    #[test]
    fn test_decode_chunked_body_rejects_overflow_and_bad_terminator() {
        // Overflowing chunk sizes must return Err cleanly without panicking.
        let overflow_max = b"ffffffffffffffff\r\nabc\r\n0\r\n\r\n";
        assert!(decode_chunked_body(overflow_max).is_err());

        let overflow_max_minus_1 = b"fffffffffffffffe\r\nabc\r\n0\r\n\r\n";
        assert!(decode_chunked_body(overflow_max_minus_1).is_err());

        // Non-CRLF chunk terminator must be rejected.
        let bad_term = b"3\r\nabcXX0\r\n\r\n";
        assert!(decode_chunked_body(bad_term).is_err());

        // Valid multi-chunk payload decodes cleanly.
        let valid = b"4\r\nRIFF\r\n4\r\nWAVE\r\n0\r\n\r\n";
        assert_eq!(decode_chunked_body(valid).unwrap(), b"RIFFWAVE");
    }

    #[test]
    fn test_edge_stream_rejects_premature_close_before_turn_end() {
        let samples = vec![10i16, -20, 30, -40];
        let wav = build_test_wav(24_000, 1, &samples, false);
        let frame = build_edge_binary_frame("X-RequestId:abc\r\nPath:audio\r\n", &wav);

        // Premature disconnect without Path:turn.end must fail so FallbackTts triggers SAPI5.
        let mut premature = EdgeAudioAccumulator::new(MAX_HTTP_RESPONSE_BYTES);
        premature.push_binary(&frame).unwrap();
        let err = premature.finish().expect_err("premature close must error");
        assert!(err.contains("turn.end"), "unexpected error: {err}");

        // Complete stream with Path:turn.end succeeds.
        let mut complete = EdgeAudioAccumulator::new(MAX_HTTP_RESPONSE_BYTES);
        complete.push_binary(&frame).unwrap();
        assert!(complete.push_text("X-RequestId:abc\r\nPath:turn.end\r\n\r\n"));
        let clip = complete.finish().expect("complete stream should decode");
        assert_eq!(clip.pcm_i16, samples);
    }

    #[test]
    fn test_edge_stream_rejects_oversized_audio() {
        let mut acc = EdgeAudioAccumulator::new(64);
        let big_frame = build_edge_binary_frame("Path:audio\r\n", &[0u8; 100]);
        let err = acc.push_binary(&big_frame).expect_err("oversized stream must fail");
        assert!(err.contains("maximum allowed size"), "unexpected error: {err}");
    }
}
