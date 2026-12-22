//! The activity table: who did what, when and from where.

use std::net::IpAddr;

use sqlx::SqliteConnection;

#[derive(Clone, Copy, Debug, PartialEq, sqlx::Type)]
#[sqlx(rename_all = "snake_case")]
pub enum What {
    SetUp,
    SignIn,
    SignInRefused,
    SignOut,
    PasswordChanged,
    AccountAdded,
    AccountChanged,
    AccountSwitchedOff,
    AccountSwitchedOn,
    PasswordRequired,
    AccountRemoved,
    AdminRecovered,
    LibraryAdded,
    LibraryRemoved,
}

/// An ID and a name. The name is kept because the account or library can be removed later.
pub type Named<'a> = (&'a str, &'a str);

pub struct Entry<'a> {
    pub at: i64,
    pub what: What,
    pub about: Named<'a>,
    pub by: Option<Named<'a>>,
    pub address: Option<IpAddr>,
}

impl Entry<'_> {
    pub async fn add(self, db: &mut SqliteConnection) -> sqlx::Result<()> {
        sqlx::query(
            "INSERT INTO activity (at, what, subject_id, subject_name, by_id, by_name, address)
             VALUES (?, ?, nullif(?, ''), ?, ?, ?, ?)",
        )
        .bind(self.at)
        .bind(self.what)
        .bind(self.about.0)
        .bind(self.about.1)
        .bind(self.by.map(|by| by.0))
        .bind(self.by.map(|by| by.1))
        .bind(self.address.map(|address| address.to_string()))
        .execute(db)
        .await?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn the_table_keeps_the_newest_hundred_thousand_lines() {
        let folder = tempfile::tempdir().unwrap();
        let db = crate::db::open(folder.path()).await.unwrap();
        for id in [1, 2, 100_001] {
            sqlx::query("INSERT INTO activity (id, at, what) VALUES (?, 0, 'sign_in')")
                .bind(id)
                .execute(&db)
                .await
                .unwrap();
        }
        let left: Vec<i64> = sqlx::query_scalar("SELECT id FROM activity ORDER BY id")
            .fetch_all(&db)
            .await
            .unwrap();
        assert_eq!(left, [2, 100_001]);
    }
}
