//! Alarms counted from metrics the facilitator publishes itself.
//!
//! Every alarm in `terraform/environments/production/alerts-published.tf` reads the
//! [`METRIC`] metric of the [`NAMESPACE`] namespace, one [`DIMENSION`] value per
//! [`Alarm`]. The process publishes that metric with `PutMetricData`, so what a log line
//! says never reaches it. The line each call site logs stays, for whoever reads the log.
//!
//! Publishing is never on a request's path. [`raise`] puts the alarm on a bounded queue
//! and returns; a background task folds the queue into counts and publishes them at most
//! every [`FLUSH_EVERY`], with a heartbeat every [`HEARTBEAT_EVERY`]. A full queue drops
//! the alarm and counts it, and the task logs how many it dropped. A publish that fails
//! keeps its counts for the next one and logs the failure. The heartbeat has an alarm of
//! its own that fires when no heartbeat reaches CloudWatch: the one way every other alarm
//! here could go quiet (a missing permission, a network path, throttling).
//!
//! Off unless [`ENV_ENABLED`] is `true` (production sets it): off, [`raise`] does nothing
//! and no AWS client is built.

use std::collections::BTreeMap;
use std::future::Future;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::time::{Instant, MissedTickBehavior};

/// The CloudWatch namespace every alarm metric is published in. The task role may
/// publish to this namespace and to no other (`alerts-published.tf`).
pub const NAMESPACE: &str = "Facilitator/Alarms";
/// The metric name; the alarm is the dimension.
pub const METRIC: &str = "Events";
/// The dimension that names the alarm.
pub const DIMENSION: &str = "Alarm";
/// `true` turns publishing on.
pub const ENV_ENABLED: &str = "ALARM_METRICS_ENABLED";

/// Room for a burst of alarms between two publishes. Past it an alarm is dropped and
/// counted, never waited for.
pub const QUEUE_CAPACITY: usize = 1024;
/// The longest an alarm waits on the queue before it is published.
pub const FLUSH_EVERY: Duration = Duration::from_secs(10);
/// How often the heartbeat is published.
pub const HEARTBEAT_EVERY: Duration = Duration::from_secs(60);

/// Every alarm the facilitator raises. The dimension value is [`Alarm::name`]; the
/// Terraform map in `alerts-published.tf` has one entry per name.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Alarm {
    /// The Bazaar catalog is close to its registration limit.
    DiscoveryCatalogNearLimit,
    /// DX402 anchored to its fallback store because the primary one was unavailable.
    Dx402StoreFallback,
    /// An ERC-8004 write was refused because its network's daily limit was reached.
    Erc8004DailyLimitRefusal,
    /// An EVM node answered `nonce too high` to a transaction this facilitator sent.
    EvmNonceDesync,
    /// A signer's transactions are stuck in a node's mempool.
    EvmSignerTransactionsStuck,
    /// A write was refused because its gas estimate was above its ceiling.
    GasCeilingRefusal,
    /// A startup probe found a network misconfigured (RPC chain id, Hedera health).
    NetworkStartupProbe,
    /// A request to the receipt store failed. A metric to read, not a page.
    ReceiptStoreFailure,
    /// The Solana ERC-8004 fee payer cannot pay for a mint.
    SolanaMintFeePayerDry,
    /// Published by the background task itself, so its absence is visible.
    Heartbeat,
}

impl Alarm {
    /// Every variant, for the tests that hold them to the source and to Terraform.
    #[cfg(test)]
    pub const ALL: [Alarm; 10] = [
        Alarm::DiscoveryCatalogNearLimit,
        Alarm::Dx402StoreFallback,
        Alarm::Erc8004DailyLimitRefusal,
        Alarm::EvmNonceDesync,
        Alarm::EvmSignerTransactionsStuck,
        Alarm::GasCeilingRefusal,
        Alarm::NetworkStartupProbe,
        Alarm::ReceiptStoreFailure,
        Alarm::SolanaMintFeePayerDry,
        Alarm::Heartbeat,
    ];

