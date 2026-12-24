//! Run the real CLI with a scripted transport, without network access.
#[allow(dead_code)]
#[path = "../src/main.rs"]
mod cli;

use anyhow::Result;
use cli::{Response, STEPS};
use serde_json::{Value, json};
use std::{env, fs, path::Path, process::Command};

fn response(code: u32, data: Value) -> Result<Response> {
    Ok(Response {
        code,
        data,
        retry: Some(std::time::Duration::ZERO),
        printed: false,
    })
}

fn main() -> Result<()> {
    if env::var_os("UNDERKILL_TEST_CHILD").is_some() {
        return cli::run(true, |_, body| {
            if let Some(body) = body {
                let h = body["messages"].as_array().unwrap();
                let task = h[1]["content"][0]["text"].as_str().unwrap_or_default();
                if task == "forced parallel" && h.len() > 2 {
                    if body.get("tool_choice").is_none() {
                        assert_eq!(h.len(), 5);
                        assert!(
                            h[4]["content"]
                                .as_str()
                                .unwrap()
                                .starts_with("No tools ran")
                        );
                        return response(
                            200,
                            json!({"choices":[{"message":{"role":"assistant","content":"done"}}]}),
                        );
                    }
                    if h.len() == 6 {
                        return response(400, json!({"error":{"param":"tool_choice"}}));
                    }
                    return response(
                        200,
                        json!({"choices":[{"finish_reason":"tool_calls","message":{
                        "role":"assistant","tool_calls":[{"id":"a","function":{"name":"compact","arguments":"{}"}},
                        {"id":"b","function":{"name":"bash","arguments":"{}"}}]}}]}),
                    );
                }
                if matches!(task, "unsupported" | "ignored" | "wrong tool") && h.len() == 5 {
                    assert_eq!(body["tool_choice"]["function"]["name"], "compact");
                    fs::File::create_new("attempt")?;
                    fs::write("rejected", body.to_string())?;
                    if task == "ignored" {
                        return response(
                            200,
                            json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"not the final answer"}}]}),
                        );
                    }
                    if task == "wrong tool" {
                        return response(
                            200,
                            json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{"id":"bad","function":{"name":"bash","arguments":r#"{"command":"touch unexpected"}"#}}]}}]}),
                        );
                    }
                    return response(
                        400,
                        json!({"error":{"param":"tool_choice","message":"unsupported"}}),
                    );
                }
                if task == "parallel" {
                    assert_eq!(body["reasoning"]["effort"], "high");
                    assert_eq!(body["max_tokens"], 16384);
                }
                if matches!(task, "parallel" | "persistent parallel") {
                    assert!(h.len() <= 3);
                    if h.len() == 3 {
                        assert!(
                            h[2]["content"]
                                .as_str()
                                .unwrap()
                                .starts_with("No tools ran")
                        );
                        if task == "parallel" {
                            return response(
                                200,
                                json!({"choices":[{"finish_reason":"stop",
                                "message":{"role":"assistant","content":"recovered"}}]}),
                            );
                        }
                    }
                    let calls: Vec<_> = ["one", "two"]
                        .map(|id| {
                            json!({"id":id,"function":{
                        "name":"bash","arguments":r#"{"command":"touch unexpected"}"#}})
                        })
                        .into();
                    return response(
                        200,
                        json!({"choices":[{"finish_reason":"tool_calls",
                        "message":{"role":"assistant","tool_calls":calls}}]}),
                    );
                }
                if matches!(task, "interrupted reply" | "truncated reply") {
                    let reason = if task == "truncated reply" {
                        "length"
                    } else {
                        "error"
                    };
                    return response(
                        200,
                        json!({"choices":[{"finish_reason":reason,"message":{"content":"partial",
                        "role":"assistant","tool_calls":[{"id":"bad","function":{"name":"bash",
                        "arguments":r#"{"command":"touch unexpected"}"#}}]}}]}),
                    );
                }
                if task == "steps" || task == "overrun" {
                    if h.len() == 2 * STEPS + 2 {
                        assert!(body.get("tool_choice").is_none());
                        return response(
                            200,
                            json!({"choices":[{"message":{"role":"assistant","content":"reset"}}]}),
                        );
                    }
                    let step = h.len() / 2;
                    assert!(step <= STEPS);
                    if step == STEPS {
                        assert_eq!(body["tool_choice"], "none");
                        assert_eq!(h.last().unwrap()["role"], "tool");
                        if task == "steps" {
                            return response(
                                200,
                                json!({"choices":[{"message":{"role":"assistant","content":"final"}}]}),
                            );
                        }
                    } else {
                        assert!(body.get("tool_choice").is_none());
                    }
                    return response(
                        200,
                        json!({"choices":[{"finish_reason":"tool_calls","message":{"role":"assistant","tool_calls":[{
                            "id":format!("call-{step}"),"function":{"name":"bash","arguments":if step<STEPS {"{}"}else{r#"{"command":"touch overrun"}"#}}
                        }]}}]}),
                    );
                }
                if (task == "retry" && h.len() == 4) || (task == "outage" && h.len() == 2) {
                    let count = fs::read_to_string("attempts").unwrap_or_default();
                    fs::write("attempts", format!("{count}x"))?;
                    match (task, count.len()) {
                        ("retry", 0) => {
                            return response(200, serde_json::from_str(r#"{"choices":"#)?);
                        }
                        ("retry", 1) => return response(429, json!({})),
                        ("retry", 2) => return Err(curl::Error::new(92).into()), // CURLE_HTTP2_STREAM
                        ("outage", _) => return response(503, json!({})),
                        _ => (),
                    }
                }
                if task == "permanent" {
                    fs::File::create_new("once")?;
                    return response(401, json!({}));
                }
                if task == "overflow"
                    && h.len() == 4
                    && h[3]["content"].as_str().unwrap().len() > 1024
                {
                    return response(413, json!({}));
                }
                if task == "full" {
                    return response(400, json!({"error":{"code":"context_length_exceeded"}}));
                }
                return response(200, post(body)?);
            }
            fs::File::create_new("catalog")?;
            response(
                200,
                json!({"data":[
                    {"id":"test/claude","context_length":100000},
                    {"id":"test/small","context_length":50000},
                    {"id":"test/tiny","context_length":30},
                    {"id":"test/zero","context_length":0}
                ]}),
            )
        });
    }
    retry_shell_and_resume();
    interactive_session_remembers_and_exits();
    termination_stops_foreground_group();
    rejects_parent_paths_before_opening_a_session();
    rejects_linked_journals();
    interactive_prompt_releases_stdin_for_approval();
    quiet_output();
    ask_overrides_quiet();
    tool_display();
    interrupted_v1();
    rejects_invalid_calls();
    compact_and_resume();
    switch_models();
    missing_window();
    retry_does_not_repeat_shell();
    errors_and_recovery();
    project_binding();
    limit();
    for (task, answer) in [
        ("forced parallel", "done"),
        ("unsupported", "done"),
        ("ignored", "done"),
        ("wrong tool", "done"),
        ("too long", "done"),
        ("forced", "done"),
        ("repeat", "done"),
        ("overflow", "done"),
        ("no shrink", "done"),
        ("bad timeout", "done"),
        ("exit failure", "done"),
        ("timeout success", "done"),
        ("timeout", "done"),
        ("legacy", "rejected"),
        ("blank", "rejected"),
    ] {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let out = run_ok(root, &["-s", "main", task]);
        assert_eq!(out.stdout, format!("{answer}\n").as_bytes(), "{task}");
        assert!(!root.join("unexpected").exists());
        assert!(!root.join("main/sub").exists());
        let log = fs::read_to_string(root.join("main/log.jsonl"))?;
        assert_eq!(
            log.contains(r#""start":"#),
            matches!(task, "overflow" | "forced"),
            "{task}"
        );
        assert!(!log.contains("Call compact now"));
        if task == "forced" {
            let (prior, checkpoint) = log.split_once(r#"{"start":"#).unwrap();
            assert!(prior.contains("printf %3000s x"));
            assert!(!checkpoint.contains("printf %3000s x"));
            assert!(checkpoint.contains("Saved x."));
        }
        if task == "overflow" {
            assert_eq!(fs::read(root.join("count")).unwrap(), b"once\n");
        }
    }
    retry_headers()?;
    terminal_commands();
    incomplete_reply();
    parallel_calls();
    step_reset();
    println!("CLI scenarios passed");
    Ok(())
}

fn post(body: &Value) -> Result<Value> {
    let params = &body["tools"][0]["function"]["parameters"];
    assert_eq!(params["additionalProperties"], false);
    assert!(params["properties"].get("agent").is_none());
    let history = body["messages"].as_array().unwrap();
    let text = |i: usize| history[i]["content"].as_str().unwrap();
    let user = |i: usize| &history[i]["content"][0]["text"];
    let task = user(1)
        .as_str()
        .or_else(|| history[1]["content"].as_str())
        .unwrap();
    assert_eq!(body["tools"][1]["function"]["name"], "compact");
    assert!(!history[0]["content"].as_str().unwrap().contains("[context"));
    let history = if body["tool_choice"].is_object() {
        assert!(
            history.last().unwrap()["content"]
                .as_str()
                .unwrap()
                .starts_with("Call compact")
        );
        &history[..history.len() - 1]
    } else {
        history.as_slice()
    };
    let meter = history.last().unwrap()["content"].to_string();
    let latest = history.iter().rev().find(|m| m["role"] == "user").unwrap();
    assert!(
        latest["content"][1]["text"]
            .as_str()
            .unwrap()
            .starts_with(&format!("[model {}]", body["model"].as_str().unwrap()))
    );
    assert!(!text(0).contains("[model openai/"));
    if task == "offline" {
        assert!(meter.contains("tokens used]"));
    } else {
        assert!(meter.contains("% used]"));
    }
    let call = |args: Value| {
        json!({"role":"assistant","content":"private progress","tool_calls":[{
            "id":"a","function":{"name":"bash","arguments":args.to_string()}
        }]})
    };
    let say = |text: &str| json!({"role":"assistant","content":text});
    let compact = |summary: &str| {
        let mut reply = call(json!({"summary":summary}));
        reply["tool_calls"][0]["function"]["name"] = json!("compact");
        reply
    };
    let reply = match task {
        "forced parallel" | "forced" | "ignored" | "wrong tool" | "unsupported" | "too long"
            if history.len() == 2 =>
        {
            assert!(body.get("tool_choice").is_none());
            call(json!({"command":"printf %3000s x"}))
        }
        "unsupported" | "ignored" | "wrong tool" => {
            let mut first: Value = serde_json::from_slice(&fs::read("rejected")?)?;
            first.as_object_mut().unwrap().remove("tool_choice");
            first["messages"].as_array_mut().unwrap().pop();
            assert_eq!(body, &first);
            say("done")
        }
        "forced" | "too long"
            if history.len() == 4 && history[2]["tool_calls"][0]["function"]["name"] == "bash" =>
        {
            assert_eq!(
                body["tool_choice"],
                json!({"type":"function","function":{"name":"compact"}})
            );
            assert!(text(3).starts_with("[context ~80.0%"));
            if task == "forced" {
                compact("Saved x.")
            } else {
                compact(&"x".repeat(4000))
            }
        }
        "forced" | "too long" => {
            assert!(body.get("tool_choice").is_none());
            if task == "forced" {
                assert_eq!(history.len(), 4);
                assert!(
                    history[2]["tool_calls"][0]["function"]["arguments"]
                        .as_str()
                        .unwrap()
                        .contains("Saved x.")
                );
            } else {
                assert!(text(5).contains("shrink history"));
                assert!(!history[4].to_string().contains(&"x".repeat(4000)));
            }
            say("done")
        }
        "retry" if history.len() == 2 => call(json!({"command":"echo once >> count"})),
        "retry" => {
            assert!(!meter.contains(".out") && !meter.contains("exit status"));
            say("ok")
        }
        "outage" => {
            assert!(text(2).contains("Turn interrupted"));
            assert_eq!(user(3), "next");
            say("recovered")
        }
        "bad timeout" if history.len() == 2 => {
            call(json!({"command":"touch unexpected","timeout_s":0}))
        }
        "bad timeout" => say("done"),
        "repeat" if history.len() < 6 => call(json!({"command":"printf same"})),
        "repeat" => {
            assert!(!text(3).contains("Repeated result") && text(5).contains("Repeated result"));
            say("done")
        }
        "overflow" if history.len() == 2 => {
            call(json!({"command":"echo once >> count; printf 'HEAD%3000sTAIL' x"}))
        }
        "overflow" => {
            assert_eq!(history.len(), 4);
            assert!(
                text(3).contains("HEAD")
                    && text(3).contains("shortened")
                    && text(3).ends_with("TAIL")
            );
            say("done")
        }
        "no shrink" if history.len() == 2 => compact("abc"),
        "no shrink" => {
            assert!(meter.contains("shrink history"));
            say("done")
        }
        "exit failure" if history.len() == 2 => call(json!({"command":"exit 7"})),
        "exit failure" => {
            assert!(meter.contains("exit status: 7"));
            say("done")
        }
        "timeout success" if history.len() == 2 => {
            call(json!({"command":"trap 'exit 0' TERM; while :; do sleep 0.1; done","timeout_s":1}))
        }
        "timeout success" => {
            assert!(meter.contains("timeout after 1s") && !meter.contains("exit status: 0"));
            say("done")
        }
        "offline" => say("ok"),
        "switch" => {
            match history.len() {
                2 => {
                    assert_eq!(body["model"], "test/claude");
                    assert_eq!(body["cache_control"]["type"], "ephemeral");
                }
                4 => {
                    assert_eq!(body["model"], "test/small");
                    assert!(body.get("cache_control").is_none());
                    assert!(meter.contains("~50.0%"), "{meter}");
                    assert_eq!(history[2]["content"], "done");
                    assert_eq!(user(3), "next");
                }
                6 => {
                    assert_eq!(body["model"], "test/claude");
                    assert_eq!(body["cache_control"]["type"], "ephemeral");
                    assert!(meter.contains("~25.0%"), "{meter}");
                }
                _ => panic!(),
            }
            say("done")
        }
        "past" if history.len() == 2 => say("earlier reply"),
        "past" if history.len() == 4 => {
            fs::write("initial", body.to_string())?;
            call(json!({"command":"cat notes"}))
        }
        "past" => {
            let previous: Value = serde_json::from_slice(&fs::read("initial")?)?;
            assert!(history.starts_with(previous["messages"].as_array().unwrap()));
            assert_eq!(body["tools"], previous["tools"]);
            let result = text(5);
            assert!(body.get("tool_choice").is_none());
            assert!(result.starts_with("[context ~79."));
            assert!(result.contains("KITE-42") && result.contains("MOSS-17"));
            compact("Keep KITE-42 for the release.")
        }
        "Report the release code." => {
            let original: Value = serde_json::from_slice(&fs::read("initial")?)?;
            assert_eq!(history[0], original["messages"][0]);
            assert_eq!(history[1], original["messages"][3]);
            assert_eq!(
                history[2]["tool_calls"][0]["id"],
                history[3]["tool_call_id"]
            );
            let request = body.to_string();
            assert!(request.contains("KITE-42"));
            assert!(!request.contains("MOSS-17") && !request.contains("earlier reply"));
            assert!(!request.contains("private progress"));
            let meter = text(3);
            let percent: f64 = meter
                .split('~')
                .nth(1)
                .unwrap()
                .split('%')
                .next()
                .unwrap()
                .parse()
                .unwrap();
            assert!(percent > 0.0 && percent < 10.0);
            match history.len() {
                4 => {
                    assert!(request.len() < fs::read("notes")?.len());
                    say("compacted")
                }
                6 => {
                    assert_eq!(user(5), "after restart");
                    say("resumed")
                }
                _ => panic!(),
            }
        }
        "blank" if history.len() == 2 => compact("   "),
        "blank" => {
            assert!(text(3).contains("summary"));
            say("rejected")
        }

        "resume" => {
            assert_eq!(history[3]["tool_call_id"], "old");
            assert!(text(3).contains("Interrupted"));
            assert!(text(4).contains("Turn interrupted"));
            assert_eq!(user(5), "continue");
            say("recovered")
        }
        "invalid" | "bad type" | "bad args" | "sparse" => {
            let mut reply = call(json!({"command":"touch unexpected"}));
            let first = &mut reply["tool_calls"][0];
            match task {
                "bad type" => first["type"] = json!("custom"),
                "bad args" => {
                    first["function"]["arguments"] = json!({"command":"touch unexpected"})
                }
                "sparse" => reply["tool_calls"] = json!([first, null, first]),
                _ => first["id"] = json!(""),
            }
            reply
        }
        "timeout" => match history.len() {
            2 => call(json!({"command":"exec sleep 30","timeout_s":1})),
            4 => {
                assert!(text(3).contains("timeout after 1s"));
                call(json!({"command":"printf START; head -c 19995 /dev/zero; printf END"}))
            }
            6 => {
                let output = text(5);
                assert!(
                    output.contains("START")
                        && output.contains("20003 bytes")
                        && output.ends_with("END")
                );
                assert!(
                    output.len() < 17000 && output.contains("truncated") && output.contains(".out")
                );
                say("done")
            }
            _ => panic!(),
        },
        "task" => {
            assert!(text(0).contains("house rule"));
            assert_eq!(body["cache_control"]["type"], "ephemeral");
            if !Path::new("request").exists() {
                fs::write("request", body.to_string())?;
                return Ok(json!({"error":"busy"}));
            }
            let previous: Value = serde_json::from_slice(&fs::read("request")?)?;
            assert_eq!(body["tools"], previous["tools"]);
            assert!(history.starts_with(previous["messages"].as_array().unwrap()));
            fs::write("request", body.to_string())?;
            if history.len() == 2 {
                call(
                    json!({"command":r#"env | grep -E "^(UNDERKILL_API_KEY|OPENROUTER_API_KEY|OPENAI_API_KEY)=" | wc -l > exposed; echo checked"#}),
                )
            } else {
                assert!(text(3).contains("checked"));
                say("answer")
            }
        }
        "legacy" if history.len() == 2 => call(json!({"agent":"sub","command":"touch unexpected"})),
        "legacy" => {
            assert!(text(3).contains("unknown argument"));
            say("rejected")
        }
        "first task" if history.len() == 2 => say("first answer"),
        "first task" => {
            assert_eq!(history[2]["content"], "first answer");
            assert_eq!(user(3), "second task");
            say("second answer")
        }
        "default" => {
            assert_eq!(body["model"], "openai/gpt-6-luna");
            if history.len() == 2 {
                call(json!({"command":"echo noise >&2; touch silent"}))
            } else {
                say("done")
            }
        }
        "preview" if history.len() == 2 => {
            call(json!({"command":format!("true # \x1b[31m\n# {} END", "й".repeat(90))}))
        }
        "preview" => say("done"),
        "deny" if history.len() == 2 => call(json!({"command":"touch must-not-exist"})),
        "deny" => say("blocked"),
        "slow" => call(json!({"command":"echo $$ > pid; exec sleep 15"})),
        "hello" if history.len() == 2 => call(json!({"command":"touch approved"})),
        "hello" => say("ok"),
        _ => panic!("unexpected task: {task}"),
    };
    let reason = if reply["tool_calls"].is_array() {
        "tool_calls"
    } else {
        "stop"
    };
    let mut res = json!({"choices":[{"finish_reason":reason,"message":reply}]});
    if matches!(
        task,
        "forced parallel" | "forced" | "too long" | "unsupported" | "ignored" | "wrong tool"
    ) && history.len() == 2
    {
        res["usage"] = json!({"total_tokens":79000});
    }
    if task == "forced" && body["tool_choice"].is_object() {
        res["choices"][0]["finish_reason"] = json!("stop");
    }
    if task == "past" {
        res["usage"] = json!({"total_tokens":75000});
    }
    if task == "switch" {
        res["usage"] = json!({"total_tokens":25000});
    }
    Ok(res)
}

fn command(dir: &Path) -> Command {
    let mut cmd = Command::new(env::current_exe().unwrap());
    cmd.current_dir(dir)
        .env_remove("UNDERKILL_URL")
        .env("UNDERKILL_TEST_CHILD", "1")
        .env("UNDERKILL_HOME", dir)
        .env("UNDERKILL_MODEL", "test/claude")
        .env("UNDERKILL_WINDOW", "100000")
        .env("UNDERKILL_API_KEY", "fake");
    cmd
}

fn run_ok(dir: &Path, args: &[&str]) -> std::process::Output {
    let out = command(dir).args(args).output().unwrap();
    assert!(out.status.success(), "{args:?}: {out:?}");
    out
}

fn retry_shell_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::write(root.join("AGENTS.md"), "house rule").unwrap();
    let mut cmd = command(root);
    cmd.args(["-s", "main", "task"]);
    let output = cmd.output().unwrap();
    assert!(output.status.success(), "{output:?}");
    assert_eq!(output.stdout, b"answer\n");
    assert!(output.stderr.is_empty(), "{:?}", output.stderr);
    assert_eq!(
        fs::read_to_string(root.join("exposed")).unwrap().trim(),
        "0"
    );
    assert!(cmd.output().unwrap().status.success());
    let request = fs::read_to_string(root.join("request")).unwrap();
    assert!(request.contains("answer"));
}

fn interact(cmd: &mut Command, lines: &str) -> std::process::Output {
    use std::{
        io::Write,
        process::Stdio,
        thread::sleep,
        time::{Duration, Instant},
    };
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut input = child.stdin.take().unwrap();
    input.write_all(lines.as_bytes()).unwrap();
    drop(input);
    let start = Instant::now();
    while child.try_wait().unwrap().is_none() {
        if start.elapsed() > Duration::from_secs(5) {
            child.kill().unwrap();
            child.wait().unwrap();
            panic!("input blocked");
        }
        sleep(Duration::from_millis(20));
    }
    let out = child.wait_with_output().unwrap();
    assert!(out.status.success(), "{out:?}");
    out
}

fn interactive_session_remembers_and_exits() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = command(dir.path());
    cmd.args(["-s", "chat"]);
    let out = interact(&mut cmd, "first task\n\nsecond task\n/exit\nignored\n");
    assert_eq!(out.stdout, b"first answer\nsecond answer\n");
    let log = fs::read_to_string(dir.path().join("chat/log.jsonl")).unwrap();
    assert!(!log.contains("ignored"));
}

fn termination_stops_foreground_group() {
    use nix::{
        sys::signal::{Signal, kill},
        unistd::Pid,
    };
    use std::{
        thread::sleep,
        time::{Duration, Instant},
    };
    let dir = tempfile::tempdir().unwrap();
    let mut child = command(dir.path()).arg("slow").spawn().unwrap();
    let start = Instant::now();
    let path = dir.path().join("pid");
    while fs::read_to_string(&path)
        .unwrap_or_default()
        .trim()
        .is_empty()
    {
        assert!(start.elapsed() < Duration::from_secs(5));
        sleep(Duration::from_millis(20));
    }
    let pid = Pid::from_raw(fs::read_to_string(path).unwrap().trim().parse().unwrap());
    kill(Pid::from_raw(child.id().cast_signed()), Signal::SIGTERM).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(130));
    assert!(kill(pid, None).is_err());
}

fn rejects_parent_paths_before_opening_a_session() {
    let dir = tempfile::tempdir().unwrap();
    let output = Command::new(env!("CARGO_BIN_EXE_underkill"))
        .env("UNDERKILL_HOME", dir.path())
        .args(["-s", "../outside", "do it"])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert_eq!(dir.path().read_dir().unwrap().count(), 0);
}

fn interactive_prompt_releases_stdin_for_approval() {
    let dir = tempfile::tempdir().unwrap();
    let out = interact(command(dir.path()).arg("--ask"), "hello\n Yes \n/exit\n");
    assert_eq!(out.stdout, b"ok\n");
    assert!(dir.path().join("approved").exists());
}

fn rejects_linked_journals() {
    use std::os::unix::fs::symlink;
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    run_ok(root, &["-s", "original", "/exit"]);
    let log = root.join("original/log.jsonl");
    let before = fs::read(&log).unwrap();
    symlink("original", root.join("alias")).unwrap();
    let reject = |name| {
        let out = command(root).args(["-s", name, "/exit"]).output().unwrap();
        assert!(!out.status.success(), "{name}");
    };
    reject("alias");
    fs::create_dir(root.join("soft")).unwrap();
    symlink(&log, root.join("soft/log.jsonl")).unwrap();
    reject("soft");
    fs::create_dir(root.join("hard")).unwrap();
    fs::hard_link(&log, root.join("hard/log.jsonl")).unwrap();
    reject("hard");
    reject("original");
    assert_eq!(fs::read(log).unwrap(), before);
}

fn quiet_output() {
    for flags in [None, Some("--quiet")] {
        let dir = tempfile::tempdir().unwrap();
        let out = command(dir.path())
            .env_remove("UNDERKILL_MODEL")
            .args(flags)
            .arg("default")
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"done\n");
        assert!(out.stderr.is_empty());
        assert!(dir.path().join("silent").exists());
    }
}

fn tool_display() {
    let dir = tempfile::tempdir().unwrap();
    for flag in ["-v", "--ask"] {
        let out = interact(command(dir.path()).args([flag, "preview"]), "n\n");
        assert!(out.status.success());
        assert_eq!(out.stdout, b"done\n");
        let log = String::from_utf8(out.stderr).unwrap();
        assert_eq!(log.matches("↳ bash").count(), 1);
        assert!(!log.contains('\x1b'));
        assert!(log.contains("END") && log.contains("\n          # "));
        assert!(!log.contains('…'));
        assert_eq!(log.contains("Run?"), flag == "--ask");
    }
}

fn ask_overrides_quiet() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = command(dir.path());
    cmd.args(["--quiet", "deny", "--ask"]);
    let out = interact(&mut cmd, "n\n");
    let log = String::from_utf8_lossy(&out.stderr);
    assert_eq!(log.matches("Run?").count(), 1, "{log}");
    assert!(!dir.path().join("must-not-exist").exists());
}

fn interrupted_v1() {
    let dir = tempfile::tempdir().unwrap();
    let session = dir.path().join("old");
    fs::create_dir(&session).unwrap();
    let log = session.join("log.jsonl");
    fs::write(&log, r#"{"start":[{"role":"system","content":"v1"}]}
{"message":{"role":"user","content":"resume"}}
{"message":{"role":"assistant","tool_calls":[{"id":"old","function":{"name":"bash","arguments":"{\"command\":\"touch unexpected\"}"}}]}}
{"partial"#).unwrap();
    let out = run_ok(dir.path(), &["-s", "old", "continue"]);
    assert_eq!(out.stdout, b"recovered\n");
    assert!(!dir.path().join("unexpected").exists());
    assert!(!fs::read_to_string(log).unwrap().contains("partial"));
}

fn rejects_invalid_calls() {
    let dir = tempfile::tempdir().unwrap();
    for task in ["invalid", "bad type", "bad args", "sparse"] {
        let out = command(dir.path()).arg(task).output().unwrap();
        assert!(!out.status.success());
    }
    assert!(!dir.path().join("unexpected").exists());
    fs::write(dir.path().join("other"), "private").unwrap();
    std::os::unix::fs::symlink("other", dir.path().join("AGENTS.md")).unwrap();
    let out = command(dir.path()).arg("default").output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("AGENTS.md"));
}

fn compact_and_resume() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    // Two markers in a long tool result. The scripted summary keeps only one.
    let notes = format!("Release KITE-42\n{}\nDraft MOSS-17\n", "x".repeat(12_000));
    fs::write(root.join("notes"), notes).unwrap();
    for (task, answer) in [
        ("past", "earlier reply"),
        ("Report the release code.", "compacted"),
        ("after restart", "resumed"),
    ] {
        let out = run_ok(root, &["-v", "-s", "chat", task]);
        if answer == "compacted" {
            let log = String::from_utf8(out.stderr).unwrap();
            assert!(log.starts_with("  ↳ bash  cat notes\n  ↳ compact  "));
            assert!(log.ends_with(" bytes\n") && !log.contains("KITE-42"));
        } else {
            assert!(out.stderr.is_empty());
        }
        assert_eq!(String::from_utf8(out.stdout).unwrap().trim(), answer);
    }
    let log = fs::read_to_string(root.join("chat/log.jsonl")).unwrap();
    assert!(log.contains("KITE-42") && log.contains("MOSS-17"));
    let checkpoints = log.lines().filter(|l| l.starts_with(r#"{"start":"#));
    assert_eq!(checkpoints.count(), 1);
}

fn switch_models() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = command(dir.path());
    cmd.env_remove("UNDERKILL_WINDOW").args(["-s", "chat"]);
    let out = interact(
        &mut cmd,
        "/model
switch
/model test/small
/model test/tiny
/model test/zero
/model missing
/model
next
/model test/claude
last
/exit
",
    );
    assert_eq!(out.stdout, b"test/claude\ndone\ntest/small\ndone\ndone\n");
    let errors = String::from_utf8(out.stderr).unwrap();
    assert!(errors.contains("exceeds"), "{errors}");
    assert_eq!(errors.matches("Unknown").count(), 2);
    let log = fs::read_to_string(dir.path().join("chat/log.jsonl")).unwrap();
    assert!(!log.contains("/model"));
    assert!(dir.path().join("catalog").exists());
}

fn missing_window() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("catalog"), "offline").unwrap();
    let out = command(dir.path())
        .env_remove("UNDERKILL_WINDOW")
        .arg("offline")
        .output()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    assert_eq!(out.stdout, b"ok\n");
}

fn retry_does_not_repeat_shell() {
    let dir = tempfile::tempdir().unwrap();
    let out = run_ok(dir.path(), &["retry"]);
    assert_eq!(fs::read(dir.path().join("count")).unwrap(), b"once\n");
    assert_eq!(fs::read(dir.path().join("attempts")).unwrap(), b"xxxx");
    assert!(out.stderr.is_empty());
}

fn errors_and_recovery() {
    let dir = tempfile::tempdir().unwrap();
    for (task, reason) in [("permanent", "401"), ("full", "request too large")] {
        let out = command(dir.path()).arg(task).output().unwrap();
        assert!(!out.status.success());
        assert!(
            String::from_utf8_lossy(&out.stderr).contains(reason),
            "{out:?}"
        );
    }
    let out = interact(&mut command(dir.path()), "outage\nnext\n/exit\n");
    assert_eq!(fs::read(dir.path().join("attempts")).unwrap(), b"xxxx");
    assert_eq!(out.stdout, b"recovered\n");
}

fn project_binding() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let other = root.join("other");
    fs::create_dir(&other).unwrap();
    let mut cmd = command(root);
    cmd.args(["-s", "chat", "first task"]);
    assert!(cmd.output().unwrap().status.success());
    let path = root.join("chat/log.jsonl");
    let before = fs::read(&path).unwrap();
    let out = cmd.current_dir(other).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("session belongs"));
    assert_eq!(before, fs::read(path).unwrap());
    assert!(
        !command(root)
            .current_dir(root.join("other"))
            .arg("-c")
            .output()
            .unwrap()
            .status
            .success()
    );
    run_ok(root, &["-s", "unused", "/exit"]);
    assert_eq!(
        run_ok(root, &["-c", "second task"]).stdout,
        b"second answer\n"
    );
}

fn limit() {
    for task in ["steps", "overrun"] {
        let dir = tempfile::tempdir().unwrap();
        let out = command(dir.path()).arg(task).output().unwrap();
        assert_eq!(out.status.success(), task == "steps", "{out:?}");
        if task == "steps" {
            assert_eq!(out.stdout, b"final\n");
        } else {
            assert!(String::from_utf8_lossy(&out.stderr).contains("turn limit"));
        }
        assert!(!dir.path().join("overrun").exists());
    }
}

fn retry_headers() -> Result<()> {
    use std::time::{Duration, SystemTime};
    let future = httpdate::fmt_http_date(SystemTime::now() + Duration::from_secs(30));
    for (header, expected) in [("7", Some(7)), ("bad", None), (&future, Some(29))] {
        let wait = cli::retry_after(header).map(|d| d.as_secs());
        if header == future {
            assert!(matches!(wait, Some(27..=30)));
        } else {
            assert_eq!(wait, expected);
        }
    }
    Ok(())
}

fn terminal_commands() {
    let dir = tempfile::tempdir().unwrap();
    let mut cmd = command(dir.path());
    cmd.args(["-s", "tour"]);
    let out = interact(&mut cmd, "/\n/mo\n/statsu\n/status\n/exit\n");
    assert_eq!(
        String::from_utf8_lossy(&out.stderr)
            .matches("Unknown command")
            .count(),
        2
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("/model") && text.contains("tour") && text.contains("100000 tokens"));
    cmd.env_remove("UNDERKILL_WINDOW");
    let out = interact(&mut cmd, "/status\n/status\n/exit\n");
    assert!(!dir.path().join("catalog").exists());
    assert_eq!(
        String::from_utf8_lossy(&out.stdout)
            .matches("tokens")
            .count(),
        2
    );
    let out = interact(&mut cmd, "/model test/small\n/status\n/exit\n");
    assert!(String::from_utf8_lossy(&out.stdout).contains("50000 tokens"));
    // The test transport rejects a second catalog request.
    let cached = interact(&mut cmd, "/status\n/model test/small\n/status\n/exit\n");
    let status = String::from_utf8_lossy(&cached.stdout);
    assert!(status.contains("100000 tokens") && status.contains("50000 tokens"));
    let log = fs::read_to_string(dir.path().join("tour/log.jsonl")).unwrap();
    assert!(!log.contains("/help") && !log.contains("/status"));
    let denied = Command::new(env!("CARGO_BIN_EXE_underkill"))
        .arg("--ask")
        .arg("task")
        .current_dir(dir.path())
        .env_clear()
        .output()
        .unwrap();
    assert!(!denied.status.success());
    assert!(String::from_utf8_lossy(&denied.stderr).contains("requires a terminal"));
}

fn incomplete_reply() {
    let dir = tempfile::tempdir().unwrap();
    for task in ["interrupted reply", "truncated reply"] {
        let out = command(dir.path()).arg(task).output().unwrap();
        assert!(!out.status.success());
        assert!(String::from_utf8_lossy(&out.stderr).contains("incomplete reply"));
        assert!(!dir.path().join("unexpected").exists());
    }
}

fn step_reset() {
    let dir = tempfile::tempdir().unwrap();
    let out = interact(&mut command(dir.path()), "steps\nnext\n/exit\n");
    assert_eq!(out.stdout, b"final\nreset\n");
}

fn parallel_calls() {
    let dir = tempfile::tempdir().unwrap();
    let out = command(dir.path())
        .env("UNDERKILL_WINDOW", "200000")
        .env("UNDERKILL_EFFORT", "high")
        .arg("parallel")
        .output()
        .unwrap();
    assert!(out.status.success());
    assert_eq!(out.stdout, b"recovered\n");
    let out = command(dir.path())
        .arg("persistent parallel")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("multiple calls"));
    assert!(!dir.path().join("unexpected").exists());
}
