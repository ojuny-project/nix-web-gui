<script lang="ts">
  import { onMount } from "svelte";
  import { rpc, type ScanRecord } from "../api";
  import MountDialog from "./MountDialog.svelte";
  import {
    TMPFS_REQUIREMENTS,
    type MountCandidate,
    type MountRow,
    type OverviewDisk,
    type OverviewPartition,
  } from "./mount-types";

  export let parent: ScanRecord;
  export let csrf: string;
  export let onstructurechange: () => Promise<void>;
  export let onterminal: (command: string) => void = () => {};

  const HINT =
    "Internal mounts only. Devices are written as UUIDs. Core filesystems stay in the generated hardware module. External media is configured below the mount table, not here.";
  const COLUMNS = ["Mount location", "Drive name", "Drive UUID", "Options"];
  const FILESYSTEMS = ["ext4", "btrfs", "xfs", "f2fs", "vfat", "exfat", "ntfs"];

  let rows: MountRow[] = [];
  let candidates: MountCandidate[] = [];
  let overview: OverviewDisk[] = [];
  let candidateIndex = 0;
  let mountpoint = "";
  let selection = "";
  let busy = false;
  let error = "";
  let note = "";
  let dialog: MountRow | null = null;
  let dialogExisting: string[] = [];
  let dialogOriginal = "";
  let mkfsTarget: OverviewPartition | null = null;
  let filesystem = "ext4";

  onMount(load);

  async function load() {
    try {
      const [mounted, detected] = await Promise.all([
        rpc<{ rows: MountRow[] }>(
          "mounts.rows",
          { path: parent.path },
          csrf,
        ),
        rpc<{
          partitions: MountCandidate[];
          overview: OverviewDisk[];
        }>("mounts.candidates", {}, csrf),
      ]);
      rows = mounted.rows;
      candidates = detected.partitions;
      overview = detected.overview;
      if (candidateIndex >= candidates.length) candidateIndex = 0;
    } catch (cause) {
      error = cause instanceof Error ? cause.message : "Cannot read disks";
    }
  }

  function describe(cause: unknown, fallback: string): string {
    return cause instanceof Error ? cause.message : fallback;
  }

  async function persist(next: MountRow[]): Promise<string | null> {
    busy = true;
    error = "";
    note = "";
    rows = next;
    try {
      await rpc("mounts.save", { path: parent.path, rows: next }, csrf);
      await load();
      await onstructurechange();
      return null;
    } catch (cause) {
      error = describe(cause, "Cannot save the mounts");
      return error;
    } finally {
      busy = false;
    }
  }

  function validateNew(row: MountRow, known: MountRow[]): string {
    if (!row.mountpoint) return "A mount location is required.";
    if (
      known.some(
        (existing) =>
          existing.mountpoint === row.mountpoint ||
          (existing.device !== null && existing.device === row.device),
      )
    ) {
      return "That drive is already mounted or the location is used.";
    }
    return "";
  }

  function selectCandidate(event: Event) {
    const select = event.currentTarget as HTMLSelectElement;
    const index = Number(select.value);
    candidateIndex = index;
    const candidate = candidates[index];
    if (candidate) mountpoint = candidate.mountpoint;
  }

  function openNew(row: MountRow) {
    dialogOriginal = "";
    dialogExisting = rows.map((existing) => existing.mountpoint);
    dialog = row;
  }

  function openEdit(row: MountRow) {
    dialogOriginal = row.mountpoint;
    dialogExisting = rows
      .filter((existing) => existing.mountpoint !== row.mountpoint)
      .map((existing) => existing.mountpoint);
    dialog = row;
  }

  async function saveDialog(updated: MountRow): Promise<string | null> {
    const next = dialogOriginal
      ? rows.map((row) => (row.mountpoint === dialogOriginal ? updated : row))
      : [...rows, updated];
    const message = await persist(next);
    if (!message) {
      note = dialogOriginal
        ? `Updated ${updated.mountpoint}`
        : `Added ${updated.mountpoint}`;
    }
    return message;
  }

  async function addMount() {
    error = "";
    note = "";
    const candidate = candidates[candidateIndex];
    if (!candidate) {
      error = "Select a partition first.";
      return;
    }
    const row: MountRow = { ...candidate.defaultRow };
    const target = mountpoint.trim();
    if (target) row.mountpoint = target;
    const invalid = validateNew(row, rows);
    if (invalid) {
      error = invalid;
      return;
    }
    if ((row.requirements ?? []).length === 0) {
      const message = await persist([...rows, row]);
      if (!message) note = `Added ${row.mountpoint}`;
      return;
    }
    openNew(row);
  }

  async function automountAll() {
    error = "";
    note = "";
    const known = [...rows];
    const added: MountRow[] = [];
    for (const candidate of candidates) {
      const row: MountRow = { ...candidate.defaultRow };
      if (validateNew(row, known) !== "") continue;
      known.push(row);
      added.push(row);
    }
    if (added.length === 0) return;
    const message = await persist([...rows, ...added]);
    if (!message) {
      note = `Added ${added.length} mount${added.length === 1 ? "" : "s"}`;
    }
  }

  function addTmpfs() {
    openNew({
      mountpoint: "",
      device: null,
      fsType: "tmpfs",
      options: [],
      optionsPresent: true,
      neededForBoot: false,
      extras: [],
      requirements: TMPFS_REQUIREMENTS,
    });
  }

  function addBind() {
    openNew({
      mountpoint: "",
      device: null,
      fsType: "none",
      options: ["bind"],
      optionsPresent: true,
      neededForBoot: false,
      extras: [],
      requirements: [],
    });
  }

  async function remove(row: MountRow) {
    const message = await persist(
      rows.filter((existing) => existing.mountpoint !== row.mountpoint),
    );
    if (!message) note = `Removed ${row.mountpoint}`;
  }

  async function migrate(row: MountRow) {
    if (!row.device) return;
    busy = true;
    error = "";
    note = "";
    try {
      const result = await rpc<{ command: string }>(
        "mounts.migrate",
        {
          mountpoint: row.mountpoint,
          device: row.device,
          options: row.options,
        },
        csrf,
      );
      onterminal(`sudo ${result.command}`);
      note = `Migration started for ${row.mountpoint}`;
    } catch (cause) {
      error = describe(cause, "Cannot start the migration");
    } finally {
      busy = false;
    }
  }

  function selectedDisk(): OverviewDisk | undefined {
    return selection.startsWith("disk:")
      ? overview.find((disk) => `disk:${disk.path}` === selection)
      : undefined;
  }

  function selectedPartition(): OverviewPartition | undefined {
    if (!selection.startsWith("part:")) return undefined;
    for (const disk of overview) {
      const part = disk.partitions.find(
        (candidate) => `part:${candidate.path}` === selection,
      );
      if (part) return part;
    }
    return undefined;
  }

  function modifySelected() {
    error = "";
    note = "";
    const disk = selectedDisk();
    if (disk) {
      if (!disk.canModify) {
        error = "This disk has mounted partitions or no free space.";
        return;
      }
      onterminal(`sudo cfdisk ${disk.path}`);
      return;
    }
    const partition = selectedPartition();
    if (partition) {
      filesystem = "ext4";
      mkfsTarget = partition;
      return;
    }
    error = "Select a disk or partition.";
  }

  async function formatPartition() {
    if (!mkfsTarget) return;
    busy = true;
    error = "";
    note = "";
    try {
      const result = await rpc<{ command: string }>(
        "mounts.mkfs",
        { fsType: filesystem, device: mkfsTarget.path },
        csrf,
      );
      onterminal(`sudo ${result.command}`);
      note = `Started mkfs on ${mkfsTarget.path}`;
      mkfsTarget = null;
    } catch (cause) {
      error = describe(cause, "Cannot start mkfs");
    } finally {
      busy = false;
    }
  }

  function diskName(row: MountRow): string {
    return row.name ?? row.uuid ?? row.device ?? "-";
  }
