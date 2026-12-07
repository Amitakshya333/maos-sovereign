use async_trait::async_trait;
use serde_json::Value;
use sovereign_agent::AgentLlm;
use sovereign_llm::{CompletionOptions, CompletionResponse};
use sovereign_types::{ChatMessage, ModelRole, Result, SovereignError};
use std::collections::VecDeque;
use std::sync::Mutex;
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct ScriptedRequest {
    pub role: ModelRole,
    pub messages: Vec<ChatMessage>,
    pub json_schema: Option<Value>,
    pub max_tokens: Option<u32>,
    pub temperature: Option<f32>,
}

pub struct ScriptedLlm {
    outputs: Mutex<VecDeque<String>>,
    requests: Mutex<Vec<ScriptedRequest>>,
    call_count: Mutex<usize>,
}

impl ScriptedLlm {
    pub fn new(outputs: Vec<String>) -> Self {
        Self {
            outputs: Mutex::new(VecDeque::from(outputs)),
            requests: Mutex::new(Vec::new()),
            call_count: Mutex::new(0),
        }
    }

    pub fn requests(&self) -> Vec<ScriptedRequest> {
        self.requests.lock().unwrap().clone()
    }
}

#[async_trait]
impl AgentLlm for ScriptedLlm {
    async fn stream_completion(
        &self,
        role: ModelRole,
        messages: Vec<ChatMessage>,
        opts: CompletionOptions,
        delta_tx: mpsc::UnboundedSender<String>,
    ) -> Result<CompletionResponse> {
        let n = {
            let mut cnt = self.call_count.lock().unwrap();
            *cnt += 1;
            *cnt
        };

        self.requests.lock().unwrap().push(ScriptedRequest {
            role,
            messages,
            json_schema: opts.json_schema.as_ref().map(|s| s.schema.clone()),
            max_tokens: opts.max_tokens,
            temperature: opts.temperature,
        });

        let next = self.outputs.lock().unwrap().pop_front().ok_or_else(|| {
            SovereignError::Internal(format!("scripted outputs exhausted at call {n}"))
        })?;

        let _ = delta_tx.send(next.clone());
        Ok(CompletionResponse {
            content: next,
            tool_calls: Vec::new(),
            model: "scripted-7b".to_owned(),
            finish_reason: Some("stop".to_owned()),
            usage: None,
        })
    }
}
