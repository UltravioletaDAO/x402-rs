# The balances Lambda's policy (lambda-balances.tf, balances_lambda_secrets): it reads the premium
# RPCs from the SSM parameters the task reads, /facilitator/rpc-mainnet/<network>, by path, and
# decrypts them only through SSM with the key their alias names. Against a mocked AWS.
#
# No credentials and no state: in terraform/environments/production,
#   terraform init -backend=false && terraform test
# (CI: job "Build & test", step "Terraform NAT guards", which runs every file in tests/).
# lambda/balances/handler.py reads that path (tests/scripts/test_ssm_rpc_balances.py).

mock_provider "aws" {
  mock_resource "aws_iam_role" {
    defaults = {
      arn = "arn:aws:iam:::role/mock"
    }
  }
  # A placeholder of the right shape, not an account: this repo is public.
  mock_data "aws_caller_identity" {
    defaults = {
      account_id = "000000000000"
    }
  }
}
mock_provider "archive" {}

run "the_lambda_reads_the_rpc_parameters_through_ssm" {
  command = plan

  plan_options {
    target = [aws_iam_role_policy.balances_lambda_secrets]
  }

  assert {
    condition = length([
      for st in jsondecode(aws_iam_role_policy.balances_lambda_secrets.policy).Statement : st
      if try(st.Sid, "") == "RpcParameters" &&
      flatten([st.Action]) == ["ssm:GetParametersByPath"] &&
      toset(flatten([st.Resource])) == toset([
        "arn:aws:ssm:${var.aws_region}:000000000000:parameter/facilitator/rpc-mainnet",
        "arn:aws:ssm:${var.aws_region}:000000000000:parameter/facilitator/rpc-mainnet/*",
      ])
    ]) == 1
    error_message = "The balances Lambda must read /facilitator/rpc-mainnet by path, and nothing else in SSM."
  }

  assert {
    condition = length([
      for st in jsondecode(aws_iam_role_policy.balances_lambda_secrets.policy).Statement : st
      if try(st.Sid, "") == "RpcParametersKey" &&
      flatten([st.Action]) == ["kms:Decrypt"] &&
      try(st.Condition.StringEquals["kms:ViaService"], "") == "ssm.${var.aws_region}.amazonaws.com" &&
      try(st.Condition["ForAnyValue:StringEquals"]["kms:ResourceAliases"], "") == "alias/facilitator-bazaar-admin-token"
    ]) == 1
    error_message = "The balances Lambda must decrypt only through SSM, with the key alias/facilitator-bazaar-admin-token names."
  }

  # KMS in exactly one statement, the one above: no Decrypt without its conditions beside it.
  assert {
    condition = length([
      for st in jsondecode(aws_iam_role_policy.balances_lambda_secrets.policy).Statement : st
      if anytrue([for action in flatten([st.Action]) : startswith(action, "kms:")])
    ]) == 1
    error_message = "Only the RpcParametersKey statement may grant a KMS action."
  }

  # No other SSM action, and no SSM write.
  assert {
    condition = alltrue(flatten([
      for st in jsondecode(aws_iam_role_policy.balances_lambda_secrets.policy).Statement : [
        for action in flatten([st.Action]) :
        !startswith(action, "ssm:") || action == "ssm:GetParametersByPath"
      ]
    ]))
    error_message = "The balances Lambda may only read parameters by path."
  }
}

# A refused SSM read only logs in the Lambda: this alarm is what says it.
run "a_refused_read_pages" {
  command = plan

  plan_options {
    target = [aws_cloudwatch_metric_alarm.balances_private_rpcs_missing]
  }

  assert {
    condition = (
      aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.namespace == "Facilitator/Chains" &&
      aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.metric_name == "PrivateRpcsMissing" &&
      aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.comparison_operator == "GreaterThanOrEqualToThreshold" &&
      aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.threshold == 1 &&
      aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.statistic == "Minimum" &&
      length(aws_cloudwatch_metric_alarm.balances_private_rpcs_missing.alarm_actions) == 1
    )
    error_message = "balances_private_rpcs_missing must page when the Lambda reports PrivateRpcsMissing >= 1 in Facilitator/Chains."
  }
}
