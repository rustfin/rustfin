//! Accounts, of people and of households, and libraries: who there is, what each may do, and every
//! change to that.

use std::{
    ops::{Deref, DerefMut},
    path::Path,
};

use axum::{Json, extract::State, http::StatusCode};
use serde::{Deserialize, Deserializer, Serialize};
use sqlx::{FromRow, Sqlite, SqliteConnection, Transaction, types};
use unicode_normalization::UnicodeNormalization;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    activity::{Entry, Named, What},
    api::{ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Id, Input, InputErrors},
    db,
    logging::Secret,
    passwords::{ADMIN_PIN_DIGITS, NewPassword, good_enough},
    restore,
    sessions::{self, Admin, ConfirmedAdmin, OrKey, SignedIn},
};

const LONGEST_NAME: usize = 64;
const HIGHEST_CAP: u8 = 18;

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(list, add))
        .routes(routes!(change, remove))
        .routes(routes!(switch_off))
        .routes(routes!(switch_on))
        .routes(routes!(require_password))
        .routes(routes!(list_libraries, add_library))
        .routes(routes!(remove_library))
}

#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Role {
    Admin,
    Regular,
}

/// Why an account is off. It works again when no reason is left.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize, sqlx::Type, ToSchema)]
#[serde(rename_all = "snake_case")]
#[sqlx(rename_all = "snake_case")]
pub enum Reason {
    /// An admin switched it off.
    SwitchedOff,
    /// It needs a new password first.
    NeedsPassword,
    /// It came back with a restored backup, and an admin has to look at it.
    RestoreReview,
}

#[derive(Clone, FromRow, PartialEq, Serialize, ToSchema)]
pub struct Account {
    pub id: String,
    pub name: String,
    /// None: it is a household, which only signs in and never watches.
    pub role: Option<Role>,
    /// The household this person belongs to.
    pub household_id: Option<String>,
    /// Nothing rated for people older than this. Never set for an admin.
    #[schema(minimum = 0, maximum = 18)]
    pub rating_cap: Option<u8>,
    /// The IDs of the libraries this account reaches. For an admin that is every library.
    #[sqlx(json)]
    pub libraries: Vec<String>,
    /// Why it is off. Empty when it is on.
    #[sqlx(json)]
    pub off: Vec<Reason>,
    /// Without one, nobody can sign in to it.
    pub has_password: bool,
    /// A PIN opens this profile on a household's device, and nothing else.
    pub has_pin: bool,
    /// A restore took this person's PIN away, because it had changed since the backup. Their profile
    /// asks for the password until they set a new PIN, or an admin removes the old one: ask them for a
    /// new one.
    pub needs_new_pin: bool,
}

impl Account {
    pub fn is_admin(&self) -> bool {
        self.role == Some(Role::Admin)
    }

    /// Whose rule its password has to meet.
    pub fn password_rule(&self) -> Role {
        self.role.unwrap_or(Role::Regular)
    }
}

/// An account that signs devices in for the people who belong to it.
#[derive(Clone, FromRow, Serialize, ToSchema)]
pub struct Household {
    pub id: String,
    pub name: String,
}

impl From<Account> for Household {
    fn from(Account { id, name, .. }: Account) -> Self {
        Self { id, name }
    }
}

/// Reads accounts. Takes what comes after `FROM accounts a`.
macro_rules! select_accounts {
    ($rest:literal) => {
        concat!(
            "SELECT a.id, a.name, iif(a.is_household, NULL, a.role) AS role, a.household_id, a.rating_cap,
                 a.password_hash IS NOT NULL AS has_password, a.pin_hash IS NOT NULL AS has_pin,
                 a.pin_lost AS needs_new_pin,
                 (SELECT json_group_array(reason ORDER BY reason) FROM account_off
                  WHERE account_id = a.id) AS off,
                 (SELECT json_group_array(l.id ORDER BY l.id) FROM libraries l
                  WHERE a.role = 'admin' OR (a.id, l.id) IN (SELECT * FROM account_libraries)
                 ) AS libraries
             FROM accounts a ",
            $rest
        )
    };
}

pub async fn find(db: &mut SqliteConnection, id: &str) -> sqlx::Result<Option<Account>> {
    sqlx::query_as(select_accounts!("WHERE a.id = ?"))
        .bind(id)
        .fetch_optional(db)
        .await
}

/// A change by someone who is signed in. Nothing is saved before `save`, and all of it is saved in
/// one write.
pub struct Change<'a> {
    app: &'a App,
    db: Transaction<'static, Sqlite>,
    by: &'a SignedIn,
    at: i64,
    /// `unguarded` before the change.
    unguarded: Vec<(String, String)>,
}

impl Deref for Change<'_> {
    type Target = Transaction<'static, Sqlite>;

    fn deref(&self) -> &Self::Target {
        &self.db
    }
}

impl DerefMut for Change<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.db
    }
}

impl<'a> Change<'a> {
    /// Waits for its turn, then looks again at who is asking: their own rights can be gone since the
    /// request came in.
    pub async fn start(app: &'a App, by: &'a SignedIn) -> Result<Self, Failure> {
        let mut db = db::change(&app.db).await?;
        let at = app.clock.now();
        let now = by.again(&mut db, at).await?;
        if by.account.is_admin() && !now.account.is_admin() {
            return Err(sessions::admins_only());
        }
        let unguarded = unguarded(&mut db).await?;
        Ok(Self {
            app,
            db,
            by,
            at,
            unguarded,
        })
    }

