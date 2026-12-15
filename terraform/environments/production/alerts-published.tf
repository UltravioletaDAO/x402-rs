# Alarms on metrics the facilitator publishes itself (src/alarm.rs).
#
# Each alarm reads the Events metric of the Facilitator/Alarms namespace, one Alarm dimension
# per name below. The process publishes that metric with PutMetricData, so each alarm counts
# what the process did, not lines of its log. The log line each alarm names is still
# written, for whoever reads the log.
#
# Created by the pipeline: the alarms and the task role's policy are in the `-target` lists
# of .github/workflows/ci.yaml. The role's permissions boundary (main.tf,
# aws_iam_policy.ecs_task_boundary) is not: CI cannot change it, and without its
# AlarmMetrics statement every PutMetricData is refused. Apply it by hand before the first
# deploy that publishes.
#
# The log-filter alarms these replace stay until the heartbeat below has data in production;
# tests/scripts/test_ci_alarms_read_published_metrics.py holds the list of those that remain,
# and fails on any new one.
#
# A Rust test (alarm::tests::every_alarm_has_its_terraform_alarm) holds the keys of
# local.published_alarms to alarm::Alarm, and reads the heartbeat alarm's dimension.

locals {
  alarm_metrics_namespace = "Facilitator/Alarms"
  alarm_metrics_metric    = "Events"

  # One entry per alarm::Alarm but the heartbeat. `page = false` keeps the alarm without
  # actions: a metric to read during an incident, not a page.
  published_alarms = {
    discovery_catalog_near_limit = {
      period              = 3600
      evaluation_periods  = 24
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "The Bazaar catalog holds 80 percent or more of the listings it takes",
        "(DISCOVERY_MAX_REGISTERED, GET /discovery/config catalog.maxRegistered), or refused a",
        "new URL with 409 catalog_full. The log line (discovery_catalog_near_limit) carries held",
        "and limit. Every listing is read in full on each catalog write (~22 KB of task memory",
        "each): raise the limit only with the task's memory in view, or clear listings, which is",
        "a decision of the owner.",
      ])
    }
    dx402_store_fallback = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "DX402 evidence is being written to S3 because Pinata refused",
        "(dx402_primary_store_unavailable). Payments are unaffected and evidence is still",
        "durable, but the primary store is down, out of quota, or the JWT expired. Check the",
        "JWT's `exp`, then the Pinata dashboard; its file counter excludes PRIVATE files, which",
        "is what DX402 writes.",
      ])
    }
    erc8004_daily_limit_refusal = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "An ERC-8004 write was refused with 429 erc8004_daily_write_limit: a network reached its",
        "writes for the UTC day. The log line carries network and limit. A burst is either abuse",
        "of the facilitator's gas or a partner's launch. Raise ERC8004_DAILY_WRITE_CAP_<NETWORK>",
        "only for the second.",
      ])
    }
    evm_nonce_desync = {
      period              = 300
      evaluation_periods  = 3
      datapoints_to_alarm = 2
      threshold           = 5
      comparison_operator = "GreaterThanThreshold"
      page                = true
      description = join(" ", [
        "EVM nonce desync: a node answered 'nonce too high' to transactions the facilitator",
        "sent, so its in-memory nonce counter has run ahead of the chain. Counted once per",
        "refused send. Healthy baseline is 0; >5 per 5 min for 2 of 3 periods ignores a stray",
        "retry. The 2026-09-01 storm was the resync ratchet (b4170d76); a firing means a ratchet",
        "is back, not that the writer lease broke.",
      ])
    }
    evm_signer_transactions_stuck = {
      period              = 300
      evaluation_periods  = 2
      datapoints_to_alarm = 2
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "An EVM signer's next nonce has not advanced for ten minutes while transactions pile up",
        "behind it (evm_signer_transactions_stuck). Every settle on that chain is failing until",
        "the head clears; the balance looks untouched because the stuck queue reserves it. The",
        "log line carries network, signer and first_unmined_nonce, the one to replace. Diagnose",
        "with `python3 scripts/polygon_destrabar_cola.py --dry-run` and read",
        "docs/handoffs/2026-09-10-polygon-cola.md before running it with --apply.",
      ])
    }
    gas_ceiling_refusal = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "A transaction the facilitator would pay for was refused because its gas estimate is",
        "above the ceiling for its kind of call (400 gas_over_limit or erc8004_gas_over_limit).",
        "Nothing was sent. The log line carries network, kind, estimated and ceiling: a caller",
        "probing for an expensive call, or a ceiling too low for a real one (GET /config,",
        "evmGasCeilings; override EVM_MAX_GAS_<CALL>_<NETWORK> or ERC8004_MAX_GAS_<NETWORK>).",
      ])
    }
    network_startup_probe = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "A startup probe found a network misconfigured. An EVM RPC answered eth_chainId with",
        "another chain (evm_rpc_chain_id_mismatch): the network stays served and its payments",
        "fail until the RPC URL or the declared chain id is fixed. Or Arc's RPC did not answer",
        "eth_chainId at startup (arc_rpc_chain_id_unverified). Or native Hedera failed its",
        "health check at startup (hedera_health_failed_at_startup). /health/ready reports each.",
      ])
    }
    receipt_store_failure = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = false
      description = join(" ", [
        "A request to the receipt store failed (receipt_store_failure): a DynamoDB error other",
        "than a lost condition, or no answer within the timeout. A metric to read during an",
        "incident, not a page; receipt_store_dynamodb_errors and receipt_store_latency page.",
      ])
    }
    solana_mint_fee_payer_dry = {
      period              = 300
      evaluation_periods  = 1
      datapoints_to_alarm = 1
      threshold           = 1
      comparison_operator = "GreaterThanOrEqualToThreshold"
      page                = true
      description = join(" ", [
        "An ERC-8004 identity mint on Solana was REFUSED because the fee payer cannot cover it",
        "(solana_mint_fee_payer_insufficient). Nothing was written to the chain, but every mint",
        "fails until the wallet is funded. The log line carries the available and required",
        "lamports. Fund F742C4VfFLQ9zRQyithoj5229ZgtX2WqKCSFKgH2EThq.",
      ])
    }
  }
}

