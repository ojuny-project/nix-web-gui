<script lang="ts">
  import {
    authenticationLabel,
    buildServiceUrl,
    publicAccessLabel,
    type ServerModuleService,
  } from "./serverModuleServices";

  export let services: ServerModuleService[] | null | undefined = undefined;
  export let serverHost: string | null | undefined = "";
  export let instance = "";

  $: list = Array.isArray(services) ? services : [];
</script>

<div
  class="server-module-services"
  data-state={list.length ? "services" : "unknown"}
>
  {#if !list.length}
    <p class="muted" data-state="services-unknown">
      Service access information is unavailable for this module.
    </p>
  {:else}
    {#each list as service, index (`${service.name}-${index}`)}
      {@const endpoint = buildServiceUrl(service, serverHost, instance)}
      <div
        class="service-row"
        data-service={service.name}
        data-service-index={index}
        data-protocol={service.protocol ?? ""}
        data-port={service.port ?? ""}
        data-expose={service.expose ?? ""}
        data-auth={service.authentication ?? ""}
        data-url={endpoint.url ?? ""}
        data-service-placeholder={endpoint.placeholder}
      >
        <div class="service-heading">
          <strong>{service.name}</strong>
          <span class="service-meta">
            {service.protocol ?? "unknown"} · port {service.port ?? "unknown"} ·
            {service.expose ?? "unknown"}
          </span>
        </div>
        <dl class="service-details">
          <dt>URL</dt>
          <dd>
            {#if endpoint.url}
              <code data-service-url>{endpoint.url}</code>
              {#if endpoint.placeholder}
                <span class="warning-text"> placeholder</span>
              {/if}
              {#if endpoint.message}
                <span class="muted"> {endpoint.message}</span>
              {/if}
            {:else}
              <span class="muted">
                {endpoint.message ?? "No URL is available."}
              </span>
            {/if}
          </dd>
          <dt>Authentication</dt>
          <dd data-service-auth>{authenticationLabel(service.authentication)}</dd>
          <dt>Public access</dt>
          <dd data-service-access>{publicAccessLabel(service)}</dd>
        </dl>
      </div>
    {/each}
  {/if}
</div>

<style>
  .server-module-services {
    display: grid;
    gap: 0.5rem;
  }

  .service-row {
    border: 1px solid var(--border, #434c5e);
    border-radius: 6px;
    padding: 0.5rem;
    display: grid;
    gap: 0.3rem;
  }

  .service-heading {
    display: flex;
    flex-wrap: wrap;
    align-items: baseline;
    gap: 0.5rem;
  }

  .service-meta {
    font-size: 0.85em;
    opacity: 0.75;
  }

  .service-details {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.2rem 0.8rem;
    margin: 0;
  }

  .service-details dt {
    opacity: 0.7;
  }

  .service-details dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  code {
    font-family: ui-monospace, monospace;
    font-size: 0.9em;
  }

  .muted {
    opacity: 0.7;
  }

  .warning-text {
    color: #d08770;
  }
</style>
