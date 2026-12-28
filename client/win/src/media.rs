//! Finny native screenshot (lossless PNG + Windows CF_DIB clipboard) and in-process Motion-JPEG
//! screen recording (`.avi`) — zero PowerShell, zero external binaries, zero LLM calls.

use crate::frame::{shrink, Frame};
use crate::picture::{encode, Format};
use serde_json::{json, Value};
use std::fs;
#[cfg(windows)]
use std::fs::File;
#[cfg(windows)]
use std::io::BufWriter;
use std::io::{Seek, SeekFrom, Write};
use std::path::PathBuf;
#[cfg(windows)]
use std::time::Instant;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const RECORD_TARGET_FPS: u32 = 10;
pub const RECORD_MAX_WIDTH: usize = 1280;
pub const RECORD_MAX_SECONDS: u64 = 600; // 10 minutes safety cap
pub const RECORD_MAX_BYTES: u64 = 512 * 1024 * 1024; // 512 MB safety cap

/// Build a 24-bit bottom-up `BI_RGB` Windows DIB (`BITMAPINFOHEADER` + BGR24 pixels)
/// suitable for `SetClipboardData(CF_DIB, ...)`.
/// Bottom-up 24-bit `BI_RGB` has universal compatibility across WeChat, QQ, Feishu, Paint, Word, etc.
pub fn frame_to_dib_24(frame: &Frame) -> Vec<u8> {
    let w = frame.width;
    let h = frame.height;
    let row_stride = (w * 3 + 3) & !3;
    let image_bytes = row_stride * h;
    let mut out = Vec::with_capacity(40 + image_bytes);

    // BITMAPINFOHEADER (40 bytes)
    out.extend_from_slice(&40u32.to_le_bytes()); // biSize
    out.extend_from_slice(&(w as i32).to_le_bytes()); // biWidth
    out.extend_from_slice(&(h as i32).to_le_bytes()); // biHeight (>0 = bottom-up)
    out.extend_from_slice(&1u16.to_le_bytes()); // biPlanes
    out.extend_from_slice(&24u16.to_le_bytes()); // biBitCount
    out.extend_from_slice(&0u32.to_le_bytes()); // biCompression = BI_RGB
    out.extend_from_slice(&(image_bytes as u32).to_le_bytes()); // biSizeImage
    out.extend_from_slice(&0i32.to_le_bytes()); // biXPelsPerMeter
    out.extend_from_slice(&0i32.to_le_bytes()); // biYPelsPerMeter
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrUsed
    out.extend_from_slice(&0u32.to_le_bytes()); // biClrImportant

    let pad = row_stride - w * 3;
    for dst_y in 0..h {
        let src_y = h - 1 - dst_y;
        let row = frame.row(src_y);
        for x in 0..w {
            let p = x * 4;
            // Frame pixels are BGRA
            out.push(row[p]);
            out.push(row[p + 1]);
            out.push(row[p + 2]);
        }
        for _ in 0..pad {
            out.push(0);
        }
    }
    out
}

/// Format local timestamp as `YYYYMMDD_HHMMSS` for clean, collision-free filenames.
pub fn format_timestamp_compact() -> String {
    #[cfg(windows)]
    {
        #[repr(C)]
        struct SystemTimeWin {
            year: u16,
            month: u16,
            day_of_week: u16,
            day: u16,
            hour: u16,
            minute: u16,
            second: u16,
            milliseconds: u16,
        }
        #[link(name = "kernel32")]
        extern "system" {
            fn GetLocalTime(lp_system_time: *mut SystemTimeWin);
        }
        let mut st = SystemTimeWin {
            year: 0,
            month: 0,
            day_of_week: 0,
            day: 0,
            hour: 0,
            minute: 0,
            second: 0,
            milliseconds: 0,
        };
        unsafe { GetLocalTime(&mut st) };
        if st.year >= 2000 {
            return format!(
                "{:04}{:02}{:02}_{:02}{:02}{:02}",
                st.year, st.month, st.day, st.hour, st.minute, st.second
            );
        }
    }
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (y, m, d, hh, mm, ss) = unix_to_utc_ymd_hms(secs);
    format!("{y:04}{m:02}{d:02}_{hh:02}{mm:02}{ss:02}")
}

