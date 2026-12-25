//! `astra-cli` — push stacked images into an Astra server from wherever
//! they land (a laptop next to the mount, an SMB share off an ASI Air, a
//! Seestar's MyWorks folder), one file at a time or by watching a folder.
//!
//! Authentication is a personal access token minted in the web app
//! (Settings → Account → Personal access tokens) or with
//! `astra_daemon --mint-token`. `astra-cli login` stores it (0600) under
//! the user's config dir; `ASTRA_SERVER` / `ASTRA_TOKEN` override it.
//!
//! Uploads are idempotent at both ends: a local ledger remembers which
//! (path, size, mtime) has gone where, and the server reuses an existing
//! image when it already holds the same bytes.

mod attach;
mod client;
mod config;
mod ledger;
mod select;
mod upload;
mod watch;

use std::path::PathBuf;

use anyhow::{bail, Context, Result};
use clap::{Args, Parser, Subcommand};

#[derive(Parser)]
#[command(name = "astra-cli", version, about, long_about = None)]
struct Cli {
    /// Server base URL (overrides the saved login).
    #[arg(long, global = true, env = "ASTRA_SERVER")]
    server: Option<String>,

    /// Personal access token (overrides the saved login).
    #[arg(long, global = true, env = "ASTRA_TOKEN", hide_env_values = true)]
    token: Option<String>,

    /// Config file (default: $XDG_CONFIG_HOME/astra-cli/config.toml).
    #[arg(long, global = true, env = "ASTRA_CLI_CONFIG")]
    config: Option<PathBuf>,

