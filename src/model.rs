use super::{
    http::{self, Response},
    shell::Control,
};
use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use std::{thread::sleep, time::Duration};

pub const MODEL: &str = "openai/gpt-6-luna";
pub type Api<'a> = dyn Fn(Option<&Value>) -> Result<Response> + 'a;

pub struct Reply {
    pub message: Value,
    pub tokens: Option<u64>,
    pub printed: bool,
}

fn transient(e: &anyhow::Error) -> bool {
    if let Some(e) = e.downcast_ref::<curl::Error>() {
        return e.is_couldnt_connect()
            || e.is_couldnt_resolve_host()
            || e.is_http2_error()
            || e.is_http2_stream_error()
            || e.is_recv_error()
            || e.is_send_error()
            || e.is_partial_file()
            || e.is_got_nothing();
    }
    e.downcast_ref::<std::io::Error>()
        .is_some_and(|e| e.kind() == std::io::ErrorKind::UnexpectedEof)
        || e.downcast_ref::<serde_json::Error>()
            .is_some_and(|e| e.is_eof())
}

fn ignored_choice(reply: &Response) -> bool {
    if reply.code == 200 {
        let choice = &reply.data["choices"][0];
        return choice["finish_reason"] == "length"
            || choice["message"]["tool_calls"][0]["function"]["name"] != "compact"
                && matches!(
                    choice["finish_reason"].as_str(),
                    None | Some("stop" | "tool_calls")
                );
    }
    let error = &reply.data["error"];
    let msg = error["message"].as_str().unwrap_or("").to_ascii_lowercase();
    matches!(reply.code, 400 | 404 | 422)
        && (error["param"] == "tool_choice"
            || msg.contains("tool_choice")
            || msg.contains("tool choice"))
}

fn input_too_large(error: &Value) -> bool {
    let kind = error["metadata"]["error_type"]
        .as_str()
        .or(error["code"].as_str());
    match kind {
        Some("context_length_exceeded") => return true,
        None | Some("400" | "422") => (),
        _ => return false,
    }
    // Some compatible endpoints only return a message.
    let msg = error["message"].as_str().unwrap_or("").to_ascii_lowercase();
    msg.contains("prompt is too long")
        || msg.contains("input token count") && msg.contains("exceeds the maximum number of tokens")
        || msg.contains("input exceeds the context window")
        || msg.contains("maximum context length") && msg.contains("requested")
}

fn parse(mut r: Response) -> Result<Option<Reply>> {
    if r.code != 200 {
        let error = &r.data["error"];
        if r.code == 413 || matches!(r.code, 400 | 422) && input_too_large(error) {
            return Ok(None);
        }
        bail!("HTTP {}: {}", r.code, error["message"]);
    }
    let choices = r.data["choices"].as_array().context("missing choices")?;
    ensure!(choices.len() == 1, "expected one choice");
    let mut choice = r.data["choices"][0].take();
    ensure!(choice["message"]["role"] == "assistant", "invalid message");
    let message = choice["message"].take();
    if !message["tool_calls"].is_null() {
        let valid = |s: &Value| s.as_str().is_some_and(|s| !s.trim().is_empty());
        let calls = message["tool_calls"]
            .as_array()
            .context("invalid tool calls")?;
        for call in calls {
            let f = &call["function"];
            ensure!(
                (call["type"].is_null() || call["type"] == "function")
                    && valid(&call["id"])
                    && valid(&f["name"])
                    && f["arguments"].is_string(),
                "invalid tool call"
            );
        }
    }
    let text = message["content"].as_str().unwrap_or_default();
    match choice["finish_reason"].as_str() {
        Some("tool_calls") => ensure!(!message["tool_calls"][0].is_null(), "missing tool call"),
        Some("stop") if message["tool_calls"][0]["function"]["name"] == "compact" => (),
        Some("stop") | None => {
            ensure!(message["tool_calls"][0].is_null(), "unfinished tool call");
            ensure!(!text.trim().is_empty(), "empty response");
        }
        Some(reason) => bail!("incomplete reply: {reason}"),
    }
    let tokens = r.data["usage"]["total_tokens"].as_u64().filter(|n| *n > 0);
    Ok(Some(Reply {
        message,
        tokens,
        printed: r.printed,
    }))
}

