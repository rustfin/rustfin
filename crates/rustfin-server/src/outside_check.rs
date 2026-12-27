//! The outside check: a one-time link that a phone opens on mobile data, to see that people get in from
//! outside, and `rustfin outside-access check`.

use std::{
    io::{self, IsTerminal},
    net::{IpAddr, Ipv4Addr, Ipv6Addr},
    time::Duration,
};

use anyhow::{Context, Result, bail};
use axum::{
    Json,
    extract::{DefaultBodyLimit, State},
    http::StatusCode,
};
use ipnet::{Ipv4Net, Ipv6Net};
use qrcode::{EcLevel, QrCode, render::unicode::Dense1x2};
use secrecy::ExposeSecret;
use serde::Serialize;
use sqlx::{FromRow, SqlitePool};
use tokio::time::sleep;
use utoipa::ToSchema;
use utoipa_axum::{router::OpenApiRouter, routes};

use crate::{
    api::{self, ApiError, App, CommonErrors, ErrorCode, Failure, GuardErrors, Input, InputErrors},
    clock::{self, MINUTE},
    db, https,
    links::{self, LinkSecret},
    outside::{Over, SeenIpv4},
    sessions::{self, Admin, OrKey, TokenHash},
    settings::Settings,
    sign_in,
    visitor::{Machine, OwnAddress, Place, Visitor, is_public_ipv6},
};

const LASTS: i64 = 30 * MINUTE;
const NO_ADDRESS: &str = "The server has no address outside your home yet. Switch outside access on with `rustfin outside-access on`, or if you use a reverse proxy, set http.public_address. Then restart the server.";
/// Tailscale's addresses, and those a provider gives to homes that share a public one.
const NOT_ON_THE_INTERNET: Ipv4Net = Ipv4Net::new_assert(Ipv4Addr::new(100, 64, 0, 0), 10);
/// How often the command looks whether someone opened the link.
const LOOK_EVERY: Duration = Duration::from_secs(1);

pub fn routes() -> OpenApiRouter<App> {
    OpenApiRouter::new()
        .routes(routes!(answer))
        // Only for the route above it, which is open to anyone.
        .layer(DefaultBodyLimit::max(sign_in::BODY_LIMIT))
        .routes(routes!(show, add))
}

/// The newest outside check, without the secret of its link.
#[derive(FromRow, Serialize, ToSchema)]
struct OutsideCheck {
    /// When the link stops working. Milliseconds since 1970.
    ends_at: i64,
    /// The last time someone opened the link and it didn't count. Milliseconds since 1970. None: never.
    tried_at: Option<i64>,
    /// Where that was from: `home` or `not_sure`.
    tried_from: Option<Place>,
    /// When a device from outside opened the link, which used it up. Milliseconds since 1970. None: not yet.
    passed_at: Option<i64>,
    /// How that device came. Over `ipv6`: some networks don't have that yet.
    passed_over: Option<Over>,
}

/// A link that was made just now.
#[derive(Serialize, ToSchema)]
struct NewOutsideCheck {
    /// The whole link. It is shown only now.
    address: String,
    /// Milliseconds since 1970.
    ends_at: i64,
}

/// Makes a check, which takes the place of the one before. Returns its link, and the hash to find it by.
async fn make(
    db: &SqlitePool,
    server: &str,
    now: i64,
) -> sqlx::Result<(NewOutsideCheck, TokenHash)> {
    let (secret, hash) = sessions::new_token("rf_o_");
    let ends_at = now + LASTS;
    sqlx::query(
        "INSERT OR REPLACE INTO outside_check (only_row, token_hash, ends_at) VALUES (1, ?, ?)",
    )
    .bind(&hash[..])
    .bind(ends_at)
    .execute(db)
    .await?;
    #[expect(clippy::disallowed_methods, reason = "this is how the admin gets it")]
    let address = format!("{server}/outside-check#{}", secret.expose_secret());
    Ok((NewOutsideCheck { address, ends_at }, hash))
}

