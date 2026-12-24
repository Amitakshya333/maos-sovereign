//! Real Windows [`Desktop`] implementation composing DV-01 eyes
//! (`observe_target`, `capture`, `uia`, `settle`) and DV-02 hands
//! (`WinHands`, `HookMonitor`).

use crate::command::Command;
use crate::desktop::{DiveError, DiveResult};
use crate::types::{ActOutcome, Mode, ObsId, Observation, Settle, Target};
use crate::win::actions::WinHands;
use crate::win::hooks::HookMonitor;
use crate::win::settle::{self, PixelLayout, SettleRule, Settler};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct WinDesktopConfig {
    pub excluded_pids: Vec<u32>,
    pub max_edge: u32,
    pub jpeg_quality: u8,
    pub uia_timeout: Duration,
    pub settle_rule: SettleRule,
    pub settle_poll_interval: Duration,
}

impl Default for WinDesktopConfig {
    fn default() -> Self {
        Self {
            excluded_pids: Vec::new(),
            max_edge: super::capture::DEFAULT_MAX_EDGE,
            jpeg_quality: super::capture::DEFAULT_JPEG_QUALITY,
            uia_timeout: super::uia::DEFAULT_UIA_TIMEOUT,
            settle_rule: SettleRule::default(),
            settle_poll_interval: Duration::from_millis(25),
        }
    }
}

/// Real Windows desktop driver combining DV-01 eyes with DV-02 hands and
/// fail-safe kill-switch hooks.
pub struct WinDesktop {
    config: WinDesktopConfig,
    hands: WinHands,
    hooks: Option<Arc<HookMonitor>>,
    manual_stopped: AtomicBool,
    manual_paused: AtomicBool,
}

impl WinDesktop {
    /// Create a `WinDesktop` with a caller-supplied or omitted [`HookMonitor`].
    /// Passing `None` avoids installing global Win32 hooks (useful for unit tests).
    pub fn with_hooks(
        config: WinDesktopConfig,
        hooks: Option<Arc<HookMonitor>>,
    ) -> DiveResult<Self> {
        let hands = WinHands::new(hooks.clone())?;
        Ok(Self {
            config,
            hands,
            hooks,
            manual_stopped: AtomicBool::new(false),
            manual_paused: AtomicBool::new(false),
        })
    }

    /// Create a live `WinDesktop`, failing closed if the global kill-switch
    /// hook monitor cannot start.
    pub fn new(config: WinDesktopConfig) -> DiveResult<Self> {
        let hooks = HookMonitor::start()
            .map(Arc::new)
            .map_err(|e| DiveError::Internal(format!("failed to start kill-switch hooks: {e}")))?;
        Self::with_hooks(config, Some(hooks))
    }

    /// Trigger a manual emergency stop and release any held keys or mouse buttons.
    pub fn stop(&self) -> Vec<String> {
        self.manual_stopped.store(true, Ordering::SeqCst);
        self.hands.release_all()
    }

    /// Pause live `Drive` actions until [`Self::resume`] or [`Self::reset_for_new_run`].
    pub fn pause(&self) {
        self.manual_paused.store(true, Ordering::SeqCst);
    }

    /// Clear manual and hook pause flags so `Drive` actions may continue.
    pub fn resume(&self) {
        self.manual_paused.store(false, Ordering::SeqCst);
        if let Some(ref h) = self.hooks {
            h.resume_after_pause();
        }
    }

    /// Clear manual and hook stop/pause state before starting a fresh run.
    pub fn reset_for_new_run(&self) {
        self.manual_stopped.store(false, Ordering::SeqCst);
        self.manual_paused.store(false, Ordering::SeqCst);
        if let Some(ref h) = self.hooks {
            h.reset_for_new_run();
        }
    }

    pub fn is_stopped(&self) -> bool {
        self.manual_stopped.load(Ordering::SeqCst)
            || self.hooks.as_ref().is_some_and(|h| h.is_stopped())
    }

    pub fn is_paused(&self) -> bool {
        self.manual_paused.load(Ordering::SeqCst)
            || self.hooks.as_ref().is_some_and(|h| h.is_paused())
    }

    pub fn stop_reason(&self) -> Option<String> {
        if self.manual_stopped.load(Ordering::SeqCst) {
            return Some("manual_stop".to_owned());
        }
        self.hooks.as_ref().and_then(|h| h.stop_reason())
    }

    pub fn release_all(&self) -> Vec<String> {
        self.hands.release_all()
    }

    pub fn excluded_pids(&self) -> &[u32] {
        &self.config.excluded_pids
    }

    pub fn hands(&self) -> &WinHands {
        &self.hands
    }

