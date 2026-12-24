use super::{setting, shell::Control, stream::Stream};
use anyhow::{Context, Result, ensure};
use curl::{
    easy::{Easy2, Handler, List, WriteError},
    multi::Multi,
};
use serde_json::Value;
use std::{
    cell::LazyCell,
    io::{Write, stdout},
    time::{Duration, SystemTime},
};

pub const ROUTER: &str = "https://openrouter.ai/api/v1";

pub fn base() -> String {
    setting("UNDERKILL_URL")
        .as_deref()
        .unwrap_or(ROUTER)
        .trim_end_matches('/')
        .into()
}

pub fn retry_after(value: &str) -> Option<Duration> {
    if let Ok(n) = value.parse() {
        return Some(Duration::from_secs(n));
    }
    let date = httpdate::parse_http_date(value).ok()?;
    Some(date.duration_since(SystemTime::now()).unwrap_or_default())
}

#[derive(Default)]
struct Buffer {
    bytes: Vec<u8>,
    received: usize,
    retry: Option<Duration>,
}

impl Handler for Buffer {
    fn write(&mut self, data: &[u8]) -> Result<usize, WriteError> {
        self.received += data.len();
        if self.received > 32 << 20 {
            return Ok(0);
        }
        self.bytes.extend_from_slice(data);
        Ok(data.len())
    }
    fn header(&mut self, line: &[u8]) -> bool {
        if let Ok(line) = std::str::from_utf8(line)
            && let Some((key, value)) = line.split_once(':')
            && key.eq_ignore_ascii_case("retry-after")
        {
            self.retry = retry_after(value.trim());
        }
        true
    }
}

#[derive(Default)]
pub struct Response {
    pub code: u32,
    pub data: Value,
    pub retry: Option<Duration>,
    pub printed: bool,
}

pub struct Client<'a> {
    pub control: &'a Control,
    pub show: bool,
    pub pool: LazyCell<Multi>,
}

impl Client<'_> {
    pub fn send(&self, body: Option<&Value>) -> Result<Response> {
        let base = base();
        let mut req = Easy2::new(Buffer::default());
        req.connect_timeout(Duration::from_secs(15))?;
        let mut headers = List::new();
        if let Some(m) = body {
            req.url(&format!("{base}/chat/completions"))?;
            req.post_fields_copy(&serde_json::to_vec(m)?)?;
            headers.append("Content-Type: application/json")?;
            req.low_speed_limit(1)?;
            req.low_speed_time(Duration::from_secs(240))?;
            req.timeout(Duration::from_secs(900))?;
        } else {
            req.url(&format!("{base}/models"))?;
            req.timeout(Duration::from_secs(5))?;
            req.accept_encoding("")?;
        }
        let router_key = || setting("OPENROUTER_API_KEY").filter(|_| base == ROUTER);
        if let Some(k) = setting("UNDERKILL_API_KEY").or_else(router_key) {
            ensure!(!k.contains(char::is_control), "invalid API key");
            headers.append(&format!("Authorization: Bearer {k}"))?;
        }
        req.http_headers(headers)?;
        let mut handle = self.pool.add2(req)?;
        let mut stream = Stream::default();
        let mut printed = false;
        let mut waiting = self.show && body.is_some();
        let show = self.show && body.is_some_and(|b| !b["tool_choice"].is_object());
        if waiting {
            eprint!("  …");
        }
        let result = (|| loop {
            self.control.check()?;
            let done = self.pool.perform()? == 0;
            let mut code = handle.response_code()?;
            let sse = code == 200
                && handle
                    .content_type()?
                    .is_some_and(|s| s.starts_with("text/event-stream"));
            let buf = handle.get_mut();
            if sse {
                let part = stream.feed(&mut buf.bytes, done)?;
                if show && !part.is_empty() {
                    if waiting {
                        eprint!("\r   \r");
                        waiting = false;
                    }
                    super::terminal::write_answer(part)?;
                    stdout().flush()?;
                    printed = true;
                }
            }
            if done || stream.error.is_some() {
                let data = if let Some(frame) = stream.error {
                    frame
                } else {
                    let mut status = None;
                    self.pool.messages(|m| status = m.result_for2(&handle));
                    status.context("missing transfer status")??;
                    let buf = handle.get_ref();
                    if sse {
                        stream.finish()?
                    } else if code == 200 {
                        serde_json::from_slice(&buf.bytes)?
                    } else {
                        serde_json::from_slice(&buf.bytes).unwrap_or_default()
                    }
                };
                if code == 200 && !data["error"].is_null() {
                    ensure!(!printed, "{}", data["error"]);
                    let status = &data["error"]["code"];
                    code = match status.as_str() {
                        Some("server_error") => 500,
                        Some(s) => s.parse().unwrap_or(400),
                        None => status.as_u64().unwrap_or(400) as u32,
                    };
                }
                break Ok(Response {
                    data,
                    code,
                    retry: handle.get_ref().retry,
                    printed,
                });
            }
            self.pool.wait(&mut [], Duration::from_millis(40))?;
        })();
        if waiting {
            eprint!("\r   \r");
        }
        if printed {
            writeln!(stdout())?;
            result.map_err(|e: anyhow::Error| anyhow::anyhow!("stream interrupted: {e}"))
        } else {
            result
        }
    }
}
