use hexbee_store::GoalsDoc;
// use hexbee_store::{Campaign, GoalsDoc};

/// GM organ — tracks module goals from store, no narration.
pub struct GmOrgan;

impl GmOrgan {
    /// Next incomplete goal, for the narrator to steer toward without completing.
    pub fn next_open(goals: &GoalsDoc, runtime: &serde_json::Value) -> String {
        for g in &goals.goals {
            if !check_complete(&g.complete_when, runtime) {
                return g.description.clone();
            }
        }
        "The story's goals are complete.".into()
    }

    pub fn goal_status(goals: &GoalsDoc, runtime: &serde_json::Value) -> Vec<String> {
        let mut lines = vec!["📜 GM goal status:".into()];
        for g in &goals.goals {
            let done = check_complete(&g.complete_when, runtime);
            let mark = if done { "✓" } else { "○" };
            lines.push(format!("  {mark} {} — {}", g.id, g.description));
        }
        lines
    }

    // pub fn pressure(_campaign: &Campaign) -> Option<String> {
    //     None
    // }
}

fn check_complete(when: &str, runtime: &serde_json::Value) -> bool {
    if when.starts_with("runtime.") {
        let key = &when[8..];
        if key.contains("==") {
            let parts: Vec<&str> = key.split("==").map(|s| s.trim()).collect();
            if parts.len() == 2 {
                return runtime_get_str(runtime, parts[0]).as_deref() == Some(parts[1]);
            }
        }
        return runtime_get_bool(runtime, key);
    }
    false
}

fn runtime_pointer<'a>(runtime: &'a serde_json::Value, key: &str) -> Option<&'a serde_json::Value> {
    if key.contains('.') {
        let mut cur = runtime;
        for part in key.split('.') {
            cur = cur.get(part)?;
        }
        return Some(cur);
    }
    runtime
        .get(key)
        .or_else(|| runtime.get("player").and_then(|p| p.get(key)))
}

fn runtime_get_bool(runtime: &serde_json::Value, key: &str) -> bool {
    runtime_pointer(runtime, key)
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
}

fn runtime_get_str(runtime: &serde_json::Value, key: &str) -> Option<String> {
    runtime_pointer(runtime, key).and_then(|v| v.as_str().map(str::to_string))
}