    pub async fn save(mut self, what: What, about: Named<'_>) -> Result<(), Failure> {
        // Only for admins: nobody else can take one away, and after a restore there may be none.
        if self.by.account.is_admin() && !has_working_admin(&mut self.db).await? {
            return Err(Failure::from(ErrorCode::Conflict).message(
                "This is the last admin who can sign in. Make someone else an admin first.",
            ));
        }
        // Only what this change did: a restored database can hold some, and then the way out must work.
        let mut names = unguarded(&mut self.db).await?;
        names.retain(|(id, _)| self.unguarded.iter().all(|(before, _)| before != id));
        if !names.is_empty() {
            return Err(Failure::from(ErrorCode::Conflict)
                .message("In a household with a kids' profile, everyone without a rating cap needs a password. Someone there has none.")
                .names(names.into_iter().map(|(_, name)| name).collect()));
        }
        let entry = Entry {
            at: self.at,
            what,
            about,
            by: Some((&self.by.account.id, &self.by.account.name)),
            address: Some(self.by.session.address),
        };
        entry.add(&mut self.db).await?;
        self.db.commit().await?;
        self.app.record.saved(&self.app.db).await
    }

    pub async fn account(&mut self, id: &str) -> Result<Account, Failure> {
        find(&mut self.db, id).await?.ok_or_else(no_account)
    }
}

pub async fn has_working_admin(db: &mut SqliteConnection) -> sqlx::Result<bool> {
    sqlx::query_scalar(
        "SELECT EXISTS (SELECT 1 FROM accounts WHERE role = 'admin' AND password_hash IS NOT NULL
             AND id NOT IN (SELECT account_id FROM account_off))",
    )
    .fetch_one(db)
    .await
}

/// The people a child could be: they have no rating cap and no password, in a household with a kids'
/// profile. Also those who are switched off, because switching on must not be refused. IDs and names.
async fn unguarded(db: &mut SqliteConnection) -> sqlx::Result<Vec<(String, String)>> {
    sqlx::query_as(
        "SELECT id, name FROM accounts
         WHERE rating_cap IS NULL AND password_hash IS NULL AND household_id IN
             (SELECT household_id FROM accounts WHERE rating_cap IS NOT NULL)
         ORDER BY name_key",
    )
    .fetch_all(db)
    .await
}

/// The one way to a new password. It signs out every other device, for a household whoever is watching,
/// and sends households' other devices from this person's profile back to the picker. Its stamp ends the
/// wait after wrong tries, and it clears the count of wrong PINs. Looks at the role again: it can have
/// changed since the password was judged.
pub async fn set_password(
    db: &mut SqliteConnection,
    id: &str,
    new: &NewPassword,
    keep_session: Option<&str>,
) -> Result<(), Failure> {
    let role = sqlx::query_scalar("SELECT role FROM accounts WHERE id = ?");
    if !good_enough(new.meets, role.bind(id).fetch_one(&mut *db).await?) {
        return Err(Failure::from(ErrorCode::Conflict).message(
            "This account became an admin just now. Try again with a password of at least 15 characters.",
        ));
    }
    sqlx::query(
        "UPDATE accounts SET password_hash = ?, password_stamp = ?, password_meets = ?, pin_wrong = 0
         WHERE id = ?",
    )
    .bind(&new.hash)
    .bind(&new.stamp)
    .bind(new.meets)
    .bind(id)
    .execute(&mut *db)
    .await?;
    sqlx::query("DELETE FROM account_off WHERE account_id = ? AND reason = 'needs_password'")
        .bind(id)
        .execute(&mut *db)
        .await?;
    for query in [
        "DELETE FROM sessions WHERE account_id = ? AND id IS NOT ?",
        "UPDATE sessions SET watching_id = NULL WHERE watching_id = ? AND id IS NOT ?",
    ] {
        sqlx::query(query)
            .bind(id)
            .bind(keep_session)
            .execute(&mut *db)
            .await?;
    }
    Ok(())
}

/// `role`: none makes a household.
pub async fn insert(
    db: &mut SqliteConnection,
    name: &str,
    role: Option<Role>,
    rating_cap: Option<u8>,
) -> sqlx::Result<String> {
    let id = db::random_id();
    sqlx::query(
        "INSERT INTO accounts (id, name, name_key, role, is_household, rating_cap)
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(&id)
    .bind(name)
    .bind(name_key(name))
    .bind(role.unwrap_or(Role::Regular))
    .bind(role.is_none())
    .bind(rating_cap)
    .execute(db)
    .await?;
    Ok(id)
}

/// Finds whom `rustfin recover-admin` is about: the ID and the name as it is spelled. A household is
/// refused, because it can't be an admin.
pub async fn find_to_recover(
    db: &mut SqliteConnection,
    name: &str,
) -> Result<Option<(String, String)>, Failure> {
    let found: Option<(String, String, bool)> =
        sqlx::query_as("SELECT id, name, is_household FROM accounts WHERE name_key = ?")
            .bind(name_key(name))
            .fetch_optional(&mut *db)
            .await?;
    let Some((id, name, is_household)) = found else {
        return Ok(None);
    };
    if is_household {
        let admins = "SELECT name FROM accounts WHERE role = 'admin' ORDER BY name_key";
        return Err(Failure::from(ErrorCode::Conflict)
            .message("This is a household's name, and a household can't be an admin. Use an admin's name.")
            .names(sqlx::query_scalar(admins).fetch_all(db).await?));
    }
    Ok(Some((id, name)))
}

/// Makes `name` an admin who can sign in, whatever is in the way. Returns the name as it is spelled,
/// and whether the account is new.
pub async fn recover_admin(
    db: &sqlx::SqlitePool,
    config: &Path,
    name: &str,
    password: &NewPassword,
    at: i64,
) -> Result<(String, bool), Failure> {
    let name = clean_name(name)?;
    let mut change = db::change(db).await?;
    // In here, because a restore is decided in such a turn too. This change would be in the data that goes.
    if restore::is_decided(config) {
        return Err(Failure::from(ErrorCode::Conflict).message(
            "A restore is about to happen. Wait until the server is back, or start it, then try again.",
        ));
    }
    let found = find_to_recover(&mut change, &name).await?;
    let is_new = found.is_none();
    let (id, name) = match found {
        Some(found) => found,
        None => {
            let id = insert(&mut change, &name, Some(Role::Admin), None).await?;
            (id, name)
        }
    };
    sqlx::query(
        "UPDATE accounts SET role = 'admin', rating_cap = NULL, was_removed = 0 WHERE id = ?",
    )
    .bind(&id)
    .execute(&mut *change)
    .await?;
    clear_pin(&mut change, &id).await?;
    set_libraries(&mut change, &id, &[]).await?;
    set_password(&mut change, &id, password, None).await?;
    sqlx::query("DELETE FROM account_off WHERE account_id = ?")
        .bind(&id)
        .execute(&mut *change)
        .await?;
    let entry = Entry {
        at,
        what: What::AdminRecovered,
        about: (&id, &name),
        by: None,
        address: None,
    };
    entry.add(&mut change).await?;
    change.commit().await?;
    Ok((name, is_new))
}

fn no_account() -> Failure {
    Failure::from(ErrorCode::NotFound).message("There is no such account.")
}

pub async fn clear_pin(db: &mut SqliteConnection, id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "UPDATE accounts SET pin_hash = NULL, pin_stamp = NULL, pin_digits = NULL, pin_wrong = 0,
             pin_lost = 0
         WHERE id = ?",
    )
    .bind(id)
    .execute(db)
    .await?;
    Ok(())
}