    /// Send files larger than this in parts of this many MiB (0 = never).
    /// Keep it under 100: Cloudflare refuses bigger request bodies.
    #[arg(long, global = true, env = "ASTRA_CHUNK_MB", default_value_t = client::DEFAULT_CHUNK_MB, value_name = "MIB")]
    chunk_mb: u64,

    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Save a server + token after checking they work.
    Login {
        /// Server base URL, e.g. https://astra.gallery
        #[arg(long)]
        server: String,
        /// Token (prompted for when omitted; `-` reads stdin).
        #[arg(long, hide_env_values = true)]
        token: Option<String>,
    },
    /// Forget the saved login.
    Logout,
    /// Show who the saved (or given) credentials authenticate as.
    Whoami,
    /// List your collections.
    Collections,
    /// Upload files, or the stacked images found under directories. A
    /// JPG/PNG/TIFF next to a same-name FITS is attached to that image as
    /// its processed rendition rather than uploaded separately (--no-pair
    /// turns this off).
    Upload {
        /// Files or directories.
        #[arg(required = true)]
        paths: Vec<PathBuf>,
        #[command(flatten)]
        opts: UploadOpts,
        /// Descend into subdirectories.
        #[arg(short, long)]
        recursive: bool,
    },
    /// Attach a processed JPEG/PNG/TIFF to an image already uploaded: it
    /// becomes that image's preview, the original FITS stays as is.
    Attach {
        /// The processed image file.
        file: PathBuf,
        /// Which image: a server image id, or the path of the original
        /// file it was processed from. Omitted, the original with the same
        /// name next to FILE (M42.jpg → M42.fit) is used.
        #[arg(long, value_name = "ID|ORIGINAL")]
        to: Option<String>,
        /// Software that produced it (recorded with the image).
        #[arg(long)]
        tool: Option<String>,
    },
    /// File images that are in no observing session into the Observation
    /// Log, by the night each was taken. For images uploaded before
    /// uploads filed themselves; hidden images and images without an
    /// observation date are left alone. Safe to repeat.
    BackfillLog {
        /// Only images added to the library on or after this date.
        #[arg(long, value_name = "YYYY-MM-DD")]
        since: Option<String>,
        /// Show what would be filed without changing anything.
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Make the colour composites the library lacks: filter stacks of one
    /// target and night (H, O, S; or the R, G, B planes of a colour
    /// camera) that were loaded before composites were made as images
    /// arrive. Sets that have their composite, and sets whose composite
    /// you deleted, are left alone. Safe to repeat.
    BackfillComposites {
        /// Show what would be made without changing anything.
        #[arg(short = 'n', long)]
        dry_run: bool,
    },
    /// Watch a directory and upload stacked images as they appear.
    Watch {
        /// Directory to watch (recursively).
        dir: PathBuf,
        #[command(flatten)]
        opts: UploadOpts,
        /// Seconds a file must stay unchanged before it is uploaded —
        /// stacking software writes in place for a while.
        #[arg(long, default_value_t = 15)]
        settle: u64,
        /// Skip the initial sweep of files already in the directory.
        #[arg(long)]
        no_initial: bool,
        /// Poll every N seconds instead of relying on filesystem events
        /// (needed on SMB/NFS mounts, where inotify never fires).
        #[arg(long, value_name = "SECS")]
        poll: Option<u64>,
    },
}

#[derive(Args, Clone, Debug, Default)]
pub struct UploadOpts {
    /// Collection to file images under, by name (created on first use).
    #[arg(short, long, conflicts_with = "collection_id")]
    collection: Option<String>,
    /// Collection by id.
    #[arg(long)]
    collection_id: Option<String>,
    /// Comma-separated tags.
    #[arg(short, long)]
    tags: Option<String>,
    /// Summary (title) for every uploaded image. Left blank, FITS
    /// uploads get the OBJECT header / source directory name.
    #[arg(long)]
    summary: Option<String>,
    /// Description for every uploaded image.
    #[arg(long)]
    description: Option<String>,
    /// Visibility: private (default), unlisted or public.
    #[arg(long)]
    visibility: Option<String>,
    /// In directories, accept every image file rather than only stacked
    /// frames (calibration frames and raw subframes are still skipped).
    #[arg(long)]
    all: bool,
    /// Show what would be uploaded without sending anything.
    #[arg(short = 'n', long)]
    dry_run: bool,
    /// Re-send files the local ledger says were already uploaded (the
    /// server still dedups identical bytes).
    #[arg(long)]
    force: bool,
    /// Upload a JPG/PNG/TIFF with a same-name FITS beside it as its own
    /// image, instead of attaching it as that image's processed rendition.
    #[arg(long)]
    no_pair: bool,
    /// Only send FITS/XISF originals. JPG/PNG/TIFF files are skipped
    /// entirely — not uploaded, and not attached as renditions either.
    #[arg(long)]
    fits_only: bool,
    /// Do not file uploads into the Observation Log. By default every
    /// FITS upload is also added to the session collection of the night
    /// its DATE-OBS falls in (created on first use), on top of any
    /// --collection.
    #[arg(long)]
    no_session_log: bool,
}

impl UploadOpts {
    pub fn filter(&self) -> select::Filter {
        select::Filter {
            all: self.all,
            fits_only: self.fits_only,
        }
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("error: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let cli = Cli::parse();
    let config_path = cli.config.clone().unwrap_or_else(config::default_path);

    match cli.command {
        Command::Login { server, token } => {
            let token = match token.as_deref() {
                Some("-") => read_line("")?,
                Some(t) => t.to_string(),
                None => read_line("Personal access token: ")?,
            };
            let token = token.trim().to_string();
            if token.is_empty() {
                bail!("a token is required");
            }
            let creds = config::Credentials::new(&server, &token);
            let me = client::Client::new(&creds).me().context("login check")?;
            config::save(&config_path, &creds)?;
            println!(
                "Signed in to {} as {} ({})",
                creds.server,
                me.handle(),
                config_path.display()
            );
            Ok(())
        }
        Command::Logout => {
            if config::remove(&config_path)? {
                println!("Removed {}", config_path.display());
            } else {
                println!("No saved login at {}", config_path.display());
            }
            Ok(())
        }
        Command::Whoami => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let me = client::Client::new(&creds).me()?;
            println!("{} on {}", me.handle(), creds.server);
            println!("  user id: {}", me.user_id);
            println!("  role:    {}", me.role);
            println!("  status:  {}", me.status);
            Ok(())
        }
        Command::Collections => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let mut collections = client::Client::new(&creds).collections()?;
            collections.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
            if collections.is_empty() {
                println!("No collections yet — `astra-cli upload -c <name> …` creates one.");
            }
            for c in collections {
                println!("{:<40} {:<9} {}", c.name, c.visibility, c.id);
            }
            Ok(())
        }
        Command::Upload {
            paths,
            opts,
            recursive,
        } => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let client = client::Client::new(&creds).with_chunk_mb(cli.chunk_mb);
            let files = select::expand(&paths, recursive, opts.filter())?;
            if files.is_empty() {
                bail!(
                    "nothing to upload (directories are filtered to stacked images{}; try --all)",
                    if opts.fits_only { ", and --fits-only drops JPG/PNG/TIFF" } else { "" }
                );
            }
            let mut ledger = ledger::Ledger::open(&creds.server)?;
            let outcome = attach::upload_all_paired(&client, &mut ledger, &files, &opts);
            outcome.print_summary();
            if outcome.failed > 0 {
                bail!("{} upload(s) failed", outcome.failed);
            }
            Ok(())
        }
        Command::Attach { file, to, tool } => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let client = client::Client::new(&creds);
            let mut ledger = ledger::Ledger::open(&creds.server)?;
            attach::attach(&client, &mut ledger, &file, to.as_deref(), tool.as_deref())
        }
        Command::BackfillLog { since, dry_run } => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let report =
                client::Client::new(&creds).backfill_session_log(since.as_deref(), dry_run)?;
            for s in &report.sessions {
                println!(
                    "{} {}  {} image{}{}",
                    if dry_run { "?" } else { "+" },
                    s.date,
                    s.images,
                    if s.images == 1 { "" } else { "s" },
                    if s.created { "  (new session)" } else { "" }
                );
            }
            println!(
                "{} {} into {} session{} ({} new); {} without an observation date left unfiled",
                report.filed,
                if dry_run { "would be filed" } else { "filed" },
                report.sessions.len(),
                if report.sessions.len() == 1 { "" } else { "s" },
                report.collections_created,
                report.without_date
            );
            Ok(())
        }
        Command::BackfillComposites { dry_run } => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let client = client::Client::new(&creds);
            // The plan first; then one request per composite, so a long
            // run shows its progress and no request outlives a proxy.
            let plan = client.backfill_composites(true, None)?.planned;
            let (mut made, mut failed) = (0usize, 0usize);
            for set in &plan {
                let line = composite_line(set);
                if dry_run {
                    println!("? {line}");
                    continue;
                }
                match client.backfill_composites(false, Some(std::slice::from_ref(&set.key))) {
                    Ok(report) if report.created + report.updated > 0 => {
                        made += 1;
                        println!("+ {line}");
                    }
                    Ok(report) => match report.failed.first() {
                        Some(failure) => {
                            failed += 1;
                            println!("! {line}  {}", failure.error);
                        }
                        // Made meanwhile by an upload's own pass.
                        None => println!("= {line}"),
                    },
                    Err(e) => {
                        failed += 1;
                        println!("! {line}  {e:#}");
                    }
                }
            }
            if dry_run {
                println!(
                    "{} composite{} would be made",
                    plan.len(),
                    if plan.len() == 1 { "" } else { "s" }
                );
                return Ok(());
            }
            println!(
                "{made} composite{} made{}",
                if made == 1 { "" } else { "s" },
                if failed > 0 {
                    format!("; {failed} failed")
                } else {
                    String::new()
                }
            );
            if failed > 0 {
                bail!("{failed} composite{} failed", if failed == 1 { "" } else { "s" });
            }
            Ok(())
        }
        Command::Watch {
            dir,
            opts,
            settle,
            no_initial,
            poll,
        } => {
            let creds = config::resolve(&config_path, cli.server, cli.token)?;
            let client = client::Client::new(&creds).with_chunk_mb(cli.chunk_mb);
            let ledger = ledger::Ledger::open(&creds.server)?;
            watch::run(
                &client,
                ledger,
                &dir,
                &opts,
                watch::Settings {
                    settle_secs: settle,
                    initial_sweep: !no_initial,
                    poll_secs: poll,
                },
            )
        }
    }
}

