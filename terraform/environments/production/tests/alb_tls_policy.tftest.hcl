# The facilitator's HTTPS listener offers the hybrid post-quantum key exchange: the
# ELBSecurityPolicy-TLS13-1-2-PQ-2025-09 policy, the post-quantum variant of the one it replaced
# with the same TLS 1.3 and 1.2 ciphers. Against a mocked AWS.
#
# No credentials and no state: in terraform/environments/production,
#   terraform init -backend=false && terraform test
# (CI: job "Build & test", step "Terraform NAT guards", which runs every file in tests/).
# The deploy job applies the listener with the service (aws_ecs_service.facilitator depends on it),
# so a deploy from main sets the policy this file holds.

mock_provider "aws" {
  # As in near_escrow.tftest.hcl: the task definition validates its role ARNs, and a mock makes
  # up random strings. No account id in either: this repo is public.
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

# Setup, first, as in nat_guard.tftest.hcl: the certificate validation records take their
# for_each keys from the certificates, and the listener waits on that validation.
run "the_certificates_exist" {
  command = apply

  plan_options {
    target = [aws_acm_certificate.main, aws_acm_certificate.metrics]
  }
}

run "the_listener_offers_the_post_quantum_key_exchange" {
  command = plan

  plan_options {
    target = [aws_lb_listener.https]
  }

  # The exact policy, not a substring: a move to another one (the -Res- variant that also drops
  # the CBC ciphers, say) is a decision of its own and turns this red.
  assert {
    condition     = aws_lb_listener.https.ssl_policy == "ELBSecurityPolicy-TLS13-1-2-PQ-2025-09"
    error_message = "The HTTPS listener is not on ELBSecurityPolicy-TLS13-1-2-PQ-2025-09."
  }

  assert {
    condition     = aws_lb_listener.https.protocol == "HTTPS" && tostring(aws_lb_listener.https.port) == "443"
    error_message = "The post-quantum policy belongs to the HTTPS listener on 443."
  }
}
