#!/bin/bash
# ============================================================================
# Secrets Validation Script
# ============================================================================
# This script validates the SSM parameters the facilitator task reads (decision 266,
# secrets.tf): the field parameter where the task reads a field
# (/facilitator/<name>/private_key, NEAR's account_id too), the whole parameter where it
# reads the whole value (Stellar), and the per-network RPC parameters -- never the
# whole-JSON copies beside the fields, which nothing keeps current. And that every
# parameter the registered task definition names exists: Terraform reads no secret at plan
# time (decision 375), so a missing one shows up only as a task that does not start.
#
# Usage:
#   ./validate_secrets.sh [--region us-east-2]
#
# Exit codes:
#   0 - All secrets valid
#   1 - Missing or invalid secrets
# ============================================================================

set -euo pipefail

# Configuration
REGION="${1:-us-east-2}"
FAILED=0

# Colors for output
RED='\033[0;31m'
GREEN='\033[0;32m'
YELLOW='\033[1;33m'
BLUE='\033[0;34m'
NC='\033[0m' # No Color

# Helper functions
error() {
    echo -e "${RED}✗ $1${NC}" >&2
    FAILED=1
}

success() {
    echo -e "${GREEN}✓ $1${NC}"
}

warning() {
    echo -e "${YELLOW}⚠ $1${NC}"
}

info() {
    echo -e "${BLUE}ℹ $1${NC}"
}

# facilitator-<name> -> /facilitator/<name>
param_name() {
    echo "/facilitator/${1#facilitator-}"
}

# An RPC bundle as one JSON object, from its per-network parameters -- the ones the task
# reads (/facilitator/rpc-mainnet/<network>), not the whole-bundle copy beside them.
read_rpc_bundle() {
    local found
    found=$(aws ssm get-parameters-by-path --path "$(param_name "$1")/" --with-decryption \
        --region "$REGION" --query 'Parameters[].{k:Name,v:Value}' --output json 2> /dev/null) || return 1
    echo "$found" | jq -e 'length > 0' > /dev/null || return 1
    echo "$found" | jq 'map({key: (.k | split("/") | last), value: .v}) | from_entries'
}

# The value of a facilitator secret's parameter, or of one of its fields
# (/facilitator/<name>/<field>); fails when there is none.
read_param() {
    local name
    name="$(param_name "$1")${2:+/$2}"
    aws ssm get-parameter --name "$name" --with-decryption \
        --region "$REGION" --query 'Parameter.Value' --output text 2> /dev/null
}

# Check if AWS CLI is installed
if ! command -v aws &> /dev/null; then
    error "AWS CLI not installed. Install it first."
    exit 1
fi

# Check if jq is installed
if ! command -v jq &> /dev/null; then
    error "jq not installed. Install it first (needed for JSON parsing)."
    exit 1
fi

echo "============================================================================"
echo "Validating Facilitator Secrets - Region: $REGION"
echo "============================================================================"
echo ""

# ============================================================================
# Wallet Secrets (JSON with private_key field)
# ============================================================================

info "Checking wallet secrets..."
echo ""

# EVM Wallets
declare -a evm_secrets=(
    "facilitator-evm-mainnet-private-key"
    "facilitator-evm-testnet-private-key"
    "facilitator-evm-private-key"
)

for secret_name in "${evm_secrets[@]}"; do
    if private_key=$(read_param "$secret_name" private_key); then
        if [[ -n "$private_key" && "$private_key" != "null" ]]; then
            # User is always on stream — never print any portion of the key.
            success "$secret_name: Valid ($(param_name "$secret_name")/private_key: set)"
        else
            error "$secret_name: $(param_name "$secret_name")/private_key is empty"
        fi
    else
        error "$secret_name: $(param_name "$secret_name")/private_key not found in SSM"
    fi
done

echo ""

# Solana Wallets
declare -a solana_secrets=(
    "facilitator-solana-mainnet-keypair"
    "facilitator-solana-testnet-keypair"
    "facilitator-solana-keypair"
)

