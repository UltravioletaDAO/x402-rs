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
//! The switches are read from `terraform/environments/production`, never
//! typed here, so turning one off there turns the guards red as well.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::Path;

use alloy::signers::local::PrivateKeySigner;
use serde_json::Value;

use super::escrow_supported_tests::NoScreening;
use super::*;
use crate::chain::NetworkProvider;
use crate::network::NetworkFamily;
use crate::payment_operator::test_rpc::{Providers, ESCROW_FLAGS};

/// The switches `/supported` reads while it answers, each as the production
/// task sets it (unset when the Terraform sets nothing: the code's default).
const SWITCHES: [&str; 3] = ["ENABLE_UPTO", "ENABLE_PAYMENT_OPERATOR", "ENABLE_ZAMA"];

/// `/supported` as production builds it.
pub(crate) struct ProductionSupported {
    /// The body `GET /supported` answers.
    pub(crate) body: Value,
    /// Per network, the address its settles are signed with, derived from the
    /// key the test built the provider with -- never read back from the
    /// provider, whose answer is what is under test.
    pub(crate) signers_from_keys: HashMap<Network, String>,
}

/// `GET /supported` in production's profile:
///
/// - a provider for every network production builds one for: `exactServed`
///   in `config/supported_tokens.json`, which `scripts/network_copy.py --check`
///   holds to the Terraform's provider gates (an RPC URL, Hedera's switch);
/// - the NEAR escrow and Hedera's admissions as the Terraform configures them;
/// - [`SWITCHES`] as the Terraform sets them;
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
// The production task's environment, from the Terraform
// ---------------------------------------------------------------------------

/// The production task's environment as `terraform/environments/production`
/// declares it: every `name = "..."` / `value = ...` pair of its `.tf` files,
/// a `var.x` resolved through `production.auto.tfvars` and then the
/// variable's `default`, which is what an apply reads.
pub(crate) struct TaskEnvironment {
    values: BTreeMap<String, Vec<Result<String, String>>>,
}

impl TaskEnvironment {
    pub(crate) fn production() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("terraform/environments/production");
        let read = |path: &Path| {
            std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        };
        let variables = Variables::parse(
            &read(&dir.join("variables.tf")),
            &read(&dir.join("production.auto.tfvars")),
        );
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("the production Terraform")
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "tf"))
            .collect();
        files.sort();
        Self::from_pairs(
            files.iter().flat_map(|path| env_pairs(&read(path))),
            &variables,
        )
    }

    fn from_pairs(pairs: impl Iterator<Item = (String, String)>, variables: &Variables) -> Self {
        let mut values: BTreeMap<String, Vec<Result<String, String>>> = BTreeMap::new();
        for (name, expression) in pairs {
            values
                .entry(name)
                .or_default()
                .push(variables.resolve(&expression));
        }
        Self { values }
    }

    /// The value the task gets for `name`, or `None` when the Terraform sets
    /// none and the code's own default applies. A value this cannot resolve,
    /// or two different ones, fails naming the variable: it never guesses.
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        let found = self.values.get(name)?;
        let mut resolved = BTreeSet::new();
        for value in found {
            match value {
                Ok(value) => {
                    resolved.insert(value.clone());
                }
                Err(expression) => panic!(
                    "{name} = {expression} in terraform/environments/production: not a value this test can resolve"
                ),
            }
        }
        assert_eq!(
            resolved.len(),
            1,
            "{name} is set to {resolved:?} in terraform/environments/production"
        );
        resolved.into_iter().next()
    }
}

/// Every `name = "VAR"` followed, on its line or the next, by `value = expr`.
fn env_pairs(text: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = text
        .lines()
        .map(str::trim)
        .filter(|line| !line.starts_with('#') && !line.starts_with("//"))
        .collect();
    let mut pairs = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        let Some(name) = assigned(line, "name").and_then(quoted) else {
            continue;
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            continue;
        }
        // On the name's own line, or on the next one when the entry goes on
        // there (a `valueFrom` secret has no `value` to read).
        let continues = !line.contains('}') && !line.contains("valueFrom");
        let value = assigned(line, "value").or_else(|| {
            lines
                .get(i + 1)
                .filter(|next| continues && assigned(next, "name").is_none())
                .and_then(|next| assigned(next, "value"))
        });
        if let Some(value) = value {
            pairs.push((name.to_string(), value.to_string()));
        }
    }
    pairs
}