/// Puts a person in a household, or in none.
async fn set_household(
    db: &mut SqliteConnection,
    person: &str,
    household: Option<&str>,
) -> Result<(), Failure> {
    let set = sqlx::query(
        "UPDATE accounts SET household_id = ?1 WHERE id = ?2
             AND (?1 IS NULL OR ?1 IN (SELECT id FROM accounts WHERE is_household))",
    )
    .bind(household)
    .bind(person)
    .execute(db)
    .await?;
    if set.rows_affected() == 0 {
        return Err(wrong_input("There is no such household."));
    }
    Ok(())
}

pub fn wrong_input(message: &'static str) -> Failure {
    Failure::from(ErrorCode::UnprocessableEntity).message(message)
}

/// What names are compared by: "Alex" and "alex" are one person.
pub fn name_key(name: &str) -> String {
    name.trim().nfc().collect::<String>().to_lowercase()
}

pub fn clean_name(name: &str) -> Result<String, Failure> {
    // Also as it was sent: the description promises that limit.
    let sent = name.chars().count();
    let name: String = name.trim().nfc().collect();
    let length = name.chars().count().max(sent);
    if name.is_empty() || length > LONGEST_NAME || name.contains(char::is_control) {
        return Err(wrong_input(
            "Use a name of 1 to 64 characters, all on one line.",
        ));
    }
    Ok(name)
}

pub fn check_rights(
    role: Role,
    rating_cap: Option<u8>,
    libraries: &[String],
) -> Result<(), Failure> {
    if rating_cap.is_some_and(|cap| cap > HIGHEST_CAP) {
        return Err(wrong_input("A rating cap is an age from 0 to 18."));
    }
    if role == Role::Admin && rating_cap.is_some() {
        return Err(wrong_input("An admin can't have a rating cap."));
    }
    if role == Role::Admin && !libraries.is_empty() {
        return Err(wrong_input(
            "An admin reaches every library, so leave the list out.",
        ));
    }
    Ok(())
}

pub fn name_taken(error: sqlx::Error) -> Failure {
    let taken = error.as_database_error();
    if taken.is_some_and(|error| error.is_unique_violation()) {
        return Failure::from(ErrorCode::Conflict).message("Someone already has this name.");
    }
    error.into()
}

pub fn no_such_library() -> Failure {
    wrong_input("One of these libraries doesn't exist.")
}

pub async fn set_libraries(
    db: &mut SqliteConnection,
    account: &str,
    libraries: &[String],
) -> Result<(), Failure> {
    sqlx::query("DELETE FROM account_libraries WHERE account_id = ?")
        .bind(account)
        .execute(&mut *db)
        .await?;
    for library in libraries {
        // With no update to do on a repeat, it would look like an unknown library.
        let added = sqlx::query(
            "INSERT INTO account_libraries SELECT ?, id FROM libraries WHERE id = ?
             ON CONFLICT DO UPDATE SET library_id = library_id",
        )
        .bind(account)
        .bind(library)
        .execute(&mut *db)
        .await?;
        if added.rows_affected() == 0 {
            return Err(no_such_library());
        }
    }
    Ok(())
}

