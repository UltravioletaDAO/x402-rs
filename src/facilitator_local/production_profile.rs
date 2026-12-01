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
/// declares it: every `{ name = "VAR", value = ... }` object of its `.tf`
/// files, read whole (its keys in any order, across blank lines and
/// comments), a `var.x` resolved through `production.auto.tfvars` and then
/// the variable's `default`, which is what an apply reads.
///
/// What it cannot read, it never guesses: [`TaskEnvironment::get`] fails
/// naming the variable when a declaration of it has no plain `value`, reads
/// a secret, sits in a branch of a conditional this reader does not evaluate
/// (`cond ? [...] : [...]`, or a local such a branch picks), or when the name
/// appears in any other form the reader does not read as a declaration.
pub(crate) struct TaskEnvironment {
    entries: BTreeMap<String, Vec<EnvEntry>>,
    /// The Terraform's code, comments and heredoc bodies blanked out.
    code: String,
    /// The locals a conditional branch picks (`cond ? local.x : []`).
    conditional_locals: BTreeSet<String>,
    /// The `name` expressions of the `{ name, value }` objects whose name is
    /// not a plain literal (`"A_${x}"`, `k`, a call): which variables they
    /// set cannot be read without evaluating the Terraform.
    computed_names: Vec<String>,
    variables: Variables,
}

/// One `{ name = "VAR", ... }` object.
#[derive(Debug)]
struct EnvEntry {
    /// Its `value` expression, when it has one.
    value: Option<String>,
    /// Whether it reads a secret (`valueFrom`).
    secret: bool,
    /// Whether it sits inside a bracket that opens a conditional's branch.
    conditional: bool,
    /// The local whose list it is an element of (`locals { x = [ ... ] }`).
    local: Option<String>,
}

impl TaskEnvironment {
    pub(crate) fn production() -> Self {
        let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("terraform/environments/production");
        let read = |path: &Path| {
            std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
        };
        let mut files: Vec<_> = std::fs::read_dir(&dir)
            .expect("the production Terraform")
            .filter_map(|entry| entry.ok().map(|e| e.path()))
            .filter(|path| path.extension().is_some_and(|ext| ext == "tf"))
            .collect();
        files.sort();
        Self::from_sources(
            &files.iter().map(|path| read(path)).collect::<Vec<_>>(),
            Variables::parse(
                &read(&dir.join("variables.tf")),
                &read(&dir.join("production.auto.tfvars")),
            ),
        )
    }

    fn from_sources(sources: &[String], variables: Variables) -> Self {
        let mut entries: BTreeMap<String, Vec<EnvEntry>> = BTreeMap::new();
        let mut computed_names = Vec::new();
        let mut code = String::new();
        for source in sources {
            let text = code_only(source);
            for found in env_entries(&text) {
                match found {
                    Ok((name, entry)) => entries.entry(name).or_default().push(entry),
                    Err(expression) => computed_names.push(expression),
                }
            }
            code.push_str(&text);
            code.push('\n');
        }
        let conditional_locals = conditional_locals(&code);
        Self {
            entries,
            code,
            conditional_locals,
            computed_names,
            variables,
        }
    }

