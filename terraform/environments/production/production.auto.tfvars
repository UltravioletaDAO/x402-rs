# ============================================================================
# Variable values for the production environment -- VERSIONED ON PURPOSE.
#
# Terraform auto-loads any *.auto.tfvars in the working directory, so this file
# applies identically to a local `terraform apply` and to CI. That is the whole
# point of it.
#
# WHY THIS FILE EXISTS
#
# `terraform.tfvars` is gitignored. CI checks the repo out without it, so every
# apply in the pipeline ran on the DEFAULTS in variables.tf while operators ran
# on their local tfvars. Two sources of truth for the same value, one of them
# invisible to code review. When they disagreed the deploy silently won:
# CloudTrail on 2026-08-14 caught the CI role putting alb_idle_timeout back from
# 600 to 180, thirteen minutes after an operator set it, deploy after deploy.
#
# The defence up to now was a comment on each variable telling the next person to
# remember to edit two files. It is the same shape of defence that failed for
# image_tag in image-pin.tf, and for the same reason: it competes with attention,
# and attention goes to whatever the operator came to change.
#
# So the value lives here instead, in the repo, where CI and the operator read
# the SAME bytes and every change to one is a reviewable diff.
#
# NOTHING SECRET GOES IN THIS FILE. These are operational knobs -- capacity,
# timeouts, retention, feature flags -- plus the NAMES (never the contents) of
# Secrets Manager entries. Credentials are fetched at runtime from Secrets
# Manager; see secrets.tf. Every value below was already published verbatim as a
# default in variables.tf, so committing this file discloses nothing new. If a
# value would be damaging to publish, it does not belong here: put it in Secrets
# Manager and reference it.
#
# PRECEDENCE, AND THE ONE THING THAT WILL SURPRISE YOU
#
# *.auto.tfvars loads AFTER terraform.tfvars and beats it. Measured, not assumed:
# with 512 in terraform.tfvars and 1024 here, `terraform console` answers 1024.
#
# So a leftover terraform.tfvars is now WORSE than useless -- it reads like an
# override and is silently inert. Delete it. To override deliberately for one
# local run, put the value in a file of any other name and pass it on the command
# line, which does win:
#
#   terraform plan -var-file=local.tfvars        # or: -var 'desired_count=1'
#
# The defaults in variables.tf likewise stop being the operative value. They
# remain documentation and a safety net, and keeping them in agreement is still
# polite, but they are no longer the only thing standing between an operator and
# a silent revert.
#
# image_tag is deliberately ABSENT. Read its comment in variables.tf: a value
# parked in a tfvars file ages into a rollback instruction, which is how
# production went back two months on 2026-08-03. CI passes it with -var on every
# release; a bare apply falls through to the image already running.
# ============================================================================

# General
aws_region  = "us-east-2"
environment = "production"

# Network
vpc_cidr           = "10.1.0.0/16"
availability_zones = ["us-east-2a", "us-east-2b"]
single_nat_gateway = true
# COSTO-X402 B5: the tasks egress from the public subnets with their own IP. The NAT went
# off in its own change (X402-NAT-OFF) after both tasks ran a day in the public subnets.
# The merge destroys nothing (the NAT is outside every -target): a hand `plan -out` from
# main does, and it stops while anything but a VPC endpoint has an ENI in a subnet that
# routes through the private table. Rollback after it is off (the deploy never creates the NAT): from a branch with
# enable_nat_gateway = true, a HAND apply `terraform plan -out=nat.tfplan
# -target=aws_route_table.private` (drags aws_nat_gateway.main and aws_eip.nat), review,
# `apply nat.tfplan`; verify the NAT `available` and the private default route `active`
# (not blackhole) on the new NAT; only then merge that branch, and then another PR with
# ecs_tasks_in_public_subnets = false. Do NOT git revert PR #115 after the NAT is off
# without the first two steps: a PR that changes both values together leaves the tasks
# with no egress. Full runbook: docs/handoffs/COSTO-X402-recorte-aws.md.
enable_nat_gateway          = false
ecs_tasks_in_public_subnets = true