/// Everyone who has an account, households included. For admins.
#[utoipa::path(
    get,
    path = "/accounts",
    operation_id = "listAccounts",
    responses((status = 200, description = "The accounts, by name", body = Vec<Account>), GuardErrors, CommonErrors)
)]
async fn list(_by: Admin, State(app): State<App>) -> Result<Json<Vec<Account>>, Failure> {
    let accounts = sqlx::query_as(select_accounts!("ORDER BY a.name_key"));
    Ok(Json(accounts.fetch_all(&app.db).await?))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewAccount {
    /// Nobody else may have it, whatever its upper and lower case.
    #[schema(min_length = 1, max_length = 64)]
    name: String,
    role: Role,
    /// An admin needs one. Without one, nobody can sign in to the account.
    #[schema(value_type = Option<String>, format = Password, max_length = 256)]
    password: Option<Secret>,
    /// Not for an admin.
    #[schema(minimum = 0, maximum = 18)]
    rating_cap: Option<u8>,
    /// The IDs of the libraries it reaches. Not for an admin, who reaches all.
    #[serde(default)]
    libraries: Vec<String>,
    /// The household they belong to: an ID.
    household_id: Option<String>,
}

/// Add a person. `addHousehold` adds a household. For admins, after their own password.
///
/// In a household with a kids' profile, which is anyone with a rating cap, everyone without a cap needs
/// a password. A change that would leave someone there without one is refused, and `names` says who.
#[utoipa::path(
    post,
    path = "/accounts",
    operation_id = "addAccount",
    request_body = NewAccount,
    responses(
        (status = 201, description = "The new account", body = Account),
        (status = 409, description = "Someone has this name, or someone in the household needs a password first", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Input(new): Input<NewAccount>,
) -> Result<(StatusCode, Json<Account>), Failure> {
    let name = clean_name(&new.name)?;
    check_rights(new.role, new.rating_cap, &new.libraries)?;
    let password = match &new.password {
        Some(password) => Some(app.passwords.make(password, &name, new.role).await?),
        None if new.role == Role::Admin => return Err(wrong_input("An admin needs a password.")),
        None => None,
    };
    let mut change = Change::start(&app, &by).await?;
    let id = insert(&mut change, &name, Some(new.role), new.rating_cap).await;
    let id = id.map_err(name_taken)?;
    set_libraries(&mut change, &id, &new.libraries).await?;
    set_household(&mut change, &id, new.household_id.as_deref()).await?;
    if let Some(password) = password {
        set_password(&mut change, &id, &password, None).await?;
    }
    let account = change.account(&id).await?;
    change.save(What::AccountAdded, (&id, &name)).await?;
    Ok((StatusCode::CREATED, Json(account)))
}

/// What to change. Everything left out stays as it is. A household only has a name.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct AccountChange {
    #[schema(min_length = 1, max_length = 64)]
    name: Option<String>,
    /// Only someone whose password is strong enough can become an admin. That takes away the
    /// account's own list of libraries, because an admin reaches all.
    role: Option<Role>,
    /// `null` takes the cap away.
    #[serde(default, deserialize_with = "even_null")]
    #[schema(value_type = Option<u8>, minimum = 0, maximum = 18)]
    rating_cap: Option<Option<u8>>,
    libraries: Option<Vec<String>>,
    /// The household they belong to: an ID. `null` takes them out of it.
    #[serde(default, deserialize_with = "even_null")]
    #[schema(value_type = Option<String>)]
    household_id: Option<Option<String>>,
}

/// Tells `null` apart from a field that was left out.
fn even_null<'de, T, D>(field: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Deserialize::deserialize(field).map(Some)
}

/// Change someone's name, rights or household. For admins, after their own password.
///
/// Whoever gains rights, by a higher cap, no cap or becoming an admin, or gets another household, is
/// sent back to the picker on every household's device they are watching on. Becoming an admin also takes
/// away a PIN of fewer than 6 digits. Who needs a password in a household says `addAccount`.
#[utoipa::path(
    patch,
    path = "/accounts/{id}",
    operation_id = "changeAccount",
    params(("id" = String, Path)),
    request_body = AccountChange,
    responses(
        (status = 200, description = "The account as it is now", body = Account),
        (status = 404, description = "No such account", body = ApiError),
        (status = 409, description = "The name is taken, the password is too weak for an admin, this is the last working admin, or someone in the household needs a password first", body = ApiError),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn change(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
    Input(new): Input<AccountChange>,
) -> Result<Json<Account>, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let old = change.account(&id).await?;
    let name = match &new.name {
        Some(name) => clean_name(name)?,
        None => old.name,
    };
    let gets_rights = new.role.is_some()
        || new.rating_cap.is_some()
        || new.libraries.is_some()
        || new.household_id.is_some();
    if old.role.is_none() && gets_rights {
        return Err(wrong_input(
            "A household has no rights and belongs to no other household. Only its name can change.",
        ));
    }
    // For a household that is what the table says too.
    let role = new.role.or(old.role).unwrap_or(Role::Regular);
    let rating_cap = new.rating_cap.unwrap_or(old.rating_cap);
    check_rights(role, rating_cap, new.libraries.as_deref().unwrap_or(&[]))?;
    if role == Role::Admin && old.role != Some(Role::Admin) {
        let meets: Option<Role> =
            sqlx::query_scalar("SELECT password_meets FROM accounts WHERE id = ?")
                .bind(&id)
                .fetch_one(&mut **change)
                .await?;
        if !good_enough(meets, Role::Admin) {
            return Err(Failure::from(ErrorCode::Conflict).message(
                "Their password is too weak for an admin. They need to set one of at least 15 characters that is hard to guess first.",
            ));
        }
        set_libraries(&mut change, &id, &[]).await?;
        let digits: Option<i64> =
            sqlx::query_scalar("SELECT pin_digits FROM accounts WHERE id = ?")
                .bind(&id)
                .fetch_one(&mut **change)
                .await?;
        if digits.is_some_and(|digits| digits < ADMIN_PIN_DIGITS as i64) {
            clear_pin(&mut change, &id).await?;
        }
    }
    sqlx::query(
        "UPDATE accounts SET name = ?, name_key = ?, role = ?, rating_cap = ? WHERE id = ?",
    )
    .bind(&name)
    .bind(name_key(&name))
    .bind(role)
    .bind(rating_cap)
    .bind(&id)
    .execute(&mut **change)
    .await
    .map_err(name_taken)?;
    if let Some(libraries) = &new.libraries {
        set_libraries(&mut change, &id, libraries).await?;
    }
    if let Some(household) = &new.household_id {
        set_household(&mut change, &id, household.as_deref()).await?;
    }
    let account = change.account(&id).await?;
    change.save(What::AccountChanged, (&id, &name)).await?;
    Ok(Json(account))
}