    /// The value of the [`DIMENSION`] dimension.
    pub const fn name(self) -> &'static str {
        match self {
            Alarm::DiscoveryCatalogNearLimit => "discovery_catalog_near_limit",
            Alarm::Dx402StoreFallback => "dx402_store_fallback",
            Alarm::Erc8004DailyLimitRefusal => "erc8004_daily_limit_refusal",
            Alarm::EvmNonceDesync => "evm_nonce_desync",
            Alarm::EvmSignerTransactionsStuck => "evm_signer_transactions_stuck",
            Alarm::GasCeilingRefusal => "gas_ceiling_refusal",
            Alarm::NetworkStartupProbe => "network_startup_probe",
            Alarm::ReceiptStoreFailure => "receipt_store_failure",
            Alarm::SolanaMintFeePayerDry => "solana_mint_fee_payer_dry",
            Alarm::Heartbeat => "heartbeat",
        }
    }
}

/// The front of the queue: what [`raise`] holds.
struct Raiser {
    tx: mpsc::Sender<Alarm>,
    dropped: Arc<AtomicU64>,
}

impl Raiser {
    fn raise(&self, alarm: Alarm) {
        if self.tx.try_send(alarm).is_err() {
            self.dropped.fetch_add(1, Ordering::Relaxed);
        }
    }
}

static RAISER: OnceLock<Raiser> = OnceLock::new();

/// Counts one occurrence of `alarm`. Never blocks and never fails: with publishing off
/// it does nothing, and with the queue full it drops the alarm and counts the loss.
pub fn raise(alarm: Alarm) {
    if let Some(raiser) = RAISER.get() {
        raiser.raise(alarm);
    }
}

/// Where the counts go. CloudWatch in production; a recorder in the tests.
pub trait Sink: Send + Sync + 'static {
    fn put(&self, data: Vec<(Alarm, f64)>) -> impl Future<Output = Result<(), String>> + Send;
}

/// `PutMetricData` into a namespace: [`NAMESPACE`] in production.
pub struct CloudWatchSink {
    client: aws_sdk_cloudwatch::Client,
    namespace: &'static str,
}

impl Sink for CloudWatchSink {
    async fn put(&self, data: Vec<(Alarm, f64)>) -> Result<(), String> {
        use aws_sdk_cloudwatch::types::{Dimension, MetricDatum, StandardUnit};
        let datums = data
            .into_iter()
            .map(|(alarm, value)| {
                MetricDatum::builder()
                    .metric_name(METRIC)
                    .dimensions(
                        Dimension::builder()
                            .name(DIMENSION)
                            .value(alarm.name())
                            .build(),
                    )
                    .value(value)
                    .unit(StandardUnit::Count)
                    .build()
            })
            .collect();
        self.client
            .put_metric_data()
            .namespace(self.namespace)
            .set_metric_data(Some(datums))
            .send()
            .await
            .map(|_| ())
            .map_err(|e| aws_sdk_cloudwatch::error::DisplayErrorContext(e).to_string())
    }
}

/// Whether [`ENV_ENABLED`] turns publishing on.
pub fn enabled_from_env() -> bool {
    std::env::var(ENV_ENABLED).is_ok_and(|v| v.trim().eq_ignore_ascii_case("true"))
}

/// Starts publishing to CloudWatch when [`ENV_ENABLED`] says so. Call once, at startup.
pub async fn start_from_env() {
    if !enabled_from_env() {
        tracing::info!("{ENV_ENABLED} is not true: alarms are logged and not published");
        return;
    }
    let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
    let client = aws_sdk_cloudwatch::Client::new(&config);
    let sink = CloudWatchSink {
        client,
        namespace: NAMESPACE,
    };
    if start(sink, FLUSH_EVERY, HEARTBEAT_EVERY) {
        tracing::info!(
            namespace = NAMESPACE,
            "alarm metrics published to CloudWatch"
        );
    }
}

/// Installs the queue and spawns the publisher. `false` when one is already running.
fn start<S: Sink>(sink: S, flush_every: Duration, heartbeat_every: Duration) -> bool {
    let (tx, rx) = mpsc::channel(QUEUE_CAPACITY);
    let dropped = Arc::new(AtomicU64::new(0));
    if RAISER
        .set(Raiser {
            tx,
            dropped: Arc::clone(&dropped),
        })
        .is_err()
    {
        return false;
    }
    tokio::spawn(publish(rx, dropped, sink, flush_every, heartbeat_every));
    true
}

