//! Classify + dialog Ollama peers behind one [`LlmClient`].

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

use tracing::{info, warn};

use crate::ollama::OllamaClient;
use crate::traits::{BoxFuture, LlmClient, LlmResult, LlmStatus};

/// Default `num_predict` for Actor / Narrator paint (JSON and plain).
pub const DIALOG_NUM_PREDICT: u32 = 768;

/// Routes classify calls to a small model; [`LlmClient::dialog`] returns the paint model.
#[derive(Debug, Clone)]
pub struct DualOllamaClient {
    classify: OllamaClient,
    dialog: OllamaClient,
    /// When false, [`dialog`][Self::dialog] falls back to classify (dialog tag missing).
    dialog_ok: Arc<AtomicBool>,
}

impl DualOllamaClient {
    pub fn new(
        base_url: impl Into<String>,
        classify_model: impl Into<String>,
        dialog_model: impl Into<String>,
    ) -> Self {
        let base = base_url.into();
        let classify_model = classify_model.into();
        let dialog_model = dialog_model.into();
        let same = classify_model == dialog_model;
        let classify = OllamaClient::new(&base, &classify_model);
        let dialog = if same {
            classify.clone()
        } else {
            OllamaClient::new(&base, &dialog_model)
                .with_predict(DIALOG_NUM_PREDICT, DIALOG_NUM_PREDICT)
        };
        Self {
            classify,
            dialog,
            // Assume dialog available until probe proves otherwise.
            dialog_ok: Arc::new(AtomicBool::new(true)),
        }
    }

    pub fn classify_model(&self) -> &str {
        self.classify.model()
    }

    pub fn dialog_model(&self) -> &str {
        self.dialog.model()
    }

    /// Load the fast JSON / interpreter model into Ollama memory.
    pub async fn warm_classify(&self) -> LlmResult<()> {
        match self.classify.warm().await {
            Ok(_) => {
                info!(model = %self.classify.model(), "interpreter model ready");
                Ok(())
            }
            Err(e) => {
                warn!(model = %self.classify.model(), error = %e, "interpreter warm failed");
                Err(e)
            }
        }
    }

    /// Load the narrator / speech / path model into Ollama memory.
    pub async fn warm_dialog(&self) -> LlmResult<()> {
        if self.classify.model() == self.dialog.model() {
            return Ok(());
        }
        if !self.dialog_ok.load(Ordering::Relaxed) {
            return Ok(());
        }
        match self.dialog.warm().await {
            Ok(_) => {
                info!(model = %self.dialog.model(), "narrator model ready");
                Ok(())
            }
            Err(e) => {
                warn!(model = %self.dialog.model(), error = %e, "narrator warm failed");
                Err(e)
            }
        }
    }

    /// Unload classify and dialog models from Ollama.
    pub async fn unload_models(&self) {
        let _ = self.classify.unload().await;
        if self.classify.model() != self.dialog.model() {
            let _ = self.dialog.unload().await;
        }
    }

    /// Sync unload for Ctrl-C / quit paths that cannot `.await`.
    pub fn unload_models_blocking(&self) {
        let llm = self.clone();
        let run = || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build();
            match rt {
                Ok(rt) => rt.block_on(llm.unload_models()),
                Err(e) => warn!(error = %e, "could not build runtime to unload models"),
            }
        };
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(run);
        } else {
            run();
        }
    }
}

impl LlmClient for DualOllamaClient {
    fn complete<'a>(&'a self, system: &'a str, user: &'a str) -> BoxFuture<'a, LlmResult<String>> {
        self.classify.complete(system, user)
    }

    fn complete_json<'a>(
        &'a self,
        system: &'a str,
        user: &'a str,
    ) -> BoxFuture<'a, LlmResult<String>> {
        self.classify.complete_json(system, user)
    }

    fn dialog<'a>(&'a self) -> &'a dyn LlmClient {
        if self.dialog_ok.load(Ordering::Relaxed) {
            &self.dialog
        } else {
            &self.classify
        }
    }

    fn model_id(&self) -> &str {
        self.classify.model()
    }

    fn probe<'a>(&'a self) -> BoxFuture<'a, LlmStatus> {
        Box::pin(async move {
            let status = self.classify.probe().await;
            if status.is_online() {
                if self.classify.model() == self.dialog.model() {
                    self.dialog_ok.store(true, Ordering::Relaxed);
                } else {
                    let dialog_status = self.dialog.probe().await;
                    let ok = dialog_status.is_online();
                    if !ok {
                        warn!(
                            dialog_model = %self.dialog.model(),
                            "dialog model not available; paint falls back to classify model"
                        );
                    }
                    self.dialog_ok.store(ok, Ordering::Relaxed);
                }
            }
            status
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paint_model<'a>(dual: &'a DualOllamaClient) -> &'a str {
        if dual.dialog_ok.load(Ordering::Relaxed) {
            dual.dialog_model()
        } else {
            dual.classify_model()
        }
    }

    #[test]
    fn new_sets_classify_and_dialog_models() {
        let dual = DualOllamaClient::new("http://127.0.0.1:11434", "qwen2.5:0.5b", "qwen2.5:7b");
        assert_eq!(dual.classify_model(), "qwen2.5:0.5b");
        assert_eq!(dual.dialog_model(), "qwen2.5:7b");
        assert_eq!(dual.model_id(), "qwen2.5:0.5b");
        assert_eq!(dual.dialog().model_id(), "qwen2.5:7b");
        assert_eq!(paint_model(&dual), "qwen2.5:7b");
        assert_eq!(DIALOG_NUM_PREDICT, 768);
    }

    #[test]
    fn dialog_falls_back_to_classify_when_not_ok() {
        let dual = DualOllamaClient::new("http://127.0.0.1:11434", "qwen2.5:0.5b", "qwen2.5:7b");
        dual.dialog_ok.store(false, Ordering::Relaxed);
        assert_eq!(paint_model(&dual), "qwen2.5:0.5b");
        assert_eq!(dual.dialog().model_id(), "qwen2.5:0.5b");
    }

    #[test]
    fn same_model_keeps_dialog_ok() {
        let dual = DualOllamaClient::new("http://127.0.0.1:11434", "qwen2.5:7b", "qwen2.5:7b");
        assert!(dual.dialog_ok.load(Ordering::Relaxed));
        assert_eq!(dual.classify_model(), dual.dialog_model());
        assert_eq!(paint_model(&dual), "qwen2.5:7b");
    }
}
