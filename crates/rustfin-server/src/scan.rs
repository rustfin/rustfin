//! Looking through the libraries for films.

use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};

use anyhow::Result;
use serde::Serialize;
use utoipa::ToSchema;

use crate::api::App;

/// The job, for `jobs::want`.
pub const JOB: &str = "look through the libraries";

/// How far a look is.
#[derive(Clone, Copy, Debug, Serialize, ToSchema)]
#[schema(as = LibraryLook)]
pub struct Look {
    /// How many films' files were found so far.
    pub found: u64,
    /// How many of those are done.
    pub done: u64,
}

/// The looks that go on right now, by the ID of the library.
pub type Looking = Arc<Mutex<HashMap<String, Look>>>;

/// One library after another.
pub async fn look_through_all(app: App) -> Result<()> {
    let libraries: Vec<String> = sqlx::query_scalar("SELECT id FROM libraries ORDER BY rowid")
        .fetch_all(&app.db)
        .await?;
    for library in libraries {
        look(&app, &library).await?;
    }
    Ok(())
}

/// Looks through one library, and saves what is new, changed and gone. Only `look_through_all` calls it, so
/// there are never two at once.
// The part that finds films takes the place of what is in here.
pub async fn look(_app: &App, _library_id: &str) -> Result<()> {
    Ok(())
}
