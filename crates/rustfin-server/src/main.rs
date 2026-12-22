//! The `rustfin` program: its commands, and the order the server starts and stops in.

mod db;
mod http;
mod jobs;
mod logging;
mod settings;

use std::{path::PathBuf, process::ExitCode, time::Duration};

use anyhow::Result;
use clap::{Parser, Subcommand};
use tokio::signal::unix::{SignalKind, signal};

use settings::Settings;

// Together under the 10 seconds Docker waits before it kills a container.
const REQUESTS_GRACE: Duration = Duration::from_secs(4);
const JOBS_GRACE: Duration = Duration::from_secs(4);
const DATABASE_GRACE: Duration = Duration::from_secs(1);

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
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = Settings::load(cli.config.as_deref(), settings::environment()).and_then(
        |settings| match cli.command.unwrap_or(Command::Serve) {
            Command::Serve => serve(settings),
            Command::Health => http::check_health(&settings.http),
        },
    );
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            // Not through the log: it may not be set up yet. A settings error can repeat a value.
            eprintln!("rustfin: {}", logging::redact(&format!("{error:#}")));
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn serve(settings: Settings) -> Result<()> {
    logging::init(&settings.log)?;
    // Listened for from the start: in a container nothing else would act on a stop during startup.
    let mut terminate = signal(SignalKind::terminate())?;
    let mut interrupt = signal(SignalKind::interrupt())?;

    settings.folders.create()?;
    // Before the database, so a second copy started by mistake stops here and changes nothing.
    let listener = http::listen(&settings.http)?;
    let db = db::open(&settings.folders.config).await?;

    let mut jobs = jobs::Jobs::new(db.clone());
    let upkeep_db = db.clone();
    jobs.start("database upkeep", DAY, move || {
        db::upkeep(upkeep_db.clone())
    });

    tracing::info!(
        "Rustfin {} is listening on http://{}, config folder {}",
        env!("CARGO_PKG_VERSION"),
        listener.local_addr()?,
        settings.folders.config.display()
    );
    let stop = async move {
        tokio::select! {
            _ = terminate.recv() => {}
            _ = interrupt.recv() => {}
        }
        tracing::info!("stopping");
    };
    http::serve(listener, http::router(db.clone()), stop, REQUESTS_GRACE).await?;
    jobs.stop(JOBS_GRACE).await;
    if tokio::time::timeout(DATABASE_GRACE, db.close())
        .await
        .is_err()
    {
        tracing::warn!("the database was still in use at exit");
    }
    Ok(())
}
