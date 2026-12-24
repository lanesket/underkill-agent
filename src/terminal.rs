use super::{
    agent::Environment,
    catalog::Catalog,
    session::{self, Session},
    shell::Control,
};
use anyhow::{Result, ensure};
use nix::sys::termios::{FlushArg, tcflush};
use rustyline::{
    Context, Editor, Helper,
    completion::{Completer, FilenameCompleter},
    error::ReadlineError,
    highlight::Highlighter,
    hint::{Hint, Hinter},
    history::{DefaultHistory, History},
    validate::Validator,
};
use std::{
    collections::VecDeque,
    io::{IsTerminal, Write, stderr, stdin, stdout},
    num::NonZeroU64,
    path::Path,
    sync::atomic::Ordering::Relaxed,
};

static COLOR: std::sync::LazyLock<bool> = std::sync::LazyLock::new(|| {
    stdout().is_terminal()
        && stderr().is_terminal()
        && std::env::var("TERM").as_deref() != Ok("dumb")
        && rustyline::Config::default().color_mode() != rustyline::ColorMode::Disabled
});

pub fn write_answer(text: &str) -> std::io::Result<()> {
    if stdout().is_terminal() {
        let control = |c: char| c.is_control() && !matches!(c, '\n' | '\t');
        write!(stdout(), "{}", text.replace(control, "�"))
    } else {
        stdout().write_all(text.as_bytes())
    }
}

pub fn style(code: &str, text: &str) -> String {
    if *COLOR {
        format!("\x1b[{code}m{text}\x1b[0m")
    } else {
        text.into()
    }
}

#[derive(PartialEq, Clone, Copy)]
pub enum Mode {
    Quiet,
    Preview,
    Full,
    Ask,
}
use Mode::*;

pub struct Ui<'a>(pub Mode, pub &'a Control);

impl Environment for Ui<'_> {
    fn compact(&self, change: Option<(usize, usize)>) {
        if self.0 == Quiet {
            return;
        }
        let label = style("36", "↳ compact");
        let _ = match change {
            Some((before, after)) => writeln!(stderr(), "  {label}  {before} → {after} bytes"),
            None => writeln!(stderr(), "  {label}  skipped"),
        };
    }

    fn bash(&self, dir: &Path, text: &str, timeout: Option<NonZeroU64>) -> Result<String> {
        ensure!(!text.trim().is_empty(), "empty command");
        let seconds = timeout.map_or(120, NonZeroU64::get);
        let hidden = |c: char| !c.is_ascii_graphic() && c.escape_debug().count() > 1;
        let display = |s: &str| match s.contains(hidden) {
            true => format!("{s:?}"),
            false => s.to_owned(),
        };
        let label = || style("36", "↳ bash");
        if self.0 == Preview {
            eprintln!("  {}  {}", label(), preview(&display(text), 69));
        } else if self.0 != Quiet {
            let lines: Vec<_> = text.split('\n').map(display).collect();
            let shown = writeln!(stderr(), "  {}  {}", label(), lines.join("\n          "));
            if self.0 == Ask {
                shown?;
            }
        }
        if self.0 == Ask {
            if stdin().is_terminal() {
                tcflush(stdin(), FlushArg::TCIFLUSH)?;
            }
            let prompt = format!("  Timeout {seconds}s · Run? [y/N] ");
            let answer = if stdin().is_terminal() && stdout().is_terminal() {
                let styled = style("1;33", &prompt);
                match rustyline::DefaultEditor::new()?.readline(&(prompt, styled)) {
                    Ok(s) => Some(s),
                    Err(ReadlineError::Interrupted) => {
                        self.1.cancelled.store(true, Relaxed);
                        None
                    }
                    Err(_) => None,
                }
            } else {
                write!(stderr(), "{prompt}")?;
                stdin().lines().next().transpose()?
            };
            let answer = answer.unwrap_or_default();
            let yes = answer.trim();
            ensure!(
                yes.eq_ignore_ascii_case("y") || yes.eq_ignore_ascii_case("yes"),
                "Denied. Do not retry."
            );
        }
        let (status, output) = self.1.execute(dir, text, seconds)?;
        if self.0 != Quiet && !status.is_empty() {
            let _ = writeln!(stderr(), "          {}", style("31", status.trim_end()));
        }
        Ok(status + &output)
    }
}

