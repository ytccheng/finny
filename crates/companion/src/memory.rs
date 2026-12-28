//! Persistent local memory & experience playbook for Finny (`memory.json`).
//!
//! Stores:
//! - `preferences`: explicit user habits, rules, and preferences ("记住……").
//! - `experiences`: distilled task lessons ("场景 -> 有效做法/避坑经验") for cross-task generalization.
//! - `recent_turns`: rolling short-term log of recent tasks and conversations so Finny knows
//!   what it just completed when the user chats about it.

use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_PREFERENCES: usize = 40;
const MAX_EXPERIENCES: usize = 40;
const MAX_RECENT_TURNS: usize = 6;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MemoryEntry {
    pub text: String,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExperienceEntry {
    pub task: String,
    pub lesson: String,
    #[serde(default)]
    pub hits: u32,
    pub updated_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TurnSummary {
    pub user_text: String,
    pub outcome: String,
    pub summary: String,
    pub updated_at: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct MemoryData {
    pub preferences: Vec<MemoryEntry>,
    pub experiences: Vec<ExperienceEntry>,
    pub recent_turns: Vec<TurnSummary>,
}

/// Thread-safe persistent memory store backed by atomic JSON writes (`memory.json`).
pub struct MemoryStore {
    path: PathBuf,
    data: RwLock<MemoryData>,
}

fn now_unix() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// Extract searchable lowercase ASCII tokens and overlapping 2-char CJK bigrams for fast local recall.
fn extract_terms(text: &str) -> HashSet<String> {
    let mut terms = HashSet::new();
    let lower = text.to_lowercase();
    let mut ascii_buf = String::new();
    let mut cjk_chars: Vec<char> = Vec::new();

    for ch in lower.chars() {
        if ch.is_ascii_alphanumeric() {
            ascii_buf.push(ch);
            if !cjk_chars.is_empty() {
                push_cjk_terms(&cjk_chars, &mut terms);
                cjk_chars.clear();
            }
        } else {
            if ascii_buf.len() >= 2 {
                terms.insert(ascii_buf.clone());
            }
            ascii_buf.clear();
            if is_cjk(ch) {
                cjk_chars.push(ch);
            } else if !cjk_chars.is_empty() {
                push_cjk_terms(&cjk_chars, &mut terms);
                cjk_chars.clear();
            }
        }
    }
    if ascii_buf.len() >= 2 {
        terms.insert(ascii_buf);
    }
    if !cjk_chars.is_empty() {
        push_cjk_terms(&cjk_chars, &mut terms);
    }
    terms
}

fn is_cjk(ch: char) -> bool {
    matches!(
        ch as u32,
        0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0xF900..=0xFAFF
    )
}

fn push_cjk_terms(chars: &[char], out: &mut HashSet<String>) {
    if chars.len() == 1 {
        out.insert(chars[0].to_string());
        return;
    }
    for win in chars.windows(2) {
        let mut s = String::with_capacity(6);
        s.push(win[0]);
        s.push(win[1]);
        out.insert(s);
    }
}

fn overlap_score(query_terms: &HashSet<String>, candidate: &str) -> usize {
    if query_terms.is_empty() {
        return 0;
    }
    let cand_terms = extract_terms(candidate);
    query_terms.intersection(&cand_terms).count()
}

fn clean_one_line(text: &str, max_chars: usize) -> String {
    let compact: String = text
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    compact.chars().take(max_chars).collect()
}

impl MemoryStore {
    /// Load memory from `path`, gracefully falling back to empty memory if missing or corrupted.
    pub fn load(path: impl Into<PathBuf>) -> Self {
        let path = path.into();
        let data = match fs::read_to_string(&path) {
            Ok(raw) => serde_json::from_str::<MemoryData>(&raw).unwrap_or_default(),
            Err(_) => MemoryData::default(),
        };
        Self {
            path,
            data: RwLock::new(data),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn snapshot(&self) -> MemoryData {
        self.data.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    fn persist_locked(&self, data: &MemoryData) -> Result<(), String> {
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("create memory dir {}: {e}", parent.display()))?;
        }
        let body = serde_json::to_string_pretty(data)
            .map_err(|e| format!("serialize memory.json failed: {e}"))?;
        let tmp = self.path.with_extension("json.tmp");
        fs::write(&tmp, &body)
            .map_err(|e| format!("write temp memory file {}: {e}", tmp.display()))?;
        if let Err(e) = fs::rename(&tmp, &self.path) {
            // Windows rename can fail if target exists; fall back to remove + rename.
            let _ = fs::remove_file(&self.path);
            if let Err(e2) = fs::rename(&tmp, &self.path) {
                let _ = fs::remove_file(&tmp);
                return Err(format!("rename memory file failed: {e}; {e2}"));
            }
        }
        Ok(())
    }

    /// Save a durable user preference or rule (deduplicating identical or near-identical items).
    pub fn add_preference(&self, raw: &str) -> Result<bool, String> {
        let cleaned = clean_one_line(raw, 160);
        if cleaned.chars().count() < 2 {
            return Ok(false);
        }
        let mut data = self.data.write().unwrap_or_else(|e| e.into_inner());
        let now = now_unix();
        let norm = cleaned.to_lowercase();
        if let Some(existing) = data
            .preferences
            .iter_mut()
            .find(|p| p.text.to_lowercase() == norm)
        {
            existing.updated_at = now;
        } else {
            data.preferences.push(MemoryEntry {
                text: cleaned,
                updated_at: now,
            });
            if data.preferences.len() > MAX_PREFERENCES {
                let drop_n = data.preferences.len() - MAX_PREFERENCES;
                data.preferences.drain(0..drop_n);
            }
        }
        self.persist_locked(&data)?;
        Ok(true)
    }

    /// Save a distilled task lesson for cross-task generalization ("举一反三").
    pub fn add_experience(&self, task: &str, lesson: &str) -> Result<bool, String> {
        let task = clean_one_line(task, 80);
        let lesson = clean_one_line(lesson, 160);
        if task.chars().count() < 2 || lesson.chars().count() < 4 {
            return Ok(false);
        }
        let mut data = self.data.write().unwrap_or_else(|e| e.into_inner());
        let now = now_unix();
        let lesson_terms = extract_terms(&lesson);
        if let Some(existing) = data.experiences.iter_mut().find(|e| {
            e.lesson == lesson
                || (e.task == task && overlap_score(&lesson_terms, &e.lesson) >= 3)
        }) {
            existing.lesson = lesson;
            existing.updated_at = now;
            existing.hits = existing.hits.saturating_add(1);
        } else {
            data.experiences.push(ExperienceEntry {
                task,
                lesson,
                hits: 1,
                updated_at: now,
            });
            if data.experiences.len() > MAX_EXPERIENCES {
                data.experiences.sort_by_key(|e| (e.hits, e.updated_at));
                let drop_n = data.experiences.len() - MAX_EXPERIENCES;
                data.experiences.drain(0..drop_n);
            }
        }
        self.persist_locked(&data)?;
        Ok(true)
    }

    /// Append a completed task or conversation turn to rolling short-term memory.
    pub fn record_turn(&self, user_text: &str, outcome: &str, summary: &str) {
        let user_text = clean_one_line(user_text, 100);
        let outcome = clean_one_line(outcome, 24);
        let summary = clean_one_line(summary, 120);
        if user_text.is_empty() {
            return;
        }
        let mut data = self.data.write().unwrap_or_else(|e| e.into_inner());
        data.recent_turns.push(TurnSummary {
            user_text,
            outcome,
            summary,
            updated_at: now_unix(),
        });
        if data.recent_turns.len() > MAX_RECENT_TURNS {
            let drop_n = data.recent_turns.len() - MAX_RECENT_TURNS;
            data.recent_turns.drain(0..drop_n);
        }
        let _ = self.persist_locked(&data);
    }

    /// Forget memories matching `query` (or clear all preferences & experiences when `query` is empty / "全部").
    pub fn forget_matching(&self, query: &str) -> Result<usize, String> {
        let q = query.trim();
        let mut data = self.data.write().unwrap_or_else(|e| e.into_inner());
        let before = data.preferences.len() + data.experiences.len();

        if q.is_empty() || matches!(q, "全部" | "所有" | "all" | "everything") {
            data.preferences.clear();
            data.experiences.clear();
        } else {
            let q_lower = q.to_lowercase();
            let q_terms = extract_terms(q);
            data.preferences.retain(|p| {
                !p.text.to_lowercase().contains(&q_lower)
                    && overlap_score(&q_terms, &p.text) == 0
            });
            data.experiences.retain(|e| {
                let joined = format!("{} {}", e.task, e.lesson);
                !joined.to_lowercase().contains(&q_lower)
                    && overlap_score(&q_terms, &joined) == 0
            });
        }
        let after = data.preferences.len() + data.experiences.len();
        let removed = before.saturating_sub(after);
        if removed > 0 {
            self.persist_locked(&data)?;
        }
        Ok(removed)
    }

    /// Recall the most relevant user preferences and generalized task lessons for `query`.
    /// Returns an empty string when there is nothing relevant to inject.
    pub fn recall_for_task(&self, query: &str, max_prefs: usize, max_exps: usize) -> String {
        let data = self.data.read().unwrap_or_else(|e| e.into_inner());
        if data.preferences.is_empty() && data.experiences.is_empty() {
            return String::new();
        }
        let q_terms = extract_terms(query);

        // Include preferences sorted by relevance first, then recency (always keep top relevant or latest rules).
        let mut scored_prefs: Vec<(usize, u64, &str)> = data
            .preferences
            .iter()
            .map(|p| (overlap_score(&q_terms, &p.text), p.updated_at, p.text.as_str()))
            .collect();
        scored_prefs.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| b.1.cmp(&a.1)));
        let chosen_prefs: Vec<&str> = scored_prefs
            .into_iter()
            .take(max_prefs)
            .map(|(_, _, t)| t)
            .collect();

        // Include only experiences that actually overlap with the current task (avoid noisy distractions).
        let mut scored_exps: Vec<(usize, u32, u64, &ExperienceEntry)> = data
            .experiences
            .iter()
            .filter_map(|e| {
                let combined = format!("{} {}", e.task, e.lesson);
                let score = overlap_score(&q_terms, &combined);
                (score > 0).then_some((score, e.hits, e.updated_at, e))
            })
            .collect();
        scored_exps.sort_by(|a, b| {
            b.0.cmp(&a.0)
                .then_with(|| b.1.cmp(&a.1))
                .then_with(|| b.2.cmp(&a.2))
        });
        let chosen_exps: Vec<&ExperienceEntry> = scored_exps
            .into_iter()
            .take(max_exps)
            .map(|(_, _, _, e)| e)
            .collect();

        if chosen_prefs.is_empty() && chosen_exps.is_empty() {
            return String::new();
        }

        let mut out = String::from("[小鳍长期记忆参考]\n");
        if !chosen_prefs.is_empty() {
            out.push_str("用户偏好与规则：\n");
            for p in chosen_prefs {
                out.push_str("- ");
                out.push_str(p);
                out.push('\n');
            }
        }
        if !chosen_exps.is_empty() {
            out.push_str("相关历史成功经验（请举一反三）：\n");
            for e in chosen_exps {
                out.push_str("- ");
                out.push_str(&e.task);
                out.push_str(" -> ");
                out.push_str(&e.lesson);
                out.push('\n');
            }
        }
        out.trim_end().to_string()
    }

    /// Format recent completed tasks/chats so the idle intent gate understands references like "刚才做得不错".
    pub fn recent_context(&self, limit: usize) -> String {
        let data = self.data.read().unwrap_or_else(|e| e.into_inner());
        if data.recent_turns.is_empty() {
            return "无".into();
        }
        let start = data.recent_turns.len().saturating_sub(limit);
        data.recent_turns[start..]
            .iter()
            .map(|t| format!("[{}] 用户: {} -> 结果: {}", t.outcome, t.user_text, t.summary))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_memory_path(tag: &str) -> PathBuf {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let n = SEQ.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!(
            "finny_memory_test_{}_{}_{}.json",
            std::process::id(),
            tag,
            n
        ))
    }

    #[test]
    fn test_memory_store_roundtrip_recall_and_forget() {
        let path = temp_memory_path("roundtrip");
        let _ = fs::remove_file(&path);

        let store = MemoryStore::load(&path);
        assert!(store.add_preference("发微信文件默认发给文件传输助手").unwrap());
        assert!(store.add_preference("浏览器优先使用 Edge").unwrap());
        assert!(store
            .add_experience("微信发送截图", "先点击底部输入框再按 Ctrl+V 粘贴发送")
            .unwrap());
        assert!(store
            .add_experience("整理表格", "优先使用快捷键 Ctrl+S 保存")
            .unwrap());
        store.record_turn("帮我打开记事本", "done", "已打开记事本");

        // Reload from disk and verify persistence
        let reloaded = MemoryStore::load(&path);
        let snap = reloaded.snapshot();
        assert_eq!(snap.preferences.len(), 2);
        assert_eq!(snap.experiences.len(), 2);
        assert_eq!(snap.recent_turns.len(), 1);

        // Relevant recall prioritizes WeChat experience and excludes unrelated table experience
        let ctx = reloaded.recall_for_task("帮我把图片发给微信好友", 4, 3);
        assert!(ctx.contains("文件传输助手"), "missing preference: {ctx}");
        assert!(ctx.contains("Ctrl+V"), "missing relevant experience: {ctx}");
        assert!(!ctx.contains("整理表格"), "unrelated experience leaked: {ctx}");

        // Forget matching items
        let removed = reloaded.forget_matching("微信").unwrap();
        assert_eq!(removed, 2);
        let snap2 = reloaded.snapshot();
        assert_eq!(snap2.preferences.len(), 1);
        assert_eq!(snap2.experiences.len(), 1);

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn test_corrupted_memory_file_recovers_gracefully() {
        let path = temp_memory_path("corrupt");
        fs::write(&path, "{broken json!!!").unwrap();
        let store = MemoryStore::load(&path);
        assert!(store.snapshot().preferences.is_empty());
        assert!(store.add_preference("以后默认中文回复").unwrap());
        assert_eq!(MemoryStore::load(&path).snapshot().preferences.len(), 1);
        let _ = fs::remove_file(&path);
    }
}
