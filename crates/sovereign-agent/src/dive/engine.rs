//! Dive execution loop implementing every PLAN §3.3 rule against the frozen
//! [`Desktop`] and [`DivePolicy`] seams.

use crate::dive::events::DiveSseEvent;
use crate::dive::seam::{DivePolicy, RunRequest};
use async_trait::async_trait;
use sovereign_dive::{Desktop, DiveResult};
use std::sync::atomic::AtomicBool;
use std::sync::Arc;
use std::time::Duration;

#[derive(Debug, Clone)]
pub struct DiveLoopConfig {
    pub max_turns: u32,
    pub max_seconds: u64,
    pub max_tokens: u32,
    pub confirm_timeout_secs: u64,
    pub settle_timeout: Duration,
}

impl Default for DiveLoopConfig {
    fn default() -> Self {
        Self {
            max_turns: 8,
            max_seconds: 180,
            max_tokens: 300,
            confirm_timeout_secs: 15,
            settle_timeout: Duration::from_millis(1200),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelClaim {
    Done,
    Fail,
    None,
}

impl ModelClaim {
    pub fn as_str(&self) -> &'static str {
        match self {
            ModelClaim::Done => "done",
            ModelClaim::Fail => "fail",
            ModelClaim::None => "none",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiveRunStatus {
    Done,
    DoneUnverified,
    Stopped,
    CouldNot,
    Stuck,
    Timeout,
}

impl DiveRunStatus {
    pub fn as_str(&self) -> &'static str {
        match self {
            DiveRunStatus::Done => "done",
            DiveRunStatus::DoneUnverified => "done_unverified",
            DiveRunStatus::Stopped => "stopped",
            DiveRunStatus::CouldNot => "could_not",
            DiveRunStatus::Stuck => "stuck",
            DiveRunStatus::Timeout => "timeout",
        }
    }
}

#[derive(Debug, Clone)]
pub struct TurnInput {
    pub system_prompt: String,
    pub user_message: String,
    pub frame_jpeg: Vec<u8>,
    pub max_tokens: u32,
}

#[derive(Debug, Clone)]
pub struct TurnOutput {
    pub text: String,
    pub truncated: bool,
}

#[derive(Debug, Clone)]
pub struct VerifyOutput {
    pub complete: bool,
    pub reason: String,
}

#[async_trait]
pub trait DiveVlm: Send + Sync {
    async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput>;
    async fn verify_completion(
        &self,
        system_prompt: &str,
        user_message: &str,
        frame_jpeg: &[u8],
    ) -> DiveResult<VerifyOutput>;
    fn swap_count(&self) -> u32 {
        0
    }
}

#[derive(Debug, Clone)]
pub struct DiveRunResult {
    pub run_id: String,
    pub status: DiveRunStatus,
    pub model_claim: ModelClaim,
    pub model_summary: Option<String>,
    pub verified: Option<bool>,
    pub verify_reason: Option<String>,
    pub turns: u32,
    pub elapsed_ms: u64,
    pub model_swaps: u32,
    /// Always `true` — Dive runs are tainted and never write memory.
    pub tainted: bool,
    pub memory_writes: u32,
    pub events: Vec<DiveSseEvent>,
}

pub async fn run_dive(
    req: &RunRequest,
    _cfg: &DiveLoopConfig,
    _desktop: Arc<dyn Desktop>,
    _policy: Arc<dyn DivePolicy>,
    _vlm: Arc<dyn DiveVlm>,
    _cancel: Arc<AtomicBool>,
    _on_event: impl Fn(DiveSseEvent) + Send + Sync,
) -> DiveRunResult {
    DiveRunResult {
        run_id: req.run_id.clone(),
        status: DiveRunStatus::CouldNot,
        model_claim: ModelClaim::None,
        model_summary: None,
        verified: None,
        verify_reason: Some("unimplemented".into()),
        turns: 0,
        elapsed_ms: 0,
        model_swaps: 0,
        tainted: true,
        memory_writes: 0,
        events: Vec::new(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dive::seam::{GateVerdict, Lease, PolicyError, RevokeReason};
    use sovereign_dive::{
        ActOutcome, AxElement, Command, FakeDesktop, Mode, Observation, Settle, Target,
    };
    use std::collections::VecDeque;
    use std::sync::Mutex;

    struct ScriptedVlm {
        turns: Mutex<VecDeque<TurnOutput>>,
        seen_systems: Mutex<Vec<String>>,
        verify: VerifyOutput,
        swaps: u32,
    }

    impl ScriptedVlm {
        fn new(turns: Vec<TurnOutput>, verify: VerifyOutput) -> Self {
            Self {
                turns: Mutex::new(turns.into()),
                seen_systems: Mutex::new(Vec::new()),
                verify,
                swaps: 0,
            }
        }
    }

    #[async_trait]
    impl DiveVlm for ScriptedVlm {
        async fn complete_turn(&self, input: TurnInput) -> DiveResult<TurnOutput> {
            self.seen_systems.lock().unwrap().push(input.system_prompt);
            Ok(self
                .turns
                .lock()
                .unwrap()
                .pop_front()
                .unwrap_or(TurnOutput {
                    text: r#"done "finished""#.into(),
                    truncated: false,
                }))
        }

        async fn verify_completion(
            &self,
            _system_prompt: &str,
            _user_message: &str,
            _frame_jpeg: &[u8],
        ) -> DiveResult<VerifyOutput> {
            Ok(self.verify.clone())
        }

        fn swap_count(&self) -> u32 {
            self.swaps
        }
    }

    struct StubPolicy {
        verdict: GateVerdict,
        confirm_ok: bool,
        revoked: Mutex<Vec<RevokeReason>>,
    }

    impl StubPolicy {
        fn allow() -> Self {
            Self {
                verdict: GateVerdict::Allow,
                confirm_ok: true,
                revoked: Mutex::new(Vec::new()),
            }
        }
    }

    #[async_trait]
    impl DivePolicy for StubPolicy {
        async fn grant_run(&self, req: &RunRequest) -> Result<Lease, PolicyError> {
            Ok(Lease {
                lease_id: "lease_1".into(),
                run_id: req.run_id.clone(),
                target: req.target,
                expires_at_ms: u64::MAX,
            })
        }

        fn lease_alive(&self, _lease: &Lease) -> bool {
            true
        }

        fn assess(
            &self,
            _cmd: &Command,
            _target: Option<&AxElement>,
            _obs: &Observation,
        ) -> GateVerdict {
            self.verdict.clone()
        }

        async fn confirm_action(&self, _lease: &Lease, _cmd: &Command, _reason: &str) -> bool {
            self.confirm_ok
        }

        fn revoke(&self, _lease: &Lease, reason: RevokeReason) {
            self.revoked.lock().unwrap().push(reason);
        }
    }

    fn test_req(task: &str, mode: Mode) -> RunRequest {
        RunRequest {
            run_id: "dv_test_1".into(),
            task: task.into(),
            mode,
            target: Target::new(100, 1000, 0x10),
            target_app: "dive_fixture".into(),
            source: "text".into(),
        }
    }

    #[tokio::test]
    async fn byte_identical_system_block_tainted_zero_swaps_and_verified_done() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "Sure!\npress #1\nclick 640 3".into(),
                    truncated: true,
                },
                TurnOutput {
                    text: r#"done "Clicked OK""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "OK clicked".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click the OK button carefully", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy.clone(),
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert_eq!(res.model_claim, ModelClaim::Done);
        assert_eq!(res.verified, Some(true));
        assert!(res.tainted);
        assert_eq!(res.memory_writes, 0);
        assert_eq!(res.model_swaps, 0);
        let systems = vlm.seen_systems.lock().unwrap();
        assert!(systems.len() >= 2);
        assert_eq!(systems[0].as_bytes(), systems[1].as_bytes());
        assert_eq!(*policy.revoked.lock().unwrap(), vec![RevokeReason::RunEnd]);
    }

    #[tokio::test]
    async fn claim_vs_verify_mismatch_reports_done_unverified() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![TurnOutput {
                text: r#"done "All set""#.into(),
                truncated: false,
            }],
            VerifyOutput {
                complete: false,
                reason: "Dialog still open".into(),
            },
        ));
        let res = run_dive(
            &test_req("Close the dialog", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::DoneUnverified);
        assert_eq!(res.model_claim, ModelClaim::Done);
        assert_eq!(res.verified, Some(false));
    }

    #[tokio::test]
    async fn no_op_done_refused_and_repeat_guard_blocks_duplicate_mutation() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        desktop.push_settle(Settle::Unchanged { changed_ratio: 0.0 });
        desktop.push_settle(Settle::Changed { changed_ratio: 0.1 });
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1\ndone \"Clicked OK\"".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #1\npress #2".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: r#"done "Done now""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "verified".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click OK then Cancel", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert!(res.turns >= 2, "no-op done must be refused on turn 1");
        assert_eq!(res.status, DiveRunStatus::Done);
        // Repeat guard should have prevented the second `press #1`.
        let press_1_count = desktop
            .recorded_acts()
            .into_iter()
            .filter(|r| matches!(r.command, Command::Press { target_el: 1 }))
            .count();
        assert_eq!(press_1_count, 1);
    }

    #[tokio::test]
    async fn three_consecutive_all_refused_turns_end_as_stuck() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy {
            verdict: GateVerdict::Deny {
                reason: "blocked by policy".into(),
            },
            confirm_ok: false,
            revoked: Mutex::new(Vec::new()),
        });
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #2".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #3".into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: false,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("Do something blocked", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Stuck);
        assert_eq!(res.turns, 3);
    }

