// Use the same CLI and HTTP client as the installed binary.
#[allow(dead_code, unused_imports)]
#[path = "../src/main.rs"]
mod cli;

use anyhow::{Context, Result, ensure};
use serde_json::json;
use std::{cell::Cell, env::var, fs::File, io::Write};

fn main() -> Result<()> {
    let log = File::create_new(var("METER_PATH")?)?;
    let limit = var("TRIAL_LIMIT")
        .ok()
        .map(|s| s.parse::<f64>())
        .transpose()?;
    ensure!(
        limit.is_none_or(|n| n.is_finite() && n > 0.0),
        "invalid TRIAL_LIMIT"
    );
    let spent = Cell::new(0.0);
    cli::run(false, |client, body| {
        ensure!(limit.is_none_or(|n| spent.get() < n), "trial cost limit");
        let reply = client.send(body)?;
        let usage = &reply.data["usage"];
        if body.is_some() && (reply.code == 200 || usage["cost"].is_number()) {
            let router = usage["cost"].as_f64().context("missing OpenRouter cost")?;
            let upstream = if usage["is_byok"] == true {
                usage["cost_details"]["upstream_inference_cost"]
                    .as_f64()
                    .context("missing provider cost")?
            } else {
                0.0
            };
            let cost = router + upstream;
            let details = &usage["prompt_tokens_details"];
            let row = json!({
                "usd": cost, "router_usd": router, "byok_usd": upstream,
                "id": reply.data["id"],
                "input": usage["prompt_tokens"].as_u64().unwrap_or(0),
                "output": usage["completion_tokens"].as_u64().unwrap_or(0),
                "cached": details["cached_tokens"].as_u64().unwrap_or(0),
                "written": details["cache_write_tokens"],
                "model": reply.data["model"], "provider": reply.data["provider"],
                "reasoning_effort": body.and_then(|b| b.pointer("/reasoning/effort")),
            });
            writeln!(&log, "{row}")?;
            ensure!(
                reply.code != 200 || row["input"] != 0,
                "missing prompt tokens"
            );
            spent.set(spent.get() + cost);
        }
        Ok(reply)
    })
}