resource "aws_cloudwatch_metric_alarm" "published" {
  for_each = local.published_alarms

  alarm_name          = "facilitator-${var.environment}-alarm-${replace(each.key, "_", "-")}"
  namespace           = local.alarm_metrics_namespace
  metric_name         = local.alarm_metrics_metric
  dimensions          = { Alarm = each.key }
  statistic           = "Sum"
  period              = each.value.period
  evaluation_periods  = each.value.evaluation_periods
  datapoints_to_alarm = each.value.datapoints_to_alarm
  threshold           = each.value.threshold
  comparison_operator = each.value.comparison_operator
  treat_missing_data  = "notBreaching"
  alarm_description   = each.value.description

  alarm_actions = each.value.page ? [aws_sns_topic.alerts.arn] : []
  ok_actions    = each.value.page ? [aws_sns_topic.alerts.arn] : []

  tags = {
    Name        = "facilitator-${var.environment}-alarm-${replace(each.key, "_", "-")}"
    Environment = var.environment
  }
}

# Every task publishes a heartbeat once a minute (alarm::HEARTBEAT_EVERY). None for ten
# minutes means no alarm above can fire either: the publish is refused (the boundary or the
# policy), CloudWatch is unreachable, or no task is running. Missing data is breaching on
# purpose: it is the one condition this alarm exists to see.
resource "aws_cloudwatch_metric_alarm" "alarm_heartbeat_missing" {
  alarm_name          = "facilitator-${var.environment}-alarm-heartbeat-missing"
  namespace           = local.alarm_metrics_namespace
  metric_name         = local.alarm_metrics_metric
  dimensions          = { Alarm = "heartbeat" }
  statistic           = "Sum"
  period              = 300
  evaluation_periods  = 2
  datapoints_to_alarm = 2
  threshold           = 1
  comparison_operator = "LessThanThreshold"
  treat_missing_data  = "breaching"
  alarm_description = join(" ", [
    "No task has published its alarm heartbeat for ten minutes, so every alarm on the",
    "Facilitator/Alarms metrics is blind. The task logs 'alarm metrics not published' with",
    "the error: an AccessDenied means the role's boundary or its AlarmMetricsPublish policy",
    "is missing (alerts-published.tf); no such line at all means no task is running or",
    "ALARM_METRICS_ENABLED is not true.",
  ])

  alarm_actions = [aws_sns_topic.alerts.arn]
  ok_actions    = [aws_sns_topic.alerts.arn]

  tags = {
    Name        = "facilitator-${var.environment}-alarm-heartbeat-missing"
    Environment = var.environment
  }
}

# PutMetricData into the alarms namespace, and into nothing else. Granted by name: this
# policy is in the image deploy's target list (local.ecs_task_role_arn, main.tf).
resource "aws_iam_role_policy" "alarm_metrics_publish" {
  name = "AlarmMetricsPublish"
  role = local.ecs_task_role_name

  policy = jsonencode({
    Version = "2012-10-17"
    Statement = [
      {
        Sid      = "AlarmMetrics"
        Effect   = "Allow"
        Action   = ["cloudwatch:PutMetricData"]
        Resource = "*"
        Condition = {
          StringEquals = {
            "cloudwatch:namespace" = local.alarm_metrics_namespace
          }
        }
      },
    ]
  })
}
