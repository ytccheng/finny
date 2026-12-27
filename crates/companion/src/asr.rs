//! Optional OpenAI-compatible Cloud ASR client (works with SiliconFlow SenseVoiceSmall,
//! OpenAI Whisper, Groq Whisper, FunASR gateways, etc.).
//!
//! Takes raw 16 kHz mono 16-bit PCM speech audio from the turn splitter, wraps it in a
//! minimal 44-byte WAV container, uploads via `multipart/form-data` to `/audio/transcriptions`,
//! strips SenseVoice metadata tags (`<|zh|>`, `<|NEUTRAL|>`, etc.), and returns clean text.

use crate::store::CompanionSettings;
use crate::tts::{parse_http_url, send_http_request};
use std::fmt::Write as _;
use std::io::Write as _;
use std::time::Duration;

const PCM_SAMPLE_RATE: u32 = 16_000;
const PCM_CHANNELS: u16 = 1;
const PCM_BITS: u16 = 16;

fn env_nonempty(key: &str) -> Option<String> {
    std::env::var(key)
        .ok()
        .map(|v| v.trim().to_string())
        .filter(|v| !v.is_empty())
}

/// Wrap 16 kHz mono 16-bit little-endian PCM bytes into a standard 44-byte RIFF/WAVE file.
pub fn encode_wav_pcm(pcm: &[u8]) -> Vec<u8> {
    let aligned_len = pcm.len() - (pcm.len() % 2);
    let data_len = u32::try_from(aligned_len).unwrap_or(u32::MAX);
    let riff_len = data_len.saturating_add(36);
    let byte_rate = PCM_SAMPLE_RATE * u32::from(PCM_CHANNELS) * u32::from(PCM_BITS / 8);
    let block_align = PCM_CHANNELS * (PCM_BITS / 8);

    let mut wav = Vec::with_capacity(44 + aligned_len);
    wav.extend_from_slice(b"RIFF");
    wav.extend_from_slice(&riff_len.to_le_bytes());
    wav.extend_from_slice(b"WAVE");
    wav.extend_from_slice(b"fmt ");
    wav.extend_from_slice(&16u32.to_le_bytes());
    wav.extend_from_slice(&1u16.to_le_bytes()); // PCM
    wav.extend_from_slice(&PCM_CHANNELS.to_le_bytes());
    wav.extend_from_slice(&PCM_SAMPLE_RATE.to_le_bytes());
    wav.extend_from_slice(&byte_rate.to_le_bytes());
    wav.extend_from_slice(&block_align.to_le_bytes());
    wav.extend_from_slice(&PCM_BITS.to_le_bytes());
    wav.extend_from_slice(b"data");
    wav.extend_from_slice(&data_len.to_le_bytes());
    wav.extend_from_slice(&pcm[..aligned_len]);
    wav
}

/// Remove SenseVoice / Whisper special bracket tags such as `<|zh|>`, `<|NEUTRAL|>`, `<|Speech|>`.
pub fn strip_asr_tags(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    while let Some(start) = rest.find("<|") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("|>") {
            rest = &after[end + 2..];
        } else {
            out.push_str(&rest[start..]);
            rest = "";
            break;
        }
    }
    out.push_str(rest);
    out.trim().to_string()
}

/// OpenAI-compatible `/audio/transcriptions` client.
#[derive(Debug, Clone)]
pub struct CloudAsrClient {
    pub url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub language: String,
    pub timeout: Duration,
}

impl CloudAsrClient {
    /// Build a [`CloudAsrClient`] from `companion.json` settings or `FINNY_ASR_*` env vars.
    pub fn from_settings(settings: &CompanionSettings) -> Option<Self> {
        let url = settings
            .custom_asr_url
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_ASR_URL"))?;
        let api_key = settings
            .custom_asr_key
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_ASR_KEY"));
        let model = settings
            .custom_asr_model
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_ASR_MODEL"))
            .unwrap_or_else(|| "FunAudioLLM/SenseVoiceSmall".to_string());
        let language = settings
            .custom_asr_lang
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToOwned::to_owned)
            .or_else(|| env_nonempty("FINNY_ASR_LANG"))
            .unwrap_or_else(|| "zh".to_string());