/// Start an outside check: a link that shows whether the server is reached from outside. Open it on a phone
/// that uses mobile data. It works once, for 30 minutes, and takes the place of the one before. For admins.
///
/// It starts with the server's `http.public_address`, or else with `https.name` while
/// `https.outside_access` isn't `off`.
#[utoipa::path(
    post,
    path = "/outside-access/check",
    operation_id = "startOutsideCheck",
    responses(
        (status = 201, description = "The new check", body = NewOutsideCheck),
        (status = 409, description = "The server has no address for people outside", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn add(
    _by: Admin,
    State(app): State<App>,
) -> Result<(StatusCode, Json<NewOutsideCheck>), Failure> {
    let server = app.public_address.as_deref();
    let server = server.ok_or_else(|| Failure::from(ErrorCode::Conflict).message(NO_ADDRESS))?;
    let (made, _) = make(&app.db, server, app.clock.now()).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

/// The newest outside check, and whether it passed. For admins.
#[utoipa::path(
    get,
    path = "/outside-access/check",
    operation_id = "getOutsideCheck",
    responses(
        (status = 200, description = "As it is now", body = OutsideCheck),
        (status = 404, description = "There is none", body = ApiError),
        GuardErrors,
        CommonErrors,
    )
)]
async fn show(_by: OrKey<Admin>, State(app): State<App>) -> Result<Json<OutsideCheck>, Failure> {
    let check = sqlx::query_as("SELECT * FROM outside_check");
    let check = check.fetch_optional(&app.db).await?;
    check.map(Json).ok_or_else(|| {
        Failure::from(ErrorCode::NotFound).message("There is no outside check. Start one first.")
    })
}

/// How the server sees the device that opened the link.
#[derive(Serialize, ToSchema)]
struct SeenDevice {
    /// Only `outside` passes the check and uses the link up.
    from: Place,
    over: Over,
}

/// Answer an outside check from the device that opened its link. Only a visit from outside uses it up.
#[utoipa::path(
    post,
    path = "/outside-access/check/answer",
    operation_id = "answerOutsideCheck",
    security(()),
    request_body = LinkSecret,
    responses(
        (status = 200, description = "Where the server sees the device", body = SeenDevice),
        (status = 403, description = "The request came from another website", body = ApiError),
        (status = 404, description = "No such link, or there is a newer one", body = ApiError),
        (status = 409, description = "The link was used or is too old (`link_ended`)", body = ApiError),
        (status = 429, description = "Too many wrong links. Retry-After says how many seconds to wait", body = ApiError),
        InputErrors,
        CommonErrors,
    )
)]
async fn answer(
    visitor: Visitor,
    State(app): State<App>,
    Input(sent): Input<LinkSecret>,
) -> Result<Json<SeenDevice>, Failure> {
    let hash = links::hash(&sent.secret);
    let still_works: Option<bool> = sqlx::query_scalar(
        "SELECT passed_at IS NULL AND ends_at > ? FROM outside_check WHERE token_hash = ?",
    )
    .bind(app.clock.now())
    .bind(&hash[..])
    .fetch_optional(&app.db)
    .await?;
    let ended = || {
        Failure::from(ErrorCode::LinkEnded)
            .message("This link was used already or is too old. Start a new check on the server.")
    };
    if !still_works.ok_or_else(|| links::unknown(&app, &visitor))? {
        return Err(ended());
    }
    // It can only fail when the place wasn't sure already.
    let own = Machine::read().unwrap_or_default().addresses;
    let own = https::knows_own_addresses().then_some(&own[..]);
    let over = Over::from(visitor.address);
    // Only with a link that works, and only for who can pass: nobody else can make the server ask 1.1.1.1.
    let can_pass = |ip| visitor.place == Place::Outside && !NOT_ON_THE_INTERNET.contains(&ip);
    let seen = if matches!(visitor.address, IpAddr::V4(ip) if can_pass(ip)) {
        let seen = app.outside.seen_ipv4().await;
        if seen.is_none() {
            tracing::warn!(
                "outside check: 1.1.1.1 didn't tell the address of this home, so the server can't be sure that a visitor is outside"
            );
        }
        seen
    } else {
        None
    };
    let from = place(&visitor, seen, own);
    // One write that also asks whether the link still works, so two devices at once can't both use it.
    let query = if from == Place::Outside {
        sqlx::query(
            "UPDATE outside_check SET passed_at = ?1, passed_over = ?2
             WHERE token_hash = ?3 AND passed_at IS NULL AND ends_at > ?1",
        )
        .bind(app.clock.now())
        .bind(over)
    } else {
        sqlx::query(
            "UPDATE outside_check SET tried_at = ?1, tried_from = ?2
             WHERE token_hash = ?3 AND passed_at IS NULL AND ends_at > ?1",
        )
        .bind(app.clock.now())
        .bind(from)
    };
    let done = query.bind(&hash[..]).execute(&app.db).await?;
    if done.rows_affected() == 0 {
        return Err(ended());
    }
    Ok(Json(SeenDevice { from, over }))
}

