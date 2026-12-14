use super::{codec::Result, id::EntityId};
use crate::network::Network;
use hiero_sdk::{Client, Hbar, PrivateKey};
use std::{collections::BTreeMap, time::Duration};

/// `HEDERA_MAX_TRANSACTION_FEE_TINYBARS` when unset: 1 HBAR. `/health/ready`
/// counts one settle per `max_fee` of sponsor balance, and the low-balance
/// alarm (`terraform/environments/production/alerts.tf`) is derived from it.
pub const DEFAULT_MAX_TRANSACTION_FEE_TINYBARS: u64 = 100_000_000;

#[derive(Clone)]
pub struct Config {
    pub network: Network,
    pub account: EntityId,
    pub key: PrivateKey,
    pub mirror: url::Url,
    pub assets: BTreeMap<EntityId, u8>,
    pub max_fee: u64,
    pub daily_budget: u64,
    pub settle_timeout: Duration,
    pub table: String,
    pub admissions: bool,
}
/// The variable that switches new Hedera admissions on `network`:
/// `HEDERA_ADMISSIONS_ENABLED_MAINNET` or `HEDERA_ADMISSIONS_ENABLED_TESTNET`.
pub(crate) fn admissions_variable(network: Network) -> String {
    let suffix = if network.is_testnet() {
        "TESTNET"
    } else {
        "MAINNET"
    };
    format!("HEDERA_ADMISSIONS_ENABLED_{suffix}")
}

/// Whether new Hedera admissions are on, from the raw value of
/// [`admissions_variable`]: on unless it says "false".
pub(crate) fn admissions_enabled(raw: Option<&str>) -> bool {
    raw != Some("false")
}

impl Config {
    pub fn payment_assets(network: Network, additional: Option<&str>) -> Result<BTreeMap<EntityId, u8>> {
        if additional.is_some_and(|s| !s.trim().is_empty()) {
            return Err("Hedera payments support native USDC only; additional tokens are disabled".into());
        }
        let usdc = if network.is_testnet() { "0.0.429274" } else { "0.0.456858" };
        Ok(BTreeMap::from([(usdc.parse()?, 6)]))
    }
    pub fn from_env(network: Network) -> Result<Option<Self>> {
        if !network.is_hedera() {
            return Err("not a Hedera network".into());
        }
        let suffix = if network.is_testnet() {
            "TESTNET"
        } else {
            "MAINNET"
        };
        if std::env::var(format!("HEDERA_ENABLED_{suffix}"))
            .ok()
            .as_deref()
            != Some("true")
        {
            return Ok(None);
        }
        let required = |name: &str| {
            std::env::var(name)
                .ok()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("missing {name}"))
        };
        let account: EntityId = required(&format!("HEDERA_ACCOUNT_ID_{suffix}"))?.parse()?;
        account.account()?;
        let key: PrivateKey = required(&format!("HEDERA_PRIVATE_KEY_{suffix}"))?
            .parse()
            .map_err(|_| "invalid Hedera private key (value redacted)")?;
        let other = if network.is_testnet() {
            "MAINNET"
        } else {
            "TESTNET"
        };
        if let Ok(value) = std::env::var(format!("HEDERA_PRIVATE_KEY_{other}")) {
            if let Ok(other) = value.parse::<PrivateKey>() {
                if other.public_key() == key.public_key() {
                    return Err("Hedera mainnet and testnet require distinct signing keys".into());
                }
            }
        }
        let mirror = std::env::var(format!("HEDERA_MIRROR_URL_{suffix}"))
            .unwrap_or_else(|_| {
                if network.is_testnet() {
                    "https://testnet.mirrornode.hedera.com/"
                } else {
                    "https://mainnet-public.mirrornode.hedera.com/"
                }
                .into()
            })
            .parse::<url::Url>()
            .map_err(|_| "invalid Hedera Mirror URL")?;
        if mirror.scheme() != "https"
            || mirror.host_str().is_none()
            || !mirror.username().is_empty()
            || mirror.password().is_some()
            || mirror.query().is_some()
            || mirror.fragment().is_some()
            || mirror.path() != "/"
        {
            return Err("Hedera Mirror URL must be an HTTPS origin without credentials".into());
        }
        // Product policy: native USDC is the only payment asset. HBAR funds
        // sponsor fees; it must not be re-enabled through the old FT override.
        let extra = std::env::var(format!("HEDERA_ADDITIONAL_TOKENS_{suffix}")).ok();
        let assets = Self::payment_assets(network, extra.as_deref())?;
        let number = |name: &str, fallback: u64| -> Result<u64> {
            std::env::var(name).map_or(Ok(fallback), |v| {
                v.parse().map_err(|_| format!("invalid {name}"))
            })
        };
        let max_fee = number(
            "HEDERA_MAX_TRANSACTION_FEE_TINYBARS",
            DEFAULT_MAX_TRANSACTION_FEE_TINYBARS,
        )?;
        let daily_budget = required(&format!("HEDERA_DAILY_BUDGET_TINYBARS_{suffix}"))?
            .parse::<u64>()
            .map_err(|_| "invalid Hedera daily budget")?;
        let timeout = number("HEDERA_SETTLEMENT_TIMEOUT_SECS", 45)?;
        if max_fee == 0
            || max_fee > i64::MAX as u64
            || daily_budget < max_fee
            || daily_budget > i64::MAX as u64
            || !(5..=60).contains(&timeout)
        {
            return Err("invalid Hedera fee, daily budget or settlement timeout".into());
        }
        Ok(Some(Self {
            network,
            account,
            key,
            mirror,
            assets,
            max_fee,
            daily_budget,
            settle_timeout: Duration::from_secs(timeout),
            table: required("HEDERA_SETTLEMENT_TABLE_NAME")?,
            admissions: admissions_enabled(
                std::env::var(admissions_variable(network)).ok().as_deref(),
            ),
        }))
    }
    pub fn client(&self) -> Client {
        let client = if self.network.is_testnet() {
            Client::for_testnet()
        } else {
            Client::for_mainnet()
        };
        // Never let a timeout/expiry create a NEW transaction ID. We also do
        // not install an SDK operator: only the explicitly inspected, persisted
        // bytes below may acquire the sponsor's signature.
        client.set_default_regenerate_transaction_id(false);
        client.set_default_max_transaction_fee(Hbar::from_tinybars(self.max_fee as i64));
        client.set_default_max_query_payment(Hbar::from_tinybars(0));
        client.set_request_timeout(Some(self.settle_timeout));
        client
    }
}

#[cfg(test)]
mod admissions_tests {
    use super::admissions_enabled;

    /// One name per network, built in one place.
    #[test]
    fn each_network_has_its_admissions_variable() {
        use super::admissions_variable;
        use crate::network::Network;
        assert_eq!(
            admissions_variable(Network::Hedera),
            "HEDERA_ADMISSIONS_ENABLED_MAINNET"
        );
        assert_eq!(
            admissions_variable(Network::HederaTestnet),
            "HEDERA_ADMISSIONS_ENABLED_TESTNET"
        );
    }

    /// New admissions are on unless the variable says exactly "false".
    #[test]
    fn admissions_are_off_only_when_the_variable_says_false() {
        assert!(admissions_enabled(None));
        assert!(admissions_enabled(Some("true")));
        assert!(admissions_enabled(Some("")));
        assert!(!admissions_enabled(Some("false")));
    }
}