        Some(Self {
            url,
            api_key,
            model,
            language,
            timeout: Duration::from_secs(10),
        })
    }

    /// Transcribe 16 kHz mono 16-bit PCM audio via multipart HTTP POST.
    pub fn transcribe(&self, pcm_16k_mono: &[u8], prompt: &str) -> Result<String, String> {
        if pcm_16k_mono.len() < 320 {
            return Ok(String::new());
        }
        let parsed = parse_http_url(&self.url)?;
        let wav = encode_wav_pcm(pcm_16k_mono);
        let boundary = "----FinnyAsrBoundary7MA4YWxkTrZu0gW";

        let mut body = Vec::with_capacity(wav.len() + 1024);
        let push_field = |buf: &mut Vec<u8>, name: &str, value: &str| {
            let _ = write!(
                buf,
                "--{boundary}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n\r\n{value}\r\n"
            );
        };
        push_field(&mut body, "model", &self.model);
        if !self.language.is_empty() {
            push_field(&mut body, "language", &self.language);
        }
        let clean_prompt = prompt.trim();
        if !clean_prompt.is_empty() {
            push_field(&mut body, "prompt", clean_prompt);
        }
        let _ = write!(
            body,
            "--{boundary}\r\n\
             Content-Disposition: form-data; name=\"file\"; filename=\"speech.wav\"\r\n\
             Content-Type: audio/wav\r\n\r\n"
        );
        body.extend_from_slice(&wav);
        let _ = write!(body, "\r\n--{boundary}--\r\n");

        let mut req_head = format!(
            "POST {} HTTP/1.1\r\n\
             Host: {}\r\n\
             Content-Type: multipart/form-data; boundary={boundary}\r\n\
             Content-Length: {}\r\n\
             Accept: application/json\r\n\
             Connection: close\r\n",
            parsed.path_and_query,
            parsed.host_header,
            body.len()
        );
        if let Some(ref key) = self.api_key {
            if key.contains(['\r', '\n']) {
                return Err("custom ASR API key contains invalid control characters".into());
            }
            let _ = write!(&mut req_head, "Authorization: Bearer {key}\r\n");
        }
        req_head.push_str("\r\n");

        let mut req_buf = Vec::with_capacity(req_head.len() + body.len());
        req_buf.extend_from_slice(req_head.as_bytes());
        req_buf.extend_from_slice(&body);

        let (status, resp_body) = send_http_request(&parsed, &req_buf, self.timeout)?;
        if !(200..300).contains(&status) {
            let preview = String::from_utf8_lossy(&resp_body[..resp_body.len().min(200)]);
            return Err(format!("cloud ASR HTTP {status}: {}", preview.trim()));
        }

        let resp_str = String::from_utf8_lossy(&resp_body);
        let raw_text = if let Ok(v) = serde_json::from_str::<serde_json::Value>(&resp_str) {
            v.get("text")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string()
        } else {
            resp_str.into_owned()
        };
        Ok(strip_asr_tags(&raw_text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tts::parse_wav_pcm;
    use std::io::{Read, Write};
    use std::net::TcpListener;

    #[test]
    fn test_encode_wav_pcm_roundtrips_with_parser() {
        let samples: Vec<i16> = vec![0, 500, -500, 1234, -4321];
        let pcm: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
        let wav = encode_wav_pcm(&pcm);
        let clip = parse_wav_pcm(&wav).expect("encoded 16kHz WAV should parse");
        assert_eq!(clip.sample_rate, 16_000);
        assert_eq!(clip.channels, 1);
        assert_eq!(clip.pcm_i16, samples);
    }

    #[test]
    fn test_strip_asr_tags_cleans_sensevoice_tokens() {
        assert_eq!(
            strip_asr_tags("<|zh|><|NEUTRAL|><|Speech|><|woitn|>把这段文字放到对话框里面"),
            "把这段文字放到对话框里面"
        );
        assert_eq!(strip_asr_tags("  普通中文文本  "), "普通中文文本");
    }

    #[test]
    fn test_cloud_asr_posts_multipart_and_strips_tags() {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let addr = listener.local_addr().unwrap();

        let server = std::thread::spawn(move || {
            let (mut sock, _) = listener.accept().expect("accept");
            let mut req = Vec::new();
            let mut tmp = [0u8; 2048];
            let mut expected_total: Option<usize> = None;
            loop {
                if let Some(total) = expected_total {
                    if req.len() >= total {
                        break;
                    }
                }
                let n = sock.read(&mut tmp).unwrap();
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
            let req_text = String::from_utf8_lossy(&req);
            assert!(req_text.starts_with("POST /v1/audio/transcriptions HTTP/1.1\r\n"));
            assert!(req_text.contains("Authorization: Bearer asr-secret\r\n"));
            assert!(req_text.contains("FunAudioLLM/SenseVoiceSmall"));
            assert!(req_text.contains("filename=\"speech.wav\""));
            assert!(req_text.contains("RIFF"));

            let json_body = r#"{"text":"<|zh|><|NEUTRAL|><|Speech|>放到对话框里面"}"#;
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                json_body.len(),
                json_body
            );
            sock.write_all(resp.as_bytes()).unwrap();
            sock.flush().unwrap();
        });

        let client = CloudAsrClient {
            url: format!("http://{addr}/v1/audio/transcriptions"),
            api_key: Some("asr-secret".into()),
            model: "FunAudioLLM/SenseVoiceSmall".into(),
            language: "zh".into(),
            timeout: Duration::from_secs(5),
        };
        let pcm = vec![0u8; 3200];
        let text = client.transcribe(&pcm, "对话框, 输入框").expect("ASR call should succeed");
        assert_eq!(text, "放到对话框里面");
        server.join().unwrap();
    }
}
