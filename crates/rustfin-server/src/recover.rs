//! `rustfin recover-admin`: the way back in for an owner who can't sign in any more.

use std::io::{self, IsTerminal};

use anyhow::{Context, Result, anyhow, ensure};

use crate::{
    accounts::{self, Role},
    api::Failure,
    clock, db,
    logging::Secret,
    passwords::Passwords,
    record::Keeper,
    settings::Settings,
    setup,
};

/// Works on the database itself, so it also works while the server runs: that reads who may do what
/// on every request, and counts wrong tries per password.
#[tokio::main(flavor = "current_thread")]
pub async fn recover_admin(settings: Settings, name: String) -> Result<()> {
    // Before the question, so nobody types a password for nothing.
    let db = db::open_existing(&settings.folders.config).await?;
    let name = accounts::clean_name(&name).map_err(said)?;
    let found = accounts::find_to_recover(&mut *db.acquire().await?, &name).await;
    found.map_err(said)?;
    // Not open while it asks: a restore can put other data in its place in the meantime.
    db.close().await;
    drop(db);
    let password = read_password(&name)?;
    let password = Passwords::new().make(&password, &name, Role::Admin).await;
    let password = password.map_err(said)?;
    let db = db::open_existing(&settings.folders.config).await?;
    let record = Keeper::new(&settings.folders);
    // First, because the file can know more than a database that lost changes.
    record.save(&db).await?;
    let recovered = accounts::recover_admin(
        &db,
        &settings.folders.config,
        &name,
        &password,
        clock::now(),
    )
    .await;
    let (name, is_new) = recovered.map_err(said)?;
    let written = record.save(&db).await;
    if let Err(error) = record.copy(&db).await {
        eprintln!(
            "The copy of the access record can't be written yet ({error:#}). The server tries again."
        );
    }
    db.close().await;
    written.context("the change counts, but its access record can't be written")?;
    setup::forget_code(&settings.folders.config);
    if is_new {
        println!("There was no account called {name}, so there is one now. It is an admin.");
    } else {
        println!("{name} is an admin with this password now, and signed out everywhere.");
    }
    Ok(())
}

fn said(failure: Failure) -> anyhow::Error {
    let message = failure.message;
    let message = message.unwrap_or("the database can't be changed right now");
    if failure.names.is_empty() {
        return anyhow!(message);
    }
    anyhow!("{message} There is: {}", failure.names.join(", "))
}

/// Never an argument: the shell's history and the list of processes show those.
fn read_password(name: &str) -> Result<Secret> {
    if !io::stdin().is_terminal() {
        let mut line = String::new();
        io::stdin()
            .read_line(&mut line)
            .context("can't read the password")?;
        return Ok(line.trim_end_matches(['\r', '\n']).into());
    }
    let ask = |question| rpassword::prompt_password(question).context("can't read the password");
    let password = ask(format!("New password for {name}: "))?;
    let again = ask("The same again: ".to_owned())?;
    ensure!(password == again, "the two passwords are not the same");
    Ok(password.into())
}
