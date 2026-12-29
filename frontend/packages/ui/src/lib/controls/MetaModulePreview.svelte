<script lang="ts">
  import ServerModuleServices from "./ServerModuleServices.svelte";
  import type { MetaModuleMember } from "./serverModuleServices";

  export let members: MetaModuleMember[] = [];
  export let serverHost: string | null | undefined = "";
  export let instance = "";
</script>

<div
  class="meta-module-preview"
  data-state={members.length ? "members" : "empty"}
>
  {#if !members.length}
    <p class="muted" data-state="no-members">
      No included member modules are available.
    </p>
  {:else}
    {#each members as member (member.reference)}
      <div
        class="meta-member"
        data-meta-member={member.reference}
        data-resolved={member.resolved}
        data-installed={member.installed === true
          ? "true"
          : member.installed === false
            ? "false"
            : "unknown"}
      >
        <div class="meta-member-heading">
          <div>
            <strong>{member.resolved ? member.name : member.reference}</strong>
            <span class="meta-member-id">
              {#if member.resolved}
                {member.repo ?? "unknown"}:{member.id ?? "unknown"}
              {:else}
                unresolved member
              {/if}
            </span>
          </div>
          <span
            class="meta-member-state"
            data-installed-state={member.resolved
              ? member.installed === true
                ? "installed"
                : "not-installed"
              : "unknown"}
          >
            {#if !member.resolved}
              Unknown
            {:else if member.installed === true}
              Installed{member.installedVersion != null
                ? ` · v${member.installedVersion}`
                : ""}
            {:else}
              Not installed
            {/if}
          </span>
        </div>
        {#if !member.resolved}
          <p class="warning-text" data-state="member-unresolved">
            Member metadata could not be resolved. Reference:
            <code>{member.reference}</code>
          </p>
        {:else}
          <p class="meta-member-description">
            {member.description ?? "No description."}
          </p>
          {#if member.available === false}
            <p class="warning-text">
              {member.reason ?? "This member module is not available."}
            </p>
          {/if}
          <div class="meta-member-services" data-section="service-access">
            <h5>Service access</h5>
            <ServerModuleServices
              services={member.services}
              {serverHost}
              {instance}
            />
          </div>
        {/if}
      </div>
    {/each}
  {/if}
</div>

<style>
  .meta-module-preview {
    display: grid;
    gap: 0.6rem;
  }

  .meta-member {
    border: 1px solid var(--border, #434c5e);
    border-radius: 6px;
    padding: 0.5rem;
    display: grid;
    gap: 0.35rem;
  }

  .meta-member-heading {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    justify-content: space-between;
    gap: 0.5rem;
  }

  .meta-member-id {
    margin-left: 0.4rem;
    font-size: 0.85em;
    opacity: 0.75;
  }

  .meta-member-state {
    font-size: 0.8em;
    border-radius: 999px;
    padding: 0.1rem 0.5rem;
    border: 1px solid currentColor;
  }

  .meta-member-state[data-installed-state="not-installed"] {
    color: #d08770;
  }

  .meta-member-description {
    margin: 0;
  }

  .meta-member-services h5 {
    margin: 0 0 0.3rem;
  }

  .muted {
    opacity: 0.7;
  }

  .warning-text {
    color: #d08770;
    margin: 0;
  }

  code {
    font-family: ui-monospace, monospace;
    font-size: 0.9em;
  }
</style>
