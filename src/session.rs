use super::{
    agent::{PROMPT, tool},
    model::{Model, Reply},
};
use anyhow::{Context, Result, ensure};
use serde_json::{Value, from_str, json};
use std::{
    env, fs,
    fs::File,
    io::{self, BufRead, BufReader, Seek, SeekFrom, Write},
    os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt},
    path::{Path, PathBuf},
};

pub struct Session {
    log: File,
    pub dir: PathBuf,
    pub history: Vec<Value>,
    pub used: usize,
}

pub fn bytes(history: &[Value]) -> usize {
    history.iter().map(|m| m.to_string().len() + 1).sum()
}

pub fn root() -> Result<PathBuf> {
    super::setting("UNDERKILL_HOME")
        .or_else(|| super::setting("HOME").map(|h| h + "/.underkill/sessions"))
        .map(PathBuf::from)
        .context("set HOME or UNDERKILL_HOME")
}

fn regular(path: impl AsRef<Path>, append: bool) -> io::Result<File> {
    let file = File::options()
        .read(true)
        .create(append)
        .append(append)
        .mode(0o600)
        .custom_flags(nix::libc::O_NOFOLLOW | nix::libc::O_NONBLOCK)
        .open(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || append && meta.nlink() != 1 {
        return Err(io::Error::other("expected a regular file"));
    }
    Ok(file)
}

fn text(m: &Value) -> Option<&str> {
    let content = &m["content"];
    content.as_str().or_else(|| content[0]["text"].as_str())
}

pub fn sessions(prefix: &str) -> Result<Vec<(String, String)>> {
    let cwd = env::current_dir()?.canonicalize()?;
    let entries = root()?.read_dir().context("no saved sessions")?;
    let mut list: Vec<_> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            if !name.starts_with(prefix)
                || name.contains(char::is_control)
                || !entry.file_type().ok()?.is_dir()
            {
                return None;
            }
            let log = regular(entry.path().join("log.jsonl"), false).ok()?;
            let modified = log.metadata().ok()?.modified().ok()?;
            let mut lines = BufReader::new(log).lines();
            let header: Value = from_str(&lines.next()?.ok()?).ok()?;
            if header["cwd"] != cwd.to_str()? {
                return None;
            }
            // New sessions start with the directory and system prompt.
            let task: Value = from_str(&lines.nth(1)?.ok()?).ok()?;
            if task["role"] != "user" {
                return None;
            }
            let title = text(&task)?;
            Some((
                modified,
                (name, title[..title.floor_char_boundary(512)].to_owned()),
            ))
        })
        .collect();
    list.sort_unstable_by_key(|a| std::cmp::Reverse(a.0));
    Ok(list.into_iter().map(|(_, item)| item).collect())
}

pub fn latest() -> Result<String> {
    sessions("")?
        .into_iter()
        .next()
        .map(|(name, _)| name)
        .context("no session in this directory")
}

// A checkpoint can replace the prefix only if the tail also covers input recall.
// Older formats and incomplete records fall back to normal replay.
fn checkpoint(file: &File) -> Result<Option<u64>> {
    const BLOCK: usize = 1 << 20;
    let len = file.metadata()?.len();
    if len <= 2 * BLOCK as u64 {
        return Ok(None);
    }
    let mut tail = vec![0; BLOCK];
    file.read_exact_at(&mut tail, len - BLOCK as u64)?;
    let mut offset = len;
    let mut prompts = 0;
    for line in tail.split_inclusive(|&b| b == b'\n').rev() {
        offset -= line.len() as u64;
        if line.ends_with(b"\"role\":\"user\"}\n") {
            prompts += 1;
        }
        if prompts >= 100 && line.starts_with(b"{\"start\":[") && offset > len - BLOCK as u64 {
            return Ok(Some(offset));
        }
    }
    Ok(None)
}

impl Session {
    // Keep instructions, tasks and call/result pairs. Only elide large tool output.
    fn reduced(&self) -> Option<Vec<Value>> {
        let mut history = self.history.clone();
        let mut changed = false;
        for m in &mut history {
            if m["role"] == "tool"
                && let Some(s) = m["content"].as_str().filter(|s| s.len() > 1024)
            {
                let head = &s[..s.floor_char_boundary(384)];
                let tail = &s[s.ceil_char_boundary(s.len() - 384)..];
                m["content"] = json!(format!(
                    "{head}\n[request too large: output shortened. Check effects before repeating.]\n{tail}"
                ));
                changed = true;
            }
        }
        changed.then_some(history)
    }

    pub fn complete(&mut self, model: &mut Model, last: bool) -> Result<Reply> {
        let mut reply = model.complete(&mut self.history, last)?;
        if reply.is_none() {
            if let Some(mut shorter) = self.reduced() {
                reply = model.complete(&mut shorter, last)?;
                if reply.is_some() {
                    self.used = bytes(&shorter).div_ceil(3) + model.overhead();
                    self.push(json!({"start":shorter}))?;
                }
            }
            if reply.is_none() && self.history.last().is_some_and(|m| m["role"] == "user") {
                self.push(json!({"rejected":true}))?;
            }
        }
        let reply = reply.context("request too large. Shorten the task or start a new session")?;
        self.used = reply.tokens.map(|n| n as usize).unwrap_or_else(|| {
            self.used
                .saturating_add(reply.message.to_string().len().div_ceil(3))
        });
        Ok(reply)
    }

