//! glass-drive-client: the by-hand face of the param-inject/1
//! drive client ([`glass_face::drive_client`]).
//!
//! Usage:
//!   glass-drive-client [--host H] [--port P] --plugin NAME
//!       [--mode set|add] [--weight W] [--skip-auth]
//!       <ParamId>=<value>...
//!
//! Connects to a drive endpoint (default 127.0.0.1:8001),
//! claims the host-minted token for the named plugin,
//! authenticates, and injects the given parameter values.
//! Every response frame is printed as one JSON line on stdout.
//! `--skip-auth` is a diagnostic: it injects without claiming
//! or presenting a token, so the endpoint's `not_authenticated`
//! refusal can be exercised by hand.
//!
//! Exit codes: 0 success, 1 a refusal or transport failure
//! (the server's `errorID` is named on stderr), 2 usage.

use std::process::ExitCode;

use serde_json::Value;

use glass_face::drive_client::{DriveClient, DriveError};

const USAGE: &str = "\
usage: glass-drive-client [--host H] [--port P] --plugin NAME \
[--mode set|add] [--weight W] [--skip-auth] <ParamId>=<value>...";

struct Args {
    host: String,
    port: u16,
    plugin: Option<String>,
    mode: String,
    weight: Option<f64>,
    skip_auth: bool,
    values: Vec<(String, f64)>,
}

fn parse_args(argv: &[String]) -> Result<Args, String> {
    let mut args = Args {
        host: "127.0.0.1".to_string(),
        port: 8001,
        plugin: None,
        mode: "set".to_string(),
        weight: None,
        skip_auth: false,
        values: Vec::new(),
    };
    let mut i = 0;
    while i < argv.len() {
        let arg = &argv[i];
        let take_value = |i: &mut usize| -> Result<String, String> {
            *i += 1;
            argv.get(*i)
                .cloned()
                .ok_or_else(|| format!("{arg} needs a value"))
        };
        match arg.as_str() {
            "--host" => args.host = take_value(&mut i)?,
            "--port" => {
                args.port = take_value(&mut i)?
                    .parse()
                    .map_err(|_| "--port needs a port number".to_string())?;
            }
            "--plugin" => args.plugin = Some(take_value(&mut i)?),
            "--mode" => {
                args.mode = take_value(&mut i)?;
                if args.mode != "set" && args.mode != "add" {
                    return Err("--mode must be set or add".to_string());
                }
            }
            "--weight" => {
                args.weight = Some(
                    take_value(&mut i)?
                        .parse()
                        .map_err(|_| "--weight needs a number".to_string())?,
                );
            }
            "--skip-auth" => args.skip_auth = true,
            _ if arg.contains('=') => {
                let (id, raw) = arg.split_once('=').expect("contains '='");
                let value: f64 = raw
                    .parse()
                    .map_err(|_| format!("'{arg}' needs a numeric value"))?;
                if id.is_empty() {
                    return Err(format!("'{arg}' needs a parameter id before '='"));
                }
                args.values.push((id.to_string(), value));
            }
            _ => return Err(format!("unknown argument '{arg}'")),
        }
        i += 1;
    }
    if args.plugin.is_none() && !args.skip_auth {
        return Err("--plugin is required (or --skip-auth)".to_string());
    }
    if args.values.is_empty() {
        return Err("at least one <ParamId>=<value> is required".to_string());
    }
    Ok(args)
}

fn print_frame(frame: &Value) {
    println!("{frame}");
}

fn run(args: &Args) -> Result<(), DriveError> {
    let mut client = DriveClient::connect(&args.host, args.port)?;
    if !args.skip_auth {
        let plugin = args.plugin.as_deref().expect("checked in parse_args");
        let token = client.claim_token(plugin, &mut print_frame)?;
        client.authenticate(&token, &mut print_frame)?;
    }
    client.inject(&args.values, &args.mode, args.weight, &mut print_frame)?;
    Ok(())
}

fn main() -> ExitCode {
    let argv: Vec<String> = std::env::args().skip(1).collect();
    let args = match parse_args(&argv) {
        Ok(args) => args,
        Err(why) => {
            eprintln!("usage error: {why}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("glass-drive-client: {error}");
            ExitCode::from(1)
        }
    }
}
