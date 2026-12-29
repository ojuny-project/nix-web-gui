#!/usr/bin/env bash
set -euo pipefail

root="${1:-.}"
types="$root/frontend/packages/ui/src/lib/types.ts"
control="$root/frontend/packages/ui/src/lib/components/Control.svelte"
control_input="$root/frontend/packages/ui/src/lib/components/ControlInput.svelte"
features="$root/frontend/packages/ui/src/lib/features.ts"
panel="$root/frontend/packages/ui/src/lib/controls/ServerModules.svelte"
preview="$root/frontend/packages/ui/src/lib/controls/ServerModulePreview.svelte"
engine="$root/engine/src/server_modules.rs"
rpc="$root/server/src/rpc.rs"

for file in "$types" "$control" "$control_input" "$features" "$panel" "$preview" "$engine" "$rpc"; do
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
grep -Fq 'ServerModulePreview.svelte' "$panel"
grep -Fq 'Source ·' "$panel"
grep -Fq 'Generated ·' "$panel"
grep -Fq 'Rendered ·' "$panel"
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