fn unix_to_utc_ymd_hms(secs: u64) -> (i64, u32, u32, u32, u32, u32) {
    let days = (secs / 86_400) as i64;
    let rem = (secs % 86_400) as u32;
    let hh = rem / 3600;
    let mm = (rem % 3600) / 60;
    let ss = rem % 60;
    // Howard Hinnant's civil_from_days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };
    (year, m as u32, d as u32, hh, mm, ss)
}

/// Resolve and create the output folder for Finny screenshots or recordings:
/// prefers `%USERPROFILE%\Desktop\<subfolder>`, falling back to `%USERPROFILE%\Pictures\<subfolder>`
/// or the OS temp directory.
pub fn finny_media_dir(subfolder: &str) -> Result<PathBuf, String> {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let mut candidates = Vec::new();
    if let Some(h) = home {
        let desktop = h.join("Desktop");
        if desktop.is_dir() {
            candidates.push(desktop.join(subfolder));
        }
        let pictures = h.join("Pictures");
        if pictures.is_dir() {
            candidates.push(pictures.join(subfolder));
        }
        candidates.push(h.join(subfolder));
    }
    candidates.push(std::env::temp_dir().join(subfolder));

    let mut last_err = String::new();
    for dir in candidates {
        match fs::create_dir_all(&dir) {
            Ok(()) => return Ok(dir),
            Err(e) => last_err = format!("{}: {e}", dir.display()),
        }
    }
    Err(format!("unable to create Finny media directory: {last_err}"))
}

/// Minimal, standard-compliant pure-Rust AVI 1.0 Motion-JPEG (`MJPG`) writer.
/// Plays natively in Windows Media Player, Movies & TV, VLC, and browsers without external codecs.
pub struct AviMjpegWriter<W: Write + Seek> {
    writer: W,
    width: u32,
    height: u32,
    fps: u32,
    frames: Vec<(u32, u32)>, // (offset from "movi" FourCC, chunk payload len)
    max_frame_size: u32,
    total_bytes: u64,
    avih_offset: u64,
    strh_offset: u64,
    movi_size_offset: u64,
    movi_fourcc_offset: u64,
    finished: bool,
}

impl<W: Write + Seek> AviMjpegWriter<W> {
    pub fn new(mut writer: W, width: u32, height: u32, fps: u32) -> Result<Self, String> {
        let fps = fps.max(1);
        let io = |e: std::io::Error| format!("AVI write error: {e}");

        // RIFF header (12 bytes)
        writer.write_all(b"RIFF").map_err(io)?;
        writer.write_all(&0u32.to_le_bytes()).map_err(io)?; // patched at finish
        writer.write_all(b"AVI ").map_err(io)?;

        // LIST hdrl
        // Contents: "hdrl" (4) + "avih"(8+56=64) + LIST strl(12 + "strh"(8+56=64) + "strf"(8+40=48) = 124) = 192 bytes
        let strl_size: u32 = 4 + (8 + 56) + (8 + 40);
        let hdrl_size: u32 = 4 + (8 + 56) + (8 + strl_size);

        writer.write_all(b"LIST").map_err(io)?;
        writer.write_all(&hdrl_size.to_le_bytes()).map_err(io)?;
        writer.write_all(b"hdrl").map_err(io)?;

        // avih chunk (56 bytes payload)
        writer.write_all(b"avih").map_err(io)?;
        writer.write_all(&56u32.to_le_bytes()).map_err(io)?;
        let avih_offset = writer.stream_position().map_err(io)?;
        Self::write_avih(&mut writer, width, height, fps, 0, 0)?;

        // LIST strl
        writer.write_all(b"LIST").map_err(io)?;
        writer.write_all(&strl_size.to_le_bytes()).map_err(io)?;
        writer.write_all(b"strl").map_err(io)?;

        // strh chunk (56 bytes payload)
        writer.write_all(b"strh").map_err(io)?;
        writer.write_all(&56u32.to_le_bytes()).map_err(io)?;
        let strh_offset = writer.stream_position().map_err(io)?;
        Self::write_strh(&mut writer, width, height, 100, fps * 100, 0, 0)?;

        // strf chunk (40 bytes BITMAPINFOHEADER)
        writer.write_all(b"strf").map_err(io)?;
        writer.write_all(&40u32.to_le_bytes()).map_err(io)?;
        writer.write_all(&40u32.to_le_bytes()).map_err(io)?; // biSize
        writer.write_all(&(width as i32).to_le_bytes()).map_err(io)?; // biWidth
        writer.write_all(&(height as i32).to_le_bytes()).map_err(io)?; // biHeight
        writer.write_all(&1u16.to_le_bytes()).map_err(io)?; // biPlanes
        writer.write_all(&24u16.to_le_bytes()).map_err(io)?; // biBitCount
        writer.write_all(b"MJPG").map_err(io)?; // biCompression
        let raw_img = width.saturating_mul(height).saturating_mul(3);
        writer.write_all(&raw_img.to_le_bytes()).map_err(io)?; // biSizeImage
        writer.write_all(&0i32.to_le_bytes()).map_err(io)?; // biXPelsPerMeter
        writer.write_all(&0i32.to_le_bytes()).map_err(io)?; // biYPelsPerMeter
        writer.write_all(&0u32.to_le_bytes()).map_err(io)?; // biClrUsed
        writer.write_all(&0u32.to_le_bytes()).map_err(io)?; // biClrImportant

        // LIST movi
        writer.write_all(b"LIST").map_err(io)?;
        let movi_size_offset = writer.stream_position().map_err(io)?;
        writer.write_all(&4u32.to_le_bytes()).map_err(io)?; // patched at finish
        let movi_fourcc_offset = writer.stream_position().map_err(io)?;
        writer.write_all(b"movi").map_err(io)?;

        let total_bytes = writer.stream_position().map_err(io)?;
        Ok(Self {
            writer,
            width,
            height,
            fps,
            frames: Vec::new(),
            max_frame_size: 0,
            total_bytes,
            avih_offset,
            strh_offset,
            movi_size_offset,
            movi_fourcc_offset,
            finished: false,
        })
    }