/// The background task: folds the queue into counts and publishes them, with the
/// heartbeat, until every sender is gone.
async fn publish<S: Sink>(
    mut rx: mpsc::Receiver<Alarm>,
    dropped: Arc<AtomicU64>,
    sink: S,
    flush_every: Duration,
    heartbeat_every: Duration,
) {
    let mut pending: BTreeMap<Alarm, u64> = BTreeMap::new();
    let mut last_heartbeat: Option<Instant> = None;
    let mut tick = tokio::time::interval(flush_every);
    tick.set_missed_tick_behavior(MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            received = rx.recv() => match received {
                Some(alarm) => *pending.entry(alarm).or_default() += 1,
                None => break,
            },
            _ = tick.tick() => {
                let lost = dropped.swap(0, Ordering::Relaxed);
                if lost > 0 {
                    tracing::warn!(lost, "alarm queue full: alarms dropped, not published");
                }
                let heartbeat_due = last_heartbeat.is_none_or(|at| at.elapsed() >= heartbeat_every);
                if pending.is_empty() && !heartbeat_due {
                    continue;
                }
                let mut data: Vec<(Alarm, f64)> =
                    pending.iter().map(|(alarm, n)| (*alarm, *n as f64)).collect();
                if heartbeat_due {
                    data.push((Alarm::Heartbeat, 1.0));
                }
                match sink.put(data).await {
                    Ok(()) => {
                        pending.clear();
                        if heartbeat_due {
                            last_heartbeat = Some(Instant::now());
                        }
                    }
                    Err(error) => {
                        let kept: Vec<&str> = pending.keys().map(|a| a.name()).collect();
                        tracing::warn!(error = ?error, kept = ?kept, "alarm metrics not published; kept for the next try");
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// One put, as the sink received it.
    type Put = Vec<(Alarm, f64)>;

    /// Records every put; fails the first `fail_first` of them.
    #[derive(Clone, Default)]
    struct Recorder {
        puts: Arc<Mutex<Vec<Put>>>,
        fail_first: Arc<AtomicU64>,
    }

    impl Sink for Recorder {
        async fn put(&self, data: Vec<(Alarm, f64)>) -> Result<(), String> {
            if self
                .fail_first
                .try_update(Ordering::Relaxed, Ordering::Relaxed, |n| n.checked_sub(1))
                .is_ok()
            {
                return Err("AccessDenied".to_string());
            }
            self.puts.lock().unwrap().push(data);
            Ok(())
        }
    }

    impl Recorder {
        fn puts(&self) -> Vec<Put> {
            self.puts.lock().unwrap().clone()
        }
    }

    fn queue(capacity: usize) -> (Raiser, mpsc::Receiver<Alarm>, Arc<AtomicU64>) {
        let (tx, rx) = mpsc::channel(capacity);
        let dropped = Arc::new(AtomicU64::new(0));
        (
            Raiser {
                tx,
                dropped: Arc::clone(&dropped),
            },
            rx,
            dropped,
        )
    }

    /// Lets the publisher run every timer that is due.
    async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
    }

    #[test]
    fn every_alarm_has_its_own_name() {
        let names: std::collections::BTreeSet<&str> = Alarm::ALL.iter().map(|a| a.name()).collect();
        assert_eq!(names.len(), Alarm::ALL.len());
        for alarm in Alarm::ALL {
            let name = alarm.name();
            assert!(
                name.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'),
                "{name}"
            );
        }
    }

    #[test]
    fn a_full_queue_drops_and_counts_without_waiting() {
        let (raiser, _rx, dropped) = queue(2);
        for _ in 0..5 {
            raiser.raise(Alarm::GasCeilingRefusal);
        }
        assert_eq!(dropped.load(Ordering::Relaxed), 3);
    }

    #[tokio::test(start_paused = true)]
    async fn alarms_are_summed_and_published_with_the_heartbeat() {
        let (raiser, rx, dropped) = queue(16);
        let sink = Recorder::default();
        tokio::spawn(publish(
            rx,
            dropped,
            sink.clone(),
            Duration::from_secs(10),
            Duration::from_secs(60),
        ));
        // The first tick fires at once: only the heartbeat is due.
        settle().await;
        assert_eq!(sink.puts(), vec![vec![(Alarm::Heartbeat, 1.0)]]);

        raiser.raise(Alarm::GasCeilingRefusal);
        raiser.raise(Alarm::GasCeilingRefusal);
        raiser.raise(Alarm::EvmNonceDesync);
        settle().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert_eq!(
            sink.puts()[1],
            vec![
                (Alarm::EvmNonceDesync, 1.0),
                (Alarm::GasCeilingRefusal, 2.0)
            ]
        );

        // Nothing raised and no heartbeat due: nothing is published.
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert_eq!(sink.puts().len(), 2);

        // A minute after the first one, the heartbeat goes out on its own.
        tokio::time::advance(Duration::from_secs(40)).await;
        settle().await;
        assert_eq!(sink.puts().last().unwrap(), &vec![(Alarm::Heartbeat, 1.0)]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_publish_keeps_its_counts_for_the_next() {
        let (raiser, rx, dropped) = queue(16);
        let sink = Recorder::default();
        sink.fail_first.store(2, Ordering::Relaxed);
        raiser.raise(Alarm::ReceiptStoreFailure);
        tokio::spawn(publish(
            rx,
            dropped,
            sink.clone(),
            Duration::from_secs(10),
            Duration::from_secs(60),
        ));
        settle().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert!(sink.puts().is_empty(), "the first two puts fail");

        raiser.raise(Alarm::ReceiptStoreFailure);
        settle().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert_eq!(
            sink.puts(),
            vec![vec![
                (Alarm::ReceiptStoreFailure, 2.0),
                (Alarm::Heartbeat, 1.0)
            ]],
            "both raises and the heartbeat that never went out"
        );
    }

    #[tokio::test(start_paused = true)]
    async fn dropped_alarms_are_logged_and_never_published() {
        let (raiser, rx, dropped) = queue(1);
        let sink = Recorder::default();
        raiser.raise(Alarm::GasCeilingRefusal);
        raiser.raise(Alarm::GasCeilingRefusal);
        assert_eq!(dropped.load(Ordering::Relaxed), 1);
        tokio::spawn(publish(
            rx,
            Arc::clone(&dropped),
            sink.clone(),
            Duration::from_secs(10),
            Duration::from_secs(60),
        ));
        settle().await;
        tokio::time::advance(Duration::from_secs(10)).await;
        settle().await;
        assert_eq!(
            dropped.load(Ordering::Relaxed),
            0,
            "read and logged by the publisher"
        );
        let published: f64 = sink
            .puts()
            .iter()
            .flatten()
            .filter(|(a, _)| *a == Alarm::GasCeilingRefusal)
            .map(|(_, n)| n)
            .sum();
        assert_eq!(published, 1.0);
    }

    #[test]
    fn publishing_is_off_unless_the_variable_says_true() {
        // No other test reads this variable; CI runs the tests on one thread.
        for (value, on) in [
            (None, false),
            (Some("false"), false),
            (Some("1"), false),
            (Some("true"), true),
            (Some(" TRUE "), true),
        ] {
            match value {
                Some(v) => unsafe { std::env::set_var(ENV_ENABLED, v) },
                None => unsafe { std::env::remove_var(ENV_ENABLED) },
            }
            assert_eq!(enabled_from_env(), on, "{value:?}");
        }
        unsafe { std::env::remove_var(ENV_ENABLED) };
    }

    /// Every alarm but the heartbeat is raised somewhere in the source, and the
    /// heartbeat nowhere but here.
    #[test]
    fn every_alarm_is_raised_somewhere() {
        let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut sources = String::new();
        let mut stack = vec![root];
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).unwrap() {
                let path = entry.unwrap().path();
                if path.is_dir() {
                    stack.push(path);
                } else if path.extension().is_some_and(|e| e == "rs") && !path.ends_with("alarm.rs")
                {
                    sources.push_str(&std::fs::read_to_string(&path).unwrap());
                }
            }
        }
        for alarm in Alarm::ALL {
            let call = format!("alarm::raise(crate::alarm::Alarm::{alarm:?})");
            let found = sources.contains(&call);
            if alarm == Alarm::Heartbeat {
                assert!(!found, "only the publisher sends the heartbeat");
            } else {
                assert!(found, "nothing raises {alarm:?}: expected `crate::{call}`");
            }
        }
    }

    /// The request CloudWatch takes: one put of every alarm to a namespace of its own, never
    /// the alarms' one, with whatever credentials the environment has. Ignored, and off unless
    /// ALARM_METRICS_SMOKE=1: it writes to AWS.
    ///   ALARM_METRICS_SMOKE=1 cargo test -p x402-rs --lib -- --ignored alarm::tests::cloudwatch_takes_the_put
    #[tokio::test]
    #[ignore]
    async fn cloudwatch_takes_the_put() {
        if std::env::var("ALARM_METRICS_SMOKE").as_deref() != Ok("1") {
            return;
        }
        let config = aws_config::load_defaults(aws_config::BehaviorVersion::latest()).await;
        let sink = CloudWatchSink {
            client: aws_sdk_cloudwatch::Client::new(&config),
            namespace: "Facilitator/AlarmsSmoke",
        };
        let data: Vec<(Alarm, f64)> = Alarm::ALL.iter().map(|a| (*a, 1.0)).collect();
        sink.put(data).await.expect("CloudWatch refused the put");
    }

    /// Every alarm has its entry in the Terraform map the alarms are built from, and the
    /// map has nothing else.
    #[test]
    fn every_alarm_has_its_terraform_alarm() {
        let tf = include_str!("../terraform/environments/production/alerts-published.tf");
        let start = tf
            .find("published_alarms = {")
            .expect("alerts-published.tf declares local.published_alarms");
        let body = &tf[start..];
        let body = &body[..body.find("\n  }\n").expect("the map closes")];
        let keys: std::collections::BTreeSet<&str> = body
            .lines()
            .filter_map(|l| l.strip_prefix("    "))
            .filter(|l| !l.starts_with(' ') && l.contains("= {"))
            .map(|l| l.split_whitespace().next().unwrap())
            .collect();
        let names: std::collections::BTreeSet<&str> = Alarm::ALL
            .iter()
            .filter(|a| **a != Alarm::Heartbeat)
            .map(|a| a.name())
            .collect();
        assert_eq!(keys, names);

        // The names both sides share: the alarms must read the series this module writes.
        let flat = |text: &str| text.split_whitespace().collect::<Vec<_>>().join(" ");
        let tf_flat = flat(tf);
        assert!(
            tf_flat.contains(&format!("alarm_metrics_namespace = \"{NAMESPACE}\"")),
            "local.alarm_metrics_namespace must be {NAMESPACE}"
        );
        assert!(
            tf_flat.contains(&format!("alarm_metrics_metric = \"{METRIC}\"")),
            "local.alarm_metrics_metric must be {METRIC}"
        );
        let alarm = |name: &str| {
            let open = format!("resource \"aws_cloudwatch_metric_alarm\" \"{name}\" {{");
            let start = tf.find(&open).unwrap_or_else(|| panic!("no alarm {name}"));
            let body = &tf[start..];
            flat(&body[..body.find("\n}\n").expect("the resource closes")])
        };
        let published = alarm("published");
        let heartbeat = alarm("alarm_heartbeat_missing");
        for (which, body, dimension) in [
            ("published", &published, "each.key".to_string()),
            (
                "alarm_heartbeat_missing",
                &heartbeat,
                format!("\"{}\"", Alarm::Heartbeat.name()),
            ),
        ] {
            for line in [
                "namespace = local.alarm_metrics_namespace".to_string(),
                "metric_name = local.alarm_metrics_metric".to_string(),
                format!("dimensions = {{ {DIMENSION} = {dimension} }}"),
                "statistic = \"Sum\"".to_string(),
            ] {
                assert!(body.contains(&line), "{which} must say `{line}`");
            }
        }

        // Every task publishes at least two heartbeats in each period the alarm reads.
        let period: u64 = heartbeat
            .split("period = ")
            .nth(1)
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|n| n.parse().ok())
            .expect("alarm_heartbeat_missing has a literal period");
        assert!(
            period >= 2 * HEARTBEAT_EVERY.as_secs(),
            "a {period} s period sees fewer than two heartbeats every {HEARTBEAT_EVERY:?}"
        );
    }
}
