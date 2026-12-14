# The facilitator container's environment, as Terraform evaluates it, for the variables the
# /supported profile reads (src/facilitator_local/production_profile.rs): exactly
# tests/fixtures/production-task-environment.json, the file that profile reads instead of the HCL.
# Whatever form the Terraform declares them in (a tfvars list, a map walked by a for, an
# interpolated name, a conditional, a local nothing uses), Terraform evaluates it before the
# comparison. Against a mocked AWS.
#
# What this covers:
#   - the task definition's evaluated environment for those variables: exactly the fixture, never a
#     secret, never in another container;
#   - the facilitator container's keys: exactly the list of
#     tests/fixtures/production-facilitator-container.json, spelled exactly. The AWS provider reads
#     a container definition the way Go's encoding/json does, matching keys by Unicode case folding
#     (a key spelled with a long s, U+017F, is read as its plain-s twin), so any other spelling of
#     any key fails here. That list has no entryPoint, command or environmentFiles;
#   - the Dockerfile, read with its continued lines joined as Docker reads them: no escape
#     directive; one ENTRYPOINT or CMD, and it is ENTRYPOINT ["x402-rs"]; no name built from a
#     variable (no "$" right after a name character); none of those variables named; no .env.
# Not covered: what a base image sets (its own ENV, an ONBUILD), and a file other than .env the
# binary might read at run time. After each rollout, the deploy job compares the live /supported
# with tests/fixtures/supported-baseline.json and warns about every key it no longer announces.
#
# No credentials and no state: in terraform/environments/production,
#   terraform init -backend=false && terraform test
# (CI: job "Build & test", step "Terraform NAT guards", which runs every file in tests/).

mock_provider "aws" {
  # As in near_escrow.tftest.hcl: the task definition validates its role ARNs, and a mock makes up
  # random strings. No account id in either: this repo is public.
  mock_resource "aws_iam_role" {
    defaults = {
      arn = "arn:aws:iam:::role/mock"
    }
  }
  mock_resource "aws_acm_certificate" {
    defaults = {
      arn = "arn:aws:acm:us-east-2::certificate/mock"
    }
  }
  mock_data "aws_caller_identity" {
    defaults = {
      account_id = "000000000000"
    }
  }
}
mock_provider "archive" {}

# Setup, first, as in nat_guard.tftest.hcl: the teardown walks the whole configuration, and the
# certificate validation records take their for_each keys from the certificates.
run "the_certificates_exist" {
  command = apply

  plan_options {
    target = [aws_acm_certificate.main, aws_acm_certificate.metrics]
  }
}

run "the_profile_variables_are_what_the_facilitator_receives" {
  command = apply

  plan_options {
    target = [aws_ecs_task_definition.facilitator]
  }

  assert {
    condition     = jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0].name == "facilitator"
    error_message = "The facilitator's container is no longer the first of its task definition: point this test and the fixture at it."
  }

  # Per variable, every value the container receives (none, or one), against the fixture's
  # (null: none). A variable set twice, or set where the fixture says none, is a difference.
  assert {
    condition = jsonencode({
      for name in keys(jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment) :
      name => [
        for e in jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0].environment :
        e.value if e.name == name
      ]
      }) == jsonencode({
      for name, value in jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment :
      name => compact([value])
    })
    error_message = "The facilitator's environment differs from tests/fixtures/production-task-environment.json for a variable /supported reads. Make the fixture say what the container receives (null for none); the /supported guards then check /supported against it."
  }

  # Public values, never secrets, and no other container sets them.
  assert {
    condition = alltrue(flatten([
      for i, c in jsondecode(aws_ecs_task_definition.facilitator.container_definitions) : [
        for name in keys(jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment) :
        !contains([for s in try(c.secrets, []) : s.name], name) &&
        (i == 0 || !contains([for e in try(c.environment, []) : e.name], name))
      ]
    ]))
    error_message = "A variable of tests/fixtures/production-task-environment.json is a secret, or is set in another container: the profile reads plain values of the facilitator's container only."
  }

  # No other way in, by exact lists rather than by names: the container's keys are exactly the
  # fixture's (so no entryPoint, command or environmentFiles, in any spelling), and the Dockerfile,
  # read with its continued lines joined, starts the binary itself and names none of the variables.
  assert {
    condition = (
      toset(keys(jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0])) == toset(jsondecode(file("${path.module}/../../../tests/fixtures/production-facilitator-container.json")).keys) &&
      length(regexall("(?im)^#\\s*escape\\s*=", file("${path.module}/../../../Dockerfile"))) == 0 &&
      length(regexall("(?im)^\\s*(ENTRYPOINT|CMD)\\b", replace(replace(file("${path.module}/../../../Dockerfile"), "\\\r\n", ""), "\\\n", ""))) == 1 &&
      strcontains(file("${path.module}/../../../Dockerfile"), "ENTRYPOINT [\"x402-rs\"]") &&
      length(regexall("[A-Za-z0-9_]\\$", file("${path.module}/../../../Dockerfile"))) == 0 &&
      alltrue([
        for name in keys(jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment) :
        !strcontains(replace(replace(file("${path.module}/../../../Dockerfile"), "\\\r\n", ""), "\\\n", ""), name)
      ]) &&
      !strcontains(lower(file("${path.module}/../../../Dockerfile")), ".env")
    )
    error_message = "The facilitator could receive a variable of tests/fixtures/production-task-environment.json another way: its container carries a key outside tests/fixtures/production-facilitator-container.json (entryPoint, command, environmentFiles, or a key spelled another way), or the Dockerfile declares an escape character, starts something other than x402-rs, builds a name from a variable, names one of the variables, or mentions a .env."
  }
}