fn read_line(prompt: &str) -> Result<String> {
    use std::io::{BufRead, Write};
    if !prompt.is_empty() {
        eprint!("{prompt}");
        std::io::stderr().flush().ok();
    }
    let mut line = String::new();
    std::io::stdin()
        .lock()
        .read_line(&mut line)
        .context("reading token from stdin")?;
    Ok(line)
}

/// One set of a composite backfill, as a line: night, target, what it
/// becomes. `2026-12-17  IC 1848  SHO (H, O, S)`.
fn composite_line(set: &client::PlannedComposite) -> String {
    let palette = match set.palette.as_str() {
        // A palette of two filters is named by them; "bicolour" says less.
        "bicolour" | "mono" => set.channels.join("+"),
        other => other.to_uppercase(),
    };
    format!(
        "{}  {}  {} ({}){}",
        set.session_date,
        set.target_name,
        palette,
        set.channels.join(", "),
        if set.action == "update" {
            "  (adds to its composite)"
        } else {
            ""
        }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn planned(palette: &str, channels: &[&str], action: &str) -> client::PlannedComposite {
        client::PlannedComposite {
            key: "k".to_string(),
            action: action.to_string(),
            palette: palette.to_string(),
            target_name: "IC 1848".to_string(),
            session_date: "2026-12-17".to_string(),
            channels: channels.iter().map(|c| c.to_string()).collect(),
        }
    }

    #[test]
    fn a_backfilled_set_reads_as_night_target_and_palette() {
        assert_eq!(
            composite_line(&planned("sho", &["H", "O", "S"], "create")),
            "2026-12-17  IC 1848  SHO (H, O, S)"
        );
        assert_eq!(
            composite_line(&planned("bicolour", &["H", "S"], "update")),
            "2026-12-17  IC 1848  H+S (H, S)  (adds to its composite)"
        );
    }

    #[test]
    fn backfill_composites_parses() {
        let cli = Cli::try_parse_from(["astra-cli", "backfill-composites", "-n"]).unwrap();
        assert!(matches!(
            cli.command,
            Command::BackfillComposites { dry_run: true }
        ));
    }
}
