"""Read-only operator preflight before publishing a receipt-enabled ECS task.

The task reads RECEIPT_SIGNING_KEY from the SSM parameter its task definition names
(receipts.tf, decision 266): the execution role needs ssm:GetParameters on it and kms:Decrypt,
through SSM, on the key it is encrypted with. The task role needs the receipt table.

Requires boto3 and credentials allowed to describe resources and simulate IAM.
Never reads a secret value or changes permissions.
"""
import json
import boto3

REGION = "us-east-2"
KMS_ALIAS = "alias/facilitator-bazaar-admin-token"


def receipt_parameter_arn(task):
    """The parameter the container reads RECEIPT_SIGNING_KEY from, as the task definition says."""
    for container in task["containerDefinitions"]:
        for secret in container.get("secrets", []):
            if secret["name"] == "RECEIPT_SIGNING_KEY":
                return secret["valueFrom"]
    raise SystemExit("The running task definition does not read RECEIPT_SIGNING_KEY.")


def main():
    session = boto3.Session(region_name=REGION)
    ecs = session.client("ecs")
    service = ecs.describe_services(
        cluster="facilitator-production", services=["facilitator-production"]
    )["services"][0]
    task = ecs.describe_task_definition(taskDefinition=service["taskDefinition"])["taskDefinition"]
    parameter = receipt_parameter_arn(task)
    key = session.client("kms").describe_key(KeyId=KMS_ALIAS)["KeyMetadata"]["Arn"]
    table = session.client("dynamodb").describe_table(TableName="idempotency_records")["Table"]["TableArn"]
    iam = session.client("iam")
    # The grant names the key by its alias and admits SSM alone (main.tf, secrets_access): a
    # simulation sees neither unless it is told, and reads an implicit deny without them.
    through_ssm = [
        {
            "ContextKeyName": "kms:ViaService",
            "ContextKeyValues": [f"ssm.{REGION}.amazonaws.com"],
            "ContextKeyType": "string",
        },
        {
            "ContextKeyName": "kms:ResourceAliases",
            "ContextKeyValues": [KMS_ALIAS],
            "ContextKeyType": "stringList",
        },
    ]
    checks = []
    for role, actions, resource, context in [
        (task["executionRoleArn"], ["ssm:GetParameters"], parameter, []),
        (task["executionRoleArn"], ["kms:Decrypt"], key, through_ssm),
        (task["taskRoleArn"], ["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:DescribeTable"], table, []),
    ]:
        result = iam.simulate_principal_policy(
            PolicySourceArn=role, ActionNames=actions, ResourceArns=[resource], ContextEntries=context
        )
        checks.extend({"action":item["EvalActionName"], "decision":item["EvalDecision"]}
                      for item in result["EvaluationResults"])
    print(json.dumps({"readOnly":True, "checks":checks}))
    if not all(item["decision"] == "allowed" for item in checks):
        raise SystemExit("Apply the reviewed operator IAM grant before CI; the GitHub deploy identity cannot write role policies.")


if __name__ == "__main__":
    main()