/// Where a visitor is, for this check only. `Visitor` keeps strangers out, so it takes someone at home for
/// an outsider when it can't tell. Here that would say that outside access works when nobody tried it.
/// `own` are this machine's public IPv6 addresses. None: nobody knows.
fn place(visitor: &Visitor, seen: Option<SeenIpv4>, own: Option<&[OwnAddress]>) -> Place {
    if visitor.place != Place::Outside {
        return visitor.place;
    }
    match (visitor.address, own) {
        (IpAddr::V4(ip), _) if NOT_ON_THE_INTERNET.contains(&ip) => Place::NotSure,
        (IpAddr::V4(ip), _) => match seen {
            // Some routers show a device at home that way when it asks for the public address.
            Some(home) if home.address == ip && !home.is_shared => Place::Home,
            Some(home) if home.address != ip && home.before != Some(ip) => Place::Outside,
            _ => Place::NotSure,
        },
        (IpAddr::V6(ip), _) if !is_public_ipv6(ip) => Place::NotSure,
        // In a container with a network of its own. Or this machine has no such address, but others at home can.
        (IpAddr::V6(_), None | Some([])) => Place::NotSure,
        (IpAddr::V6(ip), Some(own)) => {
            let is_near = |bits| {
                let part = |ip: Ipv6Addr| Ipv6Net::new_assert(ip, bits).trunc();
                own.iter().any(|own| part(own.address) == part(ip))
            };
            if is_near(64) {
                Place::Home
            } else if is_near(48) {
                // A guest network at home, or a neighbour whose provider gives out smaller parts.
                Place::NotSure
            } else {
                Place::Outside
            }
        }
    }
}

/// `rustfin outside-access check`. Works on the database itself, which the running server reads every time.
#[tokio::main(flavor = "current_thread")]
pub async fn check(settings: Settings) -> Result<()> {
    let server = api::public_address(&settings).context(NO_ADDRESS)?;
    let folder = &settings.folders.config;
    let db = db::open_existing(folder).await?;
    let (made, hash) = make(&db, &server, clock::now()).await?;
    db.close().await;
    // Or a restore would wait for this command.
    drop(db);
    println!("Open this on a phone with Wi-Fi off:");
    if io::stdout().is_terminal()
        && let Some((columns, code)) = qr_code(&made.address)
    {
        // Its lines would wrap, and nothing can read that.
        if terminal_columns().is_some_and(|has| has < columns) {
            println!("\nA window at least {columns} characters wide also shows a QR code.");
        } else {
            println!("\n{code}");
        }
    }
    println!(
        "\n{}\n\nIt works once, for 30 minutes. Waiting for the phone. Ctrl-C ends only the waiting.",
        made.address
    );

    let mut tried_at = None;
    loop {
        sleep(LOOK_EVERY).await;
        let db = db::open_existing(folder).await?;
        let check: Option<OutsideCheck> =
            sqlx::query_as("SELECT * FROM outside_check WHERE token_hash = ?")
                .bind(&hash[..])
                .fetch_optional(&*db)
                .await?;
        db.close().await;
        let check = check.context(
            "this link doesn't work any more: there is a newer check, or a backup was restored",
        )?;
        if let Some(over) = check.passed_over {
            println!(
                "It works. A device reached your server from outside your home, {}",
                match over {
                    Over::Ipv4 => "over IPv4.",
                    Over::Ipv6 =>
                        "over IPv6. Some networks don't have that yet, and people there may not get in.",
                }
            );
            return Ok(());
        }
        if check.tried_at != tried_at {
            tried_at = check.tried_at;
            println!(
                "{}",
                if check.tried_from == Some(Place::Home) {
                    "A device at home opened it. Switch its Wi-Fi off, then press Try again. The link still works."
                } else {
                    "A device opened it, but the server can't tell where that is. Switch its Wi-Fi off, then press Try again. If this comes with Wi-Fi off too, the server can't see where visitors come from, and this check can't pass."
                }
            );
        }
        if check.ends_at <= clock::now() {
            bail!(
                "nobody opened the link from outside in 30 minutes. If a phone with Wi-Fi off couldn't open it, run `rustfin outside-access status`. If you just changed the settings, restart the server first"
            );
        }
    }
}

/// For a terminal, dark on light whatever its own colors are: many scanners can't read the opposite. None:
/// the address is too long for one. With how many characters a line has.
fn qr_code(text: &str) -> Option<(usize, String)> {
    // Nothing gets torn or dirty on a screen, and less repair data makes a smaller code.
    let code = QrCode::with_error_correction_level(text, EcLevel::L).ok()?;
    let code = code.render::<Dense1x2>().build();
    let columns = code.lines().next()?.chars().count();
    let lines = code
        .lines()
        .map(|line| format!("\x1b[38;5;16;48;5;231m{line}\x1b[0m\n"));
    Some((columns, lines.collect()))
}

