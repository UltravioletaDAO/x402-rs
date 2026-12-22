# Dedicated Ed25519 receipt key, read from its SSM parameter. Put it there out
# of band before the first deployment; Terraform never reads it into state.

locals {
  # The SSM copy of the secret's private_key field (secrets.tf, decision 266).
  receipt_secrets = [{
    name      = "RECEIPT_SIGNING_KEY"
    valueFrom = "${local.facilitator_parameter_arn_prefix}/receipt-signing-key/private_key"
  }]
}
