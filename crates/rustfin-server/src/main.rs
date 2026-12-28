//! The `rustfin` program: its commands, and the order the server starts and stops in.

mod abilities;
mod account_settings;
mod accounts;
mod activity;
mod api;
mod api_keys;
mod backup;
mod clock;
mod convert;
mod db;
mod decide;
mod dns;
mod edit_settings;
mod episodes;
mod ffmpeg;
mod group_series;
mod households;
mod http;
mod https;
mod jobs;
mod keyframes;
mod languages;
mod libraries;
mod links;
mod live;
mod logging;
mod logs;
mod names;
mod outside;
mod outside_check;
mod passwords;
mod pick;
mod pictures;
mod playback;
mod probe;
mod progress;
mod ratings;
mod record;
mod recover;
mod restore;
mod review;
mod router;
mod scan;
mod self_check;
mod series;
mod sessions;
mod settings;
mod setup;
mod sign_in;
mod subtitles;
#[cfg(test)]
mod testing;
mod titles;
mod tmdb;
mod tries;
mod updates;
mod visitor;
mod web;

use std::{
    env,
    io::{self, Write},
    os::unix::process::CommandExt,
    path::PathBuf,
    process::{self, ExitCode},
    time::Duration,
};

use anyhow::{Context, Result, ensure};
use clap::{Parser, Subcommand};
use futures_util::FutureExt;
use tokio::signal::unix::{SignalKind, signal};

use settings::{OutsideAccess, Settings};

// Together under the 10 seconds Docker waits before it kills a container.
const REQUESTS_GRACE: Duration = Duration::from_secs(4);
const JOBS_GRACE: Duration = Duration::from_secs(4);
/// Beside the two above, not after them.
const ROUTER_GRACE: Duration = Duration::from_secs(8);
const DATABASE_GRACE: Duration = Duration::from_secs(1);

const MINUTE: Duration = Duration::from_secs(60);
const HOUR: Duration = Duration::from_secs(60 * 60);
const DAY: Duration = Duration::from_secs(24 * 60 * 60);

/// The Rustfin media server.
#[derive(Parser)]
#[command(name = "rustfin", version)]
struct Cli {
    /// Settings file [default: rustfin.toml in the config folder, if there is one]
    #[arg(long, global = true, env = "RUSTFIN_CONFIG", value_name = "FILE")]
    config: Option<PathBuf>,
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Start the server (the default)
    Serve,
    /// Ask the running server if it is healthy: exit code 0 if so, 1 if not
    Health,
    /// Show the code for setting up a new server, and let visitors the server can't place use it for 15 minutes
    SetupCode,
    /// Let an admin back in: asks for a new password, and makes the account if there is none
    RecoverAdmin {
        /// Whose account
        name: String,
    },
    /// Set up HTTPS at home: asks for the server's name and for a token for its domain's DNS
    Https,
    /// Let people reach the server from outside your home, over HTTPS
    OutsideAccess {
        #[command(subcommand)]
        what: OutsideAccessCommand,
    },
    /// Make a backup in the backups folder, also while the server runs
    Backup {
        #[command(subcommand)]
        what: Option<BackupCommand>,
    },
    /// Put a backup in the place of today's data: says what it would do, then asks
    Restore {
        /// Its name, as `rustfin backup list` shows it. `replaced` undoes the last restore
        name: String,
    },
    /// Print the description of the app connection (OpenAPI)
    Openapi,
}

#[derive(Subcommand)]
enum BackupCommand {
    /// Show the backups there are
    List,
    /// Remove a backup for good
    Remove {
        /// Its name, as `list` shows it
        name: String,
    },
}

#[derive(Subcommand)]
enum OutsideAccessCommand {
    /// The server asks the router to open its HTTPS port
    On,
    /// The server closes the port it opened
    Off,
    /// You open the port on the router yourself, and the server asks the router for nothing
    ByHand,
    /// Show whether people get in from outside, what the router answered, and what to do
    Status,
    /// Make a link that shows whether a phone on mobile data reaches the server, and wait for it
    Check,
}

