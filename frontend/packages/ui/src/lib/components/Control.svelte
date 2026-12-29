<script lang="ts">
  import Field from "./Field.svelte";
  import ControlInput from "./ControlInput.svelte";
  import ServerModules from "../controls/ServerModules.svelte";
  import type {
    ChangeHandler,
    ControlDescriptor,
    ControlValue,
  } from "../types";

  export let descriptor: ControlDescriptor;
  export let value: ControlValue;
  export let onchange: ChangeHandler;
  export let expandDetails = false;
  export let compact = false;
  export let onIconPick:
    | ((current: string) => Promise<string | null>)
    | undefined = undefined;
  export let onIconPreview:
    | ((value: string) => Promise<string | null>)
    | undefined = undefined;
  export let onIconDelete:
    | ((value: string) => Promise<void>)
    | undefined = undefined;
  export let rpcCall:
    | ((method: string, params: unknown) => Promise<unknown>)
    | undefined = undefined;
  export let csvList = false;

  $: id = `control-${descriptor.path.replaceAll(".", "-")}`;
  $: disabled = descriptor.readonly === true;

  function change(next: unknown) {
    if (!disabled) onchange(descriptor.path, next);
  }
</script>

<!-- Non-server-modules widget dispatch lives in ControlInput.svelte, including
     table-attrset, table-list, icon-theme, cursor-theme, nixos-modules and
     hm-modules. -->
<div
  class="control-host"
  class:compact
  data-widget={descriptor.widget}
  style={`--control-depth: ${(descriptor.depth ?? 0) * 12}px`}
>
<Field
  label={descriptor.label}
  description={descriptor.description}
  origin={descriptor.origin}
  {expandDetails}
  {compact}
  htmlFor={id}
>
  {#if descriptor.widget === "server-modules" || descriptor.path === "ojuny.servermodules"}
    <ServerModules
      {id}
      value={typeof value === "string" ? value : String(value ?? "")}
      {disabled}
      call={rpcCall}
      manifestPath={descriptor.manifestPath ?? undefined}
      command={descriptor.command ?? undefined}
      onchange={change}
    />
  {:else}
    <ControlInput
      {descriptor}
      {value}
      onchange={onchange}
      {onIconPick}
      {onIconPreview}
      {onIconDelete}
      {csvList}
      idPrefix="control"
    />
  {/if}
</Field>
</div>
