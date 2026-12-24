use anyhow::{Result, ensure};
use nix::{
    sys::signal::{Signal, kill},
    unistd::Pid,
};
use signal_hook::{consts::*, iterator::Signals};
use std::os::unix::{fs::FileExt, process::CommandExt};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::{Duration, Instant, UNIX_EPOCH};
use std::{fs::File, path::Path, sync::Mutex, thread::sleep};

#[derive(Default)]
pub struct Control {
    pub cancelled: AtomicBool,
    active: Mutex<Option<Pid>>,
}

fn stop(pid: Pid) {
    let _ = kill(pid, Signal::SIGTERM);
    sleep(Duration::from_millis(300));
    let _ = kill(pid, Signal::SIGKILL);
}

impl Control {
    pub fn listen(interactive: bool) -> Result<Arc<Self>> {
        let control = Arc::new(Self::default());
        let state = control.clone();
        let mut signals = Signals::new([SIGINT, SIGTERM, SIGHUP])?;
        std::thread::spawn(move || {
            for signal in signals.forever() {
                if interactive && signal == SIGINT {
                    state.cancelled.store(true, Relaxed);
                    continue;
                }
                if let Some(pid) = *state.active.lock().unwrap() {
                    stop(pid);
                }
                std::process::exit(130);
            }
        });
        Ok(control)
    }

    pub fn check(&self) -> Result<()> {
        ensure!(!self.cancelled.load(Relaxed), "interrupted");
        Ok(())
    }

    pub fn execute(&self, dir: &Path, text: &str, seconds: u64) -> Result<(String, String)> {
        let stamp = UNIX_EPOCH.elapsed()?.as_nanos();
        let path = dir.join(format!("{stamp}.out"));
        let file = File::create_new(&path)?;
        let mut cmd = Command::new("bash");
        cmd.args(["-c", text]).process_group(0);
        cmd.stdin(Stdio::null()).stderr(file.try_clone()?);
        for key in ["UNDERKILL_API_KEY", "OPENROUTER_API_KEY", "OPENAI_API_KEY"] {
            cmd.env_remove(key);
        }
        let mut active = self.active.lock().unwrap();
        self.check()?;
        let mut child = cmd.stdout(file.try_clone()?).spawn()?;
        let target = Pid::from_raw(-child.id().cast_signed());
        *active = Some(target);
        drop(active);
        let start = Instant::now();
        let mut poll = 1;
        let mut out = String::new();
        while child.try_wait()?.is_none() {
            if self.cancelled.load(Relaxed) {
                out = "[interrupted; check effects]\n".into();
            } else if start.elapsed().as_secs() >= seconds {
                out = format!("[timeout after {seconds}s]\n");
            } else if file.metadata().is_ok_and(|m| m.len() >= 64 << 20) {
                out = "[output limit: 64 MiB]\n".into();
            } else {
                sleep(Duration::from_millis(poll));
                poll = (poll * 2).min(20);
                continue;
            }
            stop(target);
            break;
        }
        *self.active.lock().unwrap() = None;
        let status = child.wait()?;
        if out.is_empty() && !status.success() {
            out = format!("[{status}]\n");
        }
        let size = file.metadata()?.len();
        let read = |offset, n| -> Result<String> {
            let mut buf = vec![0; n];
            let len = file.read_at(&mut buf, offset)?;
            Ok(String::from_utf8_lossy(&buf[..len]).into_owned())
        };
        let output = if size > 16000 {
            let gap = format!("\n[truncated; {size} bytes at {path:?}]\n");
            read(0, 8000)? + &gap + &read(size - 8000, 8000)?
        } else {
            read(0, size as usize)?
        };
        Ok((out, output))
    }
}
