#!/bin/sh
# Gets a fresh token from an API that has a test environment. The service `payments` calls it.
# What it writes to $FASTGATE_ENV becomes a variable for the tests, if `export` names it.
# PAYMENTS_KEY comes from your shell: name it under `checks.variables.keep` in fastgate.yaml.
set -eu
url=https://sandbox.payments.example
answer=$(curl --fail --silent --show-error --user "tests:${PAYMENTS_KEY:?is not set}" "$url/token")
echo "PAYMENTS_URL=$url" >> "$FASTGATE_ENV"
echo "PAYMENTS_TOKEN=$answer" >> "$FASTGATE_ENV"
