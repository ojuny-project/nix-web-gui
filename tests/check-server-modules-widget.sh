#!/usr/bin/env bash
set -euo pipefail

root="${1:-.}"
types="$root/frontend/packages/ui/src/lib/types.ts"
control="$root/frontend/packages/ui/src/lib/components/Control.svelte"
control_input="$root/frontend/packages/ui/src/lib/components/ControlInput.svelte"
features="$root/frontend/packages/ui/src/lib/features.ts"
panel="$root/frontend/packages/ui/src/lib/controls/ServerModules.svelte"
preview="$root/frontend/packages/ui/src/lib/controls/ServerModulePreview.svelte"
services_panel="$root/frontend/packages/ui/src/lib/controls/ServerModuleServices.svelte"
services_helper="$root/frontend/packages/ui/src/lib/controls/serverModuleServices.ts"
meta_preview="$root/frontend/packages/ui/src/lib/controls/MetaModulePreview.svelte"
engine="$root/engine/src/server_modules.rs"
rpc="$root/server/src/rpc.rs"

for file in "$types" "$control" "$control_input" "$features" "$panel" "$preview" "$services_panel" "$services_helper" "$meta_preview" "$engine" "$rpc"; do
  test -f "$file"
done

grep -Fq '"server-modules"' "$types"
grep -Fq 'ControlInput.svelte' "$control"
grep -Fq 'ServerModules.svelte' "$control"
grep -Fq 'descriptor.widget === "server-modules"' "$control"
grep -Fq 'descriptor.path === "ojuny.servermodules"' "$control"
grep -Fq 'descriptor.manifestPath' "$control"
grep -Fq 'descriptor.command' "$control"
grep -Fq 'descriptor.widget === "switch"' "$control_input"
grep -Fq 'rawWidgets' "$control_input"
if grep -Fq 'descriptor.widget === "server-modules"' "$control_input" || grep -Fq 'ServerModules.svelte' "$control_input"; then
  echo "the server-modules branch must stay in Control.svelte" >&2
  exit 1
fi
grep -Fq 'Field.svelte' "$preview"
grep -Fq 'ControlInput.svelte' "$preview"
grep -Fq 'No rendered controls are available' "$preview"
if grep -Fq '"server-modules"' "$features"; then
  echo "server-modules must stay out of OJUNY_WIDGET_KINDS" >&2
  exit 1
fi

for region in configuration catalogue preview installed; do
  grep -Fq "data-region=\"$region\"" "$panel"
done
grep -Fq 'Installed modules' "$panel"
if grep -Fq 'Installed pages' "$panel"; then
  echo "the installed region heading must be Installed modules" >&2
  exit 1
fi
grep -Fq 'module-browser' "$panel"
grep -Fq 'data-region="module-list"' "$panel"
grep -Fq 'overflow-y: auto' "$panel"
grep -Fq 'confirm-backdrop' "$panel"
grep -Fq 'role="dialog"' "$panel"
grep -Fq 'aria-modal="true"' "$panel"
grep -Fq 'ServerModulePreview.svelte' "$panel"
grep -Fq 'ServerModuleServices.svelte' "$panel"
grep -Fq 'MetaModulePreview.svelte' "$panel"
grep -Fq 'data-region="meta-preview"' "$panel"
grep -Fq 'data-section="service-access"' "$panel"
if grep -Fq 'Source ·' "$panel" || grep -Fq 'Generated ·' "$panel" || grep -Fq 'Rendered ·' "$panel"; then
  echo "the meta-module preview must not render per-member Source/Generated/Rendered tabs" >&2
  exit 1
fi
grep -Fq 'selected.kind === "meta"' "$panel"
grep -Fq 'serverHost' "$panel"
grep -Fq 'metaMembers' "$panel"
grep -Fq 'Integrated authentication' "$services_helper"
grep -Fq 'Separate authentication' "$services_helper"
grep -Fq 'Shared authentication' "$services_helper"
grep -Fq 'No authentication' "$services_helper"
grep -Fq 'Works through the reverse proxy' "$services_helper"
grep -Fq 'Requires a port-forward' "$services_helper"
grep -Fq 'VPN only.' "$services_helper"
grep -Fq 'Local only.' "$services_helper"
grep -Fq '{instance}' "$services_helper"
grep -Fq 'Service access information is unavailable' "$services_panel"
grep -Fq 'data-meta-member' "$meta_preview"
grep -Fq 'data-installed-state' "$meta_preview"
grep -Fq 'ServerModuleServices.svelte' "$meta_preview"
grep -Fq 'Force remove' "$panel"
grep -Fq 'DEFAULT_MANIFEST_PATH' "$engine"
grep -Fq 'DEFAULT_COMMAND' "$engine"
grep -Fq 'Command::new' "$engine"
if grep -Fq 'sh -c' "$engine"; then
  echo "the server-modules CLI must not use a shell string" >&2
  exit 1
fi

for method in list show render install ensure reinstall remove check; do
  grep -Fq "\"servermodules.$method\"" "$rpc"
done

echo "server-modules widget dispatch and RPC surface are present"
