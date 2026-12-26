//! Thread-safe read-only task progress snapshot for non-blocking side-channel replies.

use serde::{Deserialize, Serialize};
use std::sync::RwLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_RECENT_STEPS: usize = 3;

/// A point-in-time snapshot of the active task's progress.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ProgressSnapshot {
    pub goal: String,
    pub status: String,
    pub steps_done: usize,
    pub recent_steps: Vec<String>,
    pub current_step: String,
    pub updated_at: f64,
}

impl ProgressSnapshot {
    /// Returns true when the engine is actively executing or waiting for confirmation.
    pub fn is_busy(&self) -> bool {
        matches!(self.status.as_str(), "working" | "choosing")
    }
}

/// Thread-safe container around [`ProgressSnapshot`] updated atomically by the engine.
#[derive(Debug, Default)]
pub struct SnapshotBox {
    inner: RwLock<ProgressSnapshot>,
}

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0.0, |d| d.as_secs_f64())
}

impl SnapshotBox {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn read(&self) -> ProgressSnapshot {
        self.inner.read().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn set_goal(&self, goal: impl Into<String>) {
        self.update(|snap| {
            snap.goal = goal.into();
            snap.steps_done = 0;
            snap.recent_steps.clear();
            snap.current_step.clear();
        });
    }

    pub fn set_status(&self, status: impl Into<String>) {
        self.update(|snap| {
            snap.status = status.into();
        });
    }

    pub fn set_current_step(&self, step: impl Into<String>) {
        self.update(|snap| {
            snap.current_step = step.into();
        });
    }

    pub fn record_step(&self, step: impl Into<String>) {
        let text = step.into();
        self.update(|snap| {
            snap.steps_done = snap.steps_done.saturating_add(1);
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                snap.recent_steps.push(trimmed.to_string());
                if snap.recent_steps.len() > MAX_RECENT_STEPS {
                    let drop_count = snap.recent_steps.len() - MAX_RECENT_STEPS;
                    snap.recent_steps.drain(..drop_count);
                }
            }
        });
    }

    pub fn clear(&self) {
        self.update(|snap| {
            *snap = ProgressSnapshot::default();
        });
    }

    pub fn update<F: FnOnce(&mut ProgressSnapshot)>(&self, f: F) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        f(&mut guard);
        guard.updated_at = unix_now();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_snapshot_box_tracks_progress_and_caps_recent_steps() {
        let box_ = SnapshotBox::new();
        box_.set_goal("整理季度报表");
        box_.set_status("working");
        box_.set_current_step("打开表格");
        for i in 1..=5 {
            box_.record_step(format!("第{i}步"));
        }

        let snap = box_.read();
        assert_eq!(snap.goal, "整理季度报表");
        assert_eq!(snap.status, "working");
        assert!(snap.is_busy());
        assert_eq!(snap.steps_done, 5);
        assert_eq!(snap.recent_steps, vec!["第3步", "第4步", "第5步"]);
        assert!(snap.updated_at > 0.0);

        box_.clear();
        let cleared = box_.read();
        assert!(cleared.goal.is_empty());
        assert_eq!(cleared.steps_done, 0);
        assert!(!cleared.is_busy());
    }
}