/// Who can still open the profile of someone who was switched off or removed.
#[derive(Serialize, ToSchema)]
struct StillIn {
    /// That person's household, when it works. They may know its password, and then they can still sign
    /// in with it and open the profiles that don't ask. A new password for the household ends that.
    still_let_in_by: Option<Household>,
}

/// Reads it after the change: for a household itself, and for a person without one, it is none.
async fn still_in(change: &mut Change<'_>, account: &Account) -> Result<StillIn, Failure> {
    let household = match &account.household_id {
        Some(id) => find(change, id).await?,
        None => None,
    };
    let works = |household: &Account| household.off.is_empty() && household.has_password;
    Ok(StillIn {
        still_let_in_by: household.filter(works).map(Into::into),
    })
}

/// Remove an account for good. For admins, after their own password.
///
/// Removing a person sends the household's devices they are watching on back to the picker. Removing a
/// household signs out every device it signed in, and its people stay, without a household.
#[utoipa::path(
    delete,
    path = "/accounts/{id}",
    operation_id = "removeAccount",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "Removed", body = StillIn),
        (status = 404, description = "No such account", body = ApiError),
        (status = 409, description = "This is the last working admin", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<StillIn>, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let account = change.account(&id).await?;
    sqlx::query("DELETE FROM accounts WHERE id = ?")
        .bind(&id)
        .execute(&mut **change)
        .await?;
    let still_in = still_in(&mut change, &account).await?;
    change
        .save(What::AccountRemoved, (&id, &account.name))
        .await?;
    Ok(Json(still_in))
}

/// An account that is off now.
#[derive(Serialize, ToSchema)]
struct AccountOff {
    #[serde(flatten)]
    account: Account,
    #[serde(flatten)]
    still_in: StillIn,
}

/// Adds or clears one reason, and returns the account as it is then.
async fn set_reason(
    app: &App,
    by: &SignedIn,
    id: &str,
    reason: Reason,
    is_set: bool,
    what: What,
) -> Result<Json<AccountOff>, Failure> {
    let mut change = Change::start(app, by).await?;
    let name = change.account(id).await?.name;
    let query = if is_set {
        "INSERT INTO account_off (account_id, reason) VALUES (?, ?) ON CONFLICT DO NOTHING"
    } else {
        "DELETE FROM account_off WHERE account_id = ? AND reason = ?"
    };
    sqlx::query(query)
        .bind(id)
        .bind(reason)
        .execute(&mut **change)
        .await?;
    let account = change.account(id).await?;
    let still_in = still_in(&mut change, &account).await?;
    change.save(what, (id, &name)).await?;
    Ok(Json(AccountOff { account, still_in }))
}

