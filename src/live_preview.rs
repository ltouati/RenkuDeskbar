// Copyright 2026, RenkuOS Contributors.
// SPDX-License-Identifier: MIT

//! Continuous background live window-preview capture worker with sampled FNV-1a
//! pixel hashing, bounded channels, and synchronous teardown before `BApplication`
//! exits (0% idle CPU whenever no preview popover is visible).

#![forbid(unsafe_code)]

use crate::bridge::{CapturedWindowPreview, PreviewCaptureSession};
use crate::preview::MAX_PREVIEW_CARDS;
use std::sync::mpsc;
use std::thread::{self, JoinHandle};

/// Computes a fast, deterministic 64-bit FNV-1a content fingerprint over a
/// captured BGRA preview buffer and its dimensions so unchanged windows avoid
/// redundant GPUI `RenderImage` allocations and GPU texture atlas uploads.
#[must_use]
pub fn sampled_bgra_hash(width: u32, height: u32, bgra: &[u8]) -> u64 {
    const FNV_OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const FNV_PRIME: u64 = 0x0100_0000_01b3;

    let mut hash = FNV_OFFSET;
    let dims = ((width as u64) << 32) | (height as u64);
    hash ^= dims;
    hash = hash.wrapping_mul(FNV_PRIME);

    let mut offset = 0usize;
    while offset + 8 <= bgra.len() {
        let word = u64::from_le_bytes([
            bgra[offset],
            bgra[offset + 1],
            bgra[offset + 2],
            bgra[offset + 3],
            bgra[offset + 4],
            bgra[offset + 5],
            bgra[offset + 6],
            bgra[offset + 7],
        ]);
        hash ^= word;
        hash = hash.wrapping_mul(FNV_PRIME);
        offset += 16;
    }
    while offset < bgra.len() {
        hash ^= bgra[offset] as u64;
        hash = hash.wrapping_mul(FNV_PRIME);
        offset += 1;
    }
    if hash == 0 { 1 } else { hash }
}

/// Adaptive refresh interval (milliseconds) scaling smoothly from ~20 FPS for
/// 1–2 window cards to ~8–11 FPS for larger window sets.
#[must_use]
pub fn live_preview_interval_ms(window_count: usize) -> u64 {
    match window_count {
        0 => 120,
        1..=2 => 50,
        3..=4 => 66,
        5..=8 => 90,
        _ => 120,
    }
}

/// Single changed window preview frame produced by [`LivePreviewWorker`].
#[derive(Debug, Clone)]
pub struct PreviewFrameUpdate {
    pub generation: u64,
    pub token: i32,
    pub preview: CapturedWindowPreview,
    pub hash: u64,
}

struct PreviewCaptureBatch {
    generation: u64,
    targets: Vec<(i32, u64)>,
}

/// Dedicated background capture worker that exclusively owns its
/// [`PreviewCaptureSession`] (`BBitmap*`) on a single joinable OS thread and
/// communicates via bounded channels (0% idle CPU when no popover is open).
/// Call [`Self::shutdown`] inside `cx.on_app_quit` before `BApplication` exits.
pub struct LivePreviewWorker {
    cmd_tx: Option<mpsc::SyncSender<PreviewCaptureBatch>>,
    res_rx: Option<mpsc::Receiver<Vec<PreviewFrameUpdate>>>,
    join: Option<JoinHandle<()>>,
}

impl LivePreviewWorker {
    #[must_use]
    pub fn spawn(max_w: u32, max_h: u32) -> Self {
        let mut session = PreviewCaptureSession::new(max_w, max_h);
        Self::spawn_with_capture_hash(move |generation, token, prev_hash| {
            let (width, height, bgra_slice) = session.capture_borrowed(token)?;
            let hash = sampled_bgra_hash(width, height, bgra_slice);
            if hash == prev_hash {
                return None;
            }
            Some(PreviewFrameUpdate {
                generation,
                token,
                preview: CapturedWindowPreview {
                    width,
                    height,
                    bgra: bgra_slice.to_vec(),
                },
                hash,
            })
        })
    }

    pub fn spawn_with_capture<F>(mut capture_fn: F) -> Self
    where
        F: FnMut(i32) -> Option<CapturedWindowPreview> + Send + 'static,
    {
        Self::spawn_with_capture_hash(move |generation, token, prev_hash| {
            let cap = capture_fn(token)?;
            let hash = sampled_bgra_hash(cap.width, cap.height, &cap.bgra);
            if hash == prev_hash {
                return None;
            }
            Some(PreviewFrameUpdate {
                generation,
                token,
                preview: cap,
                hash,
            })
        })
    }

    fn spawn_with_capture_hash<F>(mut capture_if_changed: F) -> Self
    where
        F: FnMut(u64, i32, u64) -> Option<PreviewFrameUpdate> + Send + 'static,
    {
        let (cmd_tx, cmd_rx) = mpsc::sync_channel::<PreviewCaptureBatch>(1);
        let (res_tx, res_rx) = mpsc::sync_channel::<Vec<PreviewFrameUpdate>>(2);
        let join = thread::Builder::new()
            .name("renku-db-live-preview".to_string())
            .spawn(move || {
                while let Ok(batch) = cmd_rx.recv() {
                    let mut changed = Vec::new();
                    for (token, prev_hash) in batch.targets.into_iter().take(MAX_PREVIEW_CARDS) {
                        if let Some(update) =
                            capture_if_changed(batch.generation, token, prev_hash)
                        {
                            changed.push(update);
                        }
                    }
                    if !changed.is_empty() {
                        match res_tx.try_send(changed) {
                            Ok(()) => {}
                            Err(mpsc::TrySendError::Full(_)) => {
                                // Drop stale batch rather than blocking shutdown.
                            }
                            Err(mpsc::TrySendError::Disconnected(_)) => break,
                        }
                    }
                }
                // Owned `PreviewCaptureSession` drops here BEFORE `join()` returns.
            })
            .ok();

        Self {
            cmd_tx: if join.is_some() { Some(cmd_tx) } else { None },
            res_rx: Some(res_rx),
            join,
        }
    }

