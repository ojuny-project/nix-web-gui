export type ServerModuleService = {
  name: string;
  hostName?: string | null;
  protocol?: string | null;
  port?: number | null;
  expose?: string | null;
  authentication?: string | null;
};

export type MetaModuleMember = {
  reference: string;
  resolved: boolean;
  name: string;
  repo?: string | null;
  id?: string | null;
  description?: string | null;
  installed?: boolean | null;
  installedVersion?: number | null;
  available?: boolean | null;
  reason?: string | null;
  services?: ServerModuleService[] | null;
};

export type ServiceUrl = {
  url: string | null;
  placeholder: boolean;
  message: string | null;
};

const instanceToken = "{instance}";

export function buildServiceUrl(
  service: ServerModuleService,
  serverHost: string | null | undefined,
  instance: string,
): ServiceUrl {
  const host = (serverHost ?? "").trim();
  const rawHostName = (service.hostName ?? "").trim();
  if (!rawHostName) {
    return {
      url: null,
      placeholder: false,
      message: "No hostname is assigned to this service.",
    };
  }
  if (!host) {
    return {
      url: null,
      placeholder: false,
      message: "The server hostname is unavailable.",
    };
  }
  const protocol = (service.protocol ?? "").trim().toLowerCase();
  const port =
    typeof service.port === "number" && Number.isFinite(service.port)
      ? service.port
      : null;
  const expose = (service.expose ?? "").trim().toLowerCase();
  const usesInstance = rawHostName.includes(instanceToken);
  const instanceName = instance.trim();
  const hostLabel = rawHostName.replaceAll(
    instanceToken,
    instanceName || "<instance>",
  );
  const placeholder = usesInstance && !instanceName;
  const fqdn = `${hostLabel}.${host}`;

  let url: string;
  if (protocol === "http" || protocol === "https") {
    const portSuffix =
      expose === "proxy" || port == null ? "" : `:${port}`;
    url = `${protocol}://${fqdn}${portSuffix}`;
  } else if (protocol === "tcp" || protocol === "udp") {
    const portSuffix = port == null ? "" : `:${port}`;
    url = `${protocol}://${fqdn}${portSuffix}`;
  } else if (!protocol) {
    const portSuffix =
      expose === "proxy" || port == null ? "" : `:${port}`;
    url = `${fqdn}${portSuffix}`;
  } else {
    const portSuffix =
      expose === "proxy" || port == null ? "" : `:${port}`;
    url = `${protocol}://${fqdn}${portSuffix}`;
  }

  return {
    url,
    placeholder,
    message: placeholder
      ? "Enter an instance name to complete this URL."
      : null,
  };
}

export function authenticationLabel(
  authentication: string | null | undefined,
): string {
  switch ((authentication ?? "").trim().toLowerCase()) {
    case "separate":
      return "Separate authentication";
    case "integrated":
      return "Integrated authentication";
    case "shared":
      return "Shared authentication";
    case "none":
      return "No authentication";
    default: {
      const value = (authentication ?? "").trim();
      return value ? `Unknown authentication (${value})` : "Unknown authentication";
    }
  }
}

export function publicAccessLabel(service: ServerModuleService): string {
  const expose = (service.expose ?? "").trim().toLowerCase();
  const protocol = (service.protocol ?? "").trim().toLowerCase();
  const port =
    typeof service.port === "number" && Number.isFinite(service.port)
      ? service.port
      : "the service port";
  const transport = protocol === "udp" ? "UDP" : "TCP";
  switch (expose) {
    case "proxy":
      return "Works through the reverse proxy; no service port-forward is needed.";
    case "direct":
      return `Requires a port-forward for ${transport} port ${port}.`;
    case "vpn-only":
      return "VPN only.";
    case "local":
      return "Local only.";
    default: {
      const value = (service.expose ?? "").trim();
      return value ? `Unknown public access (${value}).` : "Public access is unknown.";
    }
  }
}