# ECS task sizing
task_cpu    = 512  # 0.5 vCPU (COSTO-X402 B3; revert to 1024 if the boot log says workers=1)
task_memory = 2048 # 2 GB   (1 GB under COSTO-X402 B3 until 2026-12; the Bazaar catalog outgrew it)

# desired_count carries `ignore_changes` on aws_ecs_service.facilitator (main.tf),
# so Terraform never writes it and this value cannot move the running count.
# min_capacity is what actually holds the floor.
desired_count = 2
min_capacity  = 2 # a single task is not a service
max_capacity  = 3

# Auto-scaling targets
alb_request_count_target_value = 15 # req/min/target -- the primary signal; CPU never fires here
memory_target_value            = 80

# ALB
alb_idle_timeout = 600 # must outlast the facilitator's own 300s timeout
# Step 2 of the two-step rollout in var.alb_access_logs_enabled. Step 1 (the
# bucket facilitator-production-alb-logs, its policy and lifecycle) is applied
# and in state since before 2026-09-05. This flips the ALB to write into it.
# aws_lb.main sits inside CI's targeted deploy graph, so MERGING this line
# applies it on the next deploy of main -- that is the owner's call, which is
# why it lives in its own PR. It is what finally answers "where did the
# 2026-08-30 release probe come from": today neither the ALB nor the app keeps
# the peer address.
alb_access_logs_enabled = true

# DNS
domain_name      = "facilitator.ultravioletadao.xyz"
hosted_zone_name = "ultravioletadao.xyz"

# Secrets Manager entry NAMES (identifiers, never contents)
evm_secret_name       = "facilitator-evm-private-key"
solana_secret_name    = "facilitator-solana-keypair"
quicknode_secret_name = "facilitator-quicknode-base-rpc"

# Escrow lifecycle orders (release / refundInEscrow on POST /settle).
# off -> log on 2026-09-05: verify-and-report only, nothing is rejected yet.
# See var.escrow_lifecycle_auth before touching this: "enforce" cuts off every
# caller of every operator that does not sign. To require signed orders for one
# operator, enforce it in OperatorAddresses (lifecycle_enforced) instead.
escrow_lifecycle_auth = "log"

# CloudWatch
log_retention_days        = 30    # 7 lost the 2026-08-10 incident to expiry
enable_container_insights = false # COSTO-X402 B8; no-running-tasks alarm moved to ALB HealthyHostCount

# Container registry
ecr_repository_name = "facilitator"
# COSTO-X402 B15: off until scripts/ecr_rollback_anchors.py --tag and --preview exit 0.
enable_facilitator_ecr_lifecycle = false

# Observability stack (Grafana + Prometheus + Tempo) -- off is $0/month
enable_observability = false

# Zama fhe-transfer: off (decision 171, 2026-10-06). Deploy this BEFORE
# destroying terraform/environments/zama-testnet, and turn it back on only
# AFTER that stack is up again -- see its README.md, "On/off".
enable_zama = false

# Arc: real v1/v2 canaries and replay checks passed on both networks, 2026-09-16.
arc_testnet_enabled = true
arc_mainnet_enabled = true

# Low-balance alert for the Arc mainnet signer, in native USDC (it pays Arc gas).
# Replaces the 0.1 placeholder: room to refill well before settles run short.
arc_minimum_gas_usdc = 5

# Native Hedera: both ledgers have funded accounts and verified USDC canaries.
hedera_enabled_testnet    = true
hedera_enabled_mainnet    = true
hedera_account_id_testnet = "0.0.10576385"
hedera_account_id_mainnet = "0.0.10868300"
# Quota reserves the maximum signed fee, not the actual network fee.
# Testnet has two additional reservations for portable-receipt acceptance.
hedera_daily_budget_tinybars_testnet = 1200000000
hedera_daily_budget_tinybars_mainnet = 1000000000
