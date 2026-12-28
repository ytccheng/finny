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
use std::sync::atomic::{AtomicI64, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tungstenite::client::IntoClientRequest;
use tungstenite::protocol::WebSocketConfig;
use tungstenite::Message;

/// Microsoft Edge ReadAloud trusted client token.
pub const TRUSTED_CLIENT_TOKEN: &str = "6A5AA1D4EAFF4E9FB37E23D68491D6F4";
/// Sec-MS-GEC v2 protocol version header/query value (aligned with rany2/edge-tts 7.4.3 / Edge 143).
pub const SEC_MS_GEC_VERSION: &str = "2-143.0.3650.75";
const EDGE_PRIMARY_WSS: &str = "wss://speech.platform.bing.com/consumer/speech/synthesize/readaloud/edge/v1";
const EDGE_FALLBACK_WSS: &str = "wss://api.msedgeservices.com/tts/cognitiveservices/websocket/v1";
const EDGE_USER_AGENT: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 \
    (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36 Edg/143.0.0.0";
const WIN_EPOCH_OFFSET_SECS: u64 = 11_644_473_600;
const EDGE_OUTPUT_FORMAT: &str = "audio-24khz-48kbitrate-mono-mp3";
const MAX_HTTP_RESPONSE_BYTES: usize = 32 * 1024 * 1024;

/// Global clock skew offset (server_unix_secs - local_unix_secs) updated from HTTP 403 Date headers.
static CLOCK_SKEW_SECS: AtomicI64 = AtomicI64::new(0);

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

/// Edge ReadAloud Sec-MS-GEC v2 DRM token generator (CS64 + custom-salted SHA-256).
/// Matches `rany2/edge-tts` v7.4.3 `generate_sec_ms_gec_v2` bit-for-bit.
mod edge_drm_v2 {
    const SHA256_INITIAL: [u32; 8] = [
        0x6A09E667, 0xBB67AE85, 0x3C6EF372, 0xA54FF53A,
        0x510E527F, 0x9B05688C, 0x1F83D9AB, 0x5BE0CD19,
    ];
    const SHA256_STATE: [u32; 8] = [
        0xFD9FBEA2, 0x91243CE7, 0xBE499094, 0xCD2E1E0A,
        0x6C006F49, 0x04BD35AB, 0xFEB0A7E4, 0x03EFFBD2,
    ];
    const SHA256_SCHEDULE: [u32; 14] = [
        0xEB24BF9E, 0x1558691F, 0xA0C09EE2, 0x0CFA32BA,
        0xA622EE8C, 0xD1DD9491, 0xC0DD25A0, 0xF9E70AB6,
        0xF0C31573, 0x7058CE4E, 0x7188E606, 0x00E5AB33,
        0xD258B060, 0x72766564,
    ];
    const SHA256_K: [u32; 64] = [
        0x428A2F98, 0x71374491, 0xB5C0FBCF, 0xE9B5DBA5, 0x3956C25B, 0x59F111F1, 0x923F82A4, 0xAB1C5ED5,
        0xD807AA98, 0x12835B01, 0x243185BE, 0x550C7DC3, 0x72BE5D74, 0x80DEB1FE, 0x9BDC06A7, 0xC19BF174,
        0xE49B69C1, 0xEFBE4786, 0x0FC19DC6, 0x240CA1CC, 0x2DE92C6F, 0x4A7484AA, 0x5CB0A9DC, 0x76F988DA,
        0x983E5152, 0xA831C66D, 0xB00327C8, 0xBF597FC7, 0xC6E00BF3, 0xD5A79147, 0x06CA6351, 0x14292967,
        0x27B70A85, 0x2E1B2138, 0x4D2C6DFC, 0x53380D13, 0x650A7354, 0x766A0ABB, 0x81C2C92E, 0x92722C85,
        0xA2BFE8A1, 0xA81A664B, 0xC24B8B70, 0xC76C51A3, 0xD192E819, 0xD6990624, 0xF40E3585, 0x106AA070,
        0x19A4C116, 0x1E376C08, 0x2748774C, 0x34B0BCB5, 0x391C0CB3, 0x4ED8AA4A, 0x5B9CCA4F, 0x682E6FF3,
        0x748F82EE, 0x78A5636F, 0x84C87814, 0x8CC70208, 0x90BEFFFA, 0xA4506CEB, 0xBEF9A3F7, 0xC67178F2,
    ];
    const SHA256_ADJUSTMENT: u32 = 0xC9DC06A7;
    const SHA256_SIGMA0_ADJUSTMENT: u32 = 0x059C0B80;
    const SHA256_SIGMA1_ADJUSTMENT: u32 = 0x000B92C0;

    const CS64_COEFFICIENTS: [(u32, u32); 14] = [
        (0xE82E91B1, 0xB32700D0),
        (0x44DE24C6, 0x88DFF51D),
        (0x3BEB65BC, 0x29514038),
        (0xC89C5933, 0xB328CBDF),
        (0x8D1EC211, 0xD405B4D5),
        (0x314EF5D5, 0x26E55F3C),
        (0xE92491B1, 0x607801C6),
        (0xF0A5B9D5, 0x82B2C1FB),
        (0x06064CF3, 0xFA51A3DA),
        (0xDA79FA60, 0x207CC464),
        (0xBED20560, 0x3C3C74F3),
        (0x89F9C9F8, 0xD2D14B61),
        (0x35FA38C6, 0xBB04A2C1),
        (0xCB49E3C6, 0xC5626167),
    ];
    const CS64_FACTOR: u32 = 0x82893933;
    const CS64_ADJUSTMENT0: u32 = 0xF2F90B1A;
    const CS64_ADJUSTMENT1: u32 = 0x0B1A0000;

    #[inline]
    fn rol16(v: u32) -> u32 {
        v.rotate_left(16)
    }

    #[inline]
    fn sigma0(v: u32) -> u32 {
        v.rotate_right(7) ^ v.rotate_right(18) ^ (v >> 3)
    }

    #[inline]
    fn sigma1(v: u32) -> u32 {
        v.rotate_right(17) ^ v.rotate_right(19) ^ (v >> 10)
    }

    fn sha256_rounds(state: [u32; 8], words: &[u32; 64], first_round: usize) -> [u32; 8] {
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = state;
        for idx in first_round..64 {
            let k = if first_round == 14 && idx == 14 {
                SHA256_ADJUSTMENT
            } else {
                SHA256_K[idx]
            };
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = g ^ (e & (f ^ g));
            let t1 = h
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(k)
                .wrapping_add(words[idx]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) | (c & (a | b));
            let t2 = s0.wrapping_add(maj);

            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        [a, b, c, d, e, f, g, h]
    }

    fn expand_schedule(words: &mut [u32; 64], first_word: usize) {
        for idx in first_word..64 {
            words[idx] = sigma1(words[idx - 2])
                .wrapping_add(words[idx - 7])
                .wrapping_add(sigma0(words[idx - 15]))
                .wrapping_add(words[idx - 16]);
        }
    }

    fn sha256_init(head: &[u8]) -> [u32; 8] {
        let mut words = [0u32; 64];
        words[14] = ((head[0] as u32) << 16) | ((head[1] as u32) << 8) | (head[2] as u32);
        words[15] = u32::from_be_bytes([head[3], head[4], head[5], head[6]]);
        for idx in 16..30 {
            let mut v = SHA256_SCHEDULE[idx - 16];
            if idx >= 16 {
                let s1 = if idx == 16 {
                    sigma1(words[idx - 2]) ^ SHA256_SIGMA1_ADJUSTMENT
                } else {
                    sigma1(words[idx - 2])
                };
                v = v.wrapping_add(s1);
            }
            if idx >= 21 {
                v = v.wrapping_add(words[idx - 7]);
            }
            if idx >= 29 {
                let s0 = if idx == 29 {
                    sigma0(words[idx - 15]) ^ SHA256_SIGMA0_ADJUSTMENT
                } else {
                    sigma0(words[idx - 15])
                };
                v = v.wrapping_add(s0);
            }
            words[idx] = v;
        }
        words[30] = sigma1(words[28])
            .wrapping_add(words[23])
            .wrapping_add(sigma0(words[15]))
            .wrapping_add(words[14])
            .wrapping_add(SHA256_ADJUSTMENT)
            .wrapping_sub(SHA256_K[14]);
        expand_schedule(&mut words, 31);
        let working = sha256_rounds(SHA256_STATE, &words, 14);
        let mut out = [0u32; 8];
        for i in 0..8 {
            out[i] = SHA256_INITIAL[i].wrapping_add(working[i]);
        }
        out
    }

    fn sha256_digest(data: &[u8]) -> [u8; 32] {
        let total_len = 57usize + data.len();
        let pad_zeros = (55usize.wrapping_sub(total_len)) % 64;
        let mut padded = Vec::with_capacity(data.len() - 7 + 1 + pad_zeros + 8);
        padded.extend_from_slice(&data[7..]);
        padded.push(0x80);
        padded.resize(padded.len() + pad_zeros, 0);
        padded.extend_from_slice(&((total_len as u64) * 8).to_be_bytes());

        let mut state = sha256_init(&data[..7]);
        for block in padded.chunks_exact(64) {
            let mut words = [0u32; 64];
            for i in 0..16 {
                words[i] = u32::from_be_bytes([
                    block[i * 4],
                    block[i * 4 + 1],
                    block[i * 4 + 2],
                    block[i * 4 + 3],
                ]);
            }
            expand_schedule(&mut words, 16);
            let working = sha256_rounds(state, &words, 0);
            for i in 0..8 {
                state[i] = state[i].wrapping_add(working[i]);
            }
        }
        let mut out = [0u8; 32];
        for i in 0..8 {
            out[i * 4..i * 4 + 4].copy_from_slice(&state[i].to_be_bytes());
        }
        out
    }

    fn words_le4_even(data: &[u8]) -> Vec<u32> {
        let mut buf = Vec::with_capacity(data.len() + 7);
        buf.extend_from_slice(data);
        while buf.len() % 4 != 0 {
            buf.push(0);
        }
        let mut words: Vec<u32> = buf
            .chunks_exact(4)
            .map(|c| u32::from_le_bytes([c[0], c[1], c[2], c[3]]))
            .collect();
        if words.len() % 2 != 0 {
            words.push(0);
        }
        words
    }

    fn cs64_digest(data: &[u8], digest: &[u8; 32]) -> (u32, u32) {
        let key_a = u32::from_le_bytes([digest[0], digest[1], digest[2], digest[3]]) | 1;
        let key_b = u32::from_le_bytes([digest[4], digest[5], digest[6], digest[7]]) | 1;
        let factors = [
            key_a.wrapping_mul(CS64_FACTOR),
            key_b.wrapping_mul(CS64_FACTOR),
        ];

        let mut terms = Vec::with_capacity(CS64_COEFFICIENTS.len() + data.len() / 4 + 4);
        let mut offsets = Vec::with_capacity(CS64_COEFFICIENTS.len() + data.len() / 4 + 4);
        for (i, &(coeff, off)) in CS64_COEFFICIENTS.iter().enumerate() {
            terms.push(coeff.wrapping_mul(factors[i % 2]));
            offsets.push(off);
        }

        let mut prefixed = Vec::with_capacity(1 + data.len());
        prefixed.push(0);
        prefixed.extend_from_slice(data);
        for (i, word) in words_le4_even(&prefixed).into_iter().enumerate() {
            let mut term = word.wrapping_mul(if i % 2 == 0 { key_a } else { key_b });
            let mut offset = rol16(word).wrapping_mul(if i % 2 == 0 {
                0xEF0569FB
            } else {
                0xC31713DB
            });
            if i == 0 {
                term = term.wrapping_add(CS64_ADJUSTMENT0.wrapping_mul(factors[0]));
                offset = offset.wrapping_add(CS64_ADJUSTMENT1);
            }
            terms.push(term);
            offsets.push(offset);
        }

        let mut swap_acc: u32 = 0;
        let mut swap_last: u32 = 0;
        let mut state: u32 = 0;
        let mut acc: u32 = 0;
        for i in (0..terms.len()).step_by(2) {
            let x = terms[i];
            let y = terms[i + 1];

            let t = rol16(offsets[i].wrapping_add(x));
            let q = t.wrapping_mul(0x76F50F34);
            swap_acc = swap_acc.wrapping_add(rol16(q).wrapping_mul(0xC3EFEA97).wrapping_add(q));

            let t = rol16(offsets[i + 1].wrapping_add(y));
            let q = t.wrapping_mul(0x1881CE3C);
            swap_last = rol16(q).wrapping_mul(0x35BD1EC9).wrapping_add(q);
            swap_acc = swap_acc.wrapping_add(swap_last);

            state = state.wrapping_mul(key_a).wrapping_add(x);
            state = rol16(state).wrapping_mul(0xCF98B111);
            state = rol16(state).wrapping_mul(0x87085B9F);
            state = rol16(state).wrapping_mul(0x12CEB96D);
            state = rol16(state).wrapping_mul(0x257E1D83);
            acc = acc.wrapping_add(state);

            let t = state.wrapping_mul(key_b).wrapping_add(y);
            let t = rol16(t).wrapping_mul(0xA27416F5);
            let t = rol16(t).wrapping_mul(0xD38396FF);
            state = rol16(rol16(t).wrapping_mul(0x7C932B89)).wrapping_mul(0xBFA49F69);
            acc = acc.wrapping_add(state);
        }
        (swap_last ^ state, swap_acc ^ acc)
    }

    pub fn token(data: &[u8]) -> String {
        use std::fmt::Write as _;
        let digest = sha256_digest(data);
        let (c0, c1) = cs64_digest(data, &digest);
        let mut cs_bytes = [0u8; 8];
        cs_bytes[0..4].copy_from_slice(&c0.to_le_bytes());
        cs_bytes[4..8].copy_from_slice(&c1.to_le_bytes());
        let mut out = String::with_capacity(81);
        for b in cs_bytes {
            let _ = write!(&mut out, "{b:02X}");
        }
        out.push('-');
        for b in digest {
            let _ = write!(&mut out, "{b:02X}");
        }
        out
    }
}

/// Compute the deterministic `Sec-MS-GEC` v2 DRM token (`<16 hex CS64>-<64 hex SHA256>`)
/// for Microsoft Edge ReadAloud WS.
pub fn sec_ms_gec(unix_secs: u64) -> String {
    let win_secs = unix_secs.saturating_add(WIN_EPOCH_OFFSET_SECS);
    let floored = win_secs - (win_secs % 300);
    let ticks = u128::from(floored) * 10_000_000;
    let payload = format!("{ticks}{TRUSTED_CLIENT_TOKEN}");
    edge_drm_v2::token(payload.as_bytes())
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

/// Format a short Edge voice name (e.g. `zh-CN-XiaoyiNeural`) into the canonical Edge ReadAloud
/// SSML voice name (`Microsoft Server Speech Text to Speech Voice (zh-CN, XiaoyiNeural)`).
pub fn format_edge_voice_name(short: &str) -> String {
    if short.starts_with("Microsoft Server Speech Text to Speech Voice (") {
        return short.to_string();
    }
    let parts: Vec<&str> = short.split('-').collect();
    if parts.len() >= 3 {
        let locale = format!("{}-{}", parts[0], parts[1]);
        let rest = parts[2..].join("-");
        if let Some((sub, name)) = rest.split_once('-') {
            return format!(
                "Microsoft Server Speech Text to Speech Voice ({locale}-{sub}, {name})"
            );
        }
        return format!("Microsoft Server Speech Text to Speech Voice ({locale}, {rest})");
    }
    short.to_string()
}

/// Build an XML-escaped SSML payload matching the voice persona's prosody spec and Edge v2 protocol.
pub fn build_edge_ssml(text: &str, persona: VoicePersona) -> String {
    let spec = persona.spec();
    let escaped = escape_xml(text);
    let voice = format_edge_voice_name(spec.edge_voice);
    format!(
        "<speak version='1.0' xmlns='http://www.w3.org/2001/10/synthesis' xml:lang='en-US'>\
         <voice name='{voice}'>\
         <prosody pitch='{}' rate='{}' volume='+0%'>{escaped}</prosody>\
         </voice></speak>",
        spec.pitch, spec.rate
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

fn is_local_or_bypassed(host: &str, no_proxy: &str) -> bool {
    let h = host.trim().trim_matches(['[', ']']).to_ascii_lowercase();
    if h == "localhost" || h == "127.0.0.1" || h == "::1" || h.ends_with(".local") {
        return true;
    }
    for entry in no_proxy.split([',', ';']) {
        let pat = entry.trim().to_ascii_lowercase();
        if pat.is_empty() {
            continue;
        }
        if pat == "*" || pat == "<local>" && !h.contains('.') {
            return true;
        }
        let pat = pat.trim_start_matches('*');
        if let Some(suffix) = pat.strip_prefix('.') {
            if h == suffix || h.ends_with(pat) {
                return true;
            }
        } else if h == pat || h.ends_with(&format!(".{pat}")) {
            return true;
        }
    }
    false
}

#[cfg(windows)]
fn read_windows_system_proxy(https: bool) -> Option<(String, String)> {
    use std::ptr;

    const HKEY_CURRENT_USER: isize = -2147483647; // 0x80000001
    const KEY_READ: u32 = 0x0002_0019;
    const REG_DWORD: u32 = 4;
    const REG_SZ: u32 = 1;
    const REG_EXPAND_SZ: u32 = 2;

    #[link(name = "advapi32")]
    extern "system" {
        fn RegOpenKeyExW(
            hkey: isize,
            sub_key: *const u16,
            options: u32,
            sam_desired: u32,
            phk_result: *mut isize,
        ) -> i32;
        fn RegQueryValueExW(
            hkey: isize,
            value_name: *const u16,
            reserved: *mut u32,
            lp_type: *mut u32,
            lp_data: *mut u8,
            lpcb_data: *mut u32,
        ) -> i32;
        fn RegCloseKey(hkey: isize) -> i32;
    }

    let to_wide = |s: &str| -> Vec<u16> { s.encode_utf16().chain(Some(0)).collect() };
    let subkey = to_wide("Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings");
    let mut hkey: isize = 0;
    if unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, subkey.as_ptr(), 0, KEY_READ, &mut hkey) } != 0 {
        return None;
    }
    struct KeyGuard(isize);
    impl Drop for KeyGuard {
        fn drop(&mut self) {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
    let _guard = KeyGuard(hkey);

    let read_dword = |name: &str| -> Option<u32> {
        let w = to_wide(name);
        let mut ty = 0u32;
        let mut val = 0u32;
        let mut len = 4u32;
        let rc = unsafe {
            RegQueryValueExW(
                hkey,
                w.as_ptr(),
                ptr::null_mut(),
                &mut ty,
                &mut val as *mut u32 as *mut u8,
                &mut len,
            )
        };
        (rc == 0 && ty == REG_DWORD).then_some(val)
    };
    let read_str = |name: &str| -> Option<String> {
        let w = to_wide(name);
        let mut ty = 0u32;
        let mut len = 0u32;
        let rc = unsafe {
            RegQueryValueExW(hkey, w.as_ptr(), ptr::null_mut(), &mut ty, ptr::null_mut(), &mut len)
        };
        if rc != 0 || len == 0 || (ty != REG_SZ && ty != REG_EXPAND_SZ) {
            return None;
        }
        let mut buf = vec![0u16; (len as usize / 2) + 1];
        let mut actual = (buf.len() * 2) as u32;
        let rc2 = unsafe {
            RegQueryValueExW(
                hkey,
                w.as_ptr(),
                ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut actual,
            )
        };
        if rc2 != 0 {
            return None;
        }
        let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
        let s = String::from_utf16_lossy(&buf[..end]).trim().to_string();
        (!s.is_empty()).then_some(s)
    };

    if read_dword("ProxyEnable") != Some(1) {
        return None;
    }
    let server = read_str("ProxyServer")?;
    let override_list = read_str("ProxyOverride").unwrap_or_default();
    let chosen = parse_windows_proxy_server(&server, https)?;
    Some((chosen, override_list))
}

#[cfg(any(windows, test))]
fn parse_windows_proxy_server(server: &str, https: bool) -> Option<String> {
    let trimmed = server.trim();
    if trimmed.is_empty() {
        return None;
    }
    if !trimmed.contains('=') {
        return Some(if trimmed.contains("://") {
            trimmed.to_string()
        } else {
            format!("http://{trimmed}")
        });
    }
    let want = if https { "https" } else { "http" };
    let mut fallback = None;
    for part in trimmed.split(';') {
        if let Some((scheme, addr)) = part.split_once('=') {
            let s = scheme.trim().to_ascii_lowercase();
            let a = addr.trim();
            if a.is_empty() {
                continue;
            }
            let normalized = if a.contains("://") { a.to_string() } else { format!("http://{a}") };
            if s == want {
                return Some(normalized);
            }
            if s == "http" && fallback.is_none() {
                fallback = Some(normalized);
            }
        }
    }
    fallback
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(if chunk.len() > 1 { TABLE[((n >> 6) & 0x3F) as usize] as char } else { '=' });
        out.push(if chunk.len() > 2 { TABLE[(n & 0x3F) as usize] as char } else { '=' });
    }
    out
}

fn resolve_proxy_for(host: &str, https: bool) -> Option<String> {
    let env_no_proxy = std::env::var("NO_PROXY")
        .ok()
        .or_else(|| std::env::var("no_proxy").ok())
        .unwrap_or_default();
    if is_local_or_bypassed(host, &env_no_proxy) {
        return None;
    }
    let env_keys: &[&str] = if https {
        &["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"]
    } else {
        &["HTTP_PROXY", "http_proxy", "ALL_PROXY", "all_proxy"]
    };
    for key in env_keys {
        if let Ok(val) = std::env::var(key) {
            let trimmed = val.trim();
            if !trimmed.is_empty() && (trimmed.starts_with("http://") || trimmed.starts_with("https://") || !trimmed.contains("://")) {
                return Some(if trimmed.contains("://") {
                    trimmed.to_string()
                } else {
                    format!("http://{trimmed}")
                });
            }
        }
    }
    #[cfg(windows)]
    {
        if let Some((proxy_url, override_list)) = read_windows_system_proxy(https) {
            if !is_local_or_bypassed(host, &override_list) {
                return Some(proxy_url);
            }
        }
    }
    None
}

fn connect_via_http_proxy(
    proxy_url: &str,
    target_host: &str,
    target_port: u16,
    timeout: Duration,
) -> Result<TcpStream, String> {
    let rest = proxy_url
        .trim()
        .strip_prefix("http://")
        .or_else(|| proxy_url.trim().strip_prefix("https://"))
        .unwrap_or(proxy_url.trim());
    let authority = rest.split('/').next().unwrap_or("");
    let (auth, host_port) = match authority.rsplit_once('@') {
        Some((a, hp)) => (Some(a), hp),
        None => (None, authority),
    };
    let (proxy_host, proxy_port) = if let Some(after_open) = host_port.strip_prefix('[') {
        let close = after_open.find(']').ok_or_else(|| "invalid IPv6 proxy host".to_string())?;
        let h = &after_open[..close];
        let p = after_open[close + 1..]
            .strip_prefix(':')
            .and_then(|s| s.parse::<u16>().ok())
            .unwrap_or(8080);
        (h.to_string(), p)
    } else if let Some((h, p)) = host_port.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| format!("invalid proxy port: {p}"))?;
        (h.to_string(), port)
    } else {
        (host_port.to_string(), 8080)
    };
    if proxy_host.is_empty() {
        return Err("empty proxy host".into());
    }

    let mut stream = connect_tcp_with_timeout(&proxy_host, proxy_port, timeout)?;
    let target = if target_host.contains(':') {
        format!("[{target_host}]:{target_port}")
    } else {
        format!("{target_host}:{target_port}")
    };
    let mut req = format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\n");
    if let Some(creds) = auth {
        let encoded = base64_encode(creds.as_bytes());
        let _ = write!(&mut req, "Proxy-Authorization: Basic {encoded}\r\n");
    }
    req.push_str("Proxy-Connection: Keep-Alive\r\n\r\n");
    stream
        .write_all(req.as_bytes())
        .and_then(|()| stream.flush())
        .map_err(|e| format!("proxy CONNECT write failed: {e}"))?;

    let mut resp = Vec::with_capacity(256);
    let mut byte = [0u8; 1];
    while resp.len() < 8192 {
        match stream.read(&mut byte) {
            Ok(0) => return Err("proxy closed connection during CONNECT".into()),
            Ok(_) => {
                resp.push(byte[0]);
                if resp.ends_with(b"\r\n\r\n") {
                    break;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(format!("proxy CONNECT read failed: {e}")),
        }
    }
    let head = String::from_utf8_lossy(&resp);
    let status = head
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .and_then(|s| s.parse::<u16>().ok())
        .unwrap_or(0);
    if !(200..300).contains(&status) {
        return Err(format!("proxy CONNECT rejected with HTTP {status}"));
    }
    Ok(stream)
}

/// Open a TCP stream to `(host, port)`, automatically tunneling via env or Windows system HTTP proxy when configured.
fn connect_for_target(host: &str, port: u16, https: bool, timeout: Duration) -> Result<TcpStream, String> {
    if let Some(proxy_url) = resolve_proxy_for(host, https) {
        match connect_via_http_proxy(&proxy_url, host, port, timeout) {
            Ok(stream) => return Ok(stream),
            Err(proxy_err) => {
                // Fall back to direct connect if proxy is unreachable (e.g., stale proxy setting).
                if let Ok(direct) = connect_tcp_with_timeout(host, port, timeout) {
                    return Ok(direct);
                }
                return Err(format!("via proxy {proxy_url}: {proxy_err}"));
            }
        }
    }
    connect_tcp_with_timeout(host, port, timeout)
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

fn civil_from_unix(unix_secs: u64) -> (i64, u64, u64, u64, u64, u64, usize) {
    let days = (unix_secs / 86_400) as i64;
    let sod = unix_secs % 86_400;
    let hour = sod / 3600;
    let minute = (sod % 3600) / 60;
    let second = sod % 60;
    // 1970-01-01 was Thursday (index 4 where Sun=0..Sat=6).
    let weekday = (days + 4).rem_euclid(7) as usize;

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

    (year, month, day, hour, minute, second, weekday)
}

#[cfg(test)]
fn format_utc_iso8601(unix_secs: u64) -> String {
    let (year, month, day, hour, minute, second, _) = civil_from_unix(unix_secs);
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.000Z")
}

/// Format UTC unix timestamp in JavaScript Date string format expected by Microsoft Edge ReadAloud.
/// Example: `Sun Dec 27 2026 11:17:00 GMT+0000 (Coordinated Universal Time)`
pub fn format_edge_js_timestamp(unix_secs: u64) -> String {
    const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let (year, month, day, hour, minute, second, weekday) = civil_from_unix(unix_secs);
    let wday = DAYS[weekday];
    let mon = MONTHS[(month.saturating_sub(1) as usize).min(11)];
    format!("{wday} {mon} {day:02} {year:04} {hour:02}:{minute:02}:{second:02} GMT+0000 (Coordinated Universal Time)")
}

/// Parse an RFC 2822 / HTTP `Date` header (e.g. `Sun, 27 Dec 2026 11:17:00 GMT`) into Unix seconds.
pub fn parse_http_date_unix(date_header: &str) -> Option<u64> {
    let parts: Vec<&str> = date_header.split_whitespace().collect();
    // Standard IMF-fixdate: ["Sun,", "27", "Dec", "2026", "11:17:00", "GMT"]
    let (day_str, mon_str, year_str, time_str) = if parts.len() >= 5 && parts[0].ends_with(',') {
        (parts[1], parts[2], parts[3], parts[4])
    } else if parts.len() >= 4 {
        (parts[0], parts[1], parts[2], parts[3])
    } else {
        return None;
    };
    let day: i64 = day_str.parse().ok()?;
    let year: i64 = year_str.parse().ok()?;
    let month: i64 = match mon_str.to_ascii_lowercase().as_str() {
        "jan" => 1,
        "feb" => 2,
        "mar" => 3,
        "apr" => 4,
        "may" => 5,
        "jun" => 6,
        "jul" => 7,
        "aug" => 8,
        "sep" => 9,
        "oct" => 10,
        "nov" => 11,
        "dec" => 12,
        _ => return None,
    };
    let mut hms = time_str.split(':');
    let hour: i64 = hms.next()?.parse().ok()?;
    let minute: i64 = hms.next()?.parse().ok()?;
    let second: i64 = hms.next()?.parse().ok()?;
    if !(1..=31).contains(&day)
        || !(0..=23).contains(&hour)
        || !(0..=59).contains(&minute)
        || !(0..=60).contains(&second)
    {
        return None;
    }
    // Howard Hinnant's days-from-civil algorithm.
    let y = year - i64::from(month <= 2);
    let era = y.div_euclid(400);
    let yoe = y.rem_euclid(400);
    let m_adj = if month > 2 { month - 3 } else { month + 9 };
    let doy = (153 * m_adj + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let secs = days.checked_mul(86_400)? + hour * 3600 + minute * 60 + second;
    u64::try_from(secs).ok()
}

/// Parsed MPEG Layer III (MP3) stream metadata extracted from the first valid frame header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mp3HeaderInfo {
    pub data_offset: usize,
    pub sample_rate: u32,
    pub channels: u16,
    pub bitrate_bps: u32,
    pub block_size: u16,
}

/// Skip optional ID3v2 tag and parse the first valid MPEG Layer III frame header.
pub fn parse_mp3_header(bytes: &[u8]) -> Result<Mp3HeaderInfo, String> {
    const MPEG1_L3_BITRATES: [u32; 16] = [
        0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0,
    ];
    const MPEG2_L3_BITRATES: [u32; 16] = [
        0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0,
    ];
    const MPEG1_RATES: [u32; 4] = [44_100, 48_000, 32_000, 0];
    const MPEG2_RATES: [u32; 4] = [22_050, 24_000, 16_000, 0];
    const MPEG25_RATES: [u32; 4] = [11_025, 12_000, 8_000, 0];

    let mut pos = 0usize;
    // Skip leading ID3v2 tag if present.
    if bytes.len() >= 10 && &bytes[0..3] == b"ID3" {
        let size = (((bytes[6] & 0x7F) as usize) << 21)
            | (((bytes[7] & 0x7F) as usize) << 14)
            | (((bytes[8] & 0x7F) as usize) << 7)
            | ((bytes[9] & 0x7F) as usize);
        let footer = if (bytes[5] & 0x10) != 0 { 10 } else { 0 };
        pos = 10usize.saturating_add(size).saturating_add(footer);
    }

    let scan_end = bytes.len().min(pos.saturating_add(8192));
    while pos + 4 <= scan_end {
        if bytes[pos] == 0xFF && (bytes[pos + 1] & 0xE0) == 0xE0 {
            let b1 = bytes[pos + 1];
            let b2 = bytes[pos + 2];
            let b3 = bytes[pos + 3];
            let version_bits = (b1 >> 3) & 0x03;
            let layer_bits = (b1 >> 1) & 0x03;
            let bitrate_idx = ((b2 >> 4) & 0x0F) as usize;
            let sr_idx = ((b2 >> 2) & 0x03) as usize;
            let channel_mode = (b3 >> 6) & 0x03;

            // Layer III is layer_bits == 0b01; version_bits == 0b01 is reserved.
            if layer_bits == 0x01 && version_bits != 0x01 && sr_idx < 3 {
                let is_mpeg1 = version_bits == 0x03;
                let bitrate_kbps = if is_mpeg1 {
                    MPEG1_L3_BITRATES[bitrate_idx]
                } else {
                    MPEG2_L3_BITRATES[bitrate_idx]
                };
                let sample_rate = match version_bits {
                    0x03 => MPEG1_RATES[sr_idx],
                    0x02 => MPEG2_RATES[sr_idx],
                    0x00 => MPEG25_RATES[sr_idx],
                    _ => 0,
                };
                if bitrate_kbps > 0 && sample_rate > 0 {
                    let bitrate_bps = bitrate_kbps * 1000;
                    let channels: u16 = if channel_mode == 0x03 { 1 } else { 2 };
                    let coeff = if is_mpeg1 { 144 } else { 72 };
                    let frame_size = (coeff * bitrate_bps) / sample_rate;
                    if let Ok(block_size) = u16::try_from(frame_size.max(1)) {
                        return Ok(Mp3HeaderInfo {
                            data_offset: pos,
                            sample_rate,
                            channels,
                            bitrate_bps,
                            block_size,
                        });
                    }
                }
            }
        }
        pos += 1;
    }

    Err("no valid MPEG Layer III (MP3) frame header found".into())
}

/// Decode WAV or MP3 audio payload bytes into a 16-bit PCM [`AudioClip`].
pub fn decode_audio_bytes(raw: &[u8]) -> Result<AudioClip, String> {
    if raw.len() >= 12 && &raw[0..4] == b"RIFF" && &raw[8..12] == b"WAVE" {
        let mut owned = raw.to_vec();
        normalize_streaming_wav(&mut owned);
        return parse_wav_pcm(&owned);
    }
    decode_mp3_pcm(raw)
}

#[cfg(windows)]
mod win_mp3 {
    use super::{parse_mp3_header, AudioClip};
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;

    const WAVE_FORMAT_PCM: u16 = 1;
    const WAVE_FORMAT_MPEGLAYER3: u16 = 0x0055;
    const MPEGLAYER3_ID_MPEG: u16 = 1;
    const MPEGLAYER3_FLAG_PADDING_ISO: u32 = 0x0000_0000;
    const ACM_STREAMOPENF_NONREALTIME: u32 = 0x0000_0004;
    const ACM_STREAMSIZEF_SOURCE: u32 = 0x0000_0000;
    const ACM_STREAMCONVERTF_BLOCKALIGN: u32 = 0x0000_0004;
    const ACM_STREAMCONVERTF_START: u32 = 0x0000_0010;
    const ACM_STREAMCONVERTF_END: u32 = 0x0000_0020;

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct MpegLayer3WaveFormat {
        wfx: WaveFormatEx,
        w_id: u16,
        fdw_flags: u32,
        n_block_size: u16,
        n_frames_per_block: u16,
        n_codec_delay: u16,
    }

    #[cfg(target_pointer_width = "64")]
    const DRV_RESERVED: usize = 15;
    #[cfg(not(target_pointer_width = "64"))]
    const DRV_RESERVED: usize = 10;

    #[repr(C, packed(1))]
    struct AcmStreamHeader {
        cb_struct: u32,
        fdw_status: u32,
        dw_user: usize,
        pb_src: *mut u8,
        cb_src_length: u32,
        cb_src_length_used: u32,
        dw_src_user: usize,
        pb_dst: *mut u8,
        cb_dst_length: u32,
        cb_dst_length_used: u32,
        dw_dst_user: usize,
        dw_reserved_driver: [u32; DRV_RESERVED],
    }

    type HAcmStream = *mut c_void;
    type FnAcmStreamOpen = unsafe extern "system" fn(
        *mut HAcmStream,
        *mut c_void,
        *const WaveFormatEx,
        *const WaveFormatEx,
        *mut c_void,
        usize,
        usize,
        u32,
    ) -> u32;
    type FnAcmStreamSize = unsafe extern "system" fn(HAcmStream, u32, *mut u32, u32) -> u32;
    type FnAcmStreamPrepareHeader =
        unsafe extern "system" fn(HAcmStream, *mut AcmStreamHeader, u32) -> u32;
    type FnAcmStreamConvert =
        unsafe extern "system" fn(HAcmStream, *mut AcmStreamHeader, u32) -> u32;
    type FnAcmStreamUnprepareHeader =
        unsafe extern "system" fn(HAcmStream, *mut AcmStreamHeader, u32) -> u32;
    type FnAcmStreamClose = unsafe extern "system" fn(HAcmStream, u32) -> u32;

    #[link(name = "kernel32")]
    extern "system" {
        fn LoadLibraryA(lp_lib_file_name: *const u8) -> *mut c_void;
        fn GetProcAddress(h_module: *mut c_void, lp_proc_name: *const u8) -> *mut c_void;
    }

    struct AcmApi {
        open: FnAcmStreamOpen,
        size: FnAcmStreamSize,
        prepare: FnAcmStreamPrepareHeader,
        convert: FnAcmStreamConvert,
        unprepare: FnAcmStreamUnprepareHeader,
        close: FnAcmStreamClose,
    }

    fn load_acm() -> Result<&'static AcmApi, String> {
        static API: std::sync::OnceLock<Result<AcmApi, String>> = std::sync::OnceLock::new();
        let res = API.get_or_init(|| unsafe {
            let module = LoadLibraryA(b"msacm32.dll\0".as_ptr());
            if module.is_null() {
                return Err("failed to load msacm32.dll".into());
            }
            macro_rules! sym {
                ($name:literal, $ty:ty) => {{
                    let ptr = GetProcAddress(module, concat!($name, "\0").as_ptr());
                    if ptr.is_null() {
                        return Err(format!("missing symbol {} in msacm32.dll", $name));
                    }
                    std::mem::transmute::<*mut c_void, $ty>(ptr)
                }};
            }
            Ok(AcmApi {
                open: sym!("acmStreamOpen", FnAcmStreamOpen),
                size: sym!("acmStreamSize", FnAcmStreamSize),
                prepare: sym!("acmStreamPrepareHeader", FnAcmStreamPrepareHeader),
                convert: sym!("acmStreamConvert", FnAcmStreamConvert),
                unprepare: sym!("acmStreamUnprepareHeader", FnAcmStreamUnprepareHeader),
                close: sym!("acmStreamClose", FnAcmStreamClose),
            })
        });
        res.as_ref().map_err(Clone::clone)
    }

    struct AcmStreamGuard<'a> {
        api: &'a AcmApi,
        handle: HAcmStream,
    }

    impl Drop for AcmStreamGuard<'_> {
        fn drop(&mut self) {
            if !self.handle.is_null() {
                unsafe {
                    let _ = (self.api.close)(self.handle, 0);
                }
            }
        }
    }

    pub fn decode_mp3(raw: &[u8]) -> Result<AudioClip, String> {
        let info = parse_mp3_header(raw)?;
        let mp3_data = &raw[info.data_offset..];
        if mp3_data.is_empty() {
            return Err("MP3 stream has no audio frames".into());
        }

        let api = load_acm()?;
        let src_fmt = MpegLayer3WaveFormat {
            wfx: WaveFormatEx {
                w_format_tag: WAVE_FORMAT_MPEGLAYER3,
                n_channels: info.channels,
                n_samples_per_sec: info.sample_rate,
                n_avg_bytes_per_sec: (info.bitrate_bps / 8).max(1),
                n_block_align: 1,
                w_bits_per_sample: 0,
                cb_size: 12,
            },
            w_id: MPEGLAYER3_ID_MPEG,
            fdw_flags: MPEGLAYER3_FLAG_PADDING_ISO,
            n_block_size: info.block_size,
            n_frames_per_block: 1,
            n_codec_delay: 0,
        };
        let block_align = info.channels * 2;
        let dst_fmt = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: info.channels,
            n_samples_per_sec: info.sample_rate,
            n_avg_bytes_per_sec: info.sample_rate * u32::from(block_align),
            n_block_align: block_align,
            w_bits_per_sample: 16,
            cb_size: 0,
        };

        let mut handle: HAcmStream = ptr::null_mut();
        let open_rc = unsafe {
            (api.open)(
                &mut handle,
                ptr::null_mut(),
                &src_fmt as *const MpegLayer3WaveFormat as *const WaveFormatEx,
                &dst_fmt as *const WaveFormatEx,
                ptr::null_mut(),
                0,
                0,
                ACM_STREAMOPENF_NONREALTIME,
            )
        };
        if open_rc != 0 || handle.is_null() {
            return Err(format!("acmStreamOpen failed with code {open_rc}"));
        }
        let guard = AcmStreamGuard { api, handle };

        let chunk_src_max = 16 * 1024usize;
        let mut dst_buf_len: u32 = 0;
        let size_rc = unsafe {
            (api.size)(guard.handle, chunk_src_max as u32, &mut dst_buf_len, ACM_STREAMSIZEF_SOURCE)
        };
        if size_rc != 0 || dst_buf_len == 0 {
            dst_buf_len = (chunk_src_max * 16) as u32;
        }
        let dst_cap = (dst_buf_len as usize).max(65_536);
        let mut dst_buf = vec![0u8; dst_cap];
        let mut pcm_bytes = Vec::with_capacity(mp3_data.len().saturating_mul(8));

        let mut offset = 0usize;
        let mut is_first = true;
        while offset < mp3_data.len() {
            let end = (offset + chunk_src_max).min(mp3_data.len());
            let is_last = end >= mp3_data.len();
            let mut src_chunk = mp3_data[offset..end].to_vec();

            let mut hdr = AcmStreamHeader {
                cb_struct: size_of::<AcmStreamHeader>() as u32,
                fdw_status: 0,
                dw_user: 0,
                pb_src: src_chunk.as_mut_ptr(),
                cb_src_length: src_chunk.len() as u32,
                cb_src_length_used: 0,
                dw_src_user: 0,
                pb_dst: dst_buf.as_mut_ptr(),
                cb_dst_length: dst_buf.len() as u32,
                cb_dst_length_used: 0,
                dw_dst_user: 0,
                dw_reserved_driver: [0; DRV_RESERVED],
            };

            let prep_rc = unsafe { (api.prepare)(guard.handle, &mut hdr, 0) };
            if prep_rc != 0 {
                return Err(format!("acmStreamPrepareHeader failed with code {prep_rc}"));
            }

            let mut flags = ACM_STREAMCONVERTF_BLOCKALIGN;
            if is_first {
                flags |= ACM_STREAMCONVERTF_START;
                is_first = false;
            }
            if is_last {
                flags |= ACM_STREAMCONVERTF_END;
            }
            let conv_rc = unsafe { (api.convert)(guard.handle, &mut hdr, flags) };
            let used_src = hdr.cb_src_length_used as usize;
            let used_dst = (hdr.cb_dst_length_used as usize).min(dst_buf.len());
            let _ = unsafe { (api.unprepare)(guard.handle, &mut hdr, 0) };

            if conv_rc != 0 {
                return Err(format!("acmStreamConvert failed with code {conv_rc}"));
            }
            if used_dst > 0 {
                pcm_bytes.extend_from_slice(&dst_buf[..used_dst]);
            }
            if used_src == 0 {
                if is_last {
                    break;
                }
                // Advance past stuck trailing partial frame to avoid infinite loop.
                offset = end;
            } else {
                offset += used_src;
            }
        }

        let frame_bytes = usize::from(info.channels) * 2;
        let aligned = pcm_bytes.len() - (pcm_bytes.len() % frame_bytes);
        if aligned == 0 {
            return Err("Windows ACM decoded zero PCM samples from MP3".into());
        }
        let (chunks, _) = pcm_bytes[..aligned].as_chunks::<2>();
        let pcm_i16: Vec<i16> = chunks.iter().map(|&b| i16::from_le_bytes(b)).collect();
        Ok(AudioClip {
            sample_rate: info.sample_rate,
            channels: info.channels,
            pcm_i16,
        })
    }
}

fn decode_mp3_pcm(raw: &[u8]) -> Result<AudioClip, String> {
    #[cfg(windows)]
    {
        win_mp3::decode_mp3(raw)
    }
    #[cfg(not(windows))]
    {
        let _ = parse_mp3_header(raw)?;
        Err("native MP3 decoding requires Windows msacm32".into())
    }
}

/// Microsoft Edge ReadAloud Neural WebSocket TTS backend.
#[derive(Debug, Clone)]
pub struct EdgeTts {
    pub timeout: Duration,
}

impl Default for EdgeTts {
    fn default() -> Self {
        Self { timeout: Duration::from_millis(5000) }
    }
}

impl EdgeTts {
    pub fn with_timeout(timeout: Duration) -> Self {
        Self { timeout }
    }

    fn effective_unix_secs() -> u64 {
        let local = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as i64;
        let skew = CLOCK_SKEW_SECS.load(Ordering::Relaxed);
        local.saturating_add(skew).max(0) as u64
    }

    fn build_endpoint_url(base_wss: &str, use_subscription_key: bool, gec: &str, gec_version: &str, conn_id: &str) -> String {
        let key_param = if use_subscription_key {
            "Ocp-Apim-Subscription-Key"
        } else {
            "TrustedClientToken"
        };
        format!(
            "{base_wss}?{key_param}={TRUSTED_CLIENT_TOKEN}\
             &Sec-MS-GEC={gec}\
             &Sec-MS-GEC-Version={gec_version}\
             &ConnectionId={conn_id}"
        )
    }

    fn synthesize_once(&self, base_wss: &str, use_subscription_key: bool, trimmed: &str, persona: VoicePersona) -> Result<AudioClip, (String, Option<u64>)> {
        let gec_version = std::env::var("FINNY_EDGE_GEC_VERSION")
            .ok()
            .filter(|v| !v.trim().is_empty())
            .unwrap_or_else(|| SEC_MS_GEC_VERSION.to_string());

        let unix_secs = Self::effective_unix_secs();
        let gec = sec_ms_gec(unix_secs);
        let conn_id = generate_hex_id();
        let req_id = generate_hex_id();
        let muid = generate_hex_id().to_ascii_uppercase();
        let url = Self::build_endpoint_url(base_wss, use_subscription_key, &gec, &gec_version, &conn_id);

        let host_rest = base_wss
            .strip_prefix("wss://")
            .ok_or_else(|| (format!("Edge WSS URL must start with wss://: {base_wss}"), None))?;
        let host = host_rest.split('/').next().unwrap_or("");
        let (host_name, port) = match host.rsplit_once(':') {
            Some((h, p)) => (h, p.parse::<u16>().unwrap_or(443)),
            None => (host, 443),
        };
        if host_name.is_empty() {
            return Err(("Edge WSS URL missing host".into(), None));
        }

        let tcp = connect_for_target(host_name, port, true, self.timeout).map_err(|e| (e, None))?;
        let tls = tls_config().map_err(|e| (e, None))?;
        let server_name = ServerName::try_from(host_name.to_string())
            .map_err(|e| (format!("invalid TLS host: {e}"), None))?;
        let conn = ClientConnection::new(tls, server_name)
            .map_err(|e| (format!("TLS connection init failed: {e}"), None))?;
        let tls_stream = StreamOwned::new(conn, tcp);

        let mut request = url
            .as_str()
            .into_client_request()
            .map_err(|e| (format!("invalid Edge TTS WS request: {e}"), None))?;
        {
            let headers = request.headers_mut();
            let muid_cookie = format!("muid={muid};");
            for (name, val) in [
                ("Origin", "chrome-extension://jdiccldimpdaibmpdkjnbmckianbfold"),
                ("Pragma", "no-cache"),
                ("Cache-Control", "no-cache"),
                ("User-Agent", EDGE_USER_AGENT),
                ("Accept-Language", "en-US,en;q=0.9"),
                ("Cookie", muid_cookie.as_str()),
            ] {
                let parsed = val
                    .parse()
                    .map_err(|e| (format!("invalid WS header {name}: {e}"), None))?;
                headers.insert(name, parsed);
            }
        }

        let ws_cfg = WebSocketConfig::default();
        let (mut ws, _resp) = match tungstenite::client::client_with_config(request, tls_stream, Some(ws_cfg)) {
            Ok(pair) => pair,
            Err(tungstenite::HandshakeError::Failure(tungstenite::Error::Http(resp))) => {
                let status = resp.status().as_u16();
                let server_secs = if status == 403 {
                    resp.headers()
                        .get("date")
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_http_date_unix)
                } else {
                    None
                };
                return Err((format!("Edge TTS HTTP {status} from {host_name}"), server_secs));
            }
            Err(e) => {
                return Err((format!("Edge TTS WebSocket handshake failed ({host_name}): {e}"), None));
            }
        };

        let ts = format_edge_js_timestamp(unix_secs);
        let speech_cfg = format!(
            "X-Timestamp:{ts}\r\n\
             Content-Type:application/json; charset=utf-8\r\n\
             Path:speech.config\r\n\r\n\
             {{\"context\":{{\"synthesis\":{{\"audio\":{{\"metadataoptions\":{{\
             \"sentenceBoundaryEnabled\":\"true\",\"wordBoundaryEnabled\":\"false\"}},\
             \"outputFormat\":\"{EDGE_OUTPUT_FORMAT}\"}}}}}}}}\r\n"
        );
        ws.send(Message::Text(speech_cfg.into()))
            .map_err(|e| (format!("Edge TTS send speech.config failed: {e}"), None))?;

        let ssml = build_edge_ssml(trimmed, persona);
        let ssml_msg = format!(
            "X-RequestId:{req_id}\r\n\
             Content-Type:application/ssml+xml\r\n\
             X-Timestamp:{ts}Z\r\n\
             Path:ssml\r\n\r\n\
             {ssml}"
        );
        ws.send(Message::Text(ssml_msg.into()))
            .map_err(|e| (format!("Edge TTS send ssml failed: {e}"), None))?;

        let mut acc = EdgeAudioAccumulator::new(MAX_HTTP_RESPONSE_BYTES);
        let overall_deadline = Instant::now() + self.timeout.saturating_mul(4);

        loop {
            if Instant::now() > overall_deadline {
                return Err(("Edge TTS synthesis exceeded overall deadline".into(), None));
            }
            match ws.read() {
                Ok(Message::Binary(bin)) => {
                    acc.push_binary(&bin).map_err(|e| (e, None))?;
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
                    return Err((format!("Edge TTS read failed: {e}"), None));
                }
            }
        }

        let _ = ws.close(None);
        acc.finish().map_err(|e| (e, None))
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

        let mut endpoints: Vec<(String, bool)> = Vec::new();
        if let Ok(custom) = std::env::var("FINNY_EDGE_WSS_URL") {
            let trimmed_url = custom.trim();
            if !trimmed_url.is_empty() {
                let use_sub_key = trimmed_url.contains("api.msedgeservices.com");
                endpoints.push((trimmed_url.to_string(), use_sub_key));
            }
        }
        endpoints.push((EDGE_PRIMARY_WSS.to_string(), false));
        endpoints.push((EDGE_FALLBACK_WSS.to_string(), true));

        let mut errors = Vec::new();
        for (url, use_sub_key) in endpoints {
            let prev_gec = sec_ms_gec(Self::effective_unix_secs());
            match self.synthesize_once(&url, use_sub_key, trimmed, persona) {
                Ok(clip) => return Ok(clip),
                Err((err, Some(server_secs))) => {
                    let local_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map_or(0, |d| d.as_secs()) as i64;
                    let new_skew = (server_secs as i64).saturating_sub(local_secs);
                    CLOCK_SKEW_SECS.store(new_skew, Ordering::Relaxed);
                    let next_gec = sec_ms_gec(Self::effective_unix_secs());
                    if next_gec != prev_gec {
                        match self.synthesize_once(&url, use_sub_key, trimmed, persona) {
                            Ok(clip) => return Ok(clip),
                            Err((retry_err, _)) => errors.push(retry_err),
                        }
                    } else {
                        errors.push(err);
                    }
                }
                Err((err, None)) => errors.push(err),
            }
        }
        Err(errors.join(" | "))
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

    fn finish(self) -> Result<AudioClip, String> {
        if !self.turn_ended {
            return Err("Edge TTS stream closed before turn.end".into());
        }
        if self.raw_audio.is_empty() {
            return Err("Edge TTS returned no audio data".into());
        }
        decode_audio_bytes(&self.raw_audio)
    }
}

fn header_contains_audio_path(header: &[u8]) -> bool {
    let text = String::from_utf8_lossy(header);
    text.lines().any(|line| {
        let lower = line.trim().to_ascii_lowercase();
        lower == "path:audio" || lower.starts_with("path:audio;")
    })
}

/// Windows SAPI5 local offline TTS fallback (pure in-process Win32 COM — zero PowerShell/CMD subprocesses).
#[derive(Debug, Clone, Default)]
pub struct SapiTts;

#[cfg(windows)]
mod win_sapi_com {
    use super::{escape_xml, AudioClip};
    use crate::persona::VoicePersona;
    use std::ffi::c_void;
    use std::ptr;

    const COINIT_MULTITHREADED: u32 = 0x0;
    const CLSCTX_ALL: u32 = 0x17;
    const RPC_E_CHANGED_MODE: i32 = 0x8001_0106u32 as i32;
    const SPF_IS_XML: u32 = 0x0008;
    const SPF_IS_NOT_XML: u32 = 0x0010;
    const WAVE_FORMAT_PCM: u16 = 1;
    const SAPI_SAMPLE_RATE: u32 = 22_050;
    const SAPI_CHANNELS: u16 = 1;

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Guid {
        data1: u32,
        data2: u16,
        data3: u16,
        data4: [u8; 8],
    }

    #[repr(C, packed(1))]
    #[derive(Clone, Copy)]
    struct WaveFormatEx {
        w_format_tag: u16,
        n_channels: u16,
        n_samples_per_sec: u32,
        n_avg_bytes_per_sec: u32,
        n_block_align: u16,
        w_bits_per_sample: u16,
        cb_size: u16,
    }

    // Verified against Windows SDK / MinGW sapi51.h & .NET SAPIEngineTypes.cs
    const CLSID_SP_VOICE: Guid = Guid {
        data1: 0x9674_9377,
        data2: 0x3391,
        data3: 0x11d2,
        data4: [0x9e, 0xe3, 0x00, 0xc0, 0x4f, 0x79, 0x73, 0x96],
    };
    const IID_ISP_VOICE: Guid = Guid {
        data1: 0x6c44_df74,
        data2: 0x72b9,
        data3: 0x4992,
        data4: [0xa1, 0xec, 0xef, 0x99, 0x6e, 0x04, 0x22, 0xd4],
    };
    const CLSID_SP_STREAM: Guid = Guid {
        data1: 0x715d_9c59,
        data2: 0x4442,
        data3: 0x11d2,
        data4: [0x96, 0x05, 0x00, 0xc0, 0x4f, 0x8e, 0xe6, 0x28],
    };
    const IID_ISP_STREAM: Guid = Guid {
        data1: 0x12e3_cca9,
        data2: 0x7518,
        data3: 0x44c5,
        data4: [0xa5, 0xe7, 0xba, 0x5a, 0x79, 0xcb, 0x92, 0x9e],
    };
    const SPDFID_WAVEFORMATEX: Guid = Guid {
        data1: 0xc31a_dbae,
        data2: 0x527f,
        data3: 0x4ff5,
        data4: [0xa2, 0x30, 0xf6, 0x2b, 0xb6, 0x1f, 0xf7, 0x0c],
    };

    #[link(name = "ole32")]
    extern "system" {
        fn CoInitializeEx(pv_reserved: *mut c_void, dw_co_init: u32) -> i32;
        fn CoUninitialize();
        fn CoCreateInstance(
            rclsid: *const Guid,
            p_unk_outer: *mut c_void,
            dw_cls_context: u32,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> i32;
        fn CreateStreamOnHGlobal(
            h_global: *mut c_void,
            f_delete_on_release: i32,
            ppstm: *mut *mut c_void,
        ) -> i32;
        fn GetHGlobalFromStream(pstm: *mut c_void, phglobal: *mut *mut c_void) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalSize(h_mem: *mut c_void) -> usize;
    }

    struct ComInitGuard {
        should_uninit: bool,
    }

    impl Drop for ComInitGuard {
        fn drop(&mut self) {
            if self.should_uninit {
                unsafe { CoUninitialize() };
            }
        }
    }

    struct ComPtr(*mut c_void);

    impl ComPtr {
        fn is_null(&self) -> bool {
            self.0.is_null()
        }

        unsafe fn vtable_entry(&self, index: usize) -> *const c_void {
            let vtbl = *(self.0 as *const *const *const c_void);
            *vtbl.add(index)
        }
    }

    impl Drop for ComPtr {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    type FnRelease = unsafe extern "system" fn(*mut c_void) -> u32;
                    let release: FnRelease = std::mem::transmute(self.vtable_entry(2));
                    let _ = release(self.0);
                }
            }
        }
    }

    pub fn synthesize(text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        let trimmed = text.trim();
        if trimmed.is_empty() {
            return Err("empty text".into());
        }

        let init_hr = unsafe { CoInitializeEx(ptr::null_mut(), COINIT_MULTITHREADED) };
        if init_hr < 0 && init_hr != RPC_E_CHANGED_MODE {
            return Err(format!("COM CoInitializeEx failed: 0x{:08X}", init_hr as u32));
        }
        let _com_guard = ComInitGuard { should_uninit: init_hr >= 0 };

        // 1. Create in-memory IStream backed by HGlobal.
        let mut raw_istream: *mut c_void = ptr::null_mut();
        let hr = unsafe { CreateStreamOnHGlobal(ptr::null_mut(), 1, &mut raw_istream) };
        if hr < 0 || raw_istream.is_null() {
            return Err(format!("CreateStreamOnHGlobal failed: 0x{:08X}", hr as u32));
        }
        let istream = ComPtr(raw_istream);

        // 2. Create ISpStream and bind it to our memory IStream with 22.05kHz 16-bit mono PCM.
        let mut raw_sp_stream: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SP_STREAM,
                ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ISP_STREAM,
                &mut raw_sp_stream,
            )
        };
        if hr < 0 || raw_sp_stream.is_null() {
            return Err(format!("CoCreateInstance(CLSID_SpStream) failed: 0x{:08X}", hr as u32));
        }
        let sp_stream = ComPtr(raw_sp_stream);

        let block_align = SAPI_CHANNELS * 2;
        let wfx = WaveFormatEx {
            w_format_tag: WAVE_FORMAT_PCM,
            n_channels: SAPI_CHANNELS,
            n_samples_per_sec: SAPI_SAMPLE_RATE,
            n_avg_bytes_per_sec: SAPI_SAMPLE_RATE * u32::from(block_align),
            n_block_align: block_align,
            w_bits_per_sample: 16,
            cb_size: 0,
        };

        // ISpStream::SetBaseStream is vtable slot 15.
        type FnSetBaseStream = unsafe extern "system" fn(
            *mut c_void,
            *mut c_void,
            *const Guid,
            *const WaveFormatEx,
        ) -> i32;
        let hr = unsafe {
            let set_base: FnSetBaseStream = std::mem::transmute(sp_stream.vtable_entry(15));
            set_base(sp_stream.0, istream.0, &SPDFID_WAVEFORMATEX, &wfx)
        };
        if hr < 0 {
            return Err(format!("ISpStream::SetBaseStream failed: 0x{:08X}", hr as u32));
        }

        // 3. Create ISpVoice and direct its output into our memory ISpStream.
        let mut raw_voice: *mut c_void = ptr::null_mut();
        let hr = unsafe {
            CoCreateInstance(
                &CLSID_SP_VOICE,
                ptr::null_mut(),
                CLSCTX_ALL,
                &IID_ISP_VOICE,
                &mut raw_voice,
            )
        };
        if hr < 0 || raw_voice.is_null() {
            return Err(format!("CoCreateInstance(CLSID_SpVoice) failed: 0x{:08X}", hr as u32));
        }
        let voice = ComPtr(raw_voice);

        // ISpVoice::SetOutput is vtable slot 13.
        type FnSetOutput = unsafe extern "system" fn(*mut c_void, *mut c_void, i32) -> i32;
        let hr = unsafe {
            let set_output: FnSetOutput = std::mem::transmute(voice.vtable_entry(13));
            set_output(voice.0, sp_stream.0, 0)
        };
        if hr < 0 {
            return Err(format!("ISpVoice::SetOutput failed: 0x{:08X}", hr as u32));
        }

        // ISpVoice::SetRate is vtable slot 28.
        let spec = persona.spec();
        type FnSetRate = unsafe extern "system" fn(*mut c_void, i32) -> i32;
        let _ = unsafe {
            let set_rate: FnSetRate = std::mem::transmute(voice.vtable_entry(28));
            set_rate(voice.0, i32::from(spec.sapi_rate.clamp(-10, 10)))
        };

        // ISpVoice::Speak is vtable slot 20. Try SAPI XML for Chinese gender selection first,
        // then fall back to plain text if the machine lacks a matching language voice.
        type FnSpeak = unsafe extern "system" fn(*mut c_void, *const u16, u32, *mut u32) -> i32;
        let speak: FnSpeak = unsafe { std::mem::transmute(voice.vtable_entry(20)) };
        let xml = format!(
            "<voice optional=\"Language=804;Gender={}\">{}</voice>",
            spec.sapi_gender,
            escape_xml(trimmed)
        );
        let xml_w: Vec<u16> = xml.encode_utf16().chain(Some(0)).collect();
        let hr = unsafe { speak(voice.0, xml_w.as_ptr(), SPF_IS_XML, ptr::null_mut()) };
        if hr < 0 {
            let plain_w: Vec<u16> = trimmed.encode_utf16().chain(Some(0)).collect();
            let hr2 = unsafe { speak(voice.0, plain_w.as_ptr(), SPF_IS_NOT_XML, ptr::null_mut()) };
            if hr2 < 0 {
                return Err(format!("ISpVoice::Speak failed: 0x{:08X}", hr2 as u32));
            }
        }

        // Detach stream from voice & close ISpStream (vtable slot 18) before reading HGlobal.
        let _ = unsafe {
            let set_output: FnSetOutput = std::mem::transmute(voice.vtable_entry(13));
            set_output(voice.0, ptr::null_mut(), 0)
        };
        type FnClose = unsafe extern "system" fn(*mut c_void) -> i32;
        let _ = unsafe {
            let close: FnClose = std::mem::transmute(sp_stream.vtable_entry(18));
            close(sp_stream.0)
        };
        if istream.is_null() {
            return Err("memory IStream unexpectedly null".into());
        }

        let mut hglobal: *mut c_void = ptr::null_mut();
        let hr = unsafe { GetHGlobalFromStream(istream.0, &mut hglobal) };
        if hr < 0 || hglobal.is_null() {
            return Err(format!("GetHGlobalFromStream failed: 0x{:08X}", hr as u32));
        }

        let total_bytes = unsafe { GlobalSize(hglobal) };
        let aligned = total_bytes - (total_bytes % 2);
        if aligned == 0 {
            return Err("Windows COM SAPI5 synthesized empty audio".into());
        }
        let locked = unsafe { GlobalLock(hglobal) };
        if locked.is_null() {
            return Err("GlobalLock failed on SAPI5 memory buffer".into());
        }
        let raw_slice = unsafe { std::slice::from_raw_parts(locked as *const u8, aligned) };
        let (chunks, _) = raw_slice.as_chunks::<2>();
        let pcm_i16: Vec<i16> = chunks.iter().map(|&b| i16::from_le_bytes(b)).collect();
        unsafe {
            let _ = GlobalUnlock(hglobal);
        }

        Ok(AudioClip {
            sample_rate: SAPI_SAMPLE_RATE,
            channels: SAPI_CHANNELS,
            pcm_i16,
        })
    }
}