/// The expression `key = ...` assigns on `line`, up to the `,` or `}` that
/// closes it outside quotes and parentheses.
fn assigned<'a>(line: &'a str, key: &str) -> Option<&'a str> {
    let mut from = 0;
    while let Some(at) = line[from..].find(key).map(|i| i + from) {
        from = at + key.len();
        let bounded = line[..at]
            .chars()
            .next_back()
            .is_none_or(|c| !(c.is_ascii_alphanumeric() || c == '_'));
        let rest = line[from..].trim_start();
        if !bounded || !rest.starts_with('=') || rest.starts_with("==") {
            continue;
        }
        let expression = rest[1..].trim_start();
        let (mut quoted, mut depth) = (false, 0i32);
        for (i, c) in expression.char_indices() {
            match c {
                '"' => quoted = !quoted,
                '(' | '[' if !quoted => depth += 1,
                ')' | ']' if !quoted => depth -= 1,
                ',' | '}' if !quoted && depth == 0 => return Some(expression[..i].trim_end()),
                _ => {}
            }
        }
        return Some(expression.trim_end());
    }
    None
}

/// The text of a plain string literal: `"abc"`, with no interpolation.
fn quoted(expression: &str) -> Option<&str> {
    let inner = expression.strip_prefix('"')?.strip_suffix('"')?;
    (!inner.contains('"') && !inner.contains("${")).then_some(inner)
}

/// What `production.auto.tfvars` sets, then each variable's `default`.
struct Variables {
    tfvars: HashMap<String, String>,
    defaults: HashMap<String, String>,
}

impl Variables {
    fn parse(variables_tf: &str, auto_tfvars: &str) -> Self {
        let mut tfvars = HashMap::new();
        for line in auto_tfvars.lines() {
            if line.starts_with(char::is_whitespace) {
                continue; // inside a map or a list
            }
            let Some((name, value)) = line.split_once('=') else {
                continue;
            };
            let name = name.trim();
            if is_identifier(name) {
                if let Some(value) = scalar(strip_comment(value)) {
                    tfvars.insert(name.to_string(), value);
                }
            }
        }

        let mut defaults = HashMap::new();
        let mut current: Option<String> = None;
        let mut depth = 0i32;
        let mut heredoc: Option<String> = None;
        for raw in variables_tf.lines() {
            let line = raw.trim();
            if let Some(end) = &heredoc {
                if line == end {
                    heredoc = None;
                }
                continue;
            }
            if line.starts_with('#') || line.starts_with("//") {
                continue;
            }
            if current.is_none() {
                if let Some(rest) = line.strip_prefix("variable \"") {
                    if let Some((name, _)) = rest.split_once('"') {
                        current = Some(name.to_string());
                        depth = 0;
                    }
                }
            }
            if let Some(at) = line.find("<<") {
                let tag = line[at + 2..].trim_start_matches('-').trim();
                if !tag.is_empty() {
                    heredoc = Some(tag.to_string());
                }
            }
            if let (Some(name), 1) = (&current, depth) {
                if let Some(expression) = assigned(line, "default") {
                    if line.starts_with("default") {
                        if let Some(value) = scalar(expression) {
                            defaults.insert(name.clone(), value);
                        }
                    }
                }
            }
            let mut quoted = false;
            for c in line.chars() {
                match c {
                    '"' => quoted = !quoted,
                    '{' if !quoted => depth += 1,
                    '}' if !quoted => depth -= 1,
                    _ => {}
                }
            }
            if current.is_some() && depth <= 0 && line.contains('}') {
                current = None;
            }
        }
        Self { tfvars, defaults }
    }

    /// The value of an expression: a string literal, or `var.x` /
    /// `tostring(var.x)`. Anything else is `Err` with the expression.
    fn resolve(&self, expression: &str) -> Result<String, String> {
        if let Some(text) = quoted(expression) {
            return Ok(text.to_string());
        }
        let inner = expression
            .strip_prefix("tostring(")
            .and_then(|e| e.strip_suffix(')'))
            .unwrap_or(expression)
            .trim();
        inner
            .strip_prefix("var.")
            .filter(|name| is_identifier(name))
            .and_then(|name| self.tfvars.get(name).or_else(|| self.defaults.get(name)))
            .cloned()
            .ok_or_else(|| expression.to_string())
    }
}