for secret_name in "${solana_secrets[@]}"; do
    if private_key=$(read_param "$secret_name" private_key); then
        if [[ -n "$private_key" && "$private_key" != "null" ]]; then
            # User is always on stream — never print any portion of the key.
            success "$secret_name: Valid ($(param_name "$secret_name")/private_key: set)"
        else
            error "$secret_name: $(param_name "$secret_name")/private_key is empty"
        fi
    else
        error "$secret_name: $(param_name "$secret_name")/private_key not found in SSM"
    fi
done

echo ""

# NEAR Wallets (needs private_key AND account_id)
declare -a near_secrets=(
    "facilitator-near-mainnet-keypair"
    "facilitator-near-testnet-keypair"
)

for secret_name in "${near_secrets[@]}"; do
    base=$(param_name "$secret_name")
    private_key=$(read_param "$secret_name" private_key) || private_key=""
    account_id=$(read_param "$secret_name" account_id) || account_id=""
    if [[ -n "$private_key" && -n "$account_id" ]]; then
        # User is always on stream — never print any portion of the key.
        success "$secret_name: Valid ($base/account_id: $account_id, $base/private_key: set)"
    else
        [[ -n "$private_key" ]] || error "$secret_name: $base/private_key missing or empty in SSM"
        [[ -n "$account_id" ]] || error "$secret_name: $base/account_id missing or empty in SSM"
    fi
done

echo ""

# Stellar Wallets (plain string, not JSON)
declare -a stellar_secrets=(
    "facilitator-stellar-keypair-mainnet"
    "facilitator-stellar-keypair-testnet"
)

for secret_name in "${stellar_secrets[@]}"; do
    if secret_value=$(read_param "$secret_name"); then

        if [[ $secret_value == S* ]]; then
            # User is always on stream — never print any portion of the key.
            success "$secret_name: Valid (key: set, starts with 'S')"
        else
            error "$secret_name: Invalid format (Stellar secret keys must start with 'S')"
        fi
    else
        error "$secret_name: $(param_name "$secret_name") not found in SSM"
    fi
done

echo ""

# Sui Wallets (the whole parameter, as the task reads it)
declare -a sui_secrets=(
    "facilitator-sui-keypair-mainnet"
    "facilitator-sui-keypair-testnet"
)

for secret_name in "${sui_secrets[@]}"; do
    if secret_value=$(read_param "$secret_name"); then
        if [[ -n "$secret_value" && "$secret_value" != "None" ]]; then
            # User is always on stream — never print any portion of the key.
            success "$secret_name: Valid ($(param_name "$secret_name"): set)"
        else
            error "$secret_name: $(param_name "$secret_name") is empty"
        fi
    else
        error "$secret_name: $(param_name "$secret_name") not found in SSM"
    fi
done

echo ""

# Algorand Wallets (a 25-word mnemonic, the whole parameter)
declare -a algorand_secrets=(
    "facilitator-algorand-mnemonic-mainnet"
    "facilitator-algorand-mnemonic-testnet"
)

for secret_name in "${algorand_secrets[@]}"; do
    if secret_value=$(read_param "$secret_name"); then
        words=$(wc -w <<< "$secret_value" | tr -d ' ')
        if [[ "$words" == "25" ]]; then
            # Never print a word of it.
            success "$secret_name: Valid ($(param_name "$secret_name"): 25 words)"
        else
            error "$secret_name: $(param_name "$secret_name") has $words words, not 25"
        fi
    else
        error "$secret_name: $(param_name "$secret_name") not found in SSM"
    fi
done

echo ""

# ============================================================================
# RPC URL Secrets (JSON with network keys)
# ============================================================================

info "Checking RPC URL secrets..."
echo ""

# Mainnet RPCs
secret_name="facilitator-rpc-mainnet"
if secret_value=$(read_rpc_bundle "$secret_name"); then

    # Expected networks in mainnet RPC secret
    expected_networks=("base" "avalanche" "polygon" "optimism" "celo" "hyperevm" "ethereum" "arbitrum" "unichain" "robinhood" "solana" "near")

    network_count=$(echo "$secret_value" | jq 'keys | length')
    networks=$(echo "$secret_value" | jq -r 'keys | join(", ")')

    success "$secret_name: Found $network_count networks: $networks"

    # Check for expected networks
    for network in "${expected_networks[@]}"; do
        # Use --arg to safely handle network names with special characters
        if echo "$secret_value" | jq -e --arg net "$network" '.[$net]' > /dev/null 2>&1; then
            rpc_url=$(echo "$secret_value" | jq -r --arg net "$network" '.[$net]')
            # Truncate URL to hide API keys
            short_url="${rpc_url:0:30}..."
            success "  - $network: $short_url"
        else
            warning "  - $network: MISSING (using fallback or public RPC)"
        fi
    done