fn main() -> ExitCode {
    // Asked now: after an update the running program is no longer at this path, but the new one is.
    let program = env::current_exe();
    // Before anything asks for something over HTTPS. It only fails if there is one already.
    let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
    let cli = Cli::parse();
    let settings = || Settings::load(cli.config.as_deref(), settings::environment());
    let result = match cli.command.unwrap_or(Command::Serve) {
        Command::Serve => settings().and_then(|settings| {
            if serve(settings)? {
                // Takes this process's place, and only returns if it can't.
                let error = process::Command::new(program?)
                    .args(env::args_os().skip(1))
                    .exec();
                return Err(error).context("can't start again");
            }
            Ok(())
        }),
        Command::Health => settings().and_then(|settings| http::check_health(&settings.http)),
        Command::SetupCode => settings().and_then(setup::show_code),
        Command::RecoverAdmin { name } => {
            settings().and_then(|settings| recover::recover_admin(settings, name))
        }
        Command::Https => settings().and_then(https::set_up),
        Command::OutsideAccess { what } => settings().and_then(|settings| {
            let mode = match what {
                OutsideAccessCommand::On => OutsideAccess::On,
                OutsideAccessCommand::Off => OutsideAccess::Off,
                OutsideAccessCommand::ByHand => OutsideAccess::ByHand,
                OutsideAccessCommand::Status => return outside::show_status(settings),
                OutsideAccessCommand::Check => return outside_check::check(settings),
            };
            outside::change_mode(settings, mode)
        }),
        Command::Backup { what } => settings().and_then(|settings| match what {
            None => backup::make_one(settings),
            Some(BackupCommand::List) => backup::print_list(settings),
            Some(BackupCommand::Remove { name }) => backup::remove_one(settings, name),
        }),
        Command::Restore { name } => {
            settings().and_then(|settings| restore::restore_by_command(settings, name))
        }
        Command::Openapi => io::stdout()
            .write_all(api::openapi().as_bytes())
            .map_err(Into::into),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Not through the log: it may not be set up yet. A settings error can repeat a value.
            eprintln!("rustfin: {}", logging::redact(&format!("{error:#}")));
            ExitCode::FAILURE
        }
    }
}