    /// Submits a bounded capture batch tagged with `generation` without
    /// blocking; coalesces cleanly if a capture batch is already queued or running.
    pub fn try_submit(&self, generation: u64, mut targets: Vec<(i32, u64)>) -> bool {
        if targets.is_empty() {
            return false;
        }
        targets.truncate(MAX_PREVIEW_CARDS);
        self.cmd_tx
            .as_ref()
            .is_some_and(|tx| tx.try_send(PreviewCaptureBatch { generation, targets }).is_ok())
    }

    /// Drains all completed preview frame updates without blocking.
    pub fn drain_updates(&self) -> Vec<PreviewFrameUpdate> {
        let mut all = Vec::new();
        if let Some(rx) = &self.res_rx {
            while let Ok(mut batch) = rx.try_recv() {
                all.append(&mut batch);
            }
        }
        all
    }

    /// Closes both channels and synchronously joins the worker thread so its
    /// owned `BBitmap` is freed cleanly before `BApplication` exits.
    pub fn shutdown(&mut self) {
        self.cmd_tx.take();
        self.res_rx.take();
        if let Some(handle) = self.join.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for LivePreviewWorker {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, AtomicU8, Ordering},
    };
    use std::thread;
    use std::time::{Duration, Instant};

    #[test]
    fn sampled_bgra_hash_detects_pixel_and_dimension_changes() {
        let mut buf = vec![0x2Au8; 64 * 64 * 4];
        let h0 = sampled_bgra_hash(64, 64, &buf);
        let h1 = sampled_bgra_hash(64, 64, &buf);
        assert_eq!(h0, h1);
        assert_ne!(h0, 0);
        assert_ne!(h0, sampled_bgra_hash(128, 32, &buf));

        let mid = (32 * 64 + 32) * 4;
        buf[mid] ^= 0xFF;
        assert_ne!(h0, sampled_bgra_hash(64, 64, &buf));
    }

    #[test]
    fn live_preview_interval_scales_monotonically_with_window_count() {
        let t1 = live_preview_interval_ms(1);
        let t4 = live_preview_interval_ms(4);
        let t8 = live_preview_interval_ms(8);
        assert!((40..=66).contains(&t1), "1-window interval={t1}");
        assert!(t1 <= t4 && t4 <= t8, "non-monotonic: {t1}, {t4}, {t8}");
    }

    #[test]
    fn worker_skips_unchanged_frames_streams_changed_frames_and_joins_cleanly() {
        struct DropTracker(Arc<AtomicBool>);
        impl Drop for DropTracker {
            fn drop(&mut self) {
                self.0.store(true, Ordering::Release);
            }
        }

        let dropped = Arc::new(AtomicBool::new(false));
        let tracker = DropTracker(dropped.clone());
        let frame_val = Arc::new(AtomicU8::new(1));
        let frame_val_worker = frame_val.clone();

        let mut worker = LivePreviewWorker::spawn_with_capture(move |_tok| {
            let _keep = &tracker;
            let v = frame_val_worker.load(Ordering::Acquire);
            Some(CapturedWindowPreview {
                width: 4,
                height: 4,
                bgra: vec![v; 64],
            })
        });

        assert!(!worker.try_submit(1, Vec::new()));
        assert!(worker.try_submit(42, vec![(7, 0)]));

        let mut got = Vec::new();
        for _ in 0..60 {
            got = worker.drain_updates();
            if !got.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got.len(), 1);
        assert_eq!(got[0].generation, 42);
        assert_eq!(got[0].token, 7);
        let h1 = got[0].hash;
        assert_ne!(h1, 0);

        // Resubmitting with unchanged frame hash produces no update
        assert!(worker.try_submit(42, vec![(7, h1)]));
        thread::sleep(Duration::from_millis(25));
        assert!(worker.drain_updates().is_empty());

        // Mutating frame bytes triggers a fresh update with a new hash and generation
        frame_val.store(2, Ordering::Release);
        assert!(worker.try_submit(43, vec![(7, h1)]));
        let mut got2 = Vec::new();
        for _ in 0..60 {
            got2 = worker.drain_updates();
            if !got2.is_empty() {
                break;
            }
            thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(got2.len(), 1);
        assert_eq!(got2[0].generation, 43);
        assert_ne!(got2[0].hash, h1);

        worker.shutdown();
        assert!(dropped.load(Ordering::Acquire));
    }

    #[test]
    fn worker_shutdown_never_deadlocks_when_result_channel_is_full() {
        let mut seq = 0u8;
        let mut worker = LivePreviewWorker::spawn_with_capture(move |tok| {
            seq = seq.wrapping_add(1);
            Some(CapturedWindowPreview {
                width: 4,
                height: 4,
                bgra: vec![tok.wrapping_add(seq as i32) as u8; 64],
            })
        });
        for i in 1..=6 {
            let _ = worker.try_submit(i as u64, vec![(i, 0)]);
            thread::sleep(Duration::from_millis(8));
        }
        let start = Instant::now();
        worker.shutdown();
        assert!(start.elapsed() < Duration::from_millis(500));
    }
}
