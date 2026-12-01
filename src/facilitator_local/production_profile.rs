//! `/supported` the way production builds it, for the tests that hold
//! `/supported` to what production published and to the signers it names.
//!
//! One offline provider for every network production builds a provider for,
//! the switches the production task definition sets, and the code that
//! answers `GET /supported`: each provider's own `supported()`,
//! [`FacilitatorLocal::supported`](super::FacilitatorLocal) and
//! `handlers::supported_body`. A view built from the helper functions that code
//! calls, instead of from the code itself, stayed green with a scheme, a
//! token, the NEAR escrow or a whole family gone from the answer.
//!
//! The switches are the values the production container receives, from
//! `tests/fixtures/production-task-environment.json`, which a terraform test
//! holds to the environment Terraform evaluates for that container: turning
//! one off in the Terraform fails that test until the fixture says so, and
//! then the guards check `/supported` against it.

use std::collections::{BTreeMap, BTreeSet, HashMap};

use alloy::signers::local::PrivateKeySigner;
use serde_json::Value;

use super::escrow_supported_tests::NoScreening;
use super::*;
use crate::chain::NetworkProvider;
use crate::network::NetworkFamily;
use crate::payment_operator::test_rpc::{Providers, ESCROW_FLAGS};

/// The switches `/supported` reads while it answers, each as the production
/// container receives it (unset when it receives none: the code's default).
const SWITCHES: [&str; 3] = ["ENABLE_UPTO", "ENABLE_PAYMENT_OPERATOR", "ENABLE_ZAMA"];

/// `/supported` as production builds it.
pub(crate) struct ProductionSupported {
    /// The `kinds` and `signers` `GET /supported` answers in production's
    /// profile. Not the rest of the body: `extensions` and
    /// `facilitatorReceipts` come from services that run beside the providers
    /// (DX402, the receipt store), and every declared x402r operator counts as
    /// verified, where production announces a canonical one only once its
    /// on-chain self-check passed.
    pub(crate) body: Value,
    /// Per network, the address its settles are signed with, derived from the
    /// key the test built the provider with -- never read back from the
    /// provider, whose answer is what is under test.
    pub(crate) signers_from_keys: HashMap<Network, String>,
    /// Every variable of the production task's environment the build read.
    pub(crate) variables_read: BTreeSet<String>,
}