else
    error "$secret_name: no parameter under $(param_name "$secret_name")/ in SSM"
fi

echo ""

# Testnet RPCs
secret_name="facilitator-rpc-testnet"
if secret_value=$(read_rpc_bundle "$secret_name"); then

    network_count=$(echo "$secret_value" | jq 'keys | length')
    networks=$(echo "$secret_value" | jq -r 'keys | join(", ")')

    success "$secret_name: Found $network_count networks: $networks"

    # Testnet RPCs are optional (can use public endpoints)
    for network in $(echo "$secret_value" | jq -r 'keys[]'); do
        # Escape network name for jq (handles dashes and special chars)
        rpc_url=$(echo "$secret_value" | jq -r --arg net "$network" '.[$net]')
        short_url="${rpc_url:0:30}..."
        success "  - $network: $short_url"
    done
else
    error "$secret_name: $(param_name "$secret_name") not found in SSM"
fi

echo ""

# ============================================================================
# Every parameter the task definition names
# ============================================================================
# The registered task definition is what the next task reads. Each of its secrets has to be
# an SSM parameter (never a Secrets Manager ARN: those originals are deleted, decision 375)
# that exists. Metadata only, through describe-parameters: no value is read here.

info "Checking every parameter the task definition names..."
echo ""

TASK_FAMILY="${TASK_FAMILY:-facilitator-production}"
SSM_PARAMETER_ARN='^arn:aws:ssm:[^:]+:[0-9]+:parameter/'
if value_froms=$(aws ecs describe-task-definition --task-definition "$TASK_FAMILY" --region "$REGION" \
        --query 'taskDefinition.containerDefinitions[].secrets[].valueFrom' --output json 2> /dev/null) &&
    echo "$value_froms" | jq -e 'type == "array" and length > 0' > /dev/null 2>&1; then
    while IFS= read -r other; do
        [ -n "$other" ] && error "the task definition reads a secret outside SSM: ${other##*:secret:}"
    done < <(echo "$value_froms" | jq -r --arg re "$SSM_PARAMETER_ARN" '.[] | select(test($re) | not)')
    mapfile -t wanted < <(echo "$value_froms" |
        jq -r --arg re "$SSM_PARAMETER_ARN" '.[] | select(test($re)) | sub("^arn:aws:ssm:[^:]+:[0-9]+:parameter"; "")' |
        sort -u)
    found=""
    for ((i = 0; i < ${#wanted[@]}; i += 10)); do
        chunk=$(IFS=,; echo "${wanted[*]:i:10}")
        found+=$(aws ssm describe-parameters --region "$REGION" \
            --parameter-filters "Key=Name,Option=Equals,Values=$chunk" \
            --query 'Parameters[].Name' --output text 2> /dev/null | tr '\t' '\n' || true)
        found+=$'\n'
    done
    missing=0
    for name in "${wanted[@]}"; do
        if ! grep -qxF -- "$name" <<< "$found"; then
            error "$name: named by the task definition $TASK_FAMILY, not found in SSM"
            missing=$((missing + 1))
        fi
    done
    if [ "$missing" -eq 0 ]; then
        success "All ${#wanted[@]} parameters the task definition $TASK_FAMILY names exist in SSM"
    fi
else
    error "Could not read the secrets of the task definition $TASK_FAMILY"
fi

echo ""

# ============================================================================
# Summary
# ============================================================================

echo "============================================================================"
if [ $FAILED -eq 0 ]; then
    success "All secrets validated successfully!"
    echo ""
    info "A task started from this task definition finds every parameter it reads."
    echo "============================================================================"
    exit 0
else
    error "Some secrets are missing or invalid!"
    echo ""
    info "Fix the errors above before a deploy: a task that misses a parameter does not start."
    info "See SECRETS_MANAGEMENT.md for secret structure and creation instructions."
    echo "============================================================================"
    exit 1
fi
