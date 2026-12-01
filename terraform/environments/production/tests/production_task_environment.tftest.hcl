# The facilitator container's environment, as Terraform evaluates it, for the variables the
# /supported profile reads (src/facilitator_local/production_profile.rs): exactly
# tests/fixtures/production-task-environment.json, the file that profile reads instead of the HCL.
# Whatever form the Terraform declares them in (a tfvars list, a map walked by a for, an
# interpolated name, a conditional, a local nothing uses), Terraform evaluates it before the
# comparison. Against a mocked AWS.
#
# What this covers, and nothing more:
#   - the task definition's evaluated environment for those variables, exactly the fixture,
#     never a secret, never in another container;
#   - no environmentFiles on the facilitator container;
#   - its entryPoint and command naming none of those variables;
#   - the Dockerfile naming none of them, and mentioning no .env.
# The container keys are matched whatever their capitalization (EntryPoint, EnvironmentFiles).
# Out of scope: a wrapper or entry script that sets them (a shell loop, a script in the image), an
# ARG interpolated into an ENV, a .env baked into the image by another route. The probe that
# compares the live /supported with its previous answer after each deploy sees what those change.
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

  # No environment file, no entry point or command naming one of them (keys matched whatever their
  # capitalization: the provider takes EntryPoint as entryPoint), and a Dockerfile that names none
  # and mentions no .env.
  assert {
    condition = (
      alltrue([
        for k, v in jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0] :
        contains(["null", "[]"], jsonencode(v)) if lower(k) == "environmentfiles"
      ]) &&
      alltrue([
        for name in keys(jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment) :
        !strcontains(jsonencode([
          for k, v in jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0] :
          v if contains(["entrypoint", "command"], lower(k))
        ]), name) &&
        !strcontains(file("${path.module}/../../../Dockerfile"), name)
      ]) &&
      !strcontains(lower(file("${path.module}/../../../Dockerfile")), ".env")
    )
    error_message = "The facilitator container has an environmentFiles entry, or its entryPoint or command names a variable of tests/fixtures/production-task-environment.json, or the Dockerfile names one or mentions a .env."
  }
}
