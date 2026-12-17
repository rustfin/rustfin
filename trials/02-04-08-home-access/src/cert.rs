// Wildcard certificate through ACME DNS-01 (instant-acme), with the TXT records written through Cloudflare.
use std::path::Path;
use std::time::{Duration, Instant};

use instant_acme::{
    Account, AuthorizationStatus, ChallengeType, Identifier, LetsEncrypt, NewAccount, NewOrder,
    OrderStatus, RetryPolicy,
};

use crate::dns::{Cloudflare, Record, txt_values};

pub fn directory(production: bool) -> &'static str {
    if production {
        LetsEncrypt::Production.url()
    } else {
        LetsEncrypt::Staging.url()
    }
}

async fn new_account(production: bool) -> anyhow::Result<Account> {
    let (account, _) = Account::builder()?
        .create(
            &NewAccount {
                contact: &[],
                terms_of_service_agreed: true,
                only_return_existing: false,
            },
            directory(production).to_owned(),
            None,
        )
        .await?;
    Ok(account)
}

/// Makes a throwaway ACME account and returns its URL: proves the client reaches the
/// certificate authority without needing any domain.
pub async fn account_only(production: bool) -> anyhow::Result<String> {
    Ok(new_account(production).await?.id().to_string())
}

/// Gets a certificate for `*.zone` and `zone` and writes `fullchain.pem` and `privkey.pem` into
/// `out`. Only wildcard names are requested, so the Certificate Transparency logs never show a
/// test hostname. The TXT records are removed afterwards, also on failure.
pub async fn wildcard(
    cf: &Cloudflare,
    zone: &str,
    production: bool,
    out: &Path,
) -> anyhow::Result<()> {
    let account = new_account(production).await?;
    let ids = [
        Identifier::Dns(format!("*.{zone}")),
        Identifier::Dns(zone.to_string()),
    ];
    let mut order = account.new_order(&NewOrder::new(&ids)).await?;

    let txt_name = format!("_acme-challenge.{zone}");
    let mut made: Vec<Record> = Vec::new();
    let result = async {
        // Both names share one TXT name, so both values must be in place before either
        // challenge is marked ready.
        let mut values = Vec::new();
        let mut auths = order.authorizations();
        while let Some(a) = auths.next().await {
            let mut a = a?;
            if a.status == AuthorizationStatus::Valid {
                continue;
            }
            let ch = a
                .challenge(ChallengeType::Dns01)
                .ok_or_else(|| anyhow::anyhow!("no dns-01 challenge offered"))?;
            values.push(ch.key_authorization().dns_value());
        }
        for v in &values {
            made.push(cf.create("TXT", &txt_name, v).await?);
        }
        eprintln!(
            "waiting for {} TXT record(s) to show in public DNS",
            values.len()
        );
        let deadline = Instant::now() + Duration::from_secs(180);
        loop {
            let seen = txt_values(&txt_name).await;
            if values.iter().all(|v| seen.contains(v)) {
                break;
            }
            if Instant::now() > deadline {
                eprintln!("records not visible after 3 minutes, trying anyway");
                break;
            }
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
        let mut auths = order.authorizations();
        while let Some(a) = auths.next().await {
            let mut a = a?;
            if a.status == AuthorizationStatus::Valid {
                continue;
            }
            if let Some(mut ch) = a.challenge(ChallengeType::Dns01) {
                ch.set_ready().await?;
            }
        }
        let status = order.poll_ready(&RetryPolicy::default()).await?;
        if status != OrderStatus::Ready {
            anyhow::bail!("order not ready: {status:?}");
        }
        let key = order.finalize().await?;
        let chain = order.poll_certificate(&RetryPolicy::default()).await?;
        std::fs::create_dir_all(out)?;
        std::fs::write(out.join("fullchain.pem"), chain)?;
        write_private(&out.join("privkey.pem"), key.as_bytes())?;
        Ok(())
    }
    .await;
    for r in &made {
        if let Err(e) = cf.delete(&r.id).await {
            eprintln!("could not remove TXT record {}: {e}", r.name);
        }
    }
    result
}

#[cfg(unix)]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    use std::os::unix::fs::OpenOptionsExt;
    std::fs::OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o600)
        .open(path)?
        .write_all(bytes)
}

#[cfg(not(unix))]
fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    std::fs::write(path, bytes)
}
