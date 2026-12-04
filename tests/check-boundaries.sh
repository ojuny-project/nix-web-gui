#!/usr/bin/env bash
# INVENTORY: checks.1.5
# INVENTORY: integration.1.1
# INVENTORY: integration.1.3
# INVENTORY: integration.2.2
# INVENTORY: integration.2.3
set -euo pipefail

# INVENTORY: checks.1.4
fail() {
  echo "boundary check failed: $*" >&2
  exit 1
}

# INVENTORY: checks.1.1
if grep -Eq '^(axum|axum-extra|pam-client|tower-http)[[:space:]]*=' engine/Cargo.toml; then
  fail "engine/Cargo.toml depends on a server crate"
fi

# INVENTORY: checks.1.2
if grep -R -Eq 'from "(@nix-web-gui/app|\.\./\.\./app)|/api/|new EventSource|fetch\(' frontend/packages/ui/src; then
  fail "frontend/packages/ui reaches into the app or the API"
fi

# INVENTORY: checks.1.3
echo "engine and UI boundaries are clean"
