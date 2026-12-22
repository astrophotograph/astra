//! Long-running Astra daemon: axum HTTP service over the desktop backend
//! stack (SQLite + HoardFS). Foundation for the hosted astra.gallery service.
//!
//! # Usage
//!
//!   cargo run --release --bin astra_daemon
//!   cargo run --release --bin astra_daemon -- --data-dir /path/to/data --bind 0.0.0.0:27872
//!
//! Options:
//!   --data-dir <path>       App data dir (default: app_data_dir for
//!                           com.erewhon.astra; env: ASTRA_DATA_DIR)
//!   --bind <addr:port>      Bind address (default: 127.0.0.1:27872;
//!                           env: ASTRA_BIND)
//!   --mint-token <user> <name>
//!                           Mint a personal access token for <user> labeled
//!                           <name>, print it once, and exit (no server).
//!   --set-subdomain <username> <label>
//!                           Serve <username>'s galleries at <label>.<base>
//!                           instead of <username>.<base>, and exit (no
//!                           server). Operator-only; there is no web API.
//!   --clear-subdomain <username>
//!                           Remove the custom label again, and exit.
//!   -h, --help              Show this help
//!
//! Shuts down gracefully on SIGINT (Ctrl-C) or SIGTERM, checkpointing the
//! SQLite WAL on the way out.

use astra_lib::daemon::host::{set_label_standalone, LabelReport};
use astra_lib::daemon::{
    mint_token_standalone, shutdown_signal, Daemon, DaemonConfig, DEFAULT_BIND,
};

/// `--set-subdomain` / `--clear-subdomain`: `(username, Some(label))` sets,
/// `(username, None)` clears.
type LabelChange = (String, Option<String>);

fn print_label_report(report: &LabelReport) {
    let user = &report.username;
    match (&report.label, &report.address) {
        (Some(label), Some(address)) => {
            let kind = if report.custom {
                "custom label"
            } else {
                "their username"
            };
            println!("{user}'s galleries: {address} ({kind} '{label}')");
        }
        (Some(label), None) => println!(
            "{user}'s gallery label: '{label}' (ASTRA_PUBLIC_URL is not set here, so the full address is unknown)"
        ),
        (None, _) => println!(
            "{user} has no gallery address: no custom label, and the username cannot be a hostname"
        ),
    }
    if report.label.is_some() {
        if report.enabled {
            println!("The subdomain is switched on: this takes effect immediately.");
        } else {
            println!(
                "The subdomain is NOT switched on yet: {user} enables it in the web app (Gallery address)."
            );
        }
    }
    println!("database: {}", report.database.display());
}

fn print_help() {
    println!(
        "astra_daemon — Astra HTTP service over the desktop backend stack\n\n\
         USAGE:\n\
         \x20 astra_daemon [--data-dir <path>] [--bind <addr:port>]\n\n\
         OPTIONS:\n\
         \x20 --data-dir <path>    App data dir (default: app_data_dir for com.erewhon.astra; env: ASTRA_DATA_DIR)\n\
         \x20 --bind <addr:port>   Bind address (default: {DEFAULT_BIND}; env: ASTRA_BIND)\n\
         \x20 --mint-token <user> <name>\n\
         \x20                      Mint a personal access token and exit (printed once, never stored)\n\
         \x20 --set-subdomain <username> <label>\n\
         \x20                      Serve <username>'s galleries at <label>.<base host> and exit\n\
         \x20 --clear-subdomain <username>\n\
         \x20                      Back to <username>.<base host> and exit\n\
         \x20 -h, --help           Show this help\n\n\
         ENVIRONMENT:\n\
         \x20 ASTRA_OIDC_ISSUER    OIDC issuer (e.g. https://auth.bcc.sh); with\n\
         \x20 ASTRA_OIDC_CLIENT_ID the Zitadel app client id, enables JWT sessions.\n\
         \x20                      Unset: only personal access tokens authenticate.\n\
         \x20 ASTRA_TETRA3_DB      tetra3 solver database (.bin) for server-side plate\n\
         \x20                      solving (default: {{data_dir}}/tetra3/tetra3_unified_05_5deg.bin\n\
         \x20                      when present; unset otherwise → solving disabled)\n\n\
         Endpoints:\n\
         \x20 GET /healthz         Version plus DB and HoardFS status (public)\n\
         \x20 GET /api/me          Identity of the authenticated caller (bearer token)"
    );
}

fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let args: Vec<String> = std::env::args().collect();
    let mut data_dir: Option<std::path::PathBuf> = None;
    let mut bind: Option<String> = None;
    let mut mint: Option<(String, String)> = None;
    let mut label_change: Option<LabelChange> = None;

    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--mint-token" => {
                let (user, name) = match (args.get(i + 1), args.get(i + 2)) {
                    (Some(u), Some(n)) => (u.clone(), n.clone()),
                    _ => {
                        eprintln!("--mint-token requires <user_id> <name>");
                        std::process::exit(2);
                    }
                };
                mint = Some((user, name));
                i += 2;
            }
            "--set-subdomain" => {
                match (args.get(i + 1), args.get(i + 2)) {
                    (Some(u), Some(l)) => label_change = Some((u.clone(), Some(l.clone()))),
                    _ => {
                        eprintln!("--set-subdomain requires <username> <label>");
                        std::process::exit(2);
                    }
                }
                i += 2;
            }
            "--clear-subdomain" => {
                i += 1;
                match args.get(i) {
                    Some(u) => label_change = Some((u.clone(), None)),
                    None => {
                        eprintln!("--clear-subdomain requires <username>");
                        std::process::exit(2);
                    }
                }
            }
            "--data-dir" => {
                i += 1;
                match args.get(i) {
                    Some(p) => data_dir = Some(std::path::PathBuf::from(p)),
                    None => {
                        eprintln!("--data-dir requires a path");
                        std::process::exit(2);
                    }
                }
            }
            "--bind" => {
                i += 1;
                match args.get(i) {
                    Some(b) => bind = Some(b.clone()),
                    None => {
                        eprintln!("--bind requires an address (e.g. 127.0.0.1:27872)");
                        std::process::exit(2);
                    }
                }
            }
            "-h" | "--help" => {
                print_help();
                return;
            }
            other => {
                eprintln!("unknown argument: {other}");
                print_help();
                std::process::exit(2);
            }
        }
        i += 1;
    }

    if let Some((user_id, name)) = mint {
        match mint_token_standalone(data_dir, &user_id, &name) {
            Ok(minted) => {
                println!(
                    "Token minted for {} (name: {})",
                    minted.user_id, minted.name
                );
                println!("\n  {}\n", minted.token);
                println!("Store it now — it cannot be shown again.");
                return;
            }
            Err(e) => {
                eprintln!("mint-token failed: {e}");
                std::process::exit(1);
            }
        }
    }

    if let Some((username, label)) = label_change {
        match set_label_standalone(data_dir, &username, label.as_deref()) {
            Ok(report) => {
                print_label_report(&report);
                return;
            }
            Err(e) => {
                eprintln!("subdomain label not changed: {e}");
                std::process::exit(1);
            }
        }
    }

    let config = match DaemonConfig::resolve(data_dir, bind) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("{e}");
            std::process::exit(2);
        }
    };

    let rt = match tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
    {
        Ok(rt) => rt,
        Err(e) => {
            eprintln!("tokio runtime: {e}");
            std::process::exit(1);
        }
    };

    let result = rt.block_on(async {
        let daemon = Daemon::bind(&config).await?;
        println!(
            "astra_daemon {} listening on http://{}",
            env!("CARGO_PKG_VERSION"),
            daemon.local_addr()?
        );
        println!("  data dir: {}", config.data_dir.display());
        daemon.serve(shutdown_signal()).await
    });

    if let Err(e) = result {
        eprintln!("astra_daemon failed: {e}");
        std::process::exit(1);
    }
}
