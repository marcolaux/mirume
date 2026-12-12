//! `mirume-cli`: drives a headless session through the command registry.
//!
//! ```text
//! mirume-cli commands                     every command, as JSON lines
//! mirume-cli run <script>                 run a script, one command per line ('-' reads stdin)
//! mirume-cli run -e '<command>' [-e …]    run commands given inline
//!     --keep-going                        do not stop at the first failure
//! ```
//!
//! Each command prints one JSON line: `{"command", "ok", "data" | "error", "ms"}`.
//! The exit status is 0 only if every command succeeded.

use std::io::{BufRead, Write};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Instant;

use mirume_core::{CommandError, Registry, parse_line};
use mirume_fsio::LocalFs;
use mirume_fsio::write::WriteGate;
use mirume_session::{Session, registry};
use serde_json::json;

fn usage() -> ExitCode {
    eprintln!("usage: mirume-cli commands | mirume-cli run [--keep-going] (<script> | -e '<command>' …)");
    ExitCode::from(2)
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        Some("commands") => {
            let reg: Registry<Session> = registry();
            let mut out = std::io::stdout().lock();
            for spec in reg.specs() {
                let _ = writeln!(out, "{}", json!(spec));
            }
            ExitCode::SUCCESS
        }
        Some("run") => run(&args[1..]),
        _ => usage(),
    }
}

fn run(args: &[String]) -> ExitCode {
    let mut keep_going = false;
    let mut inline = Vec::new();
    let mut script = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--keep-going" => keep_going = true,
            "-e" => match it.next() {
                Some(c) => inline.push(c.clone()),
                None => return usage(),
            },
            s if script.is_none() && inline.is_empty() => script = Some(s.to_owned()),
            _ => return usage(),
        }
    }
    let lines: Vec<String> = match script.as_deref() {
        Some("-") => std::io::stdin().lock().lines().map_while(Result::ok).collect(),
        Some(path) => match std::fs::read_to_string(path) {
            Ok(text) => text.lines().map(str::to_owned).collect(),
            Err(e) => {
                eprintln!("mirume-cli: {path}: {e}");
                return ExitCode::from(2);
            }
        },
        None if inline.is_empty() => return usage(),
        None => inline,
    };

    // Headless runs write nothing: the gate allows no folder at all.
    let gate = Arc::new(WriteGate::new());
    let mut session = Session::new(Arc::new(LocalFs), gate);
    let reg = registry();
    let mut failed = false;
    let mut out = std::io::stdout().lock();
    for line in &lines {
        let parsed = match parse_line(line) {
            Ok(None) => continue,
            Ok(Some(p)) => Ok(p),
            Err(e) => Err(e),
        };
        let t0 = Instant::now();
        let (command, result) = match parsed {
            Ok((id, a)) => {
                let r = reg.run(&mut session, &id, &a);
                (id, r)
            }
            Err(e) => (line.clone(), Err::<_, CommandError>(e)),
        };
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let record = match &result {
            Ok(o) => json!({ "command": command, "ok": true, "data": o.data, "ms": ms }),
            Err(e) => json!({ "command": command, "ok": false, "error": e, "message": e.to_string(), "ms": ms }),
        };
        let _ = writeln!(out, "{record}");
        if result.is_err() {
            failed = true;
            if !keep_going {
                break;
            }
        }
    }
    if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS }
}