    fn write_avih(
        w: &mut W,
        width: u32,
        height: u32,
        fps_x100_or_fps: u32,
        total_frames: u32,
        max_frame_size: u32,
    ) -> Result<(), String> {
        let io = |e: std::io::Error| format!("AVI avih write error: {e}");
        // Expects microsec_per_frame computed by caller or fps * 100
        let us_per_frame = if fps_x100_or_fps >= 100 {
            100_000_000u32 / fps_x100_or_fps
        } else {
            1_000_000u32 / fps_x100_or_fps.max(1)
        };
        let approx_fps = if fps_x100_or_fps >= 100 {
            (fps_x100_or_fps / 100).max(1)
        } else {
            fps_x100_or_fps.max(1)
        };
        let max_bytes_per_sec = max_frame_size.saturating_mul(approx_fps);
        w.write_all(&us_per_frame.to_le_bytes()).map_err(io)?; // dwMicroSecPerFrame
        w.write_all(&max_bytes_per_sec.to_le_bytes()).map_err(io)?; // dwMaxBytesPerSec
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwPaddingGranularity
        w.write_all(&0x10u32.to_le_bytes()).map_err(io)?; // dwFlags = AVIF_HASINDEX
        w.write_all(&total_frames.to_le_bytes()).map_err(io)?; // dwTotalFrames
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwInitialFrames
        w.write_all(&1u32.to_le_bytes()).map_err(io)?; // dwStreams
        w.write_all(&max_frame_size.to_le_bytes()).map_err(io)?; // dwSuggestedBufferSize
        w.write_all(&width.to_le_bytes()).map_err(io)?; // dwWidth
        w.write_all(&height.to_le_bytes()).map_err(io)?; // dwHeight
        w.write_all(&[0u8; 16]).map_err(io)?; // dwReserved[4]
        Ok(())
    }

    fn write_strh(
        w: &mut W,
        width: u32,
        height: u32,
        scale: u32,
        rate: u32,
        total_frames: u32,
        max_frame_size: u32,
    ) -> Result<(), String> {
        let io = |e: std::io::Error| format!("AVI strh write error: {e}");
        w.write_all(b"vids").map_err(io)?; // fccType
        w.write_all(b"MJPG").map_err(io)?; // fccHandler
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwFlags
        w.write_all(&0u16.to_le_bytes()).map_err(io)?; // wPriority
        w.write_all(&0u16.to_le_bytes()).map_err(io)?; // wLanguage
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwInitialFrames
        w.write_all(&scale.to_le_bytes()).map_err(io)?; // dwScale
        w.write_all(&rate.to_le_bytes()).map_err(io)?; // dwRate
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwStart
        w.write_all(&total_frames.to_le_bytes()).map_err(io)?; // dwLength
        w.write_all(&max_frame_size.to_le_bytes()).map_err(io)?; // dwSuggestedBufferSize
        w.write_all(&10_000u32.to_le_bytes()).map_err(io)?; // dwQuality
        w.write_all(&0u32.to_le_bytes()).map_err(io)?; // dwSampleSize
        w.write_all(&0i16.to_le_bytes()).map_err(io)?; // rcFrame.left
        w.write_all(&0i16.to_le_bytes()).map_err(io)?; // rcFrame.top
        w.write_all(&(width.min(i16::MAX as u32) as i16).to_le_bytes()).map_err(io)?; // rcFrame.right
        w.write_all(&(height.min(i16::MAX as u32) as i16).to_le_bytes()).map_err(io)?; // rcFrame.bottom
        Ok(())
    }

