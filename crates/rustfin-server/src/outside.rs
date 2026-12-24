//! Outside access: how the server is reached from the internet, and `rustfin outside-access`.
#![expect(
    dead_code,
    reason = "the parts that open the port and check it from outside come next"
)]

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use anyhow::{Result, ensure};
use serde_json::json;

use crate::{
    db,
    edit_settings::Running,
    https::{self, Problem},
    router::Home,
    settings::{self, OutsideAccess, Settings},
};

const SETTING: &str = "https.outside_access";

/// What the server's name leads to, and so which DNS records there should be.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Leads {
    /// This machine's address at home. Nobody gets in from outside through it.
    Home,
    /// The home's own public IPv4 address. The second name then leads to this machine at home.
    Ipv4(Ipv4Addr),
    /// This machine's public IPv6 address. Over IPv4 the name still leads to it at home.
    Ipv6(Ipv6Addr),
}

pub struct Outside {
    settings: settings::Https,
}

impl Outside {
    pub fn new(settings: &Settings) -> Self {
        Self {
            settings: settings.https.clone(),
        }
    }

    /// What the owner wants, in the settings the server runs with.
    pub fn mode(&self) -> OutsideAccess {
        self.settings.outside_access
    }

    /// Where to open the server from outside, such as `https://tv.example.com:8421`. None: the mode is
    /// `off`. It says nothing about whether anyone gets in there now.
    pub fn address(&self) -> Option<String> {
        if self.mode() == OutsideAccess::Off {
            return None;
        }
        let name = self.settings.name.as_deref()?;
        Some(https::address(name, self.settings.port))
    }

    /// The server's own names: `https.name`, and unless the mode is `off` the second one, also while no DNS
    /// record leads there.
    pub fn names(&self) -> Vec<String> {
        let Some(name) = &self.settings.name else {
            return Vec::new();
        };
        let second = (self.mode() != OutsideAccess::Off).then(|| second_name(name));
        [name.clone()].into_iter().chain(second).collect()
    }

    /// The home's own public IPv4 address, as last seen. None: it has none of its own, or nobody knows yet.
    pub fn public_ipv4(&self) -> Option<Ipv4Addr> {
        None
    }

    /// Where the server's name should lead now.
    pub fn leads(&self) -> Leads {
        Leads::Home
    }
}

/// `tv-home.example.com` for `tv.example.com`: beside it, so that the same certificate is for both.
pub fn second_name(name: &str) -> String {
    name.replacen('.', "-home.", 1)
}

/// `rustfin outside-access on`, `off` and `by-hand`. Also while the server runs.
#[tokio::main(flavor = "current_thread")]
pub async fn change_mode(settings: Settings, mode: OutsideAccess) -> Result<()> {
    let https = &settings.https;
    let running = Running::new(&settings);
    ensure!(
        !running.is_from_variable(SETTING)?,
        "a variable sets {SETTING}, and it wins over what this command would save. Change it there, or take the variable away"
    );
    let address = https.name.as_deref();
    let address = address.map(|name| https::address(name, https.port));
    ensure!(
        address.is_some() || mode == OutsideAccess::Off,
        "the server has no name yet. Set up HTTPS first: rustfin https"
    );
    let db = db::open_existing(&settings.folders.config).await?;
    running
        .change_by_command(&db, SETTING, &json!(mode))
        .await?;
    db.close().await;

    let (address, port) = (address.unwrap_or_default(), https.port);
    match mode {
        OutsideAccess::On => println!(
            "Saved. Restart the server: it then asks your router to let TCP port {port} in. Once that works, anyone on the internet can reach the sign-in page at {address}, so everyone with an account needs a good password."
        ),
        OutsideAccess::Off => println!(
            "Saved. Restart the server: as it stops, it closes the port that it opened on your router. Until then that port stays open. If you opened one on the router yourself, close it there."
        ),
        OutsideAccess::ByHand => {
            println!("Saved. On your router, let these in:");
            let home = https::home_address(https);
            let to = home.map_or("this machine's address at home".to_owned(), |home| {
                home.to_string()
            });
            println!("  over IPv4: TCP port {port}, to {to}, port {port}");
            if let Some(address) = own_ipv6() {
                println!("  over IPv6: TCP port {port}, to {address}");
            }
            println!(
                "Then restart the server. It asks the router for nothing. Once that works, anyone on the internet can reach the sign-in page at {address}, so everyone with an account needs a good password."
            );
            if home.is_none() {
                println!("{}", Problem::HomeAddressUnknown.message());
            }
        }
    }
    Ok(())
}

/// This machine's public IPv6 address that stays, if the server can know it.
fn own_ipv6() -> Option<IpAddr> {
    let home = https::knows_own_addresses().then(Home::read)?;
    Some(home.ok()?.ipv6?.address)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{settings::Http, testing};

    #[test]
    fn the_names_and_the_address_follow_the_mode() {
        let folder = tempfile::tempdir().unwrap();
        let mut settings = testing::settings(folder.path(), &Http::default());
        let mut of = |name: Option<&str>, port, mode| {
            settings.https.name = name.map(Into::into);
            settings.https.port = port;
            settings.https.outside_access = mode;
            let outside = Outside::new(&settings);
            (outside.names(), outside.address())
        };
        let name = "tv.example.com";
        assert_eq!(of(None, 8421, OutsideAccess::Off), (vec![], None));
        let off = of(Some(name), 8421, OutsideAccess::Off);
        assert_eq!(off, (vec![name.to_owned()], None));
        for mode in [OutsideAccess::On, OutsideAccess::ByHand] {
            for (port, address) in [
                (8421, "https://tv.example.com:8421"),
                (443, "https://tv.example.com"),
            ] {
                let (names, shown) = of(Some(name), port, mode);
                assert_eq!(names, [name, "tv-home.example.com"]);
                assert_eq!(shown.as_deref(), Some(address));
            }
        }
    }
}
