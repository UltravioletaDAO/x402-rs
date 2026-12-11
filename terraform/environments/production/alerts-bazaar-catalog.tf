# Alarm for the Bazaar catalog nearing its registration limit (DISCOVERY_MAX_REGISTERED,
# src/discovery_config.rs). At the limit POST /discovery/register takes no new URL
# (409 catalog_full); this says so before it happens.
#
# Created by the pipeline: both addresses below are in the `-target` list of the
# "Deploy observability" step in .github/workflows/ci.yaml.
#
# Filter-pattern note: a bare token (discovery_config::CATALOG_NEAR_LIMIT), as
# alerts-receipts-store.tf. The registry writes it on every registration that leaves the
# catalog at or past 80 percent of the limit, and on every one refused because it is full;
# src/discovery.rs tests hold the token, this pattern and the limit in main.tf together.

resource "aws_cloudwatch_log_metric_filter" "discovery_catalog_near_limit" {
  name           = "facilitator-discovery-catalog-near-limit"
  log_group_name = aws_cloudwatch_log_group.facilitator.name
  pattern        = "discovery_catalog_near_limit"

  metric_transformation {
    name          = "DiscoveryCatalogNearLimit"
    namespace     = "Facilitator/Bazaar"
    value         = "1"
    unit          = "Count"
    default_value = "0"
  }
}

resource "aws_cloudwatch_metric_alarm" "discovery_catalog_near_limit" {
  alarm_name          = "facilitator-${var.environment}-discovery-catalog-near-limit"
  namespace           = aws_cloudwatch_log_metric_filter.discovery_catalog_near_limit.metric_transformation[0].namespace
  metric_name         = aws_cloudwatch_log_metric_filter.discovery_catalog_near_limit.metric_transformation[0].name
  statistic           = "Sum"
  period              = 3600
  evaluation_periods  = 1
  datapoints_to_alarm = 1
  threshold           = 1
  comparison_operator = "GreaterThanOrEqualToThreshold"
  treat_missing_data  = "notBreaching"

  alarm_description = join(" ", [
    "The Bazaar catalog holds 80 percent or more of the listings it takes",
    "(DISCOVERY_MAX_REGISTERED, GET /discovery/config catalog.maxRegistered), or refused a",
    "new URL with 409 catalog_full. The log line carries held and limit. Every listing is",
    "read in full on each catalog write (~22 KB of task memory each): raise the limit only",
    "with the task's memory in view, or clear listings, which is a decision of the owner.",
  ])

  alarm_actions = [aws_sns_topic.alerts.arn]
  ok_actions    = [aws_sns_topic.alerts.arn]

  tags = {
    Name        = "facilitator-${var.environment}-discovery-catalog-near-limit"
    Environment = var.environment
  }
}