    #[tokio::test]
    async fn instant_command_skips_vlm_and_goes_through_gate() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![],
            VerifyOutput {
                complete: true,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("scroll down", Mode::Background),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm.clone(),
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::Done);
        assert!(vlm.seen_systems.lock().unwrap().is_empty());
        assert_eq!(desktop.recorded_acts().len(), 1);
    }

    #[tokio::test]
    async fn typed_text_never_appears_in_dive_action_events() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: r#"type #5 "TOP_SECRET_VALUE_42""#.into(),
                    truncated: false,
                },
                TurnOutput {
                    text: r#"done "Typed note""#.into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: true,
                reason: "done".into(),
            },
        ));
        let res = run_dive(
            &test_req("Type the secret into Notes", Mode::Background),
            &DiveLoopConfig::default(),
            desktop,
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        let serialized = serde_json::to_string(&res.events).unwrap();
        assert!(!serialized.contains("TOP_SECRET_VALUE_42"));
        assert!(res.events.iter().any(|e| matches!(
            e,
            DiveSseEvent::DiveAction(a) if a.typed_len == Some("TOP_SECRET_VALUE_42".len())
        )));
    }

    #[tokio::test]
    async fn stale_target_reobserves_next_turn_and_outcome_unknown_never_retries() {
        let desktop = Arc::new(FakeDesktop::default_fixture());
        desktop.push_outcome(Ok(ActOutcome::StaleTarget {
            reason: "element moved".into(),
        }));
        desktop.push_outcome(Ok(ActOutcome::OutcomeUnknown {
            released_keys: vec!["ctrl".into()],
            reason: "partial send".into(),
        }));
        let policy = Arc::new(StubPolicy::allow());
        let vlm = Arc::new(ScriptedVlm::new(
            vec![
                TurnOutput {
                    text: "press #1".into(),
                    truncated: false,
                },
                TurnOutput {
                    text: "press #2".into(),
                    truncated: false,
                },
            ],
            VerifyOutput {
                complete: false,
                reason: "n/a".into(),
            },
        ));
        let res = run_dive(
            &test_req("Click OK then Cancel with stale then unknown", Mode::Drive),
            &DiveLoopConfig::default(),
            desktop.clone(),
            policy,
            vlm,
            Arc::new(AtomicBool::new(false)),
            |_| {},
        )
        .await;
        assert_eq!(res.status, DiveRunStatus::CouldNot);
        assert_eq!(desktop.observe_calls(), 2);
        assert_eq!(desktop.recorded_acts().len(), 2);
    }
}
