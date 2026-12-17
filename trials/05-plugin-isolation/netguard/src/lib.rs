//! Permission-checked HTTP GET that both trial hosts hand to plugins.
//!
//! A plugin gets internet access only to the sites it asked for at install.
//! Every hop of a redirect chain is checked again, and every address a name
//! resolves to is checked against home-network and other private ranges
//! (unless that site was granted home-network access). The connection is then
//! pinned to the checked addresses, so a second DNS answer cannot swap in a
//! private address between the check and the connect.

use std::io::Read;
use std::net::{IpAddr, SocketAddr, ToSocketAddrs};
use std::time::Duration;

use reqwest::Url;
use reqwest::blocking::Client;
use reqwest::redirect::Policy;

pub mod test_support;

const MAX_HOPS: usize = 5;
const MAX_BODY: u64 = 1 << 20;

/// What a plugin was granted at install.
#[derive(Clone, Debug, Default)]
pub struct Grant {
    /// Exact host names the plugin may reach. Empty means no internet.
    pub sites: Vec<String>,
    /// Sites from `sites` that may point at home-network addresses.
    pub home_network: Vec<String>,
}

type Resolver = dyn Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync;

/// The host side of a plugin's `http_get`.
pub struct Guard {
    grant: Grant,
    resolve: Box<Resolver>,
}

impl Guard {
    pub fn new(grant: Grant) -> Self {
        Self::with_resolver(grant, |host| {
            Ok((host, 0).to_socket_addrs()?.map(|a| a.ip()).collect())
        })
    }

    /// Tests use this to map made-up names to chosen addresses.
    pub fn with_resolver(
        grant: Grant,
        resolve: impl Fn(&str) -> std::io::Result<Vec<IpAddr>> + Send + Sync + 'static,
    ) -> Self {
        Self {
            grant,
            resolve: Box::new(resolve),
        }
    }

    /// Fetch `url` as text, or say why not. Errors that start with "denied:"
    /// are permission refusals; anything else is a network failure.
    pub fn get(&self, url: &str) -> Result<String, String> {
        let mut url = Url::parse(url).map_err(|e| format!("denied: bad url: {e}"))?;
        for _ in 0..=MAX_HOPS {
            let addrs = self.check(&url)?;
            let host = url.host_str().unwrap_or_default().to_string();
            // WHY no automatic redirects: reqwest would follow them before we
            // could check the new site, so each hop comes back here instead.
            let client = Client::builder()
                .redirect(Policy::none())
                .no_proxy()
                .timeout(Duration::from_secs(10))
                .resolve_to_addrs(&host, &addrs)
                .build()
                .map_err(|e| e.to_string())?;
            let resp = client.get(url.clone()).send().map_err(|e| e.to_string())?;
            if resp.status().is_redirection() {
                let location = resp
                    .headers()
                    .get(reqwest::header::LOCATION)
                    .and_then(|v| v.to_str().ok())
                    .ok_or("redirect without a location")?;
                url = url
                    .join(location)
                    .map_err(|e| format!("denied: bad redirect: {e}"))?;
                continue;
            }
            let mut body = String::new();
            resp.take(MAX_BODY)
                .read_to_string(&mut body)
                .map_err(|e| e.to_string())?;
            return Ok(body);
        }
        Err("denied: too many redirects".into())
    }

    /// Check one hop and return the addresses it may connect to.
    fn check(&self, url: &Url) -> Result<Vec<SocketAddr>, String> {
        if !matches!(url.scheme(), "http" | "https") {
            return Err(format!("denied: scheme {} not allowed", url.scheme()));
        }
        let host = url
            .host_str()
            .ok_or("denied: no host")?
            .trim_start_matches('[')
            .trim_end_matches(']')
            .to_ascii_lowercase();
        if !self
            .grant
            .sites
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&host))
        {
            return Err(format!("denied: {host} is not an allowed site"));
        }
        let ips = match host.parse::<IpAddr>() {
            Ok(ip) => vec![ip],
            Err(_) => (self.resolve)(&host).map_err(|e| format!("dns: {e}"))?,
        };
        if ips.is_empty() {
            return Err(format!("dns: no addresses for {host}"));
        }
        let home_ok = self
            .grant
            .home_network
            .iter()
            .any(|s| s.eq_ignore_ascii_case(&host));
        // Refuse if any answer is private: a name that returns a mix could
        // otherwise be used to reach the home network.
        if let Some(ip) = ips
            .iter()
            .find(|ip| reqwest_ssrf_guard::is_local_network(**ip))
            && !home_ok
        {
            return Err(format!(
                "denied: {host} points at home-network address {ip}"
            ));
        }
        let port = url.port_or_known_default().unwrap_or(0);
        Ok(ips
            .into_iter()
            .map(|ip| SocketAddr::new(ip, port))
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use test_support::{fake_dns, serve};

    fn guard() -> Guard {
        Guard::with_resolver(
            Grant {
                sites: [
                    "allowed.test",
                    "lan.test",
                    "ten.test",
                    "meta.test",
                    "v6.test",
                    "mapped.test",
                    "mixed.test",
                    "127.0.0.1",
                ]
                .map(String::from)
                .to_vec(),
                home_network: vec!["allowed.test".into()],
            },
            fake_dns,
        )
    }

    #[test]
    fn allowed_site_and_allowed_redirect_work() {
        let port = serve();
        let g = guard();
        assert_eq!(
            g.get(&format!("http://allowed.test:{port}/ok")),
            Ok("hello".into())
        );
        assert_eq!(
            g.get(&format!("http://allowed.test:{port}/to-self")),
            Ok("hello".into())
        );
    }

    #[test]
    fn refuses_sites_not_granted_and_private_addresses() {
        let port = serve();
        let g = guard();
        for url in [
            format!("http://other.test:{port}/ok"),  // not an allowed site
            format!("http://lan.test:{port}/ok"),    // 192.168.x
            format!("http://ten.test:{port}/ok"),    // 10.x
            format!("http://meta.test:{port}/ok"),   // 169.254.169.254
            format!("http://v6.test:{port}/ok"),     // ::1
            format!("http://mapped.test:{port}/ok"), // ::ffff:127.0.0.1
            format!("http://mixed.test:{port}/ok"),  // public + 10.x
            format!("http://127.0.0.1:{port}/ok"),   // listed, not granted home
            format!("http://[::1]:{port}/ok"),       // IP literal, not listed
            "file:///etc/hostname".to_string(),
        ] {
            let got = g.get(&url);
            assert!(
                matches!(&got, Err(e) if e.starts_with("denied:")),
                "{url} gave {got:?}"
            );
        }
    }

    #[test]
    fn refuses_redirects_to_disallowed_or_private_sites() {
        let port = serve();
        let g = guard();
        for path in ["to-other", "to-loopback-ip", "to-lan", "to-meta"] {
            let got = g.get(&format!("http://allowed.test:{port}/{path}"));
            assert!(
                matches!(&got, Err(e) if e.starts_with("denied:")),
                "{path} gave {got:?}"
            );
        }
    }

    #[test]
    fn no_grant_means_no_internet() {
        let port = serve();
        let g = Guard::with_resolver(Grant::default(), fake_dns);
        let got = g.get(&format!("http://allowed.test:{port}/ok"));
        assert!(
            matches!(&got, Err(e) if e.starts_with("denied:")),
            "{got:?}"
        );
    }
}
