<script lang="ts">
  import Field from "../components/Field.svelte";
  import ControlInput from "../components/ControlInput.svelte";
  import type {
    ControlDescriptor,
    ControlValue,
    PreviewControl,
  } from "../types";

  type IncomingControl =
    | PreviewControl
    | ({ descriptor: PreviewControl } & { value?: ControlValue });

  type NormalizedControl = {
    key: string;
    index: number;
    idPrefix: string;
    id: string;
    descriptor: PreviewControl;
    value: ControlValue;
  };

  export let controls: Array<IncomingControl | PreviewControl> | null | undefined =
    [];

  function unwrap(input: IncomingControl | PreviewControl): PreviewControl {
    const wrapped = (input as { descriptor?: PreviewControl }).descriptor;
    if (wrapped) {
      return {
        ...wrapped,
        value:
          "value" in input
            ? (input as { value?: ControlValue }).value
            : wrapped.value,
      };
    }
    return input as PreviewControl;
  }

  function unquote(raw: string): string {
    const trimmed = raw.trim();
    if (
      trimmed.length >= 2 &&
      trimmed.startsWith('"') &&
      trimmed.endsWith('"')
    ) {
      return trimmed
        .slice(1, -1)
        .replaceAll('\\"', '"')
        .replaceAll("\\\\", "\\")
        .replaceAll("\\${", "${");
    }
    if (
      trimmed.length >= 4 &&
      trimmed.startsWith("''") &&
      trimmed.endsWith("''")
    ) {
      return trimmed.slice(2, -2);
    }
    return trimmed;
  }

  function prepareValue(
    descriptor: PreviewControl,
    raw: ControlValue,
  ): ControlValue {
    const widget = descriptor.widget;
    if (
      widget === "list" ||
      widget === "packages" ||
      widget === "nixos-modules" ||
      widget === "hm-modules"
    ) {
      if (Array.isArray(raw)) return raw;
      if (Array.isArray(descriptor.list)) return descriptor.list;
      return [];
    }
    if (widget === "table-attrset" || widget === "table-list") {
      if (
        raw &&
        typeof raw === "object" &&
        Array.isArray((raw as { rows?: unknown }).rows)
      ) {
        return raw;
      }
      return { rows: descriptor.table?.rows ?? [] };
    }
    if (widget === "switch" || widget === "secureboot") {
      if (typeof raw === "boolean") return raw;
      return String(raw ?? "").trim() === "true";
    }
    if (widget === "spin" || widget === "slider") {
      if (typeof raw === "number" && Number.isFinite(raw)) return raw;
      const number = Number(String(raw ?? "").trim());
      return Number.isFinite(number) ? number : 0;
    }
    if (raw === null || raw === undefined) return "";
    if (typeof raw !== "string") return raw;
    const trimmed = raw.trim();
    if (trimmed === "null") return "";
    return unquote(trimmed);
  }

  function normalizeSource(
    source: Array<IncomingControl | PreviewControl> | null | undefined,
  ): NormalizedControl[] {
    return (source ?? []).map((input, index) => {
      const descriptor = unwrap(input);
      const value = prepareValue(descriptor, descriptor.value);
      const idPrefix = `module-preview-${index}`;
      return {
        key: `${descriptor.path}-${index}`,
        index,
        idPrefix,
        id: `${idPrefix}-${descriptor.path.replaceAll(".", "-")}`,
        descriptor,
        value,
      };
    });
  }

  function groupControls(
    items: NormalizedControl[],
  ): Array<{ name: string; controls: NormalizedControl[] }> {
    const info = new Map<string, { order: number | null; index: number }>();
    items.forEach((item, index) => {
      const group = item.descriptor.group ?? "";
      if (!group) return;
      const entry = info.get(group) ?? { order: null, index };
      if (item.descriptor.groupOrder != null) {
        entry.order =
          entry.order == null
            ? item.descriptor.groupOrder
            : Math.min(entry.order, item.descriptor.groupOrder);
      }
      info.set(group, entry);
    });
    const sortedGroups = [...info.entries()].sort((left, right) => {
      const [leftGroup, leftInfo] = left;
      const [rightGroup, rightInfo] = right;
      if (leftInfo.order != null && rightInfo.order != null) {
        return (
          leftInfo.order - rightInfo.order ||
          leftInfo.index - rightInfo.index ||
          leftGroup.localeCompare(rightGroup)
        );
      }
      if (leftInfo.order != null) return -1;
      if (rightInfo.order != null) return 1;
      return leftInfo.index - rightInfo.index;
    });
    const ranks = new Map<string, number>([["", 0]]);
    sortedGroups.forEach(([group], index) => ranks.set(group, index + 1));
    const ordered = [...items].sort((left, right) => {
      const rank =
        (ranks.get(left.descriptor.group ?? "") ?? Number.MAX_SAFE_INTEGER) -
        (ranks.get(right.descriptor.group ?? "") ?? Number.MAX_SAFE_INTEGER);
      if (rank !== 0) return rank;
      const leftOrder = left.descriptor.order;
      const rightOrder = right.descriptor.order;
      if (leftOrder != null && rightOrder != null && leftOrder !== rightOrder) {
        return leftOrder - rightOrder;
      }
      if (leftOrder != null && rightOrder == null) return -1;
      if (leftOrder == null && rightOrder != null) return 1;
      return left.index - right.index;
    });
    const groups: Array<{ name: string; controls: NormalizedControl[] }> = [];
    for (const item of ordered) {
      const name = item.descriptor.group ?? "";
      const last = groups.at(-1);
      if (last && last.name === name) {
        last.controls.push(item);
      } else {
        groups.push({ name, controls: [item] });
      }
    }
    return groups;
  }

  $: hasControls = Array.isArray(controls) && controls.length > 0;
  $: groups = hasControls ? groupControls(normalizeSource(controls)) : [];

  function readonlyDescriptor(descriptor: ControlDescriptor): ControlDescriptor {
    return { ...descriptor, readonly: true };
  }
</script>

<div
  class="server-module-preview"
  data-state={hasControls ? "controls" : "empty"}
>
  {#if !hasControls}
    <p class="muted" data-state="no-controls">
      No rendered controls are available for this page.
    </p>
  {:else}
    {#each groups as group, groupIndex (groupIndex)}
      {#if group.name}
        <h4 class="preview-group-heading">{group.name}</h4>
      {/if}
      {#each group.controls as control (control.key)}
        <div
          class="preview-control"
          data-control-path={control.descriptor.path}
          data-widget={control.descriptor.widget}
        >
          <Field
            label={control.descriptor.label}
            description={control.descriptor.description}
            origin={control.descriptor.origin}
            expandDetails={true}
            htmlFor={control.id}
          >
            <ControlInput
              descriptor={readonlyDescriptor(control.descriptor)}
              value={control.value}
              onchange={() => {}}
              idPrefix={control.idPrefix}
            />
          </Field>
        </div>
      {/each}
    {/each}
  {/if}
</div>

<style>
  .server-module-preview {
    display: grid;
    gap: 0.65rem;
  }

  .preview-group-heading {
    margin: 0.25rem 0 0;
    font-size: 0.95em;
  }

  .preview-control {
    border: 1px solid var(--border, #434c5e);
    border-radius: 6px;
    padding: 0.5rem;
  }
</style>