    /// Append one JPEG-encoded frame as a `00dc` video chunk.
    pub fn write_frame(&mut self, jpeg: &[u8]) -> Result<(), String> {
        if self.finished {
            return Err("AVI writer already finished".into());
        }
        let io = |e: std::io::Error| format!("AVI frame write error: {e}");
        let chunk_pos = self.writer.stream_position().map_err(io)?;
        let rel_offset = u32::try_from(chunk_pos - self.movi_fourcc_offset)
            .map_err(|_| "AVI recording exceeded 4 GiB RIFF limit".to_string())?;
        let len = u32::try_from(jpeg.len())
            .map_err(|_| "JPEG frame exceeded 4 GiB".to_string())?;

        self.writer.write_all(b"00dc").map_err(io)?;
        self.writer.write_all(&len.to_le_bytes()).map_err(io)?;
        self.writer.write_all(jpeg).map_err(io)?;
        let pad = if jpeg.len() % 2 == 1 {
            self.writer.write_all(&[0u8]).map_err(io)?;
            1u64
        } else {
            0u64
        };
        self.frames.push((rel_offset, len));
        if len > self.max_frame_size {
            self.max_frame_size = len;
        }
        self.total_bytes = self.total_bytes.saturating_add(8 + jpeg.len() as u64 + pad);
        Ok(())
    }

    pub fn bytes_written(&self) -> u64 {
        self.total_bytes
    }

    #[cfg(test)]
    pub fn frame_count(&self) -> usize {
        self.frames.len()
    }

    /// Finalize the `idx1` index and patch RIFF/header sizes so any player opens the `.avi` cleanly.
    /// `actual_elapsed` adjusts playback FPS so wall-clock duration matches reality.
    pub fn finish(&mut self, actual_elapsed: Option<Duration>) -> Result<(), String> {
        if self.finished {
            return Ok(());
        }
        self.finished = true;
        let io = |e: std::io::Error| format!("AVI finish error: {e}");

        let movi_end = self.writer.stream_position().map_err(io)?;
        let movi_size = u32::try_from(movi_end - self.movi_fourcc_offset)
            .map_err(|_| "AVI movi chunk exceeded 4 GiB".to_string())?;

        // Write idx1 index chunk
        let idx1_size = u32::try_from(self.frames.len().saturating_mul(16))
            .map_err(|_| "AVI idx1 chunk exceeded 4 GiB".to_string())?;
        self.writer.write_all(b"idx1").map_err(io)?;
        self.writer.write_all(&idx1_size.to_le_bytes()).map_err(io)?;
        for &(offset, len) in &self.frames {
            self.writer.write_all(b"00dc").map_err(io)?;
            self.writer.write_all(&0x10u32.to_le_bytes()).map_err(io)?; // AVIIF_KEYFRAME
            self.writer.write_all(&offset.to_le_bytes()).map_err(io)?;
            self.writer.write_all(&len.to_le_bytes()).map_err(io)?;
        }

        let file_end = self.writer.stream_position().map_err(io)?;
        let riff_size = u32::try_from(file_end - 8)
            .map_err(|_| "AVI file exceeded 4 GiB".to_string())?;

        let frame_count = self.frames.len() as u32;
        let fps_x100 = match actual_elapsed {
            Some(dur) if frame_count >= 2 && dur.as_secs_f64() >= 0.25 => {
                ((frame_count as f64 / dur.as_secs_f64()) * 100.0)
                    .round()
                    .clamp(100.0, 3000.0) as u32
            }
            _ => self.fps * 100,
        };

        // Patch RIFF size
        self.writer.seek(SeekFrom::Start(4)).map_err(io)?;
        self.writer.write_all(&riff_size.to_le_bytes()).map_err(io)?;

        // Patch avih
        self.writer.seek(SeekFrom::Start(self.avih_offset)).map_err(io)?;
        Self::write_avih(
            &mut self.writer,
            self.width,
            self.height,
            fps_x100,
            frame_count,
            self.max_frame_size,
        )?;

        // Patch strh
        self.writer.seek(SeekFrom::Start(self.strh_offset)).map_err(io)?;
        Self::write_strh(
            &mut self.writer,
            self.width,
            self.height,
            100,
            fps_x100,
            frame_count,
            self.max_frame_size,
        )?;

        // Patch movi LIST size
        self.writer.seek(SeekFrom::Start(self.movi_size_offset)).map_err(io)?;
        self.writer.write_all(&movi_size.to_le_bytes()).map_err(io)?;

        self.writer.flush().map_err(io)?;
        Ok(())
    }
}