fn is_identifier(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

fn strip_comment(value: &str) -> &str {
    let mut quoted = false;
    for (i, c) in value.char_indices() {
        match c {
            '"' => quoted = !quoted,
            '#' if !quoted => return value[..i].trim(),
            _ => {}
        }
    }
    value.trim()
}

/// A literal scalar: a plain string, a bool or a number.
fn scalar(expression: &str) -> Option<String> {
    let expression = expression.trim();
    if let Some(text) = quoted(expression) {
        return Some(text.to_string());
    }
    (expression == "true"
        || expression == "false"
        || (!expression.is_empty() && expression.chars().all(|c| c.is_ascii_digit() || c == '.')))
    .then(|| expression.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    const VARIABLES: &str = r#"
variable "enable_zama" {
  description = <<-EOT
    Off by default. default = true is not this variable's default.
  EOT
  type    = bool
  default = false
}

variable "hedera_enabled_mainnet" {
  type = object({
    on = bool
  })
  default = true
}

variable "escrow_lifecycle_auth" {
  type    = string
  default = "off"
}
"#;

    const TFVARS: &str = r#"
escrow_lifecycle_auth = "log" # moves through off -> log -> enforce
nested = {
  enable_zama = true
}
"#;

    const MAIN: &str = r#"
        {
          name  = "ENABLE_UPTO"
          value = "true"
        },
        # {
        #   name  = "ENABLE_PAYMENT_OPERATOR"
        #   value = "false"
        # },
        {
          name  = "ESCROW_LIFECYCLE_AUTH"
          value = var.escrow_lifecycle_auth
        },
        {
          name  = "ENABLE_ZAMA"
          value = tostring(var.enable_zama)
        },
        { name = "HEDERA_ENABLED_MAINNET", value = tostring(var.hedera_enabled_mainnet) },
        { name = "HEDERA_SETTLEMENT_TABLE_NAME", value = aws_dynamodb_table.hedera.name },
        { name = "RPC_URL_BASE", valueFrom = "arn:aws:ssm:region:account:parameter/x" },
"#;

    fn environment(main: &str) -> TaskEnvironment {
        TaskEnvironment::from_pairs(
            env_pairs(main).into_iter(),
            &Variables::parse(VARIABLES, TFVARS),
        )
    }

    /// Literals, `var.x` through the tfvars and then the default, a commented
    /// out block ignored, a `valueFrom` secret never read as a value.
    #[test]
    fn the_task_environment_reads_values_the_way_terraform_does() {
        let env = environment(MAIN);
        assert_eq!(env.get("ENABLE_UPTO").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_PAYMENT_OPERATOR"), None);
        assert_eq!(env.get("ESCROW_LIFECYCLE_AUTH").as_deref(), Some("log"));
        assert_eq!(env.get("ENABLE_ZAMA").as_deref(), Some("false"));
        assert_eq!(env.get("HEDERA_ENABLED_MAINNET").as_deref(), Some("true"));
        assert_eq!(env.get("RPC_URL_BASE"), None);
    }

    /// A value the reader cannot resolve is a failure naming it, never a guess.
    #[test]
    #[should_panic(expected = "HEDERA_SETTLEMENT_TABLE_NAME")]
    fn an_unresolvable_value_fails_naming_its_variable() {
        environment(MAIN).get("HEDERA_SETTLEMENT_TABLE_NAME");
    }

    /// Two different values for one variable fail too.
    #[test]
    #[should_panic(expected = "ENABLE_UPTO is set to")]
    fn two_values_for_one_variable_fail() {
        let twice = format!("{MAIN}\n{{ name = \"ENABLE_UPTO\", value = \"false\" }},\n");
        environment(&twice).get("ENABLE_UPTO");
    }

    /// The production Terraform, read for real: the switches `/supported`
    /// reads, and the NEAR escrow, resolve to what it says today.
    #[test]
    fn the_production_task_sets_the_switches_supported_reads() {
        let env = TaskEnvironment::production();
        assert_eq!(env.get("ENABLE_UPTO").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_PAYMENT_OPERATOR").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_ZAMA").as_deref(), Some("false"));
        assert_eq!(env.get("ENABLE_NEAR_ESCROW").as_deref(), Some("true"));
        assert!(env.get("NEAR_ESCROW_CONTRACTS_MAINNET").is_some());
        assert_eq!(env.get("HEDERA_ENABLED_MAINNET").as_deref(), Some("true"));
        assert_eq!(env.get("HEDERA_ENABLED_TESTNET").as_deref(), Some("true"));
    }
}
