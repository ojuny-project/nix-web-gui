<script lang="ts">
  import {
    REQUIREMENT_LABELS,
    managedOption,
    missingRequirements,
    permissionsFromOptions,
    umaskFromPermissions,
    type MountRequirement,
    type MountRow,
  } from "./mount-types";

  export let initial: MountRow;
  export let existing: string[] = [];
  export let onsave: (row: MountRow) => Promise<string | null> = async () => null;
  export let oncancel: () => void = () => {};

  const requirements: MountRequirement[] = initial.requirements ?? [];
  const isTmpfs = initial.fsType === "tmpfs";
  const isBind = initial.fsType === "none" && initial.options.includes("bind");
  const permissions = permissionsFromOptions(initial);

  let mountpoint = initial.mountpoint;
  let source = initial.device ?? "";
  let owner = permissions[0];
  let group = permissions[1];
  let others = permissions[2];
  let driver = initial.fsType === "ntfs3" ? 1 : initial.fsType === "ntfs" ? 2 : 0;
  let subvolume =
    initial.options.find((option) => option.startsWith("subvol="))?.slice(7) ??
    "@data";
  let size =
    initial.options.find((option) => option.startsWith("size="))?.slice(5) ?? "1G";
  let mode =
    initial.options.find((option) => option.startsWith("mode="))?.slice(5) ?? "1777";
  let nofail = initial.options.includes("nofail") || initial.mountpoint === "";
  let readOnly = initial.options.includes("ro");
  let fsck = !initial.extras.some(
    (extra) => extra.name === "fsck" && extra.value === "false",
  );
  let automount = initial.options.includes("x-systemd.automount");
  let error = "";
  let busy = false;

  async function save() {
    error = "";
    const target = mountpoint.trim();
    if (!target) {
      error = "A mount location is required.";
      return;
    }
    if (existing.includes(target)) {
      error = "That mount location is already used.";
      return;
    }
    const options = initial.options.filter((option) => !managedOption(option));
    if (nofail) options.push("nofail");
    if (readOnly) options.push("ro");
    if (automount) options.push("x-systemd.automount");
    let fsType = initial.fsType;
    if (requirements.includes("driver")) {
      if (driver === 0) {
        error = "Choose a driver.";
        return;
      }
      fsType = driver === 1 ? "ntfs3" : "ntfs";
    }
    if (requirements.includes("owner")) {
      if (owner === 0 || group === 0 || others === 0) {
        error = "Choose the owner, group and everyone permissions.";
        return;
      }
      options.push(`umask=${umaskFromPermissions(owner, group, others)}`);
    }
    if (requirements.includes("subvolume")) {
      const value = subvolume.trim();
      if (!value) {
        error = "A subvolume is required.";
        return;
      }
      options.push(`subvol=${value}`);
    }
    if (isTmpfs) {
      const sizeValue = size.trim();
      const modeValue = mode.trim();
      if (!sizeValue || !modeValue) {
        error = "Size and mode are required.";
        return;
      }
      options.push(`size=${sizeValue}`);
      options.push(`mode=${modeValue}`);
    }
    if (isBind && !source.trim()) {
      error = "A source path is required.";
      return;
    }
    const extras = initial.extras.filter((extra) => extra.name !== "fsck");
    if (!fsck) extras.push({ name: "fsck", value: "false" });
    const updated: MountRow = {
      ...initial,
      mountpoint: target,
      device: isBind ? source.trim() : isTmpfs ? null : initial.device,
      fsType: isBind ? "none" : fsType,
      options,
      optionsPresent: true,
      neededForBoot: false,
      extras,
      requirements,
    };
    const missing = missingRequirements(updated).filter(
      (requirement) => requirement !== "owner" && requirement !== "driver",
    );
    if (missing.length > 0) {
      error = `Still required: ${missing
        .map((requirement) => REQUIREMENT_LABELS[requirement])
        .join(", ")}.`;
      return;
    }
    busy = true;
    try {
      const message = await onsave(updated);
      if (message) {
        error = message;
        return;
      }
      oncancel();
    } finally {
      busy = false;
    }
  }
</script>

<div class="modal-backdrop" role="presentation">
  <div class="modal" role="dialog" aria-modal="true" aria-label="Mount">
    <h3>{initial.mountpoint ? "Edit mount" : "Add mount"}</h3>

    <label class="field">
      <span>Mount location</span>
      <input bind:value={mountpoint} placeholder="/mnt/<drive>" />
    </label>

    {#if isBind}
      <label class="field">
        <span>Source path</span>
        <input bind:value={source} />
      </label>
    {:else if !isTmpfs}
      <label class="field">
        <span>Device</span>
        <input readonly value={initial.device ?? ""} />
      </label>
    {/if}

    <label class="field">
      <span>Filesystem</span>
      <input readonly value={initial.fsType ?? ""} />
    </label>

    {#if requirements.includes("owner")}
      <label class="field">
        <span>Owner</span>
        <select bind:value={owner}>
          <option value={0}>Choose...</option>
          <option value={1}>Read and write</option>
          <option value={2}>Read only</option>
          <option value={3}>None</option>
        </select>
      </label>
      <label class="field">
        <span>Group</span>
        <select bind:value={group}>
          <option value={0}>Choose...</option>
          <option value={1}>Read and write</option>
          <option value={2}>Read only</option>
          <option value={3}>None</option>
        </select>
      </label>
      <label class="field">
        <span>Everyone</span>
        <select bind:value={others}>
          <option value={0}>Choose...</option>
          <option value={1}>Read and write</option>
          <option value={2}>Read only</option>
          <option value={3}>None</option>
        </select>
      </label>
    {/if}

    {#if requirements.includes("driver")}
      <label class="field">
        <span>Driver</span>
        <select bind:value={driver}>
          <option value={0}>Choose...</option>
          <option value={1}>ntfs3</option>
          <option value={2}>ntfs-3g</option>
        </select>
      </label>
    {/if}

    {#if requirements.includes("subvolume")}
      <label class="field">
        <span>Subvolume</span>
        <input bind:value={subvolume} />
      </label>
    {/if}

    {#if isTmpfs}
      <label class="field">
        <span>Size</span>
        <input bind:value={size} />
      </label>
      <label class="field">
        <span>Mode</span>
        <input bind:value={mode} />
      </label>
    {/if}

    <label class="toggle"><input type="checkbox" bind:checked={nofail} /> Nofail</label>
    <label class="toggle">
      <input type="checkbox" bind:checked={readOnly} /> Read only
    </label>
    <label class="toggle">
      <input type="checkbox" bind:checked={fsck} /> fsck at boot
    </label>
    <label class="toggle">
      <input type="checkbox" bind:checked={automount} /> Automount on access
    </label>

    {#if error}
      <p class="error" role="alert">{error}</p>
    {/if}

    <div class="actions">
      <button type="button" class="ghost" onclick={oncancel} disabled={busy}>
        Cancel
      </button>
      <button type="button" onclick={save} disabled={busy}>Save</button>
    </div>
  </div>
</div>

<style>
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
    width: min(32rem, 100%);
    max-height: 90vh;
    overflow: auto;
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

  .field input,
  .field select {
    min-width: 0;
  }

  .toggle {
    display: flex;
    gap: 0.5rem;
    align-items: center;
  }

  .actions {
    display: flex;
    justify-content: flex-end;
    gap: 0.5rem;
  }
</style>
