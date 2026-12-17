# The alarms on the metrics the facilitator publishes (alerts-published.tf): each reads what
# src/alarm.rs publishes, the Events metric of Facilitator/Alarms with one Alarm dimension
# per alarm, summed. Against a mocked AWS.
#
# No credentials and no state: in terraform/environments/production,
#   terraform init -backend=false && terraform test
# (CI: job "Build & test", step "Terraform NAT guards", which runs every file in tests/).
# The names the Rust code shares with this configuration (namespace, metric, dimension, the
# alarm names, the heartbeat's period) are held by alarm::tests::every_alarm_has_its_terraform_alarm.

mock_provider "aws" {
  # As in receipts_store.tftest.hcl: certificate and topic ARNs are validated, and the
  # imported alarms build a topic ARN from the account id. Placeholders, not an account.
  mock_resource "aws_acm_certificate" {
    defaults = {
      arn = "arn:aws:acm:us-east-2::certificate/mock"
    }
  }
  mock_resource "aws_sns_topic" {
    defaults = {
      arn = "arn:aws:sns:us-east-2::facilitator-alerts-mock"
    }
  }
  mock_data "aws_caller_identity" {
    defaults = {
      account_id = "000000000000"
    }
  }
}
mock_provider "archive" {}

# Setup, first, as in nat_guard.tftest.hcl: the teardown walks the whole configuration, and
# the certificate validation records take their for_each keys from the certificates.
run "the_certificates_exist" {
  command = apply

  plan_options {
    target = [aws_acm_certificate.main, aws_acm_certificate.metrics]
  }
}

run "the_alarms_read_what_the_facilitator_publishes" {
  command = apply

  plan_options {
    target = [
      aws_cloudwatch_metric_alarm.published,
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing,
      aws_iam_role_policy.alarm_metrics_publish,
    ]
  }

  # Each alarm counts its own dimension of the one metric alarm.rs publishes. Another metric
  # name, namespace, dimension or statistic here would leave it reading a series nothing writes.
  assert {
    condition = length(aws_cloudwatch_metric_alarm.published) > 0 && alltrue([
      for name, alarm in aws_cloudwatch_metric_alarm.published :
      alarm.namespace == "Facilitator/Alarms" &&
      alarm.metric_name == "Events" &&
      alarm.dimensions == tomap({ Alarm = name }) &&
      alarm.statistic == "Sum" &&
      alarm.treat_missing_data == "notBreaching"
    ])
    error_message = "Every published alarm must read Facilitator/Alarms Events with the dimension Alarm = its own name, summed, missing data not breaching."
  }

  assert {
    condition = alltrue([
      for name, alarm in aws_cloudwatch_metric_alarm.published :
      name == "receipt_store_failure" ? (
        length(alarm.alarm_actions) == 0 && length(alarm.ok_actions) == 0
        ) : (
        toset(alarm.alarm_actions) == toset([aws_sns_topic.alerts.arn]) &&
        toset(alarm.ok_actions) == toset([aws_sns_topic.alerts.arn])
      )
    ])
    error_message = "Every published alarm but receipt_store_failure must notify aws_sns_topic.alerts both ways; receipt_store_failure notifies nobody."
  }

  # The heartbeat: the same metric, its own dimension, and silence is what it fires on.
  assert {
    condition = (
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.namespace == "Facilitator/Alarms" &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.metric_name == "Events" &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.dimensions == tomap({ Alarm = "heartbeat" }) &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.statistic == "Sum" &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.comparison_operator == "LessThanThreshold" &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.threshold == 1 &&
      aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.treat_missing_data == "breaching" &&
      toset(aws_cloudwatch_metric_alarm.alarm_heartbeat_missing.alarm_actions) == toset([aws_sns_topic.alerts.arn])
    )
    error_message = "alarm_heartbeat_missing must read Facilitator/Alarms Events with Alarm = heartbeat, summed, fire below 1 and on missing data, and notify aws_sns_topic.alerts."
  }

  assert {
    condition     = aws_iam_role_policy.alarm_metrics_publish.role == "facilitator-production-ecs-task"
    error_message = "AlarmMetricsPublish must be an inline policy of the task role."
  }
}
