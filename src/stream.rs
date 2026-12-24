use anyhow::{Context, Result, ensure};
use serde_json::{Value, json};
use std::io;

#[derive(Default)]
struct Call {
    id: String,
    name: String,
    args: String,
    extra: Value,
}

#[derive(Default)]
pub struct Stream {
    text: String,
    details: Vec<Value>,
    reasoning: String,
    calls: Vec<Call>,
    finish: Value,
    usage: Value,
    done: bool,
    pub error: Option<Value>,
}

impl Stream {
    // Network chunks may split a JSON line or even a UTF-8 character.
    pub fn feed(&mut self, buf: &mut Vec<u8>, eof: bool) -> Result<&str> {
        let start = self.text.len();
        let end = if eof {
            buf.len()
        } else {
            buf.iter().rposition(|&b| b == b'\n').map_or(0, |i| i + 1)
        };
        for line in std::str::from_utf8(&buf[..end])?.lines() {
            let Some(data) = line.strip_prefix("data:") else {
                continue;
            };
            ensure!(!self.done, "data after [DONE]");
            if data.trim() == "[DONE]" {
                self.done = true;
                continue;
            }
            let mut frame: Value = serde_json::from_str(data)?;
            if !frame["error"].is_null() {
                self.error = Some(frame);
                return Ok("");
            }
            let usage = frame["usage"].is_object();
            if usage {
                self.usage = frame["usage"].take();
            }
            let Some(choices) = frame["choices"].as_array() else {
                continue;
            };
            let Some(choice) = choices.first() else {
                continue;
            };
            ensure!(
                choices.len() == 1 && (choice["index"].is_null() || choice["index"] == 0),
                "multiple choices"
            );
            let delta = &choice["delta"];
            ensure!(
                delta["role"].is_null() || delta["role"] == "assistant",
                "invalid message role"
            );
            // OpenRouter may repeat the finish reason in its usage frame.
            if !self.finish.is_null() {
                ensure!(
                    usage
                        && choice["finish_reason"] == self.finish
                        && delta["content"].as_str().unwrap_or_default().is_empty()
                        && delta["tool_calls"].is_null(),
                    "choice after finish"
                );
                continue;
            }
            self.text += delta["content"].as_str().unwrap_or_default();
            self.reasoning += delta["reasoning_content"].as_str().unwrap_or_default();
            if let Some(parts) = delta["reasoning_details"].as_array() {
                self.details.extend_from_slice(parts);
            }
            let calls = &delta["tool_calls"];
            ensure!(calls.is_null() || calls.is_array(), "invalid tool calls");
            for (i, c) in calls.as_array().into_iter().flatten().enumerate() {
                let f = &c["function"];
                ensure!(
                    c.is_object()
                        && (c["type"].is_null() || c["type"] == "function")
                        && (f.is_null() || f.is_object())
                        && [&c["id"], &f["name"], &f["arguments"]]
                            .iter()
                            .all(|v| v.is_null() || v.is_string()),
                    "invalid tool call"
                );
                let index = match c.get("index") {
                    Some(n) => n.as_u64().context("invalid tool index")? as usize,
                    None => i,
                };
                if index == self.calls.len() {
                    self.calls.push(Call::default());
                }
                let call = self.calls.get_mut(index).context("invalid tool index")?;
                if let Some(id) = c["id"].as_str().filter(|s| !s.is_empty()) {
                    ensure!(call.id.is_empty() || call.id == id, "conflicting tool ids");
                    id.clone_into(&mut call.id);
                }
                if !c["extra_content"].is_null() {
                    call.extra = c["extra_content"].clone();
                }
                call.name += f["name"].as_str().unwrap_or_default();
                call.args += f["arguments"].as_str().unwrap_or_default();
            }
            self.finish = choice["finish_reason"].clone();
        }
        buf.drain(..end);
        Ok(&self.text[start..])
    }

    pub fn finish(self) -> Result<Value> {
        if !self.done && self.finish.is_null() {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "interrupted stream").into());
        }
        ensure!(!self.finish.is_null(), "interrupted stream");
        let mut msg = json!({"role":"assistant","content":self.text});
        if !self.reasoning.is_empty() {
            msg["reasoning_content"] = self.reasoning.into();
        }
        if !self.details.is_empty() {
            msg["reasoning_details"] = Value::Array(self.details);
        }
        if !self.calls.is_empty() {
            msg["tool_calls"] = self
                .calls
                .into_iter()
                .map(|c| {
                    let function = json!({"name":c.name,"arguments":c.args});
                    let mut call = json!({"id":c.id,"type":"function","function":function});
                    if !c.extra.is_null() {
                        call["extra_content"] = c.extra;
                    }
                    call
                })
                .collect();
        }
        let choice = json!({"message":msg,"finish_reason":self.finish});
        Ok(json!({"usage":self.usage,"choices":[choice]}))
    }
}
