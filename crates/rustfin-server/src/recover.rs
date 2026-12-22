//! `rustfin recover-admin`: the way back in for an owner who can't sign in any more.

use std::io::{self, IsTerminal};

use anyhow::{Context, Result, anyhow, ensure};

use crate::{
    accounts::{self, Role},
    api::Failure,
    clock, db,
    logging::Secret,
    passwords::Passwords,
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
    let password = read_password(&name)?;
    let password = Passwords::new().make(&password, &name, Role::Admin).await;
    let password = password.map_err(said)?;
    let recovered = accounts::recover_admin(&db, &name, &password, clock::now()).await;
    let (name, is_new) = recovered.map_err(said)?;
    db.close().await;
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