/// Returns whether to start again.
#[tokio::main]
async fn serve(settings: Settings) -> Result<bool> {
    // Listened for from the start: in a container nothing else would act on a stop during startup.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;
    // Asked again at the end: a stop also counts when a restart is under way already.
    let told_to_stop = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
    }
    .shared();
    let is_told = || told_to_stop.clone().now_or_never().is_some();

    settings.folders.create()?;
    logging::init(&settings.log, &settings.folders.logs())?;
    give_memory_back();
    // Before the database, so a second copy started by mistake stops here and changes nothing.
    let listener = http::listen(&settings.http)?;
    // The listener only finds one with the same port. Two would each go their own way after a restore.
    let alone = record::lock_file(&settings.folders.config, ".server.lock")?;
    ensure!(
        alone.try_lock().is_ok(),
        "another server uses the config folder {} already",
        settings.folders.config.display()
    );
    // While nobody is answered. The settings can change with it, so the start begins again.
    let is_restored = tokio::select! {
        done = restore::finish(&settings) => done?,
        () = told_to_stop.clone() => return Ok(false),
    };
    if is_restored {
        return Ok(!is_told());
    }
    let db = db::open(&settings.folders.config).await?;

    backup::clean_up(&settings.folders, &backup::server_id(&db).await?);

    let ffmpeg = ffmpeg::Ffmpeg::find(&settings).await;
    let app = api::App::new(&settings, db.clone(), ffmpeg.into());
    // Before anyone is answered. What is left is of a server that was killed.
    let conversions = app.conversions.clone();
    tokio::task::spawn_blocking(move || conversions.clean_up()).await?;
    // Before anyone is answered too: some may only see films up to an age.
    tmdb::follow_country(&app).await?;
    app.record.save(&db).await?;
    app.https.take_what_is_there(&db, app.clock.now()).await?;
    let secure = app.https.bind(settings.http.address);
    // Everything there is to say about the last run, before the jobs find out more.
    app.self_check.look(&app).await;
    let mut jobs = jobs::Jobs::new(db.clone(), app.jobs.clone());
    let upkeep_db = db.clone();
    jobs.start("database upkeep", DAY, move || {
        db::upkeep(upkeep_db.clone())
    });
    if settings.updates.check {
        let app = app.clone();
        jobs.start("look for updates", DAY, move || {
            let app = app.clone();
            async move {
                let looked = updates::look(&app).await;
                app.self_check.look(&app).await;
                looked
            }
        });
    }
    {
        let app = app.clone();
        jobs.start(scan::JOB, HOUR, move || scan::look_through_all(app.clone()));
    }
    {
        let app = app.clone();
        jobs.start(tmdb::JOB, HOUR, move || tmdb::get_information(app.clone()));
    }
    {
        let app = app.clone();
        jobs.start(pictures::JOB, HOUR, move || {
            pictures::take_from_films(app.clone())
        });
    }
    {
        let app = app.clone();
        jobs.start(pictures::CLEAN_UP, DAY, move || {
            pictures::clean_up(app.clone())
        });
    }
    if app.https.is_on() {
        // The name can be another one since the job last ran. After a failure it goes on waiting, longer each
        // time: otherwise restarts in a row would each try again.
        if !app.https.has_certificate() && jobs::last_error(&db, https::RENEW).await?.is_none() {
            jobs::make_due(&db, https::RENEW).await?;
        }
        let app = app.clone();
        jobs.start(https::RENEW, HOUR, move || https::renew(app.clone()));
    }
    if app.https.has_name_or_token() {
        jobs::make_due(&db, https::KEEP_NAME).await?;
        let app = app.clone();
        jobs.start(https::KEEP_NAME, 5 * MINUTE, move || {
            https::keep_name(app.clone())
        });
    }

    if app.outside.has_work() {
        jobs::make_due(&db, outside::LOOK_AFTER).await?;
        let app = app.clone();
        jobs.start(outside::LOOK_AFTER, 5 * MINUTE, move || {
            outside::look_after(app.clone())
        });
    } else {
        app.outside.note_mode();
    }

    let address = listener.local_addr()?;
    tracing::info!(
        "Rustfin {} is listening on http://{}, config folder {}",
        env!("CARGO_PKG_VERSION"),
        address,
        settings.folders.config.display()
    );
    setup::announce(&app, address.port(), &settings).await?;
    let live = app.live.clone();
    let mut restart = app.restart.subscribe();
    let wants_restart = restart.clone();
    let watch = tokio::spawn(live.clone().watch(db.clone()));
    let keep = tokio::spawn({
        let (record, db) = (app.record.clone(), db.clone());
        async move { record.keep(db).await }
    });
    let restores = tokio::spawn({
        let app = app.clone();
        async move { app.restores.clone().watch(app).await }
    });
    let checks = tokio::spawn({
        let app = app.clone();
        async move { app.self_check.watch(&app, self_check::LOOK_EVERY).await }
    });
    let closing = tokio::spawn({
        let (outside, clock) = (app.outside.clone(), app.clock.clone());
        async move { outside.close_at_stop(clock, ROUTER_GRACE).await }
    });
    let outside = app.outside.clone();
    let (stopping, backups) = (app.restores.clone(), app.backups.clone());
    let conversions = app.conversions.clone();
    let secure = secure.map(|socket| (socket, app.https.clone()));
    let router = http::router(db.clone(), app, settings.http.allowed_websites);
    let told = told_to_stop.clone();
    let stop = async move {
        tokio::select! {
            () = told => {}
            _ = restart.wait_for(|wanted| *wanted) => {}
        }
        tracing::info!("stopping");
        // First: it takes the longest, and goes on beside the rest.
        outside.stop();
        live.stop();
        // Requests that wait for a part of a film end with it.
        tokio::join!(conversions.stop(), stopping.stop());
    };
    http::serve(listener, secure, router, stop, REQUESTS_GRACE).await?;
    // They hold connections to the database.
    for task in [watch, keep, restores, checks] {
        task.abort();
    }
    jobs.stop(JOBS_GRACE).await;
    let _ = closing.await;
    // Without a limit, because it was promised. Docker ends it after 10 seconds all the same, and then the
    // next start cleans up.
    if backups.try_write().is_err() {
        tracing::info!("waiting until a backup is made");
        let _ = backups.write().await;
    }
    if tokio::time::timeout(DATABASE_GRACE, db.close())
        .await
        .is_err()
    {
        tracing::warn!("the database was still in use at exit");
    }
    Ok(*wants_restart.borrow() && !is_told())
}

/// Left alone, glibc keeps the 19 MiB of every password check, once per thread. Above this size it
/// asks the system for memory of its own and returns it at once.
fn give_memory_back() {
    #[cfg(target_env = "gnu")]
    // SAFETY: it only sets a number in the allocator.
    let is_set = unsafe { libc::mallopt(libc::M_MMAP_THRESHOLD, 1024 * 1024) } == 1;
    #[cfg(target_env = "gnu")]
    if !is_set {
        tracing::warn!("memory used by password checks will not be given back");
    }
}
