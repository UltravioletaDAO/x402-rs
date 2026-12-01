# The facilitator container's environment, as Terraform evaluates it, for the variables the
# /supported profile reads (src/facilitator_local/production_profile.rs): exactly
# tests/fixtures/production-task-environment.json, the file that profile reads instead of the HCL.
# Every form Terraform accepts (a tfvars list, a map walked by a for, an interpolated name, a
# conditional, a local nothing uses) is evaluated here before it is compared. And the environment
# is all the container receives for them: no environment file, no entry point or command that
# names one, and an image (Dockerfile) that names none and ships no .env. Against a mocked AWS.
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

  # No other way in: no environment file, no entry point or command naming one of them, and an
  # image that sets none and ships no .env for the binary to load.
  assert {
    condition = (
      contains(["null", "[]"], jsonencode(try(jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0].environmentFiles, null))) &&
      alltrue([
        for name in keys(jsondecode(file("${path.module}/../../../tests/fixtures/production-task-environment.json")).environment) :
        !strcontains(jsonencode([
          try(jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0].entryPoint, null),
          try(jsondecode(aws_ecs_task_definition.facilitator.container_definitions)[0].command, null),
        ]), name) &&
        !strcontains(file("${path.module}/../../../Dockerfile"), name)
      ]) &&
      !strcontains(lower(file("${path.module}/../../../Dockerfile")), ".env")
    )
    error_message = "The facilitator could receive a variable of tests/fixtures/production-task-environment.json another way: an environmentFiles entry, its entryPoint or command, or the Dockerfile (an ENV, or a .env file). The fixture would no longer be all it receives."
  }
}