/// Save a captured `Frame` as a lossless PNG into `Desktop\Finny截图\Finny_YYYYMMDD_HHMMSS.png`
/// (and copy it as `CF_DIB` to the Windows clipboard when running on Windows).
pub fn save_screenshot_frame(frame: &Frame) -> Result<Value, String> {
    let png_bytes = encode(frame, Format::Png)?;
    let dir = finny_media_dir("Finny截图")?;
    let stamp = format_timestamp_compact();
    let mut path = dir.join(format!("Finny_{stamp}.png"));
    if path.exists() {
        let mut idx = 2u32;
        while path.exists() && idx < 100 {
            path = dir.join(format!("Finny_{stamp}_{idx}.png"));
            idx += 1;
        }
    }
    fs::write(&path, &png_bytes).map_err(|e| format!("failed to write screenshot {}: {e}", path.display()))?;

    #[cfg(windows)]
    let clipboard_result = copy_frame_to_clipboard_dib(frame);
    #[cfg(not(windows))]
    let clipboard_result: Result<(), String> = Ok(());

    let (clipboard, clipboard_error) = match clipboard_result {
        Ok(()) => (true, None),
        Err(e) => (false, Some(e)),
    };

    Ok(json!({
        "ok": true,
        "path": path.to_string_lossy().to_string(),
        "width": frame.width,
        "height": frame.height,
        "bytes": png_bytes.len(),
        "clipboard": clipboard,
        "clipboard_error": clipboard_error,
    }))
}