pub struct Model<'a> {
    pub id: &'a str,
    pub window: Option<u64>,
    api: &'a Api<'a>,
    control: &'a Control,
    body: Value,
}

impl<'a> Model<'a> {
    pub fn new(
        api: &'a Api<'a>,
        control: &'a Control,
        id: &'a str,
        window: Option<u64>,
        stream: bool,
    ) -> Self {
        let mut body =
            json!({"model":id,"parallel_tool_calls":false,"tools":super::agent::tools()});
        if stream {
            body["stream"] = json!(true);
            body["stream_options"] = json!({"include_usage":true});
        }
        if http::base() == http::ROUTER {
            // Bound runaway generations on large-window models.
            if window.is_some_and(|n| n >= 131_072) {
                body["max_tokens"] = json!(16_384);
            }
            if let Some(effort) = super::setting("UNDERKILL_EFFORT") {
                body["reasoning"] = json!({"effort":effort});
            }
            if id.contains("claude") {
                body["cache_control"] = json!({"type":"ephemeral"});
            }
        }
        Self {
            id,
            window,
            api,
            control,
            body,
        }
    }
    pub fn overhead(&self) -> usize {
        self.body.to_string().len().div_ceil(3)
    }

    pub fn force_compact(&mut self) {
        self.body["tool_choice"] = json!({"type":"function","function":{"name":"compact"}});
    }

    pub fn complete(&mut self, history: &mut Vec<Value>, last: bool) -> Result<Option<Reply>> {
        if last {
            self.body["tool_choice"] = json!("none");
        }
        // The extra instruction belongs only to this request, never to the journal.
        let n = history.len();
        if self.body["tool_choice"].is_object() {
            history.push(json!({"role":"user","content":"Call compact now. Write only facts still needed for the task. Omit discarded values entirely, even in explanations. The latest task is preserved separately."}));
        }
        self.body["messages"] = Value::Array(std::mem::take(history));
        // Some providers ignore parallel_tool_calls. Retry once without running the batch.
        let mut result = self.request(n);
        if matches!(&result, Ok(Some(r)) if !last && !r.message["tool_calls"][1].is_null()) {
            self.body["messages"].as_array_mut().unwrap().push(json!({"role":"user","content":"No tools ran. Send exactly one tool call. Combine related shell commands in a single bash call."}));
            result = self.request(n);
        }
        std::mem::swap(history, self.body["messages"].as_array_mut().unwrap());
        history.truncate(n);
        if let Ok(Some(reply)) = &result {
            ensure!(reply.message["tool_calls"][1].is_null(), "multiple calls");
            self.body.as_object_mut().unwrap().remove("tool_choice");
        }
        result
    }

    fn request(&mut self, history_len: usize) -> Result<Option<Reply>> {
        for delay in [1, 2, 4, 0] {
            self.control.check()?;
            let response = (self.api)(Some(&self.body));
            self.control.check()?;
            let mut wait = Duration::from_secs(delay);
            match response {
                Err(e) if delay > 0 && transient(&e) => (),
                Err(e) => return Err(e),
                Ok(r) => {
                    if self.body["tool_choice"].is_object() && ignored_choice(&r) {
                        ensure!(delay > 0 && !r.printed, "provider rejected compact");
                        self.body.as_object_mut().unwrap().remove("tool_choice");
                        self.body["messages"]
                            .as_array_mut()
                            .unwrap()
                            .remove(history_len);
                        continue;
                    }
                    wait = r.retry.unwrap_or(wait);
                    let retry = delay > 0 && !r.printed && wait.as_secs() <= 60;
                    let choice = &r.data["choices"][0];
                    let msg = &choice["message"];
                    let empty = r.code == 200
                        && matches!(choice["finish_reason"].as_str(), None | Some("stop"))
                        && msg["tool_calls"][0].is_null()
                        && msg["content"].as_str().is_none_or(|s| s.trim().is_empty());
                    if !retry || !(empty || matches!(r.code, 408 | 429 | 500 | 502 | 503 | 504)) {
                        return parse(r);
                    }
                }
            }
            while !wait.is_zero() {
                self.control.check()?;
                let tick = wait.min(Duration::from_millis(40));
                sleep(tick);
                wait -= tick;
            }
        }
        unreachable!()
    }
}
