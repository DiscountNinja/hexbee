//! Live cold spin-up + warm-run timing for DualOllama peers.
//!
//! This module covers **shared** peer timing and adaptive `num_predict` settle.
//! Hex-specific probes (Blackfall combat paint, tavern soft interact, cards, …)
//! belong with each module when that module ships Narrator/Purpose paths — do not
//! rely on the generic dialog JSON probe alone for module quality.

use std::time::Instant;

use tracing::info;

use crate::dual::{DualOllamaClient, DIALOG_NUM_PREDICT};
use crate::model_predict::{
    next_predict, persist_predict, PredictRole, JSON_NUM_PREDICT, PREDICT_CAP,
};
use crate::traits::LlmClient;

const JSON_SYSTEM: &str = "Return ONLY JSON with key line (string).";
const JSON_USER: &str = r#"Reply ready as {"line":"ready"}."#;

const DIALOG_SYSTEM: &str = "\
You are a scene narrator. Return ONLY JSON with key line (string). \
One short second-person sentence. No stats.";
const DIALOG_USER: &str = r#"Paint: You notice the hearth fire settle. {"line":"..."}"#;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BenchPeer {
    Json,
    Dialog,
}

#[derive(Debug, Clone)]
pub struct RoundTiming {
    pub ms: u128,
    pub ok: bool,
    pub chars: usize,
    pub sample: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PeerBenchReport {
    pub peer: BenchPeer,
    pub model: String,
    pub cold: RoundTiming,
    pub warm: Vec<RoundTiming>,
    /// Predict budget after settle (and used for timing rounds).
    pub predict_settled: Option<u32>,
}

impl PeerBenchReport {
    pub fn format_lines(&self) -> Vec<String> {
        let label = match self.peer {
            BenchPeer::Json => "JSON / classify",
            BenchPeer::Dialog => "Narration / dialog",
        };
        let mut lines = vec![format!("— {label} (`{}`) —", self.model)];
        if let Some(p) = self.predict_settled {
            lines.push(format!("  predict settled: {p}"));
        }
        lines.push(format_round("spin-up (cold)", &self.cold));
        if self.warm.is_empty() {
            lines.push("  warm: (none)".into());
            return lines;
        }
        let ok_ms: Vec<u128> = self.warm.iter().filter(|r| r.ok).map(|r| r.ms).collect();
        for (i, r) in self.warm.iter().enumerate() {
            lines.push(format_round(&format!("warm {}", i + 1), r));
        }
        if !ok_ms.is_empty() {
            let min = *ok_ms.iter().min().unwrap();
            let max = *ok_ms.iter().max().unwrap();
            let avg = ok_ms.iter().sum::<u128>() / ok_ms.len() as u128;
            lines.push(format!(
                "  warm summary: min {min} ms · avg {avg} ms · max {max} ms ({}/{} ok)",
                ok_ms.len(),
                self.warm.len()
            ));
            if let Some(last_ok) = self.warm.iter().rev().find(|r| r.ok) {
                if !last_ok.sample.is_empty() {
                    lines.push(format!("  sample: {}", truncate(&last_ok.sample, 80)));
                }
            }
        } else {
            lines.push(format!("  warm summary: 0/{} ok", self.warm.len()));
        }
        lines
    }
}

fn format_round(name: &str, r: &RoundTiming) -> String {
    if r.ok {
        format!("  {name}: {} ms · {} chars", r.ms, r.chars)
    } else {
        format!(
            "  {name}: FAIL after {} ms — {}",
            r.ms,
            r.error.as_deref().unwrap_or("error")
        )
    }
}

fn truncate(s: &str, max: usize) -> String {
    let t = s.chars().take(max).collect::<String>();
    if s.chars().count() > max {
        format!("{t}…")
    } else {
        t
    }
}

/// Format a multi-peer report for the CLI feed.
pub fn format_bench_report(reports: &[PeerBenchReport]) -> Vec<String> {
    let mut out = vec!["⏱ LLM benchmark".into()];
    for r in reports {
        out.push(String::new());
        out.extend(r.format_lines());
    }
    out
}

async fn time_json_call(client: &dyn LlmClient, system: &str, user: &str) -> RoundTiming {
    let start = Instant::now();
    match client.complete_json(system, user).await {
        Ok(text) => {
            let ms = start.elapsed().as_millis();
            RoundTiming {
                ms,
                ok: true,
                chars: text.chars().count(),
                sample: text,
                error: None,
            }
        }
        Err(e) => RoundTiming {
            ms: start.elapsed().as_millis(),
            ok: false,
            chars: 0,
            sample: String::new(),
            error: Some(e.to_string()),
        },
    }
}

fn peer_role(peer: BenchPeer) -> PredictRole {
    match peer {
        BenchPeer::Json => PredictRole::Json,
        BenchPeer::Dialog => PredictRole::Dialog,
    }
}

fn role_default(peer: BenchPeer) -> u32 {
    match peer {
        BenchPeer::Json => JSON_NUM_PREDICT,
        BenchPeer::Dialog => DIALOG_NUM_PREDICT,
    }
}

/// Step predict up until a non-empty JSON reply (or CAP). Persists on success.
///
/// Play-time inflate is disabled during settle so the ladder is fully under our control.
pub async fn settle_peer_predict(llm: &DualOllamaClient, peer: BenchPeer) -> Option<u32> {
    let (system, user) = match peer {
        BenchPeer::Json => (JSON_SYSTEM, JSON_USER),
        BenchPeer::Dialog => (DIALOG_SYSTEM, DIALOG_USER),
    };
    let model = match peer {
        BenchPeer::Json => llm.classify_model().to_string(),
        BenchPeer::Dialog => llm.dialog_model().to_string(),
    };
    let client: &dyn LlmClient = match peer {
        BenchPeer::Json => llm,
        BenchPeer::Dialog => llm.dialog(),
    };

    match peer {
        BenchPeer::Json => llm.set_classify_inflate(false),
        BenchPeer::Dialog => llm.set_dialog_inflate(false),
    }

    let mut predict = match peer {
        BenchPeer::Json => llm.classify_num_predict(),
        BenchPeer::Dialog => llm.dialog_num_predict(),
    };
    if predict == 0 {
        predict = role_default(peer);
    }

    let settled = loop {
        match peer {
            BenchPeer::Json => llm.set_classify_predict(predict),
            BenchPeer::Dialog => llm.set_dialog_predict(predict),
        }
        let round = time_json_call(client, system, user).await;
        if round.ok && round.chars > 0 {
            let role = peer_role(peer);
            if let Err(e) = persist_predict(role, &model, predict) {
                tracing::warn!(error = %e, "bench persist predict failed");
            } else {
                info!(%model, ?peer, predict, "bench predict settled");
            }
            break Some(predict);
        }
        let nxt = next_predict(predict);
        if nxt <= predict {
            info!(%model, ?peer, predict, "bench predict settle failed at cap");
            break None;
        }
        info!(%model, ?peer, from = predict, to = nxt, "bench empty; raising predict");
        predict = nxt;
        if predict >= PREDICT_CAP && round.chars == 0 {
            // one more try at cap already done via next_predict; loop continues once
        }
    };

    match peer {
        BenchPeer::Json => llm.set_classify_inflate(true),
        BenchPeer::Dialog => llm.set_dialog_inflate(true),
    }
    settled
}

/// Unload → settle predict → one cold call → `warm_rounds` warm calls for one peer.
pub async fn bench_peer(
    llm: &DualOllamaClient,
    peer: BenchPeer,
    warm_rounds: u8,
) -> PeerBenchReport {
    let warm_rounds = warm_rounds.clamp(1, 10);
    let model = match peer {
        BenchPeer::Json => llm.classify_model().to_string(),
        BenchPeer::Dialog => llm.dialog_model().to_string(),
    };
    info!(%model, ?peer, warm_rounds, "llm bench start");

    match peer {
        BenchPeer::Json => llm.unload_classify().await,
        BenchPeer::Dialog => llm.unload_dialog().await,
    }

    let predict_settled = settle_peer_predict(llm, peer).await;

    let (system, user) = match peer {
        BenchPeer::Json => (JSON_SYSTEM, JSON_USER),
        BenchPeer::Dialog => (DIALOG_SYSTEM, DIALOG_USER),
    };
    let client: &dyn LlmClient = match peer {
        BenchPeer::Json => llm,
        BenchPeer::Dialog => llm.dialog(),
    };

    let cold = time_json_call(client, system, user).await;
    let mut warm = Vec::with_capacity(warm_rounds as usize);
    for _ in 0..warm_rounds {
        warm.push(time_json_call(client, system, user).await);
    }

    PeerBenchReport {
        peer,
        model,
        cold,
        warm,
        predict_settled,
    }
}

/// Run bench for the given peers (dialog before json when both), unload between,
/// then re-warm the play pair.
pub async fn run_live_bench(
    llm: &DualOllamaClient,
    peers: &[BenchPeer],
    warm_rounds: u8,
) -> Vec<String> {
    let mut ordered: Vec<BenchPeer> = Vec::new();
    if peers.iter().any(|p| *p == BenchPeer::Dialog) {
        ordered.push(BenchPeer::Dialog);
    }
    if peers.iter().any(|p| *p == BenchPeer::Json) {
        ordered.push(BenchPeer::Json);
    }

    let mut reports = Vec::new();
    for (i, peer) in ordered.iter().enumerate() {
        reports.push(bench_peer(llm, *peer, warm_rounds).await);
        if i + 1 < ordered.len() {
            match peer {
                BenchPeer::Dialog => llm.unload_dialog().await,
                BenchPeer::Json => llm.unload_classify().await,
            }
        }
    }

    // Restore play-ready residency: narrator first, then classify.
    if llm.classify_model() != llm.dialog_model() {
        let _ = llm.warm_dialog().await;
    }
    let _ = llm.warm_classify().await;

    format_bench_report(&reports)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn format_report_includes_spin_up_and_warm_summary() {
        let report = PeerBenchReport {
            peer: BenchPeer::Dialog,
            model: "qwen3.5:2b".into(),
            cold: RoundTiming {
                ms: 1200,
                ok: true,
                chars: 20,
                sample: r#"{"line":"You step in."}"#.into(),
                error: None,
            },
            warm: vec![
                RoundTiming {
                    ms: 80,
                    ok: true,
                    chars: 18,
                    sample: "ok".into(),
                    error: None,
                },
                RoundTiming {
                    ms: 100,
                    ok: true,
                    chars: 18,
                    sample: "ok2".into(),
                    error: None,
                },
            ],
            predict_settled: Some(1536),
        };
        let lines = format_bench_report(&[report]);
        let blob = lines.join("\n");
        assert!(blob.contains("spin-up (cold): 1200 ms"), "{blob}");
        assert!(blob.contains("predict settled: 1536"), "{blob}");
        assert!(blob.contains("warm summary: min 80 ms · avg 90 ms · max 100 ms"), "{blob}");
        assert!(blob.contains("qwen3.5:2b"), "{blob}");
    }

    #[test]
    fn next_predict_used_by_settle_ladder() {
        assert_eq!(next_predict(768), 1536);
        assert_eq!(next_predict(4096), 4096);
    }
}