</script>

<div class="mounts-panel">
  <p class="muted small">{HINT}</p>

  <div class="add-row">
    <select
      bind:value={candidateIndex}
      onchange={selectCandidate}
      disabled={busy || candidates.length === 0}
      aria-label="Partition"
    >
      {#each candidates as candidate, index (candidate.path)}
        <option value={index}>
          {candidate.name} · {candidate.fstype} · {candidate.sizeLabel}
          {candidate.model ?? ""}
        </option>
      {/each}
    </select>
    <input bind:value={mountpoint} placeholder="/mnt/<drive>" aria-label="Mount location" />
    <button type="button" class="ghost" onclick={addMount} disabled={busy}>
      Add mount
    </button>
    <button
      type="button"
      class="ghost"
      onclick={automountAll}
      disabled={busy || candidates.length === 0}
    >
      Automount all
    </button>
  </div>

  <div class="add-row">
    <button type="button" class="ghost" onclick={addTmpfs} disabled={busy}>
      Add tmpfs
    </button>
    <button type="button" class="ghost" onclick={addBind} disabled={busy}>
      Add bind mount
    </button>
  </div>

  <table class="mount-table">
    <thead>
      <tr>
        {#each COLUMNS as column (column)}
          <th>{column}</th>
        {/each}
        <th></th>
      </tr>
    </thead>
    <tbody>
      {#each rows as row (row.mountpoint)}
        <tr>
          <td>{row.mountpoint}</td>
          <td>{diskName(row)}</td>
          <td>{row.uuid ?? "-"}</td>
          <td>{row.options.join(" ")}</td>
          <td class="actions">
            {#if row.canMigrate}
              <button
                type="button"
                class="ghost tiny"
                onclick={() => migrate(row)}
                disabled={busy}
              >
                Migrate
              </button>
            {/if}
            <button
              type="button"
              class="ghost tiny"
              onclick={() => openEdit(row)}
              disabled={busy}
            >
              Edit
            </button>
            <button
              type="button"
              class="ghost tiny"
              onclick={() => remove(row)}
              disabled={busy}
            >
              Remove
            </button>
          </td>
        </tr>
      {/each}
    </tbody>
  </table>

  <p class="muted small">Unpartitioned drives</p>

  <div class="overview">
    {#each overview as disk (disk.path)}
      <button
        type="button"
        class="overview-row disk"
        class:selected={selection === `disk:${disk.path}`}
        onclick={() => (selection = `disk:${disk.path}`)}
        disabled={busy}
      >
        {disk.name} {disk.sizeLabel} {disk.model ?? ""} {disk.freeLabel} free
      </button>
      {#each disk.partitions as part (part.path)}
        <button
          type="button"
          class="overview-row partition"
          class:selected={selection === `part:${part.path}`}
          onclick={() => (selection = `part:${part.path}`)}
          disabled={busy}
        >
          {part.name} {part.sizeLabel} no filesystem
        </button>
      {/each}
    {/each}
    {#if overview.length === 0}
      <p class="muted small">
        No unmounted internal drive has free space or an unformatted partition.
      </p>
    {/if}
  </div>

  <div class="add-row">
    <button type="button" class="ghost" onclick={modifySelected} disabled={busy}>
      Modify
    </button>
  </div>

  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}
  {#if note}
    <p class="muted small">{note}</p>
  {/if}
</div>

{#if dialog}
  <MountDialog
    initial={dialog}
    existing={dialogExisting}
    onsave={saveDialog}
    oncancel={() => (dialog = null)}
  />
{/if}

{#if mkfsTarget}
  <div class="modal-backdrop" role="presentation">
    <div class="modal" role="dialog" aria-modal="true" aria-label="Apply a filesystem">
      <h3>Apply a filesystem</h3>
      <p>Format {mkfsTarget.path}</p>
      <p class="muted small">
        This erases the partition. A partition that already has a filesystem is
        refused.
      </p>
      <label class="field">
        <span>Filesystem</span>
        <select bind:value={filesystem}>
          {#each FILESYSTEMS as type (type)}
            <option value={type}>{type}</option>
          {/each}
        </select>
      </label>
      <div class="actions">
        <button
          type="button"
          class="ghost"
          onclick={() => (mkfsTarget = null)}
          disabled={busy}
        >
          Cancel
        </button>
        <button type="button" onclick={formatPartition} disabled={busy}>
          Format
        </button>
      </div>
    </div>
  </div>
{/if}

<style>
  .mounts-panel {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    margin: 0.75rem 0;
  }

  .add-row {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
    align-items: center;
  }

  .add-row select,
  .add-row input {
    min-width: 12rem;
  }

  .mount-table {
    width: 100%;
    border-collapse: collapse;
  }

  .mount-table th,
  .mount-table td {
    padding: 0.25rem 0.5rem;
    text-align: left;
    border-bottom: 1px solid var(--border);
    vertical-align: middle;
  }

  .mount-table th {
    color: var(--muted);
    font-weight: 500;
  }

  .mount-table td {
    overflow-wrap: anywhere;
  }

  .mount-table .actions {
    display: flex;
    gap: 0.25rem;
    white-space: nowrap;
  }

  .overview {
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
  }

  .overview-row {
    display: block;
    width: 100%;
    padding: 0.2rem 0.5rem;
    border: 1px solid transparent;
    border-radius: 6px;
    background: none;
    color: var(--text);
    font: inherit;
    text-align: left;
  }

  .overview-row:hover {
    background: var(--surface-2);
  }

  .overview-row.selected {
    border-color: var(--accent);
    background: var(--surface-2);
  }

  .overview-row.partition {
    padding-left: 1.5rem;
  }

  .modal-backdrop {
    position: fixed;
    inset: 0;
    z-index: 40;
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 1rem;
    background: rgb(0 0 0 / 0.55);
  }

  .modal {
    display: flex;
    flex-direction: column;
    gap: 0.5rem;
    width: min(28rem, 100%);
    padding: 1rem;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--surface);
  }

  .modal h3 {
    margin: 0;
  }

  .field {
    display: grid;
    grid-template-columns: 9rem 1fr;
    gap: 0.5rem;
    align-items: center;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
  }
</style>
