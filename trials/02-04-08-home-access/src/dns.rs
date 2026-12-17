// Cloudflare DNS API client (DNS-only records, never proxied) and random hostname labels.
use rand::Rng;
use serde::Deserialize;
use serde_json::{Value, json};

/// Every record this tool makes carries this comment, so `dns delete` removes exactly those.
pub const TAG: &str = "rustfin-trial";

/// A random label like `k3f9q2xw`: 8 characters, lowercase letters and digits, starting with a
/// letter. Random labels keep test hostnames unguessable; the wildcard certificate keeps them
/// out of Certificate Transparency logs.
pub fn random_label() -> String {
    const ALNUM: &[u8] = b"abcdefghijklmnopqrstuvwxyz0123456789";
    let mut rng = rand::rng();
    let mut s = String::with_capacity(8);
    s.push((b'a' + rng.random_range(0..26)) as char);
    for _ in 1..8 {
        s.push(ALNUM[rng.random_range(0..ALNUM.len())] as char);
    }
    s
}

pub struct Cloudflare {
    http: reqwest::Client,
    base: String,
    token: String,
    zone_id: String,
}

#[derive(Debug, Deserialize)]
pub struct Record {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub name: String,
    pub content: String,
}

impl Cloudflare {
    pub const API: &'static str = "https://api.cloudflare.com/client/v4";

    /// Looks up the zone. The token is only ever sent in the Authorization header, never printed.
    pub async fn connect(base: &str, token: String, zone: &str) -> anyhow::Result<Self> {
        let mut cf = Self {
            http: reqwest::Client::new(),
            base: base.trim_end_matches('/').to_string(),
            token,
            zone_id: String::new(),
        };
        let v = cf
            .call(reqwest::Method::GET, &format!("/zones?name={zone}"), None)
            .await?;
        cf.zone_id = v["result"][0]["id"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("zone not found for this token"))?
            .to_string();
        Ok(cf)
    }

    async fn call(
        &self,
        method: reqwest::Method,
        path: &str,
        body: Option<Value>,
    ) -> anyhow::Result<Value> {
        let mut req = self
            .http
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(&self.token);
        if let Some(b) = body {
            req = req.json(&b);
        }
        let rsp = req.send().await?;
        let status = rsp.status();
        let v: Value = rsp.json().await.unwrap_or(Value::Null);
        if !status.is_success() || v["success"] != Value::Bool(true) {
            // Cloudflare's error list never echoes the token.
            anyhow::bail!("Cloudflare API {status}: {}", v["errors"]);
        }
        Ok(v)
    }

    /// Creates a record. Always `proxied: false`: Cloudflare's proxy must never carry video
    /// (its terms restrict it), and a proxied record would hide the home address the trial tests.
    pub async fn create(&self, kind: &str, name: &str, content: &str) -> anyhow::Result<Record> {
        let mut body = json!({
            "type": kind, "name": name, "content": content, "ttl": 60, "comment": TAG,
        });
        if kind != "TXT" {
            body["proxied"] = Value::Bool(false);
        }
        let v = self
            .call(
                reqwest::Method::POST,
                &format!("/zones/{}/dns_records", self.zone_id),
                Some(body),
            )
            .await?;
        Ok(serde_json::from_value(v["result"].clone())?)
    }

    pub async fn find(&self, kind: &str, name: &str) -> anyhow::Result<Vec<Record>> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!(
                    "/zones/{}/dns_records?type={kind}&name={name}",
                    self.zone_id
                ),
                None,
            )
            .await?;
        Ok(serde_json::from_value(v["result"].clone())?)
    }

    pub async fn tagged(&self) -> anyhow::Result<Vec<Record>> {
        let v = self
            .call(
                reqwest::Method::GET,
                &format!(
                    "/zones/{}/dns_records?comment.exact={TAG}&per_page=100",
                    self.zone_id
                ),
                None,
            )
            .await?;
        Ok(serde_json::from_value(v["result"].clone())?)
    }

    pub async fn update(&self, id: &str, content: &str) -> anyhow::Result<()> {
        self.call(
            reqwest::Method::PATCH,
            &format!("/zones/{}/dns_records/{id}", self.zone_id),
            Some(json!({ "content": content, "proxied": false })),
        )
        .await?;
        Ok(())
    }

    pub async fn delete(&self, id: &str) -> anyhow::Result<()> {
        self.call(
            reqwest::Method::DELETE,
            &format!("/zones/{}/dns_records/{id}", self.zone_id),
            None,
        )
        .await?;
        Ok(())
    }

    /// DDNS: points the A record for `name` at `ip`, creating it if needed. Returns true when
    /// something changed.
    pub async fn upsert_a(&self, name: &str, ip: &str) -> anyhow::Result<bool> {
        let found = self.find("A", name).await?;
        match found.first() {
            Some(r) if r.content == ip => Ok(false),
            Some(r) => self.update(&r.id, ip).await.map(|_| true),
            None => self.create("A", name, ip).await.map(|_| true),
        }
    }
}

/// Reads the TXT values for a name through DNS over HTTPS, to see when an ACME record is visible.
pub async fn txt_values(name: &str) -> Vec<String> {
    let url = format!("https://cloudflare-dns.com/dns-query?name={name}&type=TXT");
    let Ok(rsp) = reqwest::Client::new()
        .get(url)
        .header("accept", "application/dns-json")
        .send()
        .await
    else {
        return vec![];
    };
    let v: Value = rsp.json().await.unwrap_or(Value::Null);
    v["Answer"]
        .as_array()
        .map(|a| {
            a.iter()
                .filter_map(|r| r["data"].as_str())
                .map(|s| s.trim_matches('"').to_string())
                .collect()
        })
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn labels_are_valid_dns_labels() {
        for _ in 0..1000 {
            let l = random_label();
            assert_eq!(l.len(), 8);
            assert!(l.as_bytes()[0].is_ascii_lowercase(), "{l}");
            assert!(
                l.bytes()
                    .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit()),
                "{l}"
            );
        }
    }

    #[test]
    fn labels_do_not_repeat_and_use_the_whole_alphabet() {
        let labels: Vec<String> = (0..2000).map(|_| random_label()).collect();
        let unique: std::collections::HashSet<&String> = labels.iter().collect();
        assert_eq!(unique.len(), labels.len());
        // Every character appears somewhere after the first position: no stuck bits.
        let seen: std::collections::HashSet<u8> =
            labels.iter().flat_map(|l| l.bytes().skip(1)).collect();
        assert_eq!(seen.len(), 36);
        let firsts: std::collections::HashSet<u8> =
            labels.iter().map(|l| l.as_bytes()[0]).collect();
        assert_eq!(firsts.len(), 26);
    }
}