/// None: the terminal doesn't say.
fn terminal_columns() -> Option<usize> {
    let mut size = libc::winsize {
        ws_row: 0,
        ws_col: 0,
        ws_xpixel: 0,
        ws_ypixel: 0,
    };
    // SAFETY: it only fills `size`.
    let done = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ, &mut size) };
    (done == 0 && size.ws_col > 0).then_some(size.ws_col.into())
}

#[cfg(test)]
mod tests {
    use serde_json::{Value, json};

    use super::*;
    use crate::{
        router::Sharing,
        settings::Http,
        testing::{Answer, TestServer},
        tries::WRONG_HERE,
    };

    const AT_HOME: [u8; 4] = [192, 168, 77, 5];
    const OUTSIDE: [u8; 4] = [198, 51, 100, 7];
    const HOME_FROM_OUTSIDE: Ipv4Addr = Ipv4Addr::new(203, 0, 113, 9);
    const SERVER: &str = "https://films.example.com";

    async fn server() -> (TestServer, String) {
        let settings = Http {
            public_address: Some(SERVER.into()),
            ..Http::default()
        };
        let server = TestServer::with(&settings).await;
        // Otherwise it would ask the internet.
        let outside = &server.app.outside;
        outside.has_seen_ipv4(HOME_FROM_OUTSIDE, Sharing::Own);
        let admin = server.admin().await;
        (server, admin)
    }

    /// Starts a check and returns the secret of its link.
    async fn start(server: &TestServer, admin: &str) -> String {
        let made = server
            .ask(admin, "POST /v1/outside-access/check", Value::Null)
            .await;
        assert_eq!(made.status, 201, "{}", made.body);
        let address = made.body["address"].as_str().unwrap();
        let secret = address.strip_prefix(&format!("{SERVER}/outside-check#"));
        secret.unwrap().to_owned()
    }

    async fn open(server: &TestServer, from: [u8; 4], secret: &str) -> Answer {
        let sent = json!({"secret": secret});
        let what = "POST /v1/outside-access/check/answer";
        server.ask_from(from, what, sent, &[]).await
    }

    async fn now(server: &TestServer, admin: &str) -> Value {
        let what = "GET /v1/outside-access/check";
        server.ask(admin, what, Value::Null).await.body
    }

    fn error(answer: &Answer) -> (u16, &str) {
        let error = answer.body["error"].as_str();
        (answer.status, error.unwrap_or_default())
    }

    #[tokio::test]
    async fn only_a_visit_from_outside_uses_the_link_up() {
        let (server, admin) = server().await;
        assert_eq!(now(&server, &admin).await["error"], "not_found");
        let secret = start(&server, &admin).await;
        let ends_at = server.app.clock.now() + LASTS;
        let look = async || {
            let check = now(&server, &admin).await;
            assert!((ends_at - 60_000..=ends_at).contains(&check["ends_at"].as_i64().unwrap()));
            let is_at = |name: &str| check[name].is_i64();
            (is_at("tried_at"), is_at("passed_at"), check)
        };
        // A router that hides where its visitors come from looks like this one: an address nobody has.
        // Some routers show a device at home with the home's own public address.
        for (from, seen) in [
            (AT_HOME, "home"),
            (HOME_FROM_OUTSIDE.octets(), "home"),
            ([100, 100, 1, 2], "not_sure"),
        ] {
            for _ in 0..2 {
                let answer = open(&server, from, &secret).await;
                assert_eq!(answer.body, json!({"from": seen, "over": "ipv4"}));
                let (tried, passed, check) = look().await;
                assert!(tried && !passed);
                assert_eq!(check["tried_from"], seen);
            }
        }
        // Two at once.
        let (one, two) = tokio::join!(
            open(&server, OUTSIDE, &secret),
            open(&server, OUTSIDE, &secret)
        );
        let (good, bad) = if one.status == 200 {
            (one, two)
        } else {
            (two, one)
        };
        assert_eq!(good.body, json!({"from": "outside", "over": "ipv4"}));
        assert_eq!(error(&bad), (409, "link_ended"));
        let (_, passed, check) = look().await;
        assert!(passed && check["passed_over"] == "ipv4");
        for from in [AT_HOME, OUTSIDE] {
            let again = open(&server, from, &secret).await;
            assert_eq!(error(&again), (409, "link_ended"));
        }
        assert_eq!(now(&server, &admin).await, check);
    }

