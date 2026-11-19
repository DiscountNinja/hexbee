//! LLM provider trait and implementations.
//!
//! Shared peer timing + adaptive `num_predict` live here. Hex-specific benchmark
//! probes (combat paint, soft interact, …) belong with each module as it ships.

mod bench;
mod dual;
mod fake;
mod model_predict;
mod ollama;
mod retry;
mod traits;

pub use bench::{
    bench_peer, format_bench_report, run_live_bench, settle_peer_predict, BenchPeer,
    PeerBenchReport, RoundTiming,
};
pub use dual::{DualOllamaClient, DIALOG_NUM_PREDICT};
pub use fake::FakeLlm;
pub use model_predict::{
    default_model_predict_path, load_model_predict, load_model_predict_default, persist_predict,
    save_model_predict, stored_predict, ModelPredictFile, PredictRole, DIALOG_NUM_PREDICT_DEFAULT,
    JSON_NUM_PREDICT, PLAY_INFLATE_DOUBLES, PREDICT_CAP,
};
pub use ollama::OllamaClient;
pub use retry::{
    complete_json_with_retry, complete_json_with_retry_nudge, complete_with_retry,
    DEFAULT_JSON_ATTEMPTS,
};
pub use traits::{BoxFuture, LlmClient, LlmError, LlmResult, LlmStatus};
