//! Real Windows [`Desktop`] implementation composing DV-01 eyes
//! (`observe_target`, `capture`, `uia`, `settle`) and DV-02 hands
//! (`WinHands`, `HookMonitor`).

use crate::command::Command;
use crate::desktop::{DiveError, DiveResult};
use crate::types::{ActOutcome, Mode, ObsId, Observation, Settle, Target};
use crate::win::settle::SettleRule;
use std::time::Duration;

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
            settle_poll_interval: Duration::from_millis(50),
        }
    }
}

pub struct WinDesktop {
    config: WinDesktopConfig,
    _stopped: bool,
}

impl WinDesktop {
    pub fn with_hooks(
        config: WinDesktopConfig,
        _hooks: Option<std::sync::Arc<super::hooks::HookMonitor>>,
    ) -> DiveResult<Self> {
        Ok(Self {
            config,
            _stopped: false,
        })
    }

    pub fn new(config: WinDesktopConfig) -> DiveResult<Self> {
        Self::with_hooks(config, None)
    }

    pub fn stop(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn pause(&self) {}

    pub fn resume(&self) {}

    pub fn is_stopped(&self) -> bool {
        false
    }

    pub fn is_paused(&self) -> bool {
        false
    }

    pub fn release_all(&self) -> Vec<String> {
        Vec::new()
    }

    pub fn excluded_pids(&self) -> &[u32] {
        &self.config.excluded_pids
    }
}

impl crate::desktop::Desktop for WinDesktop {
    fn observe(&self, _target: Target) -> DiveResult<Observation> {
        Err(DiveError::Internal("unimplemented".into()))
    }

    fn act(&self, _obs_id: &ObsId, _cmd: &Command, _mode: Mode) -> DiveResult<ActOutcome> {
        Err(DiveError::Internal("unimplemented".into()))
    }

    fn settle(&self, _before: &Observation, _timeout: Duration) -> Settle {
        Settle::Unchanged { changed_ratio: 0.0 }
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
    }
}