#[cfg(windows)]
pub fn copy_frame_to_clipboard_dib(frame: &Frame) -> Result<(), String> {
    use std::ffi::c_void;
    use std::ptr;

    const CF_DIB: u32 = 8;
    const GMEM_MOVEABLE: u32 = 0x0002;

    #[link(name = "user32")]
    extern "system" {
        fn OpenClipboard(h_wnd_new_owner: *mut c_void) -> i32;
        fn EmptyClipboard() -> i32;
        fn SetClipboardData(u_format: u32, h_mem: *mut c_void) -> *mut c_void;
        fn CloseClipboard() -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        fn GlobalAlloc(u_flags: u32, dw_bytes: usize) -> *mut c_void;
        fn GlobalLock(h_mem: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(h_mem: *mut c_void) -> i32;
        fn GlobalFree(h_mem: *mut c_void) -> *mut c_void;
    }

    let dib = frame_to_dib_24(frame);
    unsafe {
        // Retry briefly in case another app holds the clipboard open for a few ms.
        let mut opened = false;
        for _ in 0..8 {
            if OpenClipboard(ptr::null_mut()) != 0 {
                opened = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }
        if !opened {
            return Err("OpenClipboard failed (clipboard busy)".into());
        }

        if EmptyClipboard() == 0 {
            let _ = CloseClipboard();
            return Err("EmptyClipboard failed".into());
        }

        let hmem = GlobalAlloc(GMEM_MOVEABLE, dib.len());
        if hmem.is_null() {
            let _ = CloseClipboard();
            return Err("GlobalAlloc failed for clipboard DIB".into());
        }
        let dst = GlobalLock(hmem) as *mut u8;
        if dst.is_null() {
            let _ = GlobalFree(hmem);
            let _ = CloseClipboard();
            return Err("GlobalLock failed for clipboard DIB".into());
        }
        ptr::copy_nonoverlapping(dib.as_ptr(), dst, dib.len());
        let _ = GlobalUnlock(hmem);

        let placed = SetClipboardData(CF_DIB, hmem);
        let _ = CloseClipboard();
        if placed.is_null() {
            let _ = GlobalFree(hmem);
            return Err("SetClipboardData(CF_DIB) failed".into());
        }
        // Ownership of `hmem` transferred to Windows clipboard on success — do NOT free it.
        Ok(())
    }
}

/// Resize a captured frame down to at most `RECORD_MAX_WIDTH` for crisp, compact MJPEG recording.
pub fn prepare_record_frame(frame: &Frame) -> Frame {
    if frame.width > RECORD_MAX_WIDTH {
        shrink(frame, RECORD_MAX_WIDTH)
    } else {
        frame.clone()
    }
}

/// Choose a unique `.avi` output path in `Desktop\Finny录屏\Finny_rec_YYYYMMDD_HHMMSS.avi`.
pub fn next_recording_path() -> Result<PathBuf, String> {
    let dir = finny_media_dir("Finny录屏")?;
    let stamp = format_timestamp_compact();
    let mut path = dir.join(format!("Finny_rec_{stamp}.avi"));
    if path.exists() {
        let mut idx = 2u32;
        while path.exists() && idx < 100 {
            path = dir.join(format!("Finny_rec_{stamp}_{idx}.avi"));
            idx += 1;
        }
    }
    Ok(path)
}

#[cfg(windows)]
pub mod recorder {
    use super::*;
    use crate::win::screen::Screen;
    use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::thread::JoinHandle;

    struct ActiveRecording {
        stop: Arc<AtomicBool>,
        path: PathBuf,
        started: Instant,
        frames: Arc<AtomicU64>,
        handle: Option<JoinHandle<Result<RecordSummary, String>>>,
    }

    #[derive(Debug, Clone)]
    struct RecordSummary {
        path: PathBuf,
        frames: u64,
        seconds: f64,
        bytes: u64,
    }

    pub struct ScreenRecorder {
        active: Mutex<Option<ActiveRecording>>,
    }

    impl ScreenRecorder {
        pub fn new() -> Self {
            Self {
                active: Mutex::new(None),
            }
        }

        pub fn handle(&self, action: &str) -> Result<Value, String> {
            match action.trim().to_ascii_lowercase().as_str() {
                "start" => self.start(),
                "stop" => self.stop(),
                "toggle" => {
                    let is_rec = self.is_recording();
                    if is_rec {
                        self.stop()
                    } else {
                        self.start()
                    }
                }
                "status" | "" => Ok(self.status()),
                other => Err(format!("unknown record action: {other}")),
            }
        }

        fn is_recording(&self) -> bool {
            let mut guard = self.active.lock().unwrap();
            if let Some(rec) = guard.as_ref() {
                if rec.handle.as_ref().map_or(false, |h| h.is_finished()) {
                    // Thread already auto-stopped (e.g. hit safety limit); harvest cleanly on stop/start.
                    return false;
                }
                return true;
            }
            let _ = &mut *guard;
            false
        }

        pub fn status(&self) -> Value {
            let guard = self.active.lock().unwrap();
            if let Some(rec) = guard.as_ref() {
                let alive = !rec.handle.as_ref().map_or(true, |h| h.is_finished());
                json!({
                    "ok": true,
                    "recording": alive,
                    "path": rec.path.to_string_lossy().to_string(),
                    "frames": rec.frames.load(Ordering::Relaxed),
                    "seconds": (rec.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                })
            } else {
                json!({
                    "ok": true,
                    "recording": false,
                })
            }
        }

        pub fn start(&self) -> Result<Value, String> {
            let mut guard = self.active.lock().unwrap();
            if let Some(existing) = guard.as_ref() {
                let alive = !existing.handle.as_ref().map_or(true, |h| h.is_finished());
                if alive {
                    return Ok(json!({
                        "ok": true,
                        "recording": true,
                        "already_recording": true,
                        "path": existing.path.to_string_lossy().to_string(),
                        "frames": existing.frames.load(Ordering::Relaxed),
                        "seconds": (existing.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                    }));
                }
            }
            // Join any previous finished handle before starting a fresh recording.
            if let Some(mut old) = guard.take() {
                if let Some(h) = old.handle.take() {
                    let _ = h.join();
                }
            }

            let path = next_recording_path()?;
            // Grab initial frame synchronously so we validate screen capture & know exact AVI dimensions.
            let screen = Screen::new();
            let first_raw = screen.grab().map_err(|e| format!("initial capture failed: {e:?}"))?;
            let first = prepare_record_frame(&first_raw);
            let width = first.width as u32;
            let height = first.height as u32;
            let first_jpeg = encode(&first, Format::Jpeg)?;

            let file = File::create(&path)
                .map_err(|e| format!("failed to create recording file {}: {e}", path.display()))?;
            let mut writer = AviMjpegWriter::new(BufWriter::new(file), width, height, RECORD_TARGET_FPS)?;
            writer.write_frame(&first_jpeg)?;

            let stop = Arc::new(AtomicBool::new(false));
            let frames = Arc::new(AtomicU64::new(1));
            let started = Instant::now();

            let stop_c = stop.clone();
            let frames_c = frames.clone();
            let path_c = path.clone();

            let handle = std::thread::Builder::new()
                .name("finny-screen-recorder".into())
                .spawn(move || {
                    let frame_interval = Duration::from_millis(1000 / RECORD_TARGET_FPS as u64);
                    while !stop_c.load(Ordering::Acquire) {
                        let tick = Instant::now();
                        if started.elapsed().as_secs() >= RECORD_MAX_SECONDS
                            || writer.bytes_written() >= RECORD_MAX_BYTES
                        {
                            break;
                        }
                        if let Ok(raw) = screen.grab() {
                            let mut scaled = prepare_record_frame(&raw);
                            // If display resolution changed mid-recording, keep frame matching AVI header width.
                            if scaled.width as u32 != width || scaled.height as u32 != height {
                                scaled = shrink(&raw, width as usize);
                            }
                            if scaled.width as u32 == width && scaled.height as u32 == height {
                                if let Ok(jpeg) = encode(&scaled, Format::Jpeg) {
                                    if writer.write_frame(&jpeg).is_ok() {
                                        frames_c.fetch_add(1, Ordering::Relaxed);
                                    } else {
                                        break;
                                    }
                                }
                            }
                        }
                        let spent = tick.elapsed();
                        if spent < frame_interval {
                            let mut left = frame_interval - spent;
                            while !left.is_zero() && !stop_c.load(Ordering::Acquire) {
                                let step = left.min(Duration::from_millis(20));
                                std::thread::sleep(step);
                                left = left.saturating_sub(step);
                            }
                        }
                    }
                    let elapsed = started.elapsed();
                    writer.finish(Some(elapsed))?;
                    let bytes = fs::metadata(&path_c).map_or(writer.bytes_written(), |m| m.len());
                    Ok(RecordSummary {
                        path: path_c,
                        frames: frames_c.load(Ordering::Relaxed),
                        seconds: (elapsed.as_secs_f64() * 10.0).round() / 10.0,
                        bytes,
                    })
                })
                .map_err(|e| format!("failed to spawn screen recorder thread: {e}"))?;

            let resp = json!({
                "ok": true,
                "recording": true,
                "already_recording": false,
                "path": path.to_string_lossy().to_string(),
                "width": width,
                "height": height,
                "fps": RECORD_TARGET_FPS,
            });
            *guard = Some(ActiveRecording {
                stop,
                path,
                started,
                frames,
                handle: Some(handle),
            });
            Ok(resp)
        }

        pub fn stop(&self) -> Result<Value, String> {
            let mut rec = {
                let mut guard = self.active.lock().unwrap();
                match guard.take() {
                    Some(r) => r,
                    None => {
                        return Ok(json!({
                            "ok": true,
                            "recording": false,
                            "was_recording": false,
                        }));
                    }
                }
            };
            rec.stop.store(true, Ordering::Release);
            let summary = match rec.handle.take() {
                Some(h) => match h.join() {
                    Ok(Ok(s)) => s,
                    Ok(Err(e)) => return Err(e),
                    Err(_) => return Err("screen recorder thread panicked".into()),
                },
                None => RecordSummary {
                    path: rec.path,
                    frames: rec.frames.load(Ordering::Relaxed),
                    seconds: (rec.started.elapsed().as_secs_f64() * 10.0).round() / 10.0,
                    bytes: 0,
                },
            };
            Ok(json!({
                "ok": true,
                "recording": false,
                "was_recording": true,
                "path": summary.path.to_string_lossy().to_string(),
                "frames": summary.frames,
                "seconds": summary.seconds,
                "bytes": summary.bytes,
            }))
        }
    }

    impl Drop for ScreenRecorder {
        fn drop(&mut self) {
            let _ = self.stop();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn sample_frame(w: usize, h: usize) -> Frame {
        let mut pixels = vec![0u8; w * h * 4];
        for y in 0..h {
            for x in 0..w {
                let p = (y * w + x) * 4;
                pixels[p] = (x * 17) as u8; // B
                pixels[p + 1] = (y * 31) as u8; // G
                pixels[p + 2] = 0xAA; // R
                pixels[p + 3] = 0xFF; // A
            }
        }
        Frame::new(w, h, pixels).unwrap()
    }

    #[test]
    fn test_frame_to_dib_24_bottom_up_and_4byte_row_alignment() {
        // Width 3 -> 3 * 3 = 9 bytes -> padded to 12 bytes per row
        let f = sample_frame(3, 2);
        let dib = frame_to_dib_24(&f);
        assert_eq!(dib.len(), 40 + 12 * 2);
        // BITMAPINFOHEADER checks
        assert_eq!(u32::from_le_bytes(dib[0..4].try_into().unwrap()), 40);
        assert_eq!(i32::from_le_bytes(dib[4..8].try_into().unwrap()), 3);
        assert_eq!(i32::from_le_bytes(dib[8..12].try_into().unwrap()), 2); // bottom-up
        assert_eq!(u16::from_le_bytes(dib[14..16].try_into().unwrap()), 24);
        assert_eq!(u32::from_le_bytes(dib[20..24].try_into().unwrap()), 24);
        // First DIB row is source row y=1 (bottom row)
        assert_eq!(&dib[40..43], &[0u8, 31u8, 0xAAu8]);
        // Padding bytes at end of row 0 are zero
        assert_eq!(&dib[49..52], &[0u8, 0u8, 0u8]);
        // Second DIB row is source row y=0 (top row)
        assert_eq!(&dib[52..55], &[0u8, 0u8, 0xAAu8]);
    }

    #[test]
    fn test_avi_mjpeg_writer_builds_valid_riff_movi_and_idx1() {
        let mut cursor = Cursor::new(Vec::<u8>::new());
        {
            let mut avi = AviMjpegWriter::new(&mut cursor, 320, 240, 10).unwrap();
            // Odd-length JPEG chunk to verify word-alignment padding
            let f1 = [0xFF, 0xD8, 0x01, 0x02, 0xFF, 0xD9, 0x00];
            let f2 = [0xFF, 0xD8, 0x03, 0x04, 0xFF, 0xD9];
            avi.write_frame(&f1).unwrap();
            avi.write_frame(&f2).unwrap();
            assert_eq!(avi.frame_count(), 2);
            avi.finish(Some(Duration::from_millis(500))).unwrap();
        }
        let data = cursor.into_inner();
        assert_eq!(&data[0..4], b"RIFF");
        let riff_size = u32::from_le_bytes(data[4..8].try_into().unwrap()) as usize;
        assert_eq!(riff_size + 8, data.len());
        assert_eq!(&data[8..12], b"AVI ");
        assert!(data.windows(4).any(|w| w == b"MJPG"));
        assert!(data.windows(4).any(|w| w == b"movi"));
        assert!(data.windows(4).any(|w| w == b"00dc"));
        // Verify idx1 chunk is at the end with 2 * 16 = 32 bytes payload
        let idx_pos = data.len() - 40;
        assert_eq!(&data[idx_pos..idx_pos + 4], b"idx1");
        let idx_len = u32::from_le_bytes(data[idx_pos + 4..idx_pos + 8].try_into().unwrap());
        assert_eq!(idx_len, 32);
        // Frame 1 offset relative to "movi" FourCC is 4, len 7
        assert_eq!(&data[idx_pos + 8..idx_pos + 12], b"00dc");
        assert_eq!(u32::from_le_bytes(data[idx_pos + 16..idx_pos + 20].try_into().unwrap()), 4);
        assert_eq!(u32::from_le_bytes(data[idx_pos + 20..idx_pos + 24].try_into().unwrap()), 7);
        // Frame 2 offset = 4 + 8(hdr) + 7(data) + 1(pad) = 20, len 6
        assert_eq!(u32::from_le_bytes(data[idx_pos + 32..idx_pos + 36].try_into().unwrap()), 20);
        assert_eq!(u32::from_le_bytes(data[idx_pos + 36..idx_pos + 40].try_into().unwrap()), 6);
    }

    #[test]
    fn test_format_timestamp_compact_and_unix_date() {
        assert_eq!(unix_to_utc_ymd_hms(0), (1970, 1, 1, 0, 0, 0));
        let stamp = format_timestamp_compact();
        assert_eq!(stamp.len(), 15);
        assert_eq!(&stamp[8..9], "_");
    }
}
