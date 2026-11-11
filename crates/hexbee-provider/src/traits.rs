use std::future::Future;
use std::pin::Pin;

use thiserror::Error;

pub type LlmResult<T> = Result<T, LlmError>;

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

#[derive(Debug, Error)]
pub enum LlmError {
    #[error("llm unavailable: {0}")]
    Unavailable(String),
    #[error("llm response error: {0}")]
    Response(String),
    #[error("http error: {0}")]
    Http(String),
}

/// Whether a language model endpoint is reachable and usable.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LlmStatus {
    /// Provider reachable; `model` is what HexBee will request.
    /// `running` is whatever Ollama currently has loaded (`/api/ps`), if any.
    Online {
        model: String,
        running: Option<String>,
    },
    Offline {
        detail: String,
    },
}

impl LlmStatus {
    pub fn is_online(&self) -> bool {
        matches!(self, Self::Online { .. })
    }

    /// Title suffix for the framed board: empty when online, ` <ai offline>` otherwise.
    pub fn title_suffix(&self) -> &'static str {
        if self.is_online() {
            ""
        } else {
            " <ai offline>"
        }
    }

    /// First-screen Model line: prefer the loaded process, else say not detected.
    pub fn splash_model_line(&self, base_url: &str) -> String {
        match self {
            Self::Online {
                running: Some(name),
                ..
            } => format!("🤖 Model: {name} @ {base_url}"),
            Self::Online { running: None, .. } => {
                format!("🤖 Model: not detected @ {base_url} — none loaded")
            }
            Self::Offline { detail } => {
                format!("🤖 Model: not detected @ {base_url} — <ai offline: {detail}>")
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splash_shows_running_or_not_detected() {
        let online = LlmStatus::Online {
            model: "qwen2.5:0.5b".into(),
            running: Some("qwen2.5:0.5b".into()),
        };
        assert!(online
            .splash_model_line("http://127.0.0.1:11434")
            .contains("qwen2.5:0.5b"));

        let idle = LlmStatus::Online {
            model: "qwen2.5:0.5b".into(),
            running: None,
        };
        let line = idle.splash_model_line("http://127.0.0.1:11434");
        assert!(line.contains("not detected"), "{line}");
        assert!(line.contains("none loaded"), "{line}");

        let off = LlmStatus::Offline {
            detail: "unreachable".into(),
        };
        let line = off.splash_model_line("http://127.0.0.1:11434");
        assert!(line.contains("not detected"), "{line}");
        assert!(line.contains("offline"), "{line}");
    }
}

/// Minimal chat completion interface.
pub trait LlmClient: Send + Sync {
    fn complete<'a>(&'a self, system: &'a str, user: &'a str) -> BoxFuture<'a, LlmResult<String>>;

    /// Prefer JSON-shaped replies (Ollama `format: json`). Default: same as [`complete`].
    fn complete_json<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, LlmResult<String>> {
        self.complete(system, user)
    }

    /// Client for Actor / Narrator paint and path classification (Purpose, SceneBind).
    fn dialog<'a>(&'a self) -> &'a dyn LlmClient;

    /// Model tag this client sends. Empty when the client has no model.
    ///
    /// Purpose reads this from [`dialog`](LlmClient::dialog), because that peer
    /// is the one that classifies the line.
    fn model_id(&self) -> &str {
        ""
    }

    /// Lightweight reachability check — no chat generation.
    /// Default: offline (providers must override).
    fn probe<'a>(&'a self) -> BoxFuture<'a, LlmStatus> {
        Box::pin(async move {
            LlmStatus::Offline {
                detail: "provider does not support probe".into(),
            }
        })
    }
}