/// `GET /supported` in production's profile:
///
/// - a provider for every network production builds one for: `exactServed`
///   in `config/supported_tokens.json`, which `scripts/network_copy.py --check`
///   holds to the Terraform's provider gates (an RPC URL, Hedera's switch);
/// - the NEAR escrow, Hedera's admissions and [`SWITCHES`] as the production
///   container receives them ([`TaskEnvironment`]);
/// - every declared x402r operator verified: which ones pass their on-chain
///   self-check is decided at runtime (`payment_operator::autoverify`), so a
///   guard counts all of them.
pub(crate) async fn production_supported() -> ProductionSupported {
    use crate::chain::near::escrow::NearEscrowConfig;
    use crate::payment_operator::addresses::{OperatorAddresses, ESCROW_NETWORKS};
    use crate::payment_operator::autoverify::{self, Verdict};

    let task = TaskEnvironment::production();
    let mainnet = PrivateKeySigner::random();
    let testnet = PrivateKeySigner::random();
    let (Providers(mut map), signers_from_keys) = every_network(&mainnet, &testnet).await;
    let catalog = crate::networks_json::CATALOG
        .as_ref()
        .expect("config/supported_tokens.json parses");
    map.retain(|network, _| {
        catalog
            .network(*network)
            .is_some_and(|meta| meta.exact_served)
    });

    let near_escrow = NearEscrowConfig::from_lookup(|name| task.get(name));
    for network in [Network::Near, Network::NearTestnet] {
        if let Some(NetworkProvider::Near(provider)) = map.remove(&network) {
            let provider = provider.with_escrow(
                near_escrow.clone(),
                Arc::new(crate::nonce_store::MemoryNonceStore::new()),
                Arc::new(|| 0u64),
            );
            map.insert(network, NetworkProvider::Near(provider));
        }
    }
    for network in [Network::Hedera, Network::HederaTestnet] {
        let suffix = if network.is_testnet() {
            "TESTNET"
        } else {
            "MAINNET"
        };
        // As `chain::hedera::config` reads it: on unless it says "false".
        let admissions = task
            .get(&format!("HEDERA_ADMISSIONS_ENABLED_{suffix}"))
            .as_deref()
            != Some("false");
        if let Some(NetworkProvider::Hedera(provider)) = map.remove(&network) {
            map.insert(
                network,
                NetworkProvider::Hedera(provider.with_admissions(admissions)),
            );
        }
    }

    let facilitator = FacilitatorLocal::new(
        Providers(map),
        Arc::new(Box::new(NoScreening) as Box<dyn ComplianceChecker>),
    );
    let operators: Vec<(Network, alloy::primitives::Address)> = ESCROW_NETWORKS
        .iter()
        .filter_map(|&network| OperatorAddresses::for_network(network).map(|a| (network, a)))
        .flat_map(|(network, a)| a.payment_operators.into_iter().map(move |op| (network, op)))
        .collect();
    let supported = {
        let _flags = ESCROW_FLAGS.lock().unwrap_or_else(|e| e.into_inner());
        for &(network, operator) in &operators {
            autoverify::set_for_test(network, operator, Some(Verdict::Verified));
        }
        let previous: Vec<(&str, Option<String>)> = SWITCHES
            .iter()
            .map(|name| (*name, std::env::var(name).ok()))
            .collect();
        for name in SWITCHES {
            match task.get(name) {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        let supported = facilitator.supported().await;
        for (name, value) in previous {
            match value {
                Some(value) => std::env::set_var(name, value),
                None => std::env::remove_var(name),
            }
        }
        for &(network, operator) in &operators {
            autoverify::set_for_test(network, operator, None);
        }
        supported.expect("/supported in production's profile")
    };
    ProductionSupported {
        body: crate::handlers::supported_body(supported, &facilitator.settle_signers()),
        signers_from_keys,
        variables_read: task.asked.into_inner(),
    }
}

/// One offline provider for every network this build knows, each family
/// built as production builds it (XRPL in relay mode, as production runs
/// it), and per network the address its settles are signed with, derived
/// from the key or account the provider was built with.
pub(crate) async fn every_network(
    mainnet: &PrivateKeySigner,
    testnet: &PrivateKeySigner,
) -> (Providers, HashMap<Network, String>) {
    let offline = "http://127.0.0.1:1/".to_string();
    let Providers(mut map) =
        super::spec_announcement_tests::every_evm_network(mainnet, testnet).await;
    let mut expected: HashMap<Network, String> = map
        .keys()
        .map(|n| {
            let key = if n.is_testnet() { testnet } else { mainnet };
            (*n, key.address().to_checksum(None))
        })
        .collect();
    for (index, &network) in Network::variants().iter().enumerate() {
        let provider = match NetworkFamily::from(network) {
            NetworkFamily::Evm => continue,
            NetworkFamily::Solana => {
                let keypair = solana_sdk::signature::Keypair::new();
                expected.insert(
                    network,
                    solana_sdk::signer::Signer::pubkey(&keypair).to_string(),
                );
                NetworkProvider::Solana(
                    crate::chain::solana::SolanaProvider::try_new(
                        keypair,
                        offline.clone(),
                        network,
                        200_000,
                        1_000_000,
                    )
                    .unwrap(),
                )
            }
            NetworkFamily::Near => {
                // The relayer is an account the provider is configured with,
                // and signs for with its key.
                let account = if network.is_testnet() {
                    "uvd-test.testnet"
                } else {
                    "uvd-test.near"
                };
                expected.insert(network, account.to_string());
                NetworkProvider::Near(
                    crate::chain::near::NearProvider::try_new(
                        near_crypto::SecretKey::from_random(near_crypto::KeyType::ED25519),
                        account.to_string(),
                        offline.clone(),
                        network,
                    )
                    .unwrap(),
                )
            }
            NetworkFamily::Stellar => {
                let seed = [index as u8 + 1; 32];
                let public = ed25519_dalek::SigningKey::from_bytes(&seed)
                    .verifying_key()
                    .to_bytes();
                expected.insert(
                    network,
                    stellar_strkey::ed25519::PublicKey(public).to_string(),
                );
                NetworkProvider::Stellar(
                    crate::chain::stellar::StellarProvider::try_new(
                        stellar_strkey::ed25519::PrivateKey(seed).to_string(),
                        None,
                        network,
                    )
                    .unwrap(),
                )
            }
            NetworkFamily::Algorand => {
                let account = algonaut::transaction::account::Account::generate();
                expected.insert(network, account.address().to_string());
                NetworkProvider::Algorand(
                    crate::chain::algorand::AlgorandProvider::try_new(
                        account.mnemonic(),
                        Some(offline.clone()),
                        network,
                    )
                    .unwrap(),
                )
            }
            NetworkFamily::Sui => {
                // `SuiProvider::for_test` signs with the all-zero Ed25519 key.
                let keypair = sui_types::crypto::SuiKeyPair::from_bytes(&[0u8; 33])
                    .expect("the all-zero Ed25519 key");
                expected.insert(
                    network,
                    sui_types::base_types::SuiAddress::from(&keypair.public()).to_string(),
                );
                NetworkProvider::Sui(crate::chain::sui::SuiProvider::for_test(network))
            }
            NetworkFamily::Xrpl => NetworkProvider::Xrpl(
                crate::chain::xrpl::XrplProvider::try_new(None, None, network).unwrap(),
            ),
            NetworkFamily::Hedera => {
                // The fee payer is the account `for_health_tests` configures,
                // which co-signs with its key.
                expected.insert(network, "0.0.3003".to_string());
                let mirror = "https://127.0.0.1:1/".parse().unwrap();
                let nodes = HashMap::from([(
                    "127.0.0.1:1".to_string(),
                    hiero_sdk::AccountId::new(0, 0, 3),
                )]);
                NetworkProvider::Hedera(crate::chain::hedera::HederaProvider::for_health_tests(
                    network, mirror, nodes,
                ))
            }
        };
        map.insert(network, provider);
    }
    (Providers(map), expected)
}

// ---------------------------------------------------------------------------
// The production task's environment
// ---------------------------------------------------------------------------

/// The production facilitator container's environment, for the variables
/// `/supported` reads: `tests/fixtures/production-task-environment.json`,
/// which `terraform/environments/production/tests/production_task_environment.tftest.hcl`
/// holds to the environment Terraform evaluates for that container. Nothing
/// here reads HCL: whatever form the Terraform takes, Terraform evaluates it,
/// and the fixture has to say what the container receives.
pub(crate) struct TaskEnvironment {
    values: BTreeMap<String, Option<String>>,
    /// Every variable asked for, so a test can hold the fixture to them.
    asked: std::cell::RefCell<BTreeSet<String>>,
}

impl TaskEnvironment {
    pub(crate) fn production() -> Self {
        let fixture: Value = serde_json::from_str(include_str!(
            "../../tests/fixtures/production-task-environment.json"
        ))
        .expect("tests/fixtures/production-task-environment.json parses");
        let values = fixture["environment"]
            .as_object()
            .expect("an environment object")
            .iter()
            .map(|(name, value)| {
                let value = match value {
                    Value::Null => None,
                    Value::String(value) => Some(value.clone()),
                    other => panic!("{name}: {other} is neither a string nor null"),
                };
                (name.clone(), value)
            })
            .collect();
        Self {
            values,
            asked: Default::default(),
        }
    }

    /// The value the production container receives for `name`, or `None`
    /// when it receives none and the code's own default applies. A variable
    /// the fixture does not list fails, naming it.
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        self.asked.borrow_mut().insert(name.to_string());
        self.values
            .get(name)
            .unwrap_or_else(|| {
                panic!(
                    "{name} is not in tests/fixtures/production-task-environment.json: add it \
                     with the value the production container receives, or null"
                )
            })
            .clone()
    }

    fn names(&self) -> BTreeSet<String> {
        self.values.keys().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The fixture lists exactly the variables the profile reads: a switch
    /// `/supported` starts reading is not left at a default the container may
    /// not have, and the terraform test checks nothing the profile ignores.
    #[tokio::test]
    async fn the_fixture_lists_exactly_the_variables_the_profile_reads() {
        let production = production_supported().await;
        assert_eq!(
            production.variables_read,
            TaskEnvironment::production().names()
        );
    }

    /// A variable the fixture does not list is a failure naming it.
    #[test]
    #[should_panic(
        expected = "ENABLE_SOMETHING_NEW is not in tests/fixtures/production-task-environment.json"
    )]
    fn a_variable_the_fixture_does_not_list_fails_naming_it() {
        TaskEnvironment::production().get("ENABLE_SOMETHING_NEW");
    }

    /// Today's values, as the fixture states them.
    #[test]
    fn the_fixture_states_the_switches_supported_reads() {
        let env = TaskEnvironment::production();
        assert_eq!(env.get("ENABLE_UPTO").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_PAYMENT_OPERATOR").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_ZAMA").as_deref(), Some("false"));
        assert_eq!(env.get("ENABLE_NEAR_ESCROW").as_deref(), Some("true"));
        assert_eq!(env.get("HEDERA_ADMISSIONS_ENABLED_MAINNET"), None);
        assert_eq!(env.get("HEDERA_ADMISSIONS_ENABLED_TESTNET"), None);
    }
}