    pub fn interrupt(&mut self, cancelled: bool) -> Result<()> {
        let last = self.history.last().unwrap();
        let pending = &last["tool_calls"][0];
        if !pending.is_null() {
            self.push(tool(pending, "Interrupted. Check effects."))?;
        } else if !matches!(last["role"].as_str(), Some("user" | "tool")) {
            return Ok(());
        }
        self.used = 0;
        let reason = if cancelled {
            "Task cancelled by user"
        } else {
            "Turn interrupted"
        };
        let note = format!(
            "[{reason}. Do not resume unless asked. Check effects before repeating commands.]"
        );
        self.push(json!({"role":"assistant","content":note}))
    }

    pub fn estimated_tokens(&self) -> usize {
        match self.used {
            0 => bytes(&self.history).div_ceil(3),
            n => n,
        }
    }

    pub fn open(
        name: &str,
        model: &str,
        mut visit: impl FnMut(bool, &str) -> Result<()>,
    ) -> Result<Self> {
        let invalid = matches!(name, "" | "." | "..") || name.starts_with('-');
        ensure!(
            !invalid && !name.contains('/') && !name.contains(char::is_control),
            "bad session"
        );
        let dir = root()?.join(name);
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir)?;
        ensure!(
            dir.symlink_metadata()?.is_dir(),
            "invalid session directory"
        );
        let log = regular(dir.join("log.jsonl"), true).context("cannot open session log")?;
        log.try_lock()?;
        let mut reader = BufReader::new(log.try_clone()?);
        let cwd = env::current_dir()?.canonicalize()?;
        let here = cwd.to_str().context("non-UTF8 directory")?;
        let mut session = Self {
            dir,
            log,
            history: Vec::new(),
            used: 0,
        };
        let mut bound = false;
        let mut line = Vec::new();
        let mut end = 0;
        loop {
            line.clear();
            reader.read_until(b'\n', &mut line)?;
            if line.last() != Some(&b'\n') {
                if !line.is_empty() {
                    ensure!(end > 0, "incomplete session header");
                    session.log.set_len(end)?;
                }
                break;
            }
            end += line.len() as u64;
            let event: Value = serde_json::from_slice(&line)?;
            let message = event.get("message").unwrap_or(&event);
            let user = message["role"] == "user";
            if (user || message["role"] == "assistant" && message["tool_calls"][0].is_null())
                && let Some(content) = text(message)
            {
                visit(user, content)?;
            }
            if let Some(project) = event.get("cwd") {
                ensure!(project == here, "session belongs to {project}");
                if end == line.len() as u64
                    && let Some(offset) = checkpoint(reader.get_ref())?
                {
                    end = reader.seek(SeekFrom::Start(offset))?;
                }
                bound = true;
                continue;
            }
            let count = event["tokens"].as_u64().filter(|_| event["model"] == model);
            session.used = count.unwrap_or(0) as usize;
            session.apply(event);
        }
        if !bound {
            let record = json!({"cwd":here});
            session.log.write_all(format!("{record}\n").as_bytes())?;
        }
        let system = match regular("AGENTS.md", false) {
            Ok(file) => {
                let rules = io::read_to_string(file)?;
                format!(
                    "{PROMPT}\n\nProject guidance (AGENTS.md), subject to the above and the user's request:\n{rules}"
                )
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => PROMPT.to_owned(),
            Err(e) => return Err(e).context("cannot open AGENTS.md as a regular file"),
        };
        let system = json!({"role":"system","content":system});
        if let Some(first) = session.history.first_mut() {
            ensure!(first["role"] == "system", "missing session instructions");
            if *first != system {
                *first = system;
                session.used = 0;
            }
        } else {
            session.push(system)?;
        }
        session.interrupt(false)?;
        Ok(session)
    }

    fn apply(&mut self, mut event: Value) {
        let history = &mut self.history;
        if event["rejected"] == true {
            history.pop();
            self.used = 0;
            return;
        }
        match event.get_mut("start") {
            Some(Value::Array(start)) => *history = std::mem::take(start),
            _ => {
                let mut message = event.get_mut("message").map(Value::take).unwrap_or(event);
                // Only rejected summaries arrive here. Keep the original in the journal.
                if message["tool_calls"][0]["function"]["name"] == "compact" {
                    let mut call = message["tool_calls"][0].take();
                    call["function"]["arguments"] = json!(r#"{"summary":""}"#);
                    message = json!({"role":"assistant","tool_calls":[call]});
                }
                history.push(message);
            }
        }
    }

    pub fn push(&mut self, event: Value) -> Result<()> {
        self.log.write_all(format!("{event}\n").as_bytes())?;
        self.apply(event);
        Ok(())
    }
}
