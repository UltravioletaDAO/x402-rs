//! Give the heap that glibc keeps back to the system.
//!
//! A full read of the Bazaar catalog parses the whole stored object. With the
//! 7 769 listings of December 2026 one read peaks near 600 MB, and every
//! follower does one each time the owner writes the catalog. glibc keeps what
//! such a short-lived burst frees, spread over its per-thread arenas, and most
//! of it never goes back on its own: each task's resident memory climbed in
//! steps after reloads and stayed there -- 98-99 % of a 1024 MB task from late
//! November 2026, tasks replaced at the limit several times a day, and the same
//! staircase at 2048 MB.
//!
//! `malloc_trim(0)` hands every whole free page of every arena back.
//! Replayed on a copy of the production catalog, a round of concurrent full
//! reads left the process at 982 MB; the same round followed by one trim left
//! it at 204 MB, the live catalog. One call took about 21 ms. [`start`] runs it
//! on a blocking thread every [`interval`] and logs what it returned when that
//! is worth a line.
//!
//! Only on Linux with glibc, which is what the image runs (debian:bookworm-slim);
//! elsewhere [`trim`] does nothing.

use std::time::{Duration, Instant};

/// Seconds between two trims when `MALLOC_TRIM_SECS` does not say otherwise.
pub const DEFAULT_TRIM_SECS: u64 = 30;

/// What a trim must return before it is logged at info, in KB.
const WORTH_A_LINE_KB: u64 = 64 * 1024;

/// How often to trim: `MALLOC_TRIM_SECS`, [`DEFAULT_TRIM_SECS`] when unset or
/// not a number, and never when it is `0`.
pub fn interval() -> Option<Duration> {
    let secs = std::env::var("MALLOC_TRIM_SECS")
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(DEFAULT_TRIM_SECS);
    (secs > 0).then(|| Duration::from_secs(secs))
}

/// Return the free heap pages of every arena to the system. Whether glibc
/// released any memory.
#[cfg(all(target_os = "linux", target_env = "gnu"))]
pub fn trim() -> bool {
    // SAFETY: malloc_trim takes the arena locks itself and only releases
    // memory that is free; it is safe to call from any thread at any time.
    unsafe { libc::malloc_trim(0) == 1 }
}

/// Nothing to trim without glibc.
#[cfg(not(all(target_os = "linux", target_env = "gnu")))]
pub fn trim() -> bool {
    false
}

/// This process's resident memory in KB (`VmRSS` in `/proc/self/status`), or
/// `None` where that file does not exist.
pub fn resident_kb() -> Option<u64> {
    std::fs::read_to_string("/proc/self/status")
        .ok()?
        .lines()
        .find_map(|line| line.strip_prefix("VmRSS:"))?
        .trim()
        .trim_end_matches("kB")
        .trim()
        .parse()
        .ok()
}

/// Start trimming every [`interval`], unless it is switched off.
pub fn start() -> Option<tokio::task::JoinHandle<()>> {
    let Some(every) = interval() else {
        tracing::info!("heap trim is off (MALLOC_TRIM_SECS=0)");
        return None;
    };
    tracing::info!(
        every_secs = every.as_secs(),
        "heap trim: freed heap goes back to the system on this interval"
    );
    Some(tokio::spawn(async move {
        loop {
            tokio::time::sleep(every).await;
            let outcome = tokio::task::spawn_blocking(|| {
                let before = resident_kb();
                let started = Instant::now();
                trim();
                (before, resident_kb(), started.elapsed())
            })
            .await;
            let Ok((Some(before), Some(after), took)) = outcome else {
                continue;
            };
            let returned = before.saturating_sub(after);
            if returned >= WORTH_A_LINE_KB {
                tracing::info!(
                    before_mb = before / 1024,
                    after_mb = after / 1024,
                    took_ms = took.as_millis() as u64,
                    "heap trim returned freed memory to the system"
                );
            } else {
                tracing::debug!(
                    before_mb = before / 1024,
                    after_mb = after / 1024,
                    took_ms = took.as_millis() as u64,
                    "heap trim"
                );
            }
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_interval_is_thirty_seconds_unless_set_and_zero_turns_it_off() {
        std::env::remove_var("MALLOC_TRIM_SECS");
        assert_eq!(interval(), Some(Duration::from_secs(DEFAULT_TRIM_SECS)));
        std::env::set_var("MALLOC_TRIM_SECS", "5");
        assert_eq!(interval(), Some(Duration::from_secs(5)));
        std::env::set_var("MALLOC_TRIM_SECS", "not a number");
        assert_eq!(interval(), Some(Duration::from_secs(DEFAULT_TRIM_SECS)));
        std::env::set_var("MALLOC_TRIM_SECS", "0");
        assert_eq!(interval(), None);
        std::env::remove_var("MALLOC_TRIM_SECS");
        assert_eq!(DEFAULT_TRIM_SECS, 30);
    }

    /// `MALLOC_TRIM_SECS=0` starts no task; any other interval starts one.
    #[tokio::test]
    async fn no_task_starts_when_the_interval_is_zero() {
        std::env::set_var("MALLOC_TRIM_SECS", "0");
        let off = start();
        std::env::set_var("MALLOC_TRIM_SECS", "3600");
        let on = start();
        std::env::remove_var("MALLOC_TRIM_SECS");
        assert!(off.is_none());
        on.expect("a task for a non-zero interval").abort();
    }

    /// Freed memory between live allocations stays resident until a trim,
    /// which gives it back: the case a full catalog read leaves behind. Every
    /// other block is freed, so the freed pages sit between live ones and
    /// glibc cannot give them back on free, wherever the blocks landed.
    #[cfg(all(target_os = "linux", target_env = "gnu"))]
    #[test]
    fn a_trim_returns_freed_memory_held_between_live_allocations() {
        const BLOCK: usize = 32 * 1024;
        const BLOCKS: usize = 1024; // 32 MiB written, 16 MiB of it freed
        let mut blocks: Vec<Option<Vec<u8>>> = (0..BLOCKS)
            .map(|i| Some(vec![(i as u8) | 1; BLOCK]))
            .collect();
        for (i, block) in blocks.iter_mut().enumerate() {
            if i % 2 == 0 {
                *block = None;
            }
        }
        let before = resident_kb().expect("VmRSS");
        assert!(trim(), "glibc released nothing");
        let after = resident_kb().expect("VmRSS");
        assert!(
            before.saturating_sub(after) >= 8 * 1024,
            "a trim returned {} KB of the 16 MiB freed ({before} KB -> {after} KB)",
            before.saturating_sub(after)
        );
        drop(blocks);
    }
}
