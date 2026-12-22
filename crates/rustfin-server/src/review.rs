//! What is left to do after a restore: the accounts that wait for an admin, and new passwords and PINs.

use axum::{Json, extract::State};
use serde::Serialize;
use sqlx::{SqliteConnection, types};
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    accounts::{self, Account, Change, Reason},
    activity::What,
    api::{ApiError, App, CommonErrors, Failure, GuardErrors, Id},
    sessions::ConfirmedAdmin,
};

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list))
        .routes(routes!(allow_all))
        .routes(routes!(allow))
}

/// An account that isn't back to normal.
#[derive(Serialize, ToSchema)]
struct RestoredAccount {
    /// Its `off` says what it waits for: `restore_review` is for `allowRestoredAccount`, and
    /// `needs_password` for a link from `addResetLink`.
    #[serde(flatten)]
    account: Account,
    /// The access record says that it was removed after this backup was made. `allowRestoredAccounts`
    /// skips it.
    removed_after_backup: bool,
}

async fn find(db: &mut SqliteConnection) -> Result<Vec<RestoredAccount>, Failure> {
    let ids: Vec<(String, bool)> = sqlx::query_as(
        "SELECT id, was_removed FROM accounts WHERE pin_lost OR id IN
             (SELECT account_id FROM account_off WHERE reason IN ('restore_review', 'needs_password'))
         ORDER BY name_key",
    )
    .fetch_all(&mut *db)
    .await?;
    let mut found = Vec::new();
    for (id, removed_after_backup) in ids {
        if let Some(account) = accounts::find(db, &id).await? {
            found.push(RestoredAccount {
                account,
                removed_after_backup,
            });
        }
    }
    Ok(found)
}

/// The accounts to look at after a restore: who waits for an admin, who needs a new password, and who
/// lost a PIN. For admins, after their own password.
///
/// It also lists who needs a new password because of `requireNewPassword`.
#[utoipa::path(
    get,
    path = "/restored-accounts",
    operation_id = "listRestoredAccounts",
    responses((status = 200, description = "The accounts, by name", body = Vec<RestoredAccount>), GuardErrors, CommonErrors)
)]
async fn list(
    _by: ConfirmedAdmin,
    State(app): State<App>,
) -> Result<Json<Vec<RestoredAccount>>, Failure> {
    let mut db = app.db.begin().await?;
    Ok(Json(find(&mut db).await?))
}

async fn clear(change: &mut Change<'_>, ids: &[String]) -> sqlx::Result<()> {
    // First the mark: the trigger on the other table writes both to the access record.
    for query in [
        "UPDATE accounts SET was_removed = 0 WHERE id IN (SELECT value FROM json_each(?))",
        "DELETE FROM account_off WHERE reason = 'restore_review'
             AND account_id IN (SELECT value FROM json_each(?))",
    ] {
        sqlx::query(query)
            .bind(types::Json(ids))
            .execute(&mut ***change)
            .await?;
    }
    Ok(())
}

/// Let one account back in after a restore. It stays off while `off` names another reason. For admins,
/// after their own password.
#[utoipa::path(
    post,
    path = "/accounts/{id}/allow",
    operation_id = "allowRestoredAccount",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The account as it is now", body = Account),
        (status = 404, description = "No such account", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn allow(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<Account>, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name = change.account(&id).await?.name;
    clear(&mut change, std::slice::from_ref(&id)).await?;
    let account = change.account(&id).await?;
    let what = What::RestoredAccountAllowed;
    change.save(what, (&id, &name)).await?;
    Ok(Json(account))
}

/// Let every account back in that waits after a restore, except those that were removed after the backup
/// was made. For admins, after their own password.
#[utoipa::path(
    post,
    path = "/restored-accounts/allow",
    operation_id = "allowRestoredAccounts",
    responses(
        (status = 200, description = "The accounts that are left to look at", body = Vec<RestoredAccount>),
        GuardErrors,
        CommonErrors,
    )
)]
async fn allow_all(
    by: ConfirmedAdmin,
    State(app): State<App>,
) -> Result<Json<Vec<RestoredAccount>>, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let waiting = find(&mut change).await?.into_iter();
    let waiting = waiting.filter(|one| {
        !one.removed_after_backup && one.account.off.contains(&Reason::RestoreReview)
    });
    let ids: Vec<_> = waiting.map(|one| one.account.id).collect();
    clear(&mut change, &ids).await?;
    let left = find(&mut change).await?;
    change.save(What::RestoredAccountsAllowed, ("", "")).await?;
    Ok(Json(left))
}