    fn effective_settle_rule(&self, timeout: Duration) -> SettleRule {
        let base = self.config.settle_rule;
        let at_most = base.at_most.min(timeout);
        SettleRule {
            at_least: base.at_least.min(at_most),
            still_for: base.still_for.min(at_most),
            at_most,
        }
    }
}

impl crate::desktop::Desktop for WinDesktop {
    fn observe(&self, target: Target) -> DiveResult<Observation> {
        if self.is_stopped() {
            let _ = self.hands.release_all();
            let reason = self.stop_reason().unwrap_or_else(|| "stopped".to_owned());
            return Err(DiveError::Cancelled(reason));
        }

        if super::uia::is_excluded_pid(target.pid, &self.config.excluded_pids) {
            return Err(DiveError::MaosWindowExcluded);
        }

        let obs = super::observe_target(
            target,
            &self.config.excluded_pids,
            self.config.max_edge,
            self.config.jpeg_quality,
            self.config.uia_timeout,
        )?;
        self.hands.register_observation(&obs);
        Ok(obs)
    }

    fn act(&self, obs_id: &ObsId, cmd: &Command, mode: Mode) -> DiveResult<ActOutcome> {
        if self.is_stopped() {
            let _ = self.hands.release_all();
            let reason = self.stop_reason().unwrap_or_else(|| "stopped".to_owned());
            return Err(DiveError::Cancelled(reason));
        }

        if mode == Mode::Drive && self.is_paused() {
            return Ok(ActOutcome::Refused {
                code: "user_takeover".to_owned(),
                reason: "Drive paused".to_owned(),
            });
        }

        self.hands.act(obs_id, cmd, mode)
    }

    fn settle(&self, before: &Observation, timeout: Duration) -> Settle {
        let before_thumb = settle::thumbnail_from_jpeg(&before.frame_jpeg);
        if timeout.is_zero() || self.is_stopped() {
            return settle::settle_outcome(&before_thumb, &before_thumb);
        }

        let rule = self.effective_settle_rule(timeout);
        let mut settler = Settler::new(rule);
        if !before_thumb.is_empty() {
            let _ = settler.observe(Duration::ZERO, &before_thumb);
        }

        let poll_interval = self
            .config
            .settle_poll_interval
            .max(Duration::from_millis(1));
        let start = Instant::now();
        let mut last_thumb = before_thumb.clone();

        loop {
            let elapsed = start.elapsed();
            if self.is_stopped() || elapsed >= timeout {
                break;
            }
            let remaining = timeout.saturating_sub(elapsed);
            thread::sleep(poll_interval.min(remaining));

            if self.is_stopped() {
                break;
            }

            if let Ok(raw) = super::capture::capture_target_rgba(before.target) {
                let thumb = settle::thumbnail(
                    &raw.rgba,
                    PixelLayout {
                        width: raw.width as usize,
                        height: raw.height as usize,
                        bytes_per_row: (raw.width as usize) * 4,
                        bytes_per_pixel: 4,
                    },
                );
                if !thumb.is_empty() {
                    let settled = settler.observe(start.elapsed(), &thumb);
                    last_thumb = thumb;
                    if settled {
                        break;
                    }
                }
            }
        }

        settle::settle_outcome(&before_thumb, &last_thumb)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::desktop::Desktop;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn win_desktop_is_send_sync_and_excludes_self_and_configured_pids() {
        assert_send_sync::<WinDesktop>();
        let d = WinDesktop::with_hooks(
            WinDesktopConfig {
                excluded_pids: vec![7777],
                ..Default::default()
            },
            None,
        )
        .expect("construct WinDesktop");
        assert_eq!(
            d.observe(Target::new(std::process::id(), 1, 0x10)),
            Err(DiveError::MaosWindowExcluded)
        );
        assert_eq!(
            d.observe(Target::new(7777, 1, 0x10)),
            Err(DiveError::MaosWindowExcluded)
        );
    }

    #[test]
    fn win_desktop_stop_and_pause_flags_control_state() {
        let d = WinDesktop::with_hooks(WinDesktopConfig::default(), None)
            .expect("construct WinDesktop");
        assert!(!d.is_stopped());
        assert!(!d.is_paused());
        d.pause();
        assert!(d.is_paused());
        d.resume();
        assert!(!d.is_paused());
        let _ = d.stop();
        assert!(d.is_stopped());
        assert!(matches!(
            d.observe(Target::new(999_999, 1, 0x10)),
            Err(DiveError::Cancelled(_))
        ));
        d.reset_for_new_run();
        assert!(!d.is_stopped());
        assert!(!d.is_paused());
    }
}