pub const HELP: &str = "underkill [--ask | --quiet | -v] [-s NAME | -c] [TASK]

  --ask        Review each shell command
  --quiet      Show only the final answer
  -v           Show full commands
  -c           Resume the latest session in this directory
  -s NAME      Start or resume a session in this directory

  /model [id]  Show or change the model
  /resume      List sessions · /resume NAME to reopen
  /status      Show session, model and estimated context usage
  /help        Show this guide
  /exit        Leave the session

  /            Show commands as you type
  Tab          Complete or cycle commands, sessions, models and paths
  →            Accept the suggested command
  Alt+Enter    Insert a newline
  Ctrl+C       Clear input or cancel the current task
  Ctrl+D       Exit on an empty line

Commands run automatically unless you pass --ask.";

const COMMANDS: [&str; 6] = ["/help", "/model", "/resume", "/status", "/exit", "/quit"];
struct Commands<'a>(&'a Catalog<'a>);

impl Helper for Commands<'_> {}
impl Validator for Commands<'_> {}
impl Highlighter for Commands<'_> {
    fn highlight_hint<'h>(&self, hint: &'h str) -> std::borrow::Cow<'h, str> {
        format!("\x1b[2m{hint}\x1b[0m").into()
    }
}

struct Suggestion(String, Option<&'static str>);

impl Hint for Suggestion {
    fn display(&self) -> &str {
        &self.0
    }

    fn completion(&self) -> Option<&str> {
        self.1
    }
}

impl Hinter for Commands<'_> {
    type Hint = Suggestion;

    fn hint(&self, line: &str, pos: usize, _: &Context<'_>) -> Option<Suggestion> {
        if pos != line.len() || !line.starts_with('/') {
            return None;
        }
        match line {
            "/" => Some(Suggestion(format!("  {}", COMMANDS.join("  ")), None)),
            "/resume " => Some(Suggestion("session  ·  Tab".into(), None)),
            "/model " => Some(Suggestion("provider/id  ·  Tab".into(), None)),
            _ => {
                let tail = COMMANDS.iter().find_map(|cmd| cmd.strip_prefix(line))?;
                let text = match tail {
                    "" => return None,
                    _ if *COLOR => tail.into(),
                    _ => format!("  → {line}{tail}"),
                };
                Some(Suggestion(text, Some(tail)))
            }
        }
    }
}

impl Completer for Commands<'_> {
    type Candidate = String;

    fn complete(
        &self,
        line: &str,
        pos: usize,
        ctx: &Context<'_>,
    ) -> rustyline::Result<(usize, Vec<Self::Candidate>)> {
        if pos != line.len() {
            return Ok((pos, vec![]));
        }
        if let Some(prefix) = line.strip_prefix("/model ") {
            let prefix = prefix.trim_start();
            return Ok((pos - prefix.len(), self.0.matches(prefix)));
        }
        if let Some(prefix) = line.strip_prefix("/resume ") {
            let names = session::sessions(prefix)
                .unwrap_or_default()
                .into_iter()
                .map(|(name, _)| name)
                .collect();
            return Ok((pos - prefix.len(), names));
        }
        if line.starts_with('/') {
            let matches = COMMANDS.into_iter().filter(|cmd| cmd.starts_with(line));
            let commands: Vec<_> = matches.map(String::from).collect();
            if !commands.is_empty() {
                return Ok((0, commands));
            }
        }
        let (start, paths) = FilenameCompleter::new().complete(line, pos, ctx)?;
        let safe = paths
            .into_iter()
            .map(|p| p.replacement)
            .filter(|p| !p.contains(char::is_control));
        Ok((start, safe.collect()))
    }
}

fn preview(text: &str, width: usize) -> String {
    use unicode_width::UnicodeWidthChar;
    let mut line = String::new();
    let mut left = width;
    for c in text.chars().take(1024) {
        let c = if c.is_control() { ' ' } else { c };
        let w = c.width().unwrap_or(0);
        if w >= left {
            line.push('…');
            break;
        }
        line.push(c);
        left -= w;
    }
    line
}