    #[tokio::test]
    async fn a_link_ends_after_30_minutes_or_with_a_newer_check() {
        let (server, admin) = server().await;
        let old = start(&server, &admin).await;
        open(&server, AT_HOME, &old).await;
        let new = start(&server, &admin).await;
        assert_eq!(now(&server, &admin).await["tried_at"], Value::Null);
        let replaced = open(&server, OUTSIDE, &old).await;
        assert_eq!(error(&replaced), (404, "not_found"));
        let minutes = |n: u64| server.app.clock.move_on(Duration::from_secs(n * 60));
        minutes(29);
        assert_eq!(open(&server, AT_HOME, &new).await.status, 200);
        minutes(1);
        for from in [AT_HOME, OUTSIDE] {
            let late = open(&server, from, &new).await;
            assert_eq!(error(&late), (409, "link_ended"));
        }
        assert_eq!(now(&server, &admin).await["passed_at"], Value::Null);
    }

    #[tokio::test]
    async fn wrong_links_wait_and_the_right_one_does_not() {
        let (server, admin) = server().await;
        let secret = start(&server, &admin).await;
        for _ in 0..WRONG_HERE {
            let wrong = open(&server, OUTSIDE, "rf_o_made-up").await;
            assert_eq!(error(&wrong), (404, "not_found"));
        }
        let wrong = open(&server, OUTSIDE, "rf_o_made-up").await;
        assert_eq!(error(&wrong), (429, "too_many_requests"));
        assert_eq!(open(&server, OUTSIDE, &secret).await.status, 200);
    }

    #[tokio::test]
    async fn without_an_address_for_people_outside_there_is_no_check() {
        let server = TestServer::new().await;
        let admin = server.admin().await;
        let made = server
            .ask(&admin, "POST /v1/outside-access/check", Value::Null)
            .await;
        assert_eq!(error(&made), (409, "conflict"));
        assert_eq!(made.body["message"], NO_ADDRESS);
    }

    #[test]
    fn whoever_may_be_at_home_does_not_count_as_outside() {
        let own = [OwnAddress {
            address: "2001:db8:1:2::10".parse().unwrap(),
            interface: "eth0".into(),
            interface_number: 2,
            flags: 0,
        }];
        let seen_as = |is_shared, before| {
            Some(SeenIpv4 {
                address: HOME_FROM_OUTSIDE,
                is_shared,
                before,
            })
        };
        let home = seen_as(false, None);
        let with = |home, address: &str, seen, own| {
            let address = address.parse().unwrap();
            let visitor = Visitor {
                address,
                https: true,
                place: seen,
            };
            place(&visitor, home, own)
        };
        let of = |address: &str, seen, own| with(home, address, seen, own);
        for (address, expected) in [
            ("198.51.100.7", Place::Outside),
            // The home's own public address.
            ("203.0.113.9", Place::Home),
            // Tailscale's, whose devices can be anywhere.
            ("100.100.1.2", Place::NotSure),
            ("fd7a:115c:a1e0::5", Place::NotSure),
            ("2001:db8:2:2::5", Place::Outside),
            ("2001:db8:1:2::5", Place::Home),
            // A guest network at home, or a neighbour.
            ("2001:db8:1:ff::5", Place::NotSure),
        ] {
            let outside = of(address, Place::Outside, Some(&own));
            assert_eq!(outside, expected, "{address}");
            for seen in [Place::Home, Place::NotSure] {
                assert_eq!(of(address, seen, Some(&own)), seen, "{address}");
            }
        }
        // Others have the address too, or nobody knows it.
        let before = Ipv4Addr::from(OUTSIDE);
        for (home, address, expected) in [
            (seen_as(true, None), "203.0.113.9", Place::NotSure),
            (seen_as(true, None), "198.51.100.7", Place::Outside),
            (None, "198.51.100.7", Place::NotSure),
            // The home had it before.
            (seen_as(false, Some(before)), "198.51.100.7", Place::NotSure),
            (seen_as(false, Some(before)), "198.51.100.8", Place::Outside),
        ] {
            let seen = with(home, address, Place::Outside, Some(&own));
            assert_eq!(seen, expected, "{address}");
        }
        // Nobody can read this machine's IPv6 addresses, or it has none.
        for own in [None, Some(&[][..])] {
            let unknown = of("2001:db8:2:2::5", Place::Outside, own);
            assert_eq!(unknown, Place::NotSure);
        }
        assert_eq!(of("198.51.100.7", Place::Outside, None), Place::Outside);
    }
}