/// Switch an account off, which also signs it out everywhere. For admins, after their own password.
///
/// A household's devices that show the person go back to the picker, and stay signed in. Switching off a
/// household signs out every device it signed in, whoever is watching.
#[utoipa::path(
    post,
    path = "/accounts/{id}/switch-off",
    operation_id = "switchAccountOff",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The account as it is now", body = AccountOff),
        (status = 404, description = "No such account", body = ApiError),
        (status = 409, description = "This is the last working admin", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn switch_off(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<AccountOff>, Failure> {
    let what = What::AccountSwitchedOff;
    set_reason(&app, &by, &id, Reason::SwitchedOff, true, what).await
}

/// Undo `switchAccountOff`. The account stays off while `off` names another reason. For admins,
/// after their own password.
#[utoipa::path(
    post,
    path = "/accounts/{id}/switch-on",
    operation_id = "switchAccountOn",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The account as it is now", body = Account),
        (status = 404, description = "No such account", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn switch_on(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<Account>, Failure> {
    let what = What::AccountSwitchedOn;
    let switched = set_reason(&app, &by, &id, Reason::SwitchedOff, false, what).await?;
    Ok(Json(switched.0.account))
}

/// Keep an account off until it has a new password, which takes a link from `addResetLink`. For
/// admins, after their own password.
///
/// For the devices it does the same as `switchAccountOff`.
#[utoipa::path(
    post,
    path = "/accounts/{id}/require-password",
    operation_id = "requireNewPassword",
    params(("id" = String, Path)),
    responses(
        (status = 200, description = "The account as it is now", body = AccountOff),
        (status = 404, description = "No such account", body = ApiError),
        (status = 409, description = "This is the last working admin", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn require_password(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<Json<AccountOff>, Failure> {
    let what = What::PasswordRequired;
    set_reason(&app, &by, &id, Reason::NeedsPassword, true, what).await
}

#[derive(FromRow, Serialize, ToSchema)]
struct Library {
    id: String,
    name: String,
}

/// The libraries you reach.
#[utoipa::path(
    get,
    path = "/libraries",
    operation_id = "listLibraries",
    responses((status = 200, description = "The libraries, by name", body = Vec<Library>), GuardErrors, CommonErrors)
)]
async fn list_libraries(
    OrKey(by): OrKey<SignedIn>,
    State(app): State<App>,
) -> Result<Json<Vec<Library>>, Failure> {
    let libraries = sqlx::query_as(
        "SELECT id, name FROM libraries WHERE id IN (SELECT value FROM json_each(?))
         ORDER BY name, id",
    )
    .bind(types::Json(&by.account.libraries))
    .fetch_all(&app.db)
    .await?;
    Ok(Json(libraries))
}

#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct NewLibrary {
    #[schema(min_length = 1, max_length = 64)]
    name: String,
}

/// Add a library. For admins.
#[utoipa::path(
    post,
    path = "/libraries",
    operation_id = "addLibrary",
    request_body = NewLibrary,
    responses(
        (status = 201, description = "The new library", body = Library),
        GuardErrors,
        InputErrors,
        CommonErrors,
    )
)]
async fn add_library(
    by: Admin,
    State(app): State<App>,
    Input(new): Input<NewLibrary>,
) -> Result<(StatusCode, Json<Library>), Failure> {
    let library = Library {
        id: db::random_id(),
        name: clean_name(&new.name)?,
    };
    let mut change = Change::start(&app, &by).await?;
    sqlx::query("INSERT INTO libraries (id, name) VALUES (?, ?)")
        .bind(&library.id)
        .bind(&library.name)
        .execute(&mut **change)
        .await?;
    let about = (&*library.id, &*library.name);
    change.save(What::LibraryAdded, about).await?;
    Ok((StatusCode::CREATED, Json(library)))
}

/// Remove a library, for everyone. For admins, after their own password.
#[utoipa::path(
    delete,
    path = "/libraries/{id}",
    operation_id = "removeLibrary",
    params(("id" = String, Path)),
    responses(
        (status = 204, description = "Removed"),
        (status = 404, description = "No such library", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn remove_library(
    by: ConfirmedAdmin,
    State(app): State<App>,
    Id(id): Id,
) -> Result<StatusCode, Failure> {
    let mut change = Change::start(&app, &by).await?;
    let name: Option<String> =
        sqlx::query_scalar("DELETE FROM libraries WHERE id = ? RETURNING name")
            .bind(&id)
            .fetch_optional(&mut **change)
            .await?;
    let Some(name) = name else {
        return Err(Failure::from(ErrorCode::NotFound).message("There is no such library."));
    };
    change.save(What::LibraryRemoved, (&id, &name)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests {
    use axum::extract::FromRequestParts;
    use serde_json::{Value, json};

    use super::*;
    use crate::testing::{ADMIN_PASSWORD, PASSWORD, TestServer};

    /// The access record, after checking that it says the same as the tables it comes from.
    async fn record(
        server: &TestServer,
    ) -> (i64, Vec<(String, String, String, String, Option<u8>)>) {
        let db = &server.app.db;
        let differences: i64 = sqlx::query_scalar(
            "SELECT count(*) FROM (
                 SELECT * FROM (SELECT * FROM access_record EXCEPT SELECT * FROM access_now)
                 UNION ALL
                 SELECT * FROM (SELECT * FROM access_now EXCEPT SELECT * FROM access_record))",
        )
        .fetch_one(db)
        .await
        .unwrap();
        assert_eq!(differences, 0);
        let lines = sqlx::query_as(
            "SELECT name, off, r.role, libraries, r.rating_cap FROM access_record r
             JOIN accounts ON id = account_id ORDER BY name",
        );
        let number = sqlx::query_scalar("SELECT access_change FROM server");
        (
            number.fetch_one(db).await.unwrap(),
            lines.fetch_all(db).await.unwrap(),
        )
    }

    #[tokio::test]
    async fn the_access_record_follows_every_change() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let (films, shows) = (
            server.add_library(&admin, "Films").await,
            server.add_library(&admin, "Shows").await,
        );
        let (before, _) = record(&server).await;
        // Without a password: setting one would write the line too.
        let robin = json!({"name": "robin", "role": "regular"});
        let answer = server.ask(&admin, "POST /v1/accounts", robin).await;
        assert_eq!(answer.status, 201);
        let sam = server.add(&admin, "sam", "regular").await;
        let (mut last, lines) = record(&server).await;
        assert!(last > before && lines.len() == 3);
        let both = {
            let mut both = [&*films, &*shows];
            both.sort_unstable();
            json!(both).to_string()
        };
        let one = json!([shows]).to_string();
        let account = format!("/v1/accounts/{sam}");
        let password = json!({"current": PASSWORD, "new": ADMIN_PASSWORD});

        // The call, and then sam's line: reasons, role, libraries, cap.
        for (what, body, line) in [
            (
                format!("PATCH {account}"),
                json!({"libraries": [films, shows, films], "rating_cap": 12}),
                Some(("[]", "regular", &*both, Some(12))),
            ),
            (
                format!("DELETE /v1/libraries/{films}"),
                Value::Null,
                Some(("[]", "regular", &*one, Some(12))),
            ),
            (
                format!("POST {account}/switch-off"),
                Value::Null,
                Some((r#"["switched_off"]"#, "regular", &*one, Some(12))),
            ),
            (
                format!("POST {account}/switch-on"),
                Value::Null,
                Some(("[]", "regular", &*one, Some(12))),
            ),
            (
                "POST /v1/me/password".into(),
                password,
                Some(("[]", "regular", &*one, Some(12))),
            ),
            (
                format!("PATCH {account}"),
                json!({"role": "admin", "rating_cap": null}),
                Some(("[]", "admin", "[]", None)),
            ),
            (
                format!("POST {account}/require-password"),
                Value::Null,
                Some((r#"["needs_password"]"#, "admin", "[]", None)),
            ),
            (
                "recover".into(),
                Value::Null,
                Some(("[]", "admin", "[]", None)),
            ),
            (format!("DELETE {account}"), Value::Null, None),
        ] {
            if what == "recover" {
                server.recover("sam").await;
            } else {
                let token = if what.contains("/me/") {
                    server.sign_in("sam", PASSWORD).await
                } else {
                    admin.clone()
                };
                let answer = server.ask(&token, &what, body).await;
                assert!(answer.status < 300, "{what}: {}", answer.body);
            }
            let (number, lines) = record(&server).await;
            assert!(number > last, "{what} didn't raise the number");
            last = number;
            let found = lines.iter().find(|line| line.0 == "sam");
            let found = found.map(|(_, off, role, libraries, cap)| {
                (off.as_str(), role.as_str(), libraries.as_str(), *cap)
            });
            assert_eq!(found, line, "{what}");
        }

        let keys = async || -> String {
            let keys = sqlx::query_scalar("SELECT group_concat(api_keys) FROM access_record");
            keys.fetch_one(&server.app.db).await.unwrap()
        };
        let (_, key) = server.add_key(&admin).await;
        let (added, _) = record(&server).await;
        assert_eq!(
            (added, keys().await),
            (last + 1, format!("[],{}", json!([key])))
        );
        let remove = format!("DELETE /v1/me/api-keys/{key}");
        assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 204);
        let (removed, _) = record(&server).await;
        assert_eq!((removed, keys().await), (added + 1, "[],[]".into()));

        // The household and the PIN, each on its own.
        let robins = async || -> (Option<String>, Option<String>) {
            record(&server).await;
            let line = "SELECT r.household_id, r.pin_stamp FROM access_record r JOIN accounts a
                 ON a.id = r.account_id WHERE a.name = 'robin'";
            sqlx::query_as(line)
                .fetch_one(&server.app.db)
                .await
                .unwrap()
        };
        let household = server.add_household(&admin, "home").await;
        let (_, lines) = record(&server).await;
        let home = lines.iter().find(|line| line.0 == "home").unwrap();
        assert_eq!(home.2, "household");
        let db = &server.app.db;
        let robin: String = sqlx::query_scalar("SELECT id FROM accounts WHERE name = 'robin'")
            .fetch_one(db)
            .await
            .unwrap();
        let inside = json!({"household_id": household});
        server.change(&admin, &robin, inside).await;
        assert_eq!(robins().await, (Some(household.clone()), None));
        let remove = format!("DELETE /v1/accounts/{household}");
        assert_eq!(server.ask(&admin, &remove, Value::Null).await.status, 200);
        assert_eq!(robins().await, (None, None));

        let password = PASSWORD.into();
        let made = server.app.passwords.make(&password, "", Role::Regular);
        let password = made.await.unwrap();
        set_password(&mut db.acquire().await.unwrap(), &robin, &password, None)
            .await
            .unwrap();
        let token = server.sign_in("robin", PASSWORD).await;
        let mut stamps = Vec::new();
        for _ in 0..2 {
            let pin = json!({"pin": "2580"});
            server.ask(&token, "POST /v1/me/pin", pin).await;
            stamps.push(robins().await.1.unwrap());
        }
        assert_ne!(stamps[0], stamps[1], "a new one each time");
        let no_pin = format!("DELETE /v1/accounts/{robin}/pin");
        assert_eq!(server.ask(&admin, &no_pin, Value::Null).await.status, 200);
        assert_eq!(robins().await, (None, None));
    }

    #[tokio::test]
    async fn a_change_counts_from_the_very_next_request() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let sam = server.add(&admin, "sam", "regular").await;
        let token = server.sign_in("sam", PASSWORD).await;
        let account = format!("/v1/accounts/{sam}");
        let change = async |what: String, body: Value| {
            let answer = server.ask(&admin, &what, body).await;
            assert_eq!(answer.status, 200, "{}", answer.body);
            answer.body["off"].clone()
        };
        let libraries = async || {
            let answer = server.ask(&token, "GET /v1/libraries", Value::Null).await;
            (answer.status, answer.body.as_array().map_or(0, Vec::len))
        };
        assert_eq!(libraries().await, (200, 0));
        change(format!("PATCH {account}"), json!({"libraries": [films]})).await;
        assert_eq!(libraries().await, (200, 1));
        change(format!("PATCH {account}"), json!({"libraries": []})).await;
        assert_eq!(libraries().await, (200, 0));
        assert_eq!(
            server
                .ask(&admin, "GET /v1/libraries", Value::Null)
                .await
                .body[0]["name"],
            "Films"
        );

        // Two reasons, one cleared: still off. And the old sign-in stays gone.
        change(format!("POST {account}/require-password"), Value::Null).await;
        assert_eq!(libraries().await.0, 401);
        let off = change(format!("POST {account}/switch-off"), Value::Null).await;
        assert_eq!(off, json!(["needs_password", "switched_off"]));
        let off = change(format!("POST {account}/switch-on"), Value::Null).await;
        assert_eq!(off, json!(["needs_password"]));
        let sent = json!({"name": "sam", "password": PASSWORD});
        let answer = server.ask_with("POST /v1/tokens", sent, &[]).await;
        assert_eq!(
            (answer.status, &answer.body["error"]),
            (403, &json!("account_off"))
        );
        server.recover("sam").await;
        assert_eq!(libraries().await.0, 401);
        server.sign_in("sam", ADMIN_PASSWORD).await;
    }

    #[tokio::test]
    async fn the_last_working_admin_cannot_be_lost() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let alex = server.ask(&admin, "GET /v1/me", Value::Null).await.body["account"]["id"]
            .as_str()
            .unwrap()
            .to_owned();
        // An admin who can't sign in doesn't count.
        let sam = server.add(&admin, "sam", "admin").await;
        let off = format!("POST /v1/accounts/{sam}/switch-off");
        assert_eq!(server.ask(&admin, &off, Value::Null).await.status, 200);

        let calls = [
            (format!("POST /v1/accounts/{alex}/switch-off"), Value::Null),
            (
                format!("POST /v1/accounts/{alex}/require-password"),
                Value::Null,
            ),
            (
                format!("PATCH /v1/accounts/{alex}"),
                json!({"role": "regular"}),
            ),
            (format!("DELETE /v1/accounts/{alex}"), Value::Null),
        ];
        let before = record(&server).await;
        for (call, body) in &calls {
            let answer = server.ask(&admin, call, body.clone()).await;
            assert_eq!(answer.status, 409, "{call}");
        }
        assert!(
            record(&server).await == before,
            "a refused change left something behind"
        );
        let on = format!("POST /v1/accounts/{sam}/switch-on");
        assert_eq!(server.ask(&admin, &on, Value::Null).await.status, 200);
        assert_eq!(
            server.ask(&admin, &calls[0].0, Value::Null).await.status,
            200
        );
    }

    #[tokio::test]
    async fn two_admins_who_switch_each_other_off_leave_one() {
        let server = TestServer::new().await;
        for _ in 0..10 {
            server.recover("alex").await;
            server.recover("sam").await;
            let mut calls = Vec::new();
            for (by, other) in [("alex", "sam"), ("sam", "alex")] {
                let token = server.sign_in(by, ADMIN_PASSWORD).await;
                let id: String = sqlx::query_scalar("SELECT id FROM accounts WHERE name = ?")
                    .bind(other)
                    .fetch_one(&server.app.db)
                    .await
                    .unwrap();
                calls.push((token, format!("POST /v1/accounts/{id}/switch-off")));
            }
            let (one, two) = tokio::join!(
                server.ask(&calls[0].0, &calls[0].1, Value::Null),
                server.ask(&calls[1].0, &calls[1].1, Value::Null)
            );
            let mut statuses = [one.status, two.status];
            statuses.sort_unstable();
            assert_eq!(statuses, [200, 401]);
        }
    }

    #[tokio::test]
    async fn a_click_that_was_under_way_when_the_rights_went_does_nothing() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let sam = server.add(&admin, "sam", "admin").await;
        let token = server.sign_in("sam", ADMIN_PASSWORD).await;
        // As the guard let sam in.
        let request = axum::http::Request::get("/")
            .header("authorization", format!("Bearer {token}"))
            .extension(axum::extract::ConnectInfo(std::net::SocketAddr::from((
                [192, 168, 77, 5],
                1,
            ))));
        let mut parts = request.body(()).unwrap().into_parts().0;
        let guard = SignedIn::from_request_parts(&mut parts, &server.app);
        let by = guard.await.ok().unwrap();
        let demote = format!("PATCH /v1/accounts/{sam}");
        let demoted = server
            .ask(&admin, &demote, json!({"role": "regular"}))
            .await;
        assert_eq!(demoted.status, 200);
        let late = Change::start(&server.app, &by).await.err().unwrap();
        assert!(matches!(late.error, ErrorCode::Forbidden));
        let switch_off = format!("POST /v1/accounts/{sam}/switch-off");
        server.ask(&admin, &switch_off, Value::Null).await;
        let late = Change::start(&server.app, &by).await.err().unwrap();
        assert!(matches!(late.error, ErrorCode::Unauthorized));
    }

    #[tokio::test]
    async fn what_an_account_may_be() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let films = server.add_library(&admin, "Films").await;
        let long = "x".repeat(65);
        for (new, status) in [
            (json!({"name": " ", "role": "regular"}), 422),
            (json!({"name": long, "role": "regular"}), 422),
            (
                json!({"name": format!(" {}", "x".repeat(64)), "role": "regular"}),
                422,
            ),
            (json!({"name": "a\nb", "role": "regular"}), 422),
            (json!({"name": " ALEX", "role": "regular"}), 409),
            (
                json!({"name": "sam", "role": "regular", "rating_cap": 19}),
                422,
            ),
            (
                json!({"name": "sam", "role": "regular", "libraries": ["none"]}),
                422,
            ),
            (
                json!({"name": "sam", "role": "regular", "password": "sam"}),
                422,
            ),
            (json!({"name": "sam", "role": "admin"}), 422),
            (
                json!({"name": "sam", "role": "admin", "password": PASSWORD}),
                422,
            ),
            (
                json!({"name": "sam", "role": "admin", "password": ADMIN_PASSWORD, "rating_cap": 18}),
                422,
            ),
            (
                json!({"name": "sam", "role": "admin", "password": ADMIN_PASSWORD, "libraries": [films]}),
                422,
            ),
            (
                json!({"name": "sam", "role": "regular", "libraries": [films], "rating_cap": 0}),
                201,
            ),
        ] {
            let answer = server.ask(&admin, "POST /v1/accounts", new.clone()).await;
            assert_eq!(answer.status, status, "{new}: {}", answer.body);
        }
        let sam = server.add(&admin, "Zoe\u{308} ", "regular").await;
        let promote = json!({"role": "admin"});
        let change = format!("PATCH /v1/accounts/{sam}");
        let answer = server.ask(&admin, &change, promote.clone()).await;
        assert_eq!(
            answer.status, 409,
            "a password that is too weak for an admin"
        );
        let token = server.sign_in("ZO\u{cb}", PASSWORD).await;
        let new = json!({"current": PASSWORD, "new": ADMIN_PASSWORD});
        let answer = server.ask(&token, "POST /v1/me/password", new).await;
        assert_eq!(answer.status, 204);
        let cap = json!({"rating_cap": 12});
        assert_eq!(server.ask(&admin, &change, cap).await.status, 200);
        assert_eq!(
            server.ask(&admin, &change, promote).await.status,
            422,
            "has a cap"
        );
        let both = json!({"role": "admin", "rating_cap": null});
        let answer = server.ask(&admin, &change, both).await;
        assert_eq!(answer.body["role"], "admin", "{}", answer.body);
        assert_eq!(answer.body["libraries"], json!([films]));
    }
}