    /// The value the task gets for `name`, or `None` when the Terraform does
    /// not name it at all and the code's own default applies. Anything else
    /// it cannot read for certain -- an expression it cannot resolve, a
    /// secret, a conditional, a form it does not read, two different values
    /// -- fails naming the variable: it never falls back to the default.
    pub(crate) fn get(&self, name: &str) -> Option<String> {
        assert!(
            self.computed_names.is_empty(),
            "terraform/environments/production sets environment variables whose name is not a \
             plain literal (name = {}): this test cannot tell whether one of them is {name}",
            self.computed_names.join(", name = ")
        );
        let found: &[EnvEntry] = self.entries.get(name).map_or(&[], Vec::as_slice);
        // Every mention of the name as a word, quoted or not (a map key, a
        // local), outside comments and heredocs: each must be an object read.
        let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
        let mentions = self
            .code
            .match_indices(name)
            .filter(|(at, _)| {
                !self.code[..*at].chars().next_back().is_some_and(word)
                    && !self.code[at + name.len()..]
                        .chars()
                        .next()
                        .is_some_and(word)
            })
            .count();
        assert!(
            mentions <= found.len(),
            "{name} appears {mentions} times in terraform/environments/production but only {} \
             as a {{ name = \"{name}\", value = ... }} object this test reads",
            found.len()
        );
        if found.is_empty() {
            return None;
        }
        let mut resolved = BTreeSet::new();
        for entry in found {
            let local = entry.local.as_ref();
            assert!(
                !entry.conditional && !local.is_some_and(|l| self.conditional_locals.contains(l)),
                "{name} is declared in terraform/environments/production inside a conditional \
                 this test does not evaluate"
            );
            assert!(
                !entry.secret,
                "{name} comes from a secret in terraform/environments/production"
            );
            let expression = entry.value.as_deref().unwrap_or_else(|| {
                panic!("{name} is declared in terraform/environments/production without a value")
            });
            match self.variables.resolve(expression) {
                Ok(value) => {
                    resolved.insert(value);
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

/// `text` with its comments (`#`, `//`, `/* */`) and heredoc bodies blanked
/// out, line breaks kept.
fn code_only(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut heredoc: Option<String> = None;
    let mut block = false;
    for line in text.split_inclusive('\n') {
        let newline = if line.ends_with('\n') { "\n" } else { "" };
        if let Some(tag) = &heredoc {
            if line.trim() == tag {
                heredoc = None;
            }
            out.push_str(newline);
            continue;
        }
        let mut kept = String::new();
        let mut chars = line.trim_end_matches(['\n', '\r']).chars().peekable();
        let mut in_string = false;
        while let Some(c) = chars.next() {
            if block {
                if c == '*' && chars.peek() == Some(&'/') {
                    chars.next();
                    block = false;
                }
                continue;
            }
            if in_string {
                kept.push(c);
                if c == '\\' {
                    kept.extend(chars.next());
                } else if c == '"' {
                    in_string = false;
                }
                continue;
            }
            match c {
                '"' => {
                    in_string = true;
                    kept.push(c);
                }
                '#' => break,
                '/' if chars.peek() == Some(&'/') => break,
                '/' if chars.peek() == Some(&'*') => {
                    chars.next();
                    block = true;
                }
                _ => kept.push(c),
            }
        }
        if let Some(at) = kept.rfind("<<") {
            let tag = kept[at + 2..].trim_start_matches('-').trim();
            if is_identifier(tag) {
                heredoc = Some(tag.to_string());
            }
        }
        out.push_str(&kept);
        out.push_str(newline);
    }
    out
}

/// Every object of `code` that names an environment variable
/// (`name = "VAR"`), read whole; `Err` with the expression for one whose
/// name is not a plain literal.
fn env_entries(code: &str) -> Vec<Result<(String, EnvEntry), String>> {
    // Each open bracket: its kind, where its body starts, whether it opens
    // (or sits in) a conditional's branch, and for a list, the attribute it
    // is assigned to.
    struct Open {
        kind: char,
        body: usize,
        conditional: bool,
        list_of: Option<String>,
    }
    let mut stack: Vec<Open> = Vec::new();
    let mut entries = Vec::new();
    let (mut in_string, mut escaped) = (false, false);
    let mut last: Option<char> = None;
    for (i, c) in code.char_indices() {
        if in_string {
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
                last = Some('"');
            }
            continue;
        }
        match c {
            '"' => in_string = true,
            '[' | '{' | '(' => {
                let conditional = stack.last().is_some_and(|o| o.conditional)
                    || matches!(last, Some('?') | Some(':'));
                let list_of = if c == '[' {
                    assigned_to(&code[..i])
                } else {
                    None
                };
                let list_of = list_of.or_else(|| stack.last().and_then(|o| o.list_of.clone()));
                stack.push(Open {
                    kind: c,
                    body: i + 1,
                    conditional,
                    list_of,
                });
            }
            '}' | ']' | ')' => {
                if let Some(open) = stack.pop() {
                    if open.kind == '{' && c == '}' {
                        if let Some(entry) = env_entry(&code[open.body..i], &open) {
                            entries.push(entry);
                        }
                    }
                }
            }
            _ => {}
        }
        if !c.is_whitespace() && c != '"' {
            last = Some(c);
        }
    }

    fn env_entry(body: &str, open: &Open) -> Option<Result<(String, EnvEntry), String>> {
        let mut name = None;
        let mut value = None;
        let mut secret = false;
        for statement in top_level_statements(body) {
            let Some((key, expression)) = statement.split_once('=') else {
                continue;
            };
            if expression.starts_with('=') {
                continue;
            }
            let expression = expression.trim().to_string();
            match key.trim().trim_matches('"') {
                "name" => name = Some(expression),
                "value" => value = Some(expression),
                "valueFrom" => secret = true,
                _ => {}
            }
        }
        let expression = name?;
        let Some(name) = quoted(&expression) else {
            // A computed name on an object that sets a value: unreadable.
            return (value.is_some() || secret).then_some(Err(expression));
        };
        if name.is_empty()
            || !name
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || c == '_')
        {
            return None;
        }
        Some(Ok((
            name.to_string(),
            EnvEntry {
                value,
                secret,
                conditional: open.conditional,
                local: open.list_of.clone(),
            },
        )))
    }
    entries
}

/// The statements of an object's body at its own level: split on line breaks
/// and commas outside strings and nested brackets.
fn top_level_statements(body: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let (mut depth, mut in_string, mut escaped) = (0i32, false, false);
    for c in body.chars() {
        if in_string {
            current.push(c);
            if escaped {
                escaped = false;
            } else if c == '\\' {
                escaped = true;
            } else if c == '"' {
                in_string = false;
            }
            continue;
        }
        match c {
            '"' => {
                in_string = true;
                current.push(c);
            }
            '[' | '{' | '(' => {
                depth += 1;
                current.push(c);
            }
            ']' | '}' | ')' => {
                depth -= 1;
                current.push(c);
            }
            '\n' | ',' if depth == 0 => {
                if !current.trim().is_empty() {
                    out.push(current.trim().to_string());
                }
                current.clear();
            }
            _ => current.push(c),
        }
    }
    if !current.trim().is_empty() {
        out.push(current.trim().to_string());
    }
    out
}

/// The attribute a bracket opening right after `before` is assigned to:
/// `x` for `x = [`.
fn assigned_to(before: &str) -> Option<String> {
    let before = before.trim_end().strip_suffix('=')?;
    if before.ends_with(['=', '!', '<', '>']) {
        return None;
    }
    let before = before.trim_end();
    let start = before
        .rfind(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .map_or(0, |i| i + 1);
    let name = &before[start..];
    is_identifier(name).then(|| name.to_string())
}

/// Every `local.x` one branch of a conditional picks: `cond ? local.x : ...`
/// or `cond ? ... : local.x`.
fn conditional_locals(code: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for (at, _) in code.match_indices("local.") {
        let before = code[..at].trim_end();
        if !before.ends_with(['?', ':']) {
            continue;
        }
        let name: String = code[at + "local.".len()..]
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        if !name.is_empty() {
            out.insert(name);
        }
    }
    out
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
    A "ENABLE_UPTO" quoted in a description is prose, not a declaration.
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
        /* { name = "ENABLE_SETTLEMENT_ACCOUNT", value = "false" }, */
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

    fn environment(sources: &[&str]) -> TaskEnvironment {
        TaskEnvironment::from_sources(
            &sources.iter().map(|s| s.to_string()).collect::<Vec<_>>(),
            Variables::parse(VARIABLES, TFVARS),
        )
    }

    /// Literals, `var.x` through the tfvars and then the default, commented
    /// out entries ignored, a name quoted inside a heredoc not counted.
    #[test]
    fn the_task_environment_reads_values_the_way_terraform_does() {
        let env = environment(&[MAIN, VARIABLES]);
        assert_eq!(env.get("ENABLE_UPTO").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_PAYMENT_OPERATOR"), None);
        assert_eq!(env.get("ENABLE_SETTLEMENT_ACCOUNT"), None);
        assert_eq!(env.get("ESCROW_LIFECYCLE_AUTH").as_deref(), Some("log"));
        assert_eq!(env.get("ENABLE_ZAMA").as_deref(), Some("false"));
        assert_eq!(env.get("HEDERA_ENABLED_MAINNET").as_deref(), Some("true"));
    }

    /// An object is read whole: its value before its name, and a blank line
    /// or a comment between them, are values Terraform hands the task, so
    /// they are read, never left to the code's default.
    #[test]
    fn an_object_is_read_whatever_the_order_of_its_keys() {
        let hedera = r#"
  hedera_environment = [
    { name = "HEDERA_ENABLED_MAINNET", value = tostring(var.hedera_enabled_mainnet) },
    { value = "false"
      name = "HEDERA_ADMISSIONS_ENABLED_MAINNET" },
    { name = "HEDERA_ADMISSIONS_ENABLED_TESTNET"

      # admissions closed on testnet
      value = "false" },
  ]
"#;
        let env = environment(&[hedera]);
        assert_eq!(
            env.get("HEDERA_ADMISSIONS_ENABLED_MAINNET").as_deref(),
            Some("false")
        );
        assert_eq!(
            env.get("HEDERA_ADMISSIONS_ENABLED_TESTNET").as_deref(),
            Some("false")
        );
    }

    /// A declaration in a branch of a conditional is not a value this reader
    /// evaluates: it fails naming the variable.
    #[test]
    #[should_panic(
        expected = "ENABLE_UPTO is declared in terraform/environments/production inside a conditional"
    )]
    fn a_declaration_in_a_conditional_list_fails_naming_it() {
        let main = r#"
    environment = concat([], var.enable_observability ? [
      { name = "ENABLE_UPTO", value = "true" },
    ] : [])
"#;
        environment(&[main]).get("ENABLE_UPTO");
    }

    /// The same when the conditional picks a local the declaration lives in.
    #[test]
    #[should_panic(
        expected = "HEDERA_ADMISSIONS_ENABLED_MAINNET is declared in terraform/environments/production inside a conditional"
    )]
    fn a_declaration_in_a_conditionally_picked_local_fails_naming_it() {
        let locals = r#"
locals {
  hedera_extra = [
    { name = "HEDERA_ADMISSIONS_ENABLED_MAINNET", value = "false" },
  ]
}
"#;
        let main =
            "environment = concat(local.base, var.hedera_closed ? local.hedera_extra : [])\n";
        environment(&[locals, main]).get("HEDERA_ADMISSIONS_ENABLED_MAINNET");
    }

    /// A name the Terraform spells in a form this reader does not read as a
    /// declaration fails too, instead of reading as absent.
    #[test]
    #[should_panic(
        expected = "ENABLE_UPTO appears 2 times in terraform/environments/production but only 1"
    )]
    fn a_name_in_another_form_fails_naming_it() {
        let main = r#"
        { name = "ENABLE_UPTO", value = "true" },
        environment_map = { "ENABLE_UPTO" = "false" }
"#;
        environment(&[main]).get("ENABLE_UPTO");
    }

    /// A local map walked into `{ name, value }` objects by a `for`: the
    /// object's name is computed, so no variable can be read for certain.
    #[test]
    #[should_panic(expected = "name = k")]
    fn a_computed_name_fails_naming_its_expression() {
        let hedera = r#"
  hedera_admissions = { HEDERA_ADMISSIONS_ENABLED_MAINNET = "false" }
  hedera_environment = [for k, v in local.hedera_admissions : { name = k, value = v }]
"#;
        environment(&[hedera]).get("ENABLE_UPTO");
    }

    /// The name as a bare map key is a mention the reader does not read as a
    /// declaration: it fails naming the variable.
    #[test]
    #[should_panic(expected = "HEDERA_ADMISSIONS_ENABLED_MAINNET appears 1 times")]
    fn an_unquoted_mention_fails_naming_it() {
        let hedera = "  hedera_admissions = { HEDERA_ADMISSIONS_ENABLED_MAINNET = \"false\" }\n";
        environment(&[hedera]).get("HEDERA_ADMISSIONS_ENABLED_MAINNET");
    }

    /// An interpolated name fails too, naming the expression.
    #[test]
    #[should_panic(expected = "HEDERA_ADMISSIONS_ENABLED_${net}")]
    fn an_interpolated_name_fails_naming_its_expression() {
        let hedera = "  { name = \"HEDERA_ADMISSIONS_ENABLED_${net}\", value = \"false\" },\n";
        environment(&[hedera]).get("HEDERA_ADMISSIONS_ENABLED_MAINNET");
    }

    /// A value the reader cannot resolve is a failure naming it, never a guess.
    #[test]
    #[should_panic(expected = "HEDERA_SETTLEMENT_TABLE_NAME")]
    fn an_unresolvable_value_fails_naming_its_variable() {
        environment(&[MAIN]).get("HEDERA_SETTLEMENT_TABLE_NAME");
    }

    /// A secret is not a value this reader reads.
    #[test]
    #[should_panic(expected = "RPC_URL_BASE comes from a secret")]
    fn a_secret_fails_naming_its_variable() {
        environment(&[MAIN]).get("RPC_URL_BASE");
    }

    /// Nor is a declaration with no value at all.
    #[test]
    #[should_panic(
        expected = "ENABLE_UPTO is declared in terraform/environments/production without a value"
    )]
    fn a_declaration_without_a_value_fails_naming_it() {
        environment(&["{ name = \"ENABLE_UPTO\" },\n"]).get("ENABLE_UPTO");
    }

    /// Two different values for one variable fail too.
    #[test]
    #[should_panic(expected = "ENABLE_UPTO is set to")]
    fn two_values_for_one_variable_fail() {
        environment(&[MAIN, "{ name = \"ENABLE_UPTO\", value = \"false\" },\n"]).get("ENABLE_UPTO");
    }

    /// The production Terraform, read for real: every variable the profile
    /// asks for resolves, to what it says today.
    #[test]
    fn the_production_task_sets_the_switches_supported_reads() {
        let env = TaskEnvironment::production();
        assert_eq!(env.get("ENABLE_UPTO").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_PAYMENT_OPERATOR").as_deref(), Some("true"));
        assert_eq!(env.get("ENABLE_ZAMA").as_deref(), Some("false"));
        assert_eq!(env.get("ENABLE_NEAR_ESCROW").as_deref(), Some("true"));
        assert!(env.get("NEAR_ESCROW_CONTRACTS_MAINNET").is_some());
        assert!(env.get("NEAR_ESCROW_CONTRACTS_TESTNET").is_some());
        assert!(env.get("NEAR_ESCROW_OPERATOR_IDS").is_some());
        assert_eq!(env.get("HEDERA_ADMISSIONS_ENABLED_MAINNET"), None);
        assert_eq!(env.get("HEDERA_ADMISSIONS_ENABLED_TESTNET"), None);
        assert_eq!(env.get("HEDERA_ENABLED_MAINNET").as_deref(), Some("true"));
        assert_eq!(env.get("HEDERA_ENABLED_TESTNET").as_deref(), Some("true"));
    }
}
