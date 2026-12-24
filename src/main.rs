mod agent;
mod catalog;
mod http;
mod model;
mod session;
mod shell;
mod stream;
mod terminal;

pub use agent::STEPS;
use anyhow::{Context, Result, bail, ensure};
pub use http::{Client, Response, retry_after};
use model::{MODEL, Model};
use serde_json::Value;
use std::{
    cell::LazyCell,
    env,
    io::{self, IsTerminal, Write, stderr, stdin, stdout},
    sync::atomic::Ordering::Relaxed,
    time::UNIX_EPOCH,
};
use terminal::{Mode::*, style};

fn setting(name: &str) -> Option<String> {
    env::var(name).ok().filter(|s| !s.is_empty())
}

fn main() -> Result<()> {
    let tty = stdin().is_terminal() && stderr().is_terminal();
    let result = run(tty, |client, body| client.send(body));
    if let Err(e) = &result
        && let Some(err) = e.downcast_ref::<io::Error>()
        && err.kind() == io::ErrorKind::BrokenPipe
    {
        return Ok(());
    }
    result
}

pub fn run(
    tty: bool,
    transport: impl Fn(&Client, Option<&Value>) -> Result<Response>,
) -> Result<()> {
    let mut args = env::args().skip(1);
    let terminal = stderr().is_terminal() && stdout().is_terminal();
    let mut mode = if terminal { Preview } else { Quiet };
    let mut ask = false;
    let mut name = None;
    let mut words = Vec::new();
    while let Some(flag) = args.next() {
        match flag.as_str() {
            "--" => {
                words.extend(args);
                break;
            }
            "--ask" => ask = true,
            _ if !words.is_empty() || !flag.starts_with('-') => words.push(flag),
            "--help" | "-h" => {
                writeln!(stdout(), "{}", terminal::HELP)?;
                return Ok(());
            }
            "--quiet" => mode = Quiet,
            "--verbose" | "-v" => mode = Full,
            "-s" | "-c" => {
                ensure!(name.is_none(), "choose -s NAME or -c");
                name = Some(if flag == "-c" {
                    session::latest()?
                } else {
                    args.next().context("missing session")?
                });
            }
            _ => bail!("unknown option {flag:?}. Try underkill --help"),
        }
    }
    ensure!(!ask || tty, "--ask requires a terminal on stdin and stderr");
    let task = words.join(" ");
    let interactive = tty && terminal && task.is_empty();
    let control = shell::Control::listen(interactive)?;
    let mut name = name.unwrap_or(UNIX_EPOCH.elapsed()?.as_nanos().to_string());
    if ask {
        mode = Ask;
    }
    let ui = terminal::Ui(mode, &control);
    let client = Client {
        control: &control,
        show: terminal && mode != Quiet,
        pool: LazyCell::new(curl::multi::Multi::new),
    };
    let api = |body: Option<&Value>| transport(&client, body);
    let mut model = setting("UNDERKILL_MODEL").unwrap_or_else(|| MODEL.into());
    let catalog = catalog::Catalog::new(&api, &model)?;
    let mut input = terminal::Input::new(interactive, &catalog)?;
    let mut session = input.open(&name, &model, mode)?;
    let mut execute = |line: &str, input: &mut terminal::Input| -> Result<bool> {
        control.cancelled.store(false, Relaxed);
        let cmd = line.trim();
        match cmd {
            "" => (),
            "/exit" | "/quit" => return Ok(false),
            "/" | "/help" => writeln!(stdout(), "{}", terminal::HELP)?,
            "/status" => {
                let used = session.estimated_tokens();
                let context = match catalog.known(&model) {
                    Some(n) => format!(
                        "~{:.1}%  ({used} / {n} tokens)",
                        100. * used as f64 / n as f64
                    ),
                    None => format!("~{used} tokens"),
                };
                for (key, value) in [("session", &name), ("model", &model), ("context", &context)] {
                    writeln!(stdout(), "{}  {value}", style("1", &format!("{key:7}")))?;
                }
            }
            "/resume" => input.list()?,
            _ if cmd.starts_with("/resume ") => {
                let id = cmd[8..].trim();
                if id != name {
                    ensure!(
                        session::root()?.join(id).join("log.jsonl").is_file(),
                        "unknown session {id}"
                    );
                    session = input
                        .open(id, &model, mode)
                        .map_err(|e| anyhow::anyhow!("cannot resume {id}: {e:#}"))?;
                    id.clone_into(&mut name);
                }
            }
            "/model" => writeln!(stdout(), "{model}")?,
            _ if cmd.starts_with("/model ") => {
                let id = cmd[7..].trim();
                let used = session.estimated_tokens();
                let n = catalog
                    .window(id, true)
                    .context("Unknown model or unavailable context limit")?;
                ensure!((used as u64) < n, "History exceeds limit");
                id.clone_into(&mut model);
                if interactive && mode != Quiet {
                    eprintln!("  {}  {model}", style("36", "↳ model"));
                }
            }
            _ => {
                if task.is_empty() && cmd.starts_with('/') {
                    let word = cmd.split_whitespace().next().unwrap();
                    ensure!(
                        word[1..].contains('/') || std::path::Path::new(word).exists(),
                        "Unknown command {word}. Try /help"
                    );
                }
                let limit = catalog.window(&model, false);
                control.check()?;
                let backend = Model::new(&api, &control, &model, limit, client.show);
                let result = agent::turn(&mut session, backend, line, &ui);
                if result.is_err() {
                    session.interrupt(control.cancelled.load(Relaxed))?;
                }
                if let Some(answer) = result? {
                    terminal::write_answer(&answer)?;
                    writeln!(stdout())?;
                }
            }
        }
        Ok(true)
    };
    if !task.is_empty() {
        return execute(&task, &mut input).map(drop);
    }
    input.run(tty, &ui, execute)
}