impl TtsBackend for SapiTts {
    fn name(&self) -> &'static str {
        "sapi5_com"
    }

    #[cfg(windows)]
    fn synthesize(&self, text: &str, persona: VoicePersona) -> Result<AudioClip, String> {
        win_sapi_com::synthesize(text, persona)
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

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

impl CustomHttpTts {
    pub fn from_settings(settings: &CompanionSettings) -> Option<Self> {
        let url = settings
            .custom_tts_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_TTS_URL"))?;
        let model = settings
            .custom_tts_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_TTS_MODEL"))
            .unwrap_or_else(|| "tts-1".to_string());
        let api_key = settings
            .custom_tts_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_TTS_KEY"));
        let voice_override = settings
            .custom_tts_voice
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_TTS_VOICE"));

        Some(Self {
            url,
            api_key,
            model,
            voice_override,
            timeout: Duration::from_millis(8000),
        })
    }
}

pub(crate) struct ParsedHttpUrl {
    pub(crate) https: bool,
    pub(crate) host: String,
    pub(crate) host_header: String,
    pub(crate) port: u16,
    pub(crate) path_and_query: String,
}

pub(crate) fn parse_http_url(url: &str) -> Result<ParsedHttpUrl, String> {
    let trimmed = url.trim();
    if trimmed.contains(['\r', '\n']) {
        return Err("custom URL contains invalid control characters".into());
    }
    let (https, rest) = if let Some(r) = trimmed.strip_prefix("https://") {
        (true, r)
    } else if let Some(r) = trimmed.strip_prefix("http://") {
        (false, r)
    } else {
        return Err(format!("custom URL must start with http:// or https://: {trimmed}"));
    };

    let (authority, path_and_query) = match rest.find(['/', '?']) {
        Some(idx) if rest.as_bytes()[idx] == b'?' => (&rest[..idx], format!("/{}", &rest[idx..])),
        Some(idx) => (&rest[..idx], rest[idx..].to_string()),
        None => (rest, "/".to_string()),
    };
    if authority.is_empty() {
        return Err("custom URL missing host".into());
    }

    let default_port = if https { 443 } else { 80 };
    let (host, port) = if let Some(after_open) = authority.strip_prefix('[') {
        let close = after_open
            .find(']')
            .ok_or_else(|| "invalid IPv6 host in custom URL".to_string())?;
        let host = after_open[..close].to_string();
        let rem = &after_open[close + 1..];
        let port = if let Some(p) = rem.strip_prefix(':') {
            p.parse::<u16>().map_err(|_| format!("invalid port in URL: {p}"))?
        } else if rem.is_empty() {
            default_port
        } else {
            return Err("invalid authority in custom URL".into());
        };
        (host, port)
    } else if let Some((h, p)) = authority.rsplit_once(':') {
        let port = p.parse::<u16>().map_err(|_| format!("invalid port in URL: {p}"))?;
        (h.to_string(), port)
    } else {
        (authority.to_string(), default_port)
    };

    if host.is_empty() {
        return Err("custom URL host is empty".into());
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

pub(crate) fn read_bounded<R: Read>(reader: &mut R, limit: usize) -> Result<Vec<u8>, String> {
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

pub(crate) fn decode_chunked_body(mut body: &[u8]) -> Result<Vec<u8>, String> {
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

/// Execute an HTTP/HTTPS request and return `(status_code, decoded_body)`.
pub(crate) fn send_http_request(
    parsed: &ParsedHttpUrl,
    req_buf: &[u8],
    timeout: Duration,
) -> Result<(u16, Vec<u8>), String> {
    let tcp = connect_for_target(&parsed.host, parsed.port, parsed.https, timeout)?;
    let raw_response = if parsed.https {
        let tls = tls_config()?;
        let server_name = ServerName::try_from(parsed.host.clone())
            .map_err(|e| format!("invalid TLS host: {e}"))?;
        let conn =
            ClientConnection::new(tls, server_name).map_err(|e| format!("TLS init failed: {e}"))?;
        let mut stream = StreamOwned::new(conn, tcp);
        stream
            .write_all(req_buf)
            .and_then(|()| stream.flush())
            .map_err(|e| format!("HTTPS write failed: {e}"))?;
        read_bounded(&mut stream, MAX_HTTP_RESPONSE_BYTES)?
    } else {
        let mut stream = tcp;
        stream
            .write_all(req_buf)
            .and_then(|()| stream.flush())
            .map_err(|e| format!("HTTP write failed: {e}"))?;
        read_bounded(&mut stream, MAX_HTTP_RESPONSE_BYTES)?
    };

    let header_end = raw_response
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .ok_or_else(|| "HTTP response missing header terminator".to_string())?;
    let head_str = String::from_utf8_lossy(&raw_response[..header_end]);
    let status_line = head_str.lines().next().unwrap_or("");
    let status_code = status_line
        .split_whitespace()
        .nth(1)
        .and_then(|s| s.parse::<u16>().ok())
        .ok_or_else(|| format!("malformed HTTP status line: {status_line}"))?;

    let is_chunked = head_str.lines().skip(1).any(|line| {
        line.split_once(':').is_some_and(|(k, v)| {
            k.trim().eq_ignore_ascii_case("transfer-encoding")
                && v.to_ascii_lowercase().contains("chunked")
        })
    });

    let payload = &raw_response[header_end + 4..];
    let body = if is_chunked { decode_chunked_body(payload)? } else { payload.to_vec() };
    Ok((status_code, body))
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
             Accept: audio/wav, audio/mpeg, application/octet-stream\r\n\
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

        let (status_code, audio_bytes) = send_http_request(&parsed, &req_buf, self.timeout)?;
        if !(200..300).contains(&status_code) {
            return Err(format!("custom TTS HTTP error {status_code}"));
        }

        decode_audio_bytes(&audio_bytes)
    }
}

/// Ordered fallback chain: Custom HTTP (if configured) -> Edge Neural -> Windows WinRT/SAPI5.
pub struct FallbackTts {
    backends: Vec<Arc<dyn TtsBackend>>,
    last_active: Mutex<Option<&'static str>>,
}

impl FallbackTts {
    pub fn new(backends: Vec<Arc<dyn TtsBackend>>) -> Self {
        Self { backends, last_active: Mutex::new(None) }
    }

    pub fn from_settings(settings: &CompanionSettings) -> Self {
        let mut backends: Vec<Arc<dyn TtsBackend>> = Vec::with_capacity(3);
        if let Some(custom) = CustomHttpTts::from_settings(settings) {
            backends.push(Arc::new(custom));
        }
        backends.push(Arc::new(EdgeTts::default()));
        backends.push(Arc::new(SapiTts));
        Self::new(backends)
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
        for (idx, backend) in self.backends.iter().enumerate() {
            match backend.synthesize(text, persona) {
                Ok(clip) if !clip.is_empty() => {
                    let mut last = self.last_active.lock().unwrap_or_else(|e| e.into_inner());
                    if *last != Some(backend.name()) {
                        if idx > 0 && !errors.is_empty() {
                            eprintln!(
                                "[finny-tts] primary TTS failed ({}); switched to {}",
                                errors.join("; "),
                                backend.name()
                            );
                        } else {
                            eprintln!("[finny-tts] active backend: {}", backend.name());
                        }
                        *last = Some(backend.name());
                    }
                    return Ok(clip);
                }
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
        assert!(
            ssml.contains("Microsoft Server Speech Text to Speech Voice (zh-CN, XiaoyiNeural)"),
            "missing canonical voice in {ssml}"
        );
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
        assert!(spec.pitch.ends_with("Hz"), "Edge TTS pitch must use Hz unit: {}", spec.pitch);
        assert!(ssml.contains("1 &lt; 2 &amp; 3 &gt; 0"), "missing XML escaping in {ssml}");
        assert!(!ssml.contains("1 < 2"), "raw '<' leaked into SSML: {ssml}");
        assert!(!ssml.contains("2 & 3"), "raw '&' leaked into SSML: {ssml}");
    }

    #[test]
    fn test_sec_ms_gec_v2_matches_reference_vectors() {
        // Exact reference vectors from rany2/edge-tts 7.4.3 generate_sec_ms_gec_v2()
        assert_eq!(
            sec_ms_gec(0),
            "52BC7A17B50DFEC9-28C4394775C8751CD2F6859C030C06DB1489ACAB3B3A7651831FC26895177ED6"
        );
        let token = sec_ms_gec(1_700_000_000);
        assert_eq!(
            token,
            "2CD23A2CA0B2595A-F3C846C370E05F9CC83ACC5F995C5F5D87A4D0F14CE8936A0F902E64099E38A2"
        );
        assert_eq!(
            sec_ms_gec(1_798_456_200),
            "BB0B7853D520E090-F5C264C0104A0FDAAFBCEBFC664F16E44131B281254308B05EFBF3EA4C3ABAE3"
        );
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

    #[test]
    fn test_edge_js_timestamp_and_http_date_roundtrip() {
        // 1970-01-01 00:00:00 UTC was Thursday.
        assert_eq!(
            format_edge_js_timestamp(0),
            "Thu Jan 01 1970 00:00:00 GMT+0000 (Coordinated Universal Time)"
        );
        // 2026-12-27 11:17:00 UTC is Sunday.
        let ts = parse_http_date_unix("Sun, 27 Dec 2026 11:17:00 GMT").expect("valid HTTP date");
        assert_eq!(
            format_edge_js_timestamp(ts),
            "Sun Dec 27 2026 11:17:00 GMT+0000 (Coordinated Universal Time)"
        );
        assert!(parse_http_date_unix("not-a-date").is_none());
    }

    #[test]
    fn test_mp3_header_parser_mpeg2_24khz_and_id3_skip() {
        // MPEG-2 (version=0b10), Layer III (0b01), no CRC (1): 0xFF 0xF3
        // Bitrate idx=6 (48 kbps for MPEG2 L3 -> 0x60), SR idx=1 (24000 Hz -> 0x04): 0x64
        // Mono (channel_mode=0b11 -> 0xC0): 0xC0
        let frame_hdr = [0xFF, 0xF3, 0x64, 0xC0, 0x00, 0x00];
        let info = parse_mp3_header(&frame_hdr).expect("MPEG2 24kHz 48kbps mono should parse");
        assert_eq!(info.data_offset, 0);
        assert_eq!(info.sample_rate, 24_000);
        assert_eq!(info.channels, 1);
        assert_eq!(info.bitrate_bps, 48_000);
        assert_eq!(info.block_size, 144);

        // Prepend a 15-byte ID3v2 header (10-byte header + 5-byte payload).
        let mut with_id3 = vec![b'I', b'D', b'3', 4, 0, 0, 0, 0, 0, 5, 1, 2, 3, 4, 5];
        with_id3.extend_from_slice(&frame_hdr);
        let info2 = parse_mp3_header(&with_id3).expect("ID3v2-prefixed MP3 should parse");
        assert_eq!(info2.data_offset, 15);
        assert_eq!(info2.sample_rate, 24_000);

        // MPEG-1 (version=0b11), Layer III (0b01), no CRC: 0xFF 0xFB
        // Bitrate idx=9 (128 kbps -> 0x90), SR idx=0 (44100 Hz -> 0x00): 0x90
        // Joint stereo (0b01 -> 0x40): 0x40
        let mpeg1_hdr = [0xFF, 0xFB, 0x90, 0x40];
        let info3 = parse_mp3_header(&mpeg1_hdr).expect("MPEG1 44.1kHz 128kbps stereo should parse");
        assert_eq!(info3.sample_rate, 44_100);
        assert_eq!(info3.channels, 2);
        assert_eq!(info3.bitrate_bps, 128_000);
        assert_eq!(info3.block_size, 417);

        assert!(parse_mp3_header(b"random non-mp3 bytes").is_err());
    }

    #[test]
    fn test_edge_endpoint_url_uses_expected_auth_param() {
        let primary = EdgeTts::build_endpoint_url(
            EDGE_PRIMARY_WSS,
            false,
            "ABCDEF",
            SEC_MS_GEC_VERSION,
            "1234",
        );
        assert!(primary.contains("speech.platform.bing.com"));
        assert!(primary.contains("TrustedClientToken="));
        assert!(primary.contains("Sec-MS-GEC-Version=2-"));
        assert!(!primary.contains("Ocp-Apim-Subscription-Key="));

        let fallback = EdgeTts::build_endpoint_url(
            EDGE_FALLBACK_WSS,
            true,
            "ABCDEF",
            SEC_MS_GEC_VERSION,
            "1234",
        );
        assert!(fallback.contains("api.msedgeservices.com"));
        assert!(fallback.contains("Ocp-Apim-Subscription-Key="));
    }

    #[test]
    fn test_windows_proxy_server_parsing_and_bypass_matching() {
        assert_eq!(
            parse_windows_proxy_server("127.0.0.1:7890", true).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891", true).as_deref(),
            Some("http://127.0.0.1:7891")
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;https=127.0.0.1:7891", false).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(
            parse_windows_proxy_server("http=127.0.0.1:7890;ftp=127.0.0.1:2121", true).as_deref(),
            Some("http://127.0.0.1:7890")
        );
        assert_eq!(parse_windows_proxy_server("   ", true), None);

        assert!(is_local_or_bypassed("127.0.0.1", ""));
        assert!(is_local_or_bypassed("localhost", ""));
        assert!(is_local_or_bypassed("api.internal.local", "<local>;*.internal.local"));
        assert!(is_local_or_bypassed("sub.example.com", ".example.com"));
        assert!(!is_local_or_bypassed("api.msedgeservices.com", "localhost;127.*;*.local"));
        assert!(is_local_or_bypassed("any.host.com", "*"));

        assert_eq!(base64_encode(b"user:pass"), "dXNlcjpwYXNz");
        assert_eq!(base64_encode(b"a"), "YQ==");
        assert_eq!(base64_encode(b"ab"), "YWI=");
    }
}