pub struct Input<'a>(Option<Editor<Commands<'a>, DefaultHistory>>);

impl<'a> Input<'a> {
    pub fn new(interactive: bool, catalog: &'a Catalog<'a>) -> Result<Self> {
        let mut editor = interactive.then(Editor::new).transpose()?;
        if let Some(editor) = &mut editor {
            editor.bind_sequence(rustyline::KeyEvent::alt('\r'), rustyline::Cmd::Newline);
            editor.set_helper(Some(Commands(catalog)));
        }
        Ok(Self(editor))
    }

    pub fn list(&mut self) -> Result<()> {
        let (cols, rows) = self.size();
        let list = session::sessions("")?;
        ensure!(!list.is_empty(), "no sessions in this directory");
        for (name, title) in list.iter().take(rows.saturating_sub(3).max(1)) {
            writeln!(
                stdout(),
                "{}  {}",
                style("36", name),
                preview(title, cols.saturating_sub(name.len() + 3))
            )?;
        }
        writeln!(
            stdout(),
            "  {} sessions  ·  /resume NAME  ·  Tab",
            list.len()
        )?;
        Ok(())
    }

    fn size(&mut self) -> (usize, usize) {
        let (w, h) = self
            .0
            .as_mut()
            .and_then(Editor::dimensions)
            .unwrap_or((80, 24));
        (w as usize, h as usize)
    }

    pub fn open(&mut self, name: &str, model: &str, mode: Mode) -> Result<Session> {
        let mut history = DefaultHistory::new();
        let mut recent = VecDeque::new();
        let (cols, rows) = self.size();
        let count = (rows / 3).clamp(1, 6);
        let show = self.0.is_some() && mode != Quiet;
        let session = Session::open(name, model, |user, text| {
            if user && self.0.is_some() {
                history.add(text)?;
            }
            if show {
                if recent.len() == count {
                    recent.pop_front();
                }
                recent.push_back((user, text[..text.floor_char_boundary(4096)].to_owned()));
            }
            Ok(())
        })?;
        if let Some(editor) = &mut self.0 {
            *editor.history_mut() = history;
        }
        if show {
            let policy = if mode == Ask { "ask" } else { "auto" };
            let title = style("1;36", "underkill");
            let help = style("2", "/help");
            eprintln!("{title}  ·  {model}  ·  {policy}  ·  {help}");
            if !recent.is_empty() {
                eprintln!("{}", style("2", &format!("  resumed {name}")));
                for (user, text) in recent {
                    let (code, who) = if user {
                        ("36", "you")
                    } else {
                        ("1", "underkill")
                    };
                    let line = preview(&text, cols.saturating_sub(who.len() + 5));
                    eprintln!("  {}  {line}", style(code, who));
                }
            }
        }
        Ok(session)
    }

    pub fn run(
        mut self,
        tty: bool,
        ui: &Ui,
        mut execute: impl FnMut(&str, &mut Self) -> Result<bool>,
    ) -> Result<()> {
        let prompt = ("› ", style("1;36", "› "));
        loop {
            ui.1.cancelled.store(false, Relaxed);
            let line = if let Some(editor) = &mut self.0 {
                match editor.readline(&prompt) {
                    Ok(line) if line.trim().is_empty() => continue,
                    Ok(line) => {
                        editor.add_history_entry(&line)?;
                        line
                    }
                    Err(ReadlineError::Interrupted) => continue,
                    Err(ReadlineError::Eof) => break,
                    Err(e) => return Err(e.into()),
                }
            } else {
                let input = stdin().lines().next().transpose()?;
                let Some(line) = input else { break };
                line
            };
            match execute(&line, &mut self) {
                Ok(false) => break,
                Ok(true) => (),
                Err(e) if !tty || e.is::<std::io::Error>() => return Err(e),
                Err(e) => eprintln!("{} {e}", style("1;31", "Error:")),
            }
        }
        Ok(())
    }
}
