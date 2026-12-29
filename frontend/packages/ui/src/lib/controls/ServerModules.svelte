<script lang="ts">
  import { onMount } from "svelte";
  import MetaModulePreview from "./MetaModulePreview.svelte";
  import ServerModulePreview from "./ServerModulePreview.svelte";
  import ServerModuleServices from "./ServerModuleServices.svelte";
  import type {
    MetaModuleMember,
    ServerModuleService,
  } from "./serverModuleServices";
  import type { PreviewControl, RenderResult } from "../types";

  type ParsedValue = string | number | boolean | ParsedSet;
  type ParsedSet = { [key: string]: ParsedValue };

  type RepositoryConfig = {
    enable: boolean;
    prio: number;
    extra: ParsedSet;
  };

  type ServerModulesConfig = {
    enable: boolean;
    duplicatePolicy: string;
    repositories: Record<string, RepositoryConfig>;
    extra: ParsedSet;
  };

  type CatalogueRepository = {
    name: string;
    input?: string | null;
    declaredUrl?: string | null;
    lockedUrl?: string | null;
    rev?: string | null;
    enabled?: boolean;
    prio?: number;
  };

  type DependencyEntry = string | { anyOf: string[] };

  type CatalogueModule = {
    repo: string;
    id: string;
    resolvedId?: string;
    name: string;
    description?: string | null;
    version?: number;
    backendVersion?: number;
    kind: string;
    reusable?: boolean;
    optionPath?: string | null;
    page?: string | null;
    input?: string | null;
    rev?: string | null;
    dependencies?: DependencyEntry[];
    integration?: DependencyEntry[];
    requiresRepositories?: string[];
    installed?: boolean;
    installedVersion?: number | null;
    available?: boolean;
    reason?: string | null;
    services?: ServerModuleService[] | null;
  };

  type InstalledPage = {
    name: string;
    file: string;
    path: string;
    repo?: string | null;
    input?: string | null;
    id?: string | null;
    rev?: string | null;
    backendVersion?: number | null;
    enableState: string;
    enabled?: boolean | null;
    requireForce?: boolean;
    module?: string | null;
  };

  type CliError = {
    kind: string;
    message: string;
    exitCode?: number | null;
  };

  type Catalogue = {
    available?: boolean;
    command?: string;
    manifestPath?: string;
    duplicatePolicy?: string;
    serverHost?: string | null;
    repositories?: CatalogueRepository[];
    modules?: CatalogueModule[];
    installedPages?: InstalledPage[];
    error?: CliError | null;
  };

  type CheckReport = {
    severity: string;
    code: string;
    path?: string | null;
    message: string;
    command?: string | null;
  };

  type CheckResult = {
    reports?: CheckReport[];
    errors?: number;
    available?: boolean;
    error?: CliError | null;
  };

  type MemberSource = {
    member: string;
    source?: string | null;
    page?: string | null;
    repo?: string | null;
    id?: string | null;
  };

  type ShowResult = CatalogueModule & {
    source?: string | null;
    memberSources?: MemberSource[];
    members?: string[];
    repository?: CatalogueRepository | null;
    serverHost?: string | null;
  };

  type PendingAction = {
    action: "install" | "ensure" | "reinstall" | "remove";
    ref: string;
    instance?: string | null;
    force?: boolean;
    reinstall?: boolean;
    title: string;
    details: string[];
  };

  type Tab = {
    label: string;
    kind: "source" | "generated" | "rendered";
    content?: string;
    controls?: PreviewControl[] | null;
  };

  export let id: string;
  export let value: string;
  export let disabled = false;
  export let onchange: (value: string) => void;
  export let call:
    | ((method: string, params: unknown) => Promise<unknown>)
    | undefined = undefined;
  export let manifestPath = "/etc/ojuny/server-modules/inputs.json";
  export let command = "server-modules";

  const basePackage = "ojuny-server-modules";
  const instancePattern = /^[a-z][a-z0-9_]*$/;

  let catalogue: Catalogue = {};
  let loaded = false;
  let loading = false;
  let available = true;
  let cliError: CliError | null = null;
  let catalogueError = "";
  let checkReports: CheckReport[] = [];
  let status = "";
  let actionError = "";
  let actionBusy = false;
  let filter = "";
  let selected: CatalogueModule | null = null;
  let showData: ShowResult | null = null;
  let renderData: RenderResult | null = null;
  let previewLoading = false;
  let previewError = "";
  let instance = "";
  let activeTab = 0;
  let pending: PendingAction | null = null;
  let stagedEdits = 0;

  $: config = readConfig(value);
  $: configError = config === null;
  $: repositoryRows = mergeRepositories(
    catalogue.repositories ?? [],
    config?.repositories ?? {},
  );
  $: filteredModules = (catalogue.modules ?? []).filter((module) =>
    moduleMatches(module, filter),
  );
  $: groupedModules = groupModules(filteredModules);
  $: serverHost = catalogue.serverHost ?? showData?.serverHost ?? "";
  $: metaMembers =
    selected?.kind === "meta" ? buildMetaMembers(showData, catalogue) : [];
  $: tabs = buildTabs(selected, showData, renderData);
  $: if (activeTab >= tabs.length) activeTab = 0;
  $: selectedRepository =
    showData?.repository ??
    (catalogue.repositories ?? []).find(
      (repository) => repository.name === selected?.repo,
    ) ??
    null;
  $: canAct = available && !catalogueError && !!call && !disabled && loaded;
  $: instanceValid = instancePattern.test(instance.trim());

  onMount(() => {
    void loadCatalogue();
  });

  function errorMessage(cause: unknown): string {
    return cause instanceof Error ? cause.message : String(cause);
  }

  async function invoke<T>(
    method: string,
    params: Record<string, unknown>,
  ): Promise<T> {
    if (!call) throw new Error("The settings RPC is not available");
    return (await call(method, params)) as T;
  }

  function baseParams(): Record<string, unknown> {
    return { manifestPath, command };
  }

  async function loadCatalogue() {
    loading = true;
    catalogueError = "";
    try {
      const result = await invoke<Catalogue>("servermodules.list", baseParams());
      catalogue = result;
      available = result.available !== false;
      cliError = result.error ?? null;
      loaded = true;
      if (available) {
        await loadCheck();
      } else {
        checkReports = [];
      }
      await refreshStaged();
    } catch (cause) {
      catalogueError = errorMessage(cause);
      loaded = true;
    } finally {
      loading = false;
    }
  }

  async function loadCheck() {
    try {
      const result = await invoke<CheckResult>("servermodules.check", baseParams());
      checkReports = result.reports ?? [];
    } catch {
      checkReports = [];
    }
  }

  async function refreshStaged() {
    if (!call) return;
    try {
      const state = await invoke<{ staged?: number }>("session.state", {});
      stagedEdits = state.staged ?? 0;
    } catch {
      stagedEdits = 0;
    }
  }

  function moduleMatches(module: CatalogueModule, filterValue: string): boolean {
    const term = filterValue.trim().toLowerCase();
    if (!term) return true;
    return [module.name, module.id, module.kind]
      .filter(Boolean)
      .some((value) => String(value).toLowerCase().includes(term));
  }

  function groupModules(
    modules: CatalogueModule[],
  ): Array<{ repo: string; modules: CatalogueModule[] }> {
    const groups = new Map<string, CatalogueModule[]>();
    for (const module of modules) {
      const list = groups.get(module.repo) ?? [];
      list.push(module);
      groups.set(module.repo, list);
    }
    return [...groups.entries()]
      .sort(([left], [right]) => left.localeCompare(right))
      .map(([repo, list]) => ({
        repo,
        modules: [...list].sort((left, right) =>
          (left.resolvedId ?? left.id).localeCompare(right.resolvedId ?? right.id),
        ),
      }));
  }

  function mergeRepositories(
    repositories: CatalogueRepository[],
    configured: Record<string, RepositoryConfig>,
  ): Array<{
    name: string;
    manifest: CatalogueRepository | null;
    enable: boolean;
    prio: number;
  }> {
    const names = new Set<string>([
      ...repositories.map((repository) => repository.name),
      ...Object.keys(configured),
    ]);
    return [...names].sort().map((name) => {
      const manifest =
        repositories.find((repository) => repository.name === name) ?? null;
      const entry = configured[name];
      return {
        name,
        manifest,
        enable: entry?.enable ?? manifest?.enabled ?? false,
        prio: entry?.prio ?? manifest?.prio ?? 0,
      };
    });
  }

  function updateConfig(next: ServerModulesConfig) {
    if (disabled) return;
    onchange(serializeConfig(next));
  }

  function setGlobalEnable(next: boolean) {
    if (!config) return;
    updateConfig({ ...config, enable: next });
  }

  function setDuplicatePolicy(next: string) {
    if (!config) return;
    updateConfig({
      ...config,
      duplicatePolicy: next === "prefix" ? "prefix" : "priority",
    });
  }

  function repositoryConfig(name: string): RepositoryConfig {
    const manifest = (catalogue.repositories ?? []).find(
      (repository) => repository.name === name,
    );
    return (
      config?.repositories[name] ?? {
        enable: manifest?.enabled ?? false,
        prio: manifest?.prio ?? 0,
        extra: {},
      }
    );
  }

  function setRepositoryEnable(name: string, next: boolean) {
    if (!config) return;
    const current = repositoryConfig(name);
    updateConfig({
      ...config,
      repositories: {
        ...config.repositories,
        [name]: { ...current, enable: next },
      },
    });
  }

  function setRepositoryPriority(name: string, next: number) {
    if (!config) return;
    const current = repositoryConfig(name);
    updateConfig({
      ...config,
      repositories: {
        ...config.repositories,
        [name]: { ...current, prio: Number.isFinite(next) ? next : 0 },
      },
    });
  }

  async function selectModule(module: CatalogueModule) {
    selected = module;
    showData = null;
    renderData = null;
    previewError = "";
    activeTab = 0;
    if (module.reusable && !instance) instance = "";
    await loadPreview();
  }

  async function loadPreview() {
    if (!selected) return;
    previewLoading = true;
    previewError = "";
    const reference = `${selected.repo}:${selected.id}`;
    const useInstance = selected.reusable ? instance.trim() : "";
    try {
      const shownPromise = invoke<ShowResult>("servermodules.show", {
        ...baseParams(),
        ref: reference,
      });
      const renderPromise =
        selected.kind === "meta" ||
        (selected.reusable && !instancePattern.test(useInstance))
          ? Promise.resolve(null)
          : invoke<RenderResult>("servermodules.render", {
              ...baseParams(),
              ref: reference,
              instance: useInstance || null,
            });
      const [shown, rendered] = await Promise.all([
        shownPromise,
        renderPromise,
      ]);
      showData = shown;
      renderData = rendered;
    } catch (cause) {
      previewError = errorMessage(cause);
      showData = null;
      renderData = null;
    } finally {
      previewLoading = false;
    }
  }

  function findCatalogueMember(
    catalogueData: Catalogue,
    reference: string,
    repo?: string | null,
    id?: string | null,
  ): CatalogueModule | null {
    const modules = catalogueData.modules ?? [];
    let refRepo = repo ?? null;
    let refId = id ?? null;
    if ((!refRepo || !refId) && reference.includes(":")) {
      const [left, ...rest] = reference.split(":");
      refRepo = refRepo ?? left;
      refId = refId ?? rest.join(":");
    }
    if (refRepo) {
      return (
        modules.find(
          (module) =>
            module.repo === refRepo &&
            (module.id === refId ||
              module.resolvedId === refId ||
              module.id === reference),
        ) ?? null
      );
    }
    if (refId) {
      const matches = modules.filter(
        (module) =>
          module.id === refId || module.resolvedId === refId,
      );
      return matches.length === 1 ? matches[0] : null;
    }
    const matches = modules.filter(
      (module) =>
        module.id === reference || module.resolvedId === reference,
    );
    return matches.length === 1 ? matches[0] : null;
  }

  function buildMetaMembers(
    shown: ShowResult | null,
    catalogueData: Catalogue,
  ): MetaModuleMember[] {
    const entries: Array<{
      reference: string;
      repo?: string | null;
      id?: string | null;
    }> = [];
    const seen = new Set<string>();
    const remember = (
      reference: string | null | undefined,
      repo?: string | null,
      id?: string | null,
    ) => {
      if (!reference || seen.has(reference)) return;
      seen.add(reference);
      entries.push({ reference, repo, id });
    };
    for (const source of shown?.memberSources ?? []) {
      remember(source.member, source.repo, source.id);
    }
    for (const member of shown?.members ?? []) {
      if (typeof member === "string") remember(member);
    }
    return entries.map((entry) => {
      const module = findCatalogueMember(
        catalogueData,
        entry.reference,
        entry.repo,
        entry.id,
      );
      if (!module) {
        return {
          reference: entry.reference,
          resolved: false,
          name: entry.reference,
          repo: entry.repo ?? null,
          id: entry.id ?? null,
          services: null,
        };
      }
      return {
        reference: entry.reference,
        resolved: true,
        name: module.name,
        repo: module.repo,
        id: module.id,
        description: module.description ?? null,
        installed: module.installed ?? null,
        installedVersion: module.installedVersion ?? null,
        available: module.available ?? null,
        reason: module.reason ?? null,
        services: module.services ?? null,
      };
    });
  }

  function buildTabs(
    module: CatalogueModule | null,
    shown: ShowResult | null,
    rendered: RenderResult | null,
  ): Tab[] {
    if (!module || module.kind === "meta") return [];
    const tabs: Tab[] = [
      {
        label: "Source",
        kind: "source",
        content: shown?.source ?? "The page source is unavailable.",
      },
    ];
    if (!module.reusable || instancePattern.test(instance.trim())) {
      tabs.push(
        {
          label: "Generated",
          kind: "generated",
          content: rendered?.content ?? "The generated page is unavailable.",
        },
        {
          label: "Rendered",
          kind: "rendered",
          controls: rendered?.controls ?? null,
        },
      );
    }
    return tabs;
  }

  function targetPage(module: CatalogueModule): string {
    const resolved = module.resolvedId ?? module.id;
    const suffix =
      module.reusable && instance.trim() ? `_${instance.trim()}` : "";
    return `modules/00-modules/server-${resolved}${suffix}.nix`;
  }

  function formatDependencyEntries(entries?: DependencyEntry[] | null): string {
    return (
      (entries ?? [])
        .map((entry) =>
          typeof entry === "string"
            ? entry
            : `any-of(${entry.anyOf.join(", ")})`,
        )
        .join(", ") || "none"
    );
  }

  function requestInstall(module: CatalogueModule) {
    if (!canAct) return;
    void refreshStaged();
    if (module.available === false) {
      actionError = module.reason ?? "This module is not available.";
      return;
    }
    if (module.reusable && !instanceValid) {
      actionError = "A reusable module needs an instance name.";
      return;
    }
    const repositoryRev = (catalogue.repositories ?? []).find(
      (repository) => repository.name === module.repo,
    )?.rev;
    const details = [
      `Source repository: ${module.repo}`,
      `Locked revision: ${module.rev ?? repositoryRev ?? "unknown"}`,
      `Module: ${module.repo}:${module.id}`,
      `Backend version: ${module.backendVersion ?? "unknown"}`,
      `Dependencies: ${formatDependencyEntries(module.dependencies)}`,
      `Integration: ${formatDependencyEntries(module.integration)}`,
      `Required repositories: ${(module.requiresRepositories ?? []).join(", ") || "none"}`,
      `Page to write: ${targetPage(module)}`,
      module.installed
        ? "An existing page will be overwritten."
        : "A new page will be written.",
    ];
    if (module.kind === "meta") {
      details.push("Member pages and their dependencies will be ensured.");
    }
    pending = {
      action: module.kind === "meta" ? "ensure" : "install",
      ref: `${module.repo}:${module.id}`,
      instance:
        module.reusable && instance.trim() ? instance.trim() : null,
      reinstall: module.installed === true,
      title:
        module.kind === "meta"
          ? `Ensure ${module.name}`
          : `Install ${module.name}`,
      details,
    };
  }

  function pageInstance(page: InstalledPage): string | null {
    const stem = page.name.replace(/^server-/, "");
    const id = page.id ?? "";
    if (id && stem.startsWith(`${id}_`)) {
      return stem.slice(id.length + 1);
    }
    return null;
  }

  function pageReference(page: InstalledPage): string {
    return (
      page.module ??
      `${page.repo ?? "unknown"}:${page.id ?? page.name.replace(/^server-/, "")}`
    );
  }

  function requestReinstall(page: InstalledPage) {
    if (!canAct) return;
    void refreshStaged();
    pending = {
      action: "reinstall",
      ref: pageReference(page),
      instance: pageInstance(page),
      title: `Reinstall ${page.name}`,
      details: [
        `Page: ${page.file}`,
        `Source repository: ${page.repo ?? "unknown"}`,
        `Source revision: ${page.rev ?? "unknown"}`,
        `New backend version: ${page.backendVersion ?? "unknown"}`,
        "Local edits on the page will be overwritten.",
      ],
    };
  }

  function requestRemove(page: InstalledPage) {
    if (!canAct) return;
    void refreshStaged();
    if (page.enabled === true) {
      actionError =
        "This page is enabled. Disable the enable assignment and rebuild before removal.";
      return;
    }
    const force = page.requireForce === true;
    pending = {
      action: "remove",
      ref: pageReference(page),
      instance: pageInstance(page),
      force,
      title: force ? `Force remove ${page.name}` : `Remove ${page.name}`,
      details: [
        `Page: ${page.file}`,
        force
          ? "The page has no single enable assignment. Removal needs the confirmed --force path."
          : "The staged removal is added with git.",
      ],
    };
  }

  async function runPending() {
    const request = pending;
    if (!request || !canAct || actionBusy) return;
    pending = null;
    actionBusy = true;
    actionError = "";
    status = "";
    try {
      let result: { output?: string } | null = null;
      const params = { ...baseParams(), ref: request.ref };
      if (request.action === "install") {
        result = await invoke<{ output?: string }>("servermodules.install", {
          ...params,
          instance: request.instance ?? null,
          reinstall: request.reinstall === true,
        });
      } else if (request.action === "ensure") {
        result = await invoke<{ output?: string }>(
          "servermodules.ensure",
          params,
        );
      } else if (request.action === "reinstall") {
        result = await invoke<{ output?: string }>(
          "servermodules.reinstall",
          { ...params, instance: request.instance ?? null },
        );
      } else {
        result = await invoke<{ output?: string }>("servermodules.remove", {
          ...params,
          instance: request.instance ?? null,
          force: request.force === true,
        });
      }
      status = result?.output || "The action completed.";
      await loadCatalogue();
      if (selected) await loadPreview();
    } catch (cause) {
      actionError = errorMessage(cause);
    } finally {
      actionBusy = false;
    }
  }

  function reportFor(
    page: InstalledPage,
    reports: CheckReport[],
  ): CheckReport | undefined {
    return reports.find((report) => {
      const path = report.path ?? "";
      if (!path) return false;
      return (
        page.path === path ||
        page.file === path ||
        page.path.endsWith(path) ||
        path.endsWith(page.file) ||
        path.endsWith(`${page.name}.nix`)
      );
    });
  }

  function pageState(page: InstalledPage, reports: CheckReport[]): string {
    const report = reportFor(page, reports);
    if (!report) return "current";
    switch (report.code) {
      case "backend-drift":
        return "stale";
      case "disabled-source":
        return "disabled source";
      case "orphaned-page":
        return "orphaned";
      case "policy-drift":
        return "policy drift";
      case "missing-dependency":
        return "missing dependency";
      default:
        return report.severity === "error" ? "problem" : "current";
    }
  }

  function stripComments(text: string): string {
    let out = "";
    let index = 0;
    let inString = false;
    let escaped = false;
    while (index < text.length) {
      const character = text[index];
      if (inString) {
        out += character;
        if (escaped) escaped = false;
        else if (character === "\\") escaped = true;
        else if (character === '"') inString = false;
        index += 1;
        continue;
      }
      if (character === '"') {
        inString = true;
        out += character;
        index += 1;
        continue;
      }
      if (character === "#") {
        while (index < text.length && text[index] !== "\n") index += 1;
        continue;
      }
      if (character === "/" && text[index + 1] === "*") {
        index += 2;
        while (
          index < text.length &&
          !(text[index] === "*" && text[index + 1] === "/")
        ) {
          index += 1;
        }
        index += 2;
        continue;
      }
      out += character;
      index += 1;
    }
    return out;
  }

  type Parser = { text: string; index: number };

  function skipSpace(parser: Parser) {
    while (
      parser.index < parser.text.length &&
      /\s/.test(parser.text[parser.index])
    ) {
      parser.index += 1;
    }
  }

  function parseString(parser: Parser): string | null {
    if (parser.text[parser.index] !== '"') return null;
    parser.index += 1;
    let out = "";
    while (parser.index < parser.text.length) {
      const character = parser.text[parser.index];
      parser.index += 1;
      if (character === "\\") {
        const next = parser.text[parser.index];
        parser.index += 1;
        if (next === "n") out += "\n";
        else if (next === "t") out += "\t";
        else out += next ?? "";
      } else if (character === '"') {
        return out;
      } else {
        out += character;
      }
    }
    return null;
  }

  function parseKey(parser: Parser): string | null {
    skipSpace(parser);
    const quoted = parseString(parser);
    if (quoted !== null) return quoted;
    const match = /^[A-Za-z0-9_.'-]+/.exec(parser.text.slice(parser.index));
    if (!match) return null;
    parser.index += match[0].length;
    return match[0];
  }

  function parseValue(parser: Parser): ParsedValue | null {
    skipSpace(parser);
    const character = parser.text[parser.index];
    if (character === "{") return parseSet(parser);
    if (character === '"') return parseString(parser);
    const rest = parser.text.slice(parser.index);
    if (rest.startsWith("true")) {
      parser.index += 4;
      return true;
    }
    if (rest.startsWith("false")) {
      parser.index += 5;
      return false;
    }
    const number = /^-?[0-9]+/.exec(rest);
    if (number) {
      parser.index += number[0].length;
      return Number(number[0]);
    }
    return null;
  }

  function assignPath(target: ParsedSet, key: string, next: ParsedValue) {
    const parts = key.split(".").filter(Boolean);
    let cursor = target;
    for (const part of parts.slice(0, -1)) {
      const existing = cursor[part];
      if (!existing || typeof existing !== "object") {
        cursor[part] = {};
      }
      cursor = cursor[part] as ParsedSet;
    }
    cursor[parts.at(-1) ?? key] = next;
  }

  function parseSet(parser: Parser): ParsedSet | null {
    skipSpace(parser);
    if (parser.text[parser.index] !== "{") return null;
    parser.index += 1;
    const result: ParsedSet = {};
    while (parser.index < parser.text.length) {
      skipSpace(parser);
      if (parser.text[parser.index] === "}") {
        parser.index += 1;
        return result;
      }
      if (parser.text[parser.index] === ";") {
        parser.index += 1;
        continue;
      }
      const key = parseKey(parser);
      if (!key) return null;
      skipSpace(parser);
      if (parser.text[parser.index] !== "=") return null;
      parser.index += 1;
      const next = parseValue(parser);
      if (next === null) return null;
      assignPath(result, key, next);
      skipSpace(parser);
      if (parser.text[parser.index] === ";") parser.index += 1;
    }
    return null;
  }

  function readConfig(text: string): ServerModulesConfig | null {
    const trimmed = text.trim();
    if (!trimmed) {
      return {
        enable: false,
        duplicatePolicy: "priority",
        repositories: {},
        extra: {},
      };
    }
    const clean = stripComments(trimmed);
    const start = clean.indexOf("{");
    if (start < 0) return null;
    const parser: Parser = { text: clean, index: start };
    const parsed = parseSet(parser);
    if (!parsed) return null;
    const repositories: Record<string, RepositoryConfig> = {};
    const rawRepositories = parsed.repositories;
    if (rawRepositories && typeof rawRepositories === "object") {
      for (const [name, rawEntry] of Object.entries(rawRepositories)) {
        if (!rawEntry || typeof rawEntry !== "object") continue;
        repositories[name] = {
          enable: rawEntry.enable === true,
          prio:
            typeof rawEntry.prio === "number" ? rawEntry.prio : 0,
          extra: Object.fromEntries(
            Object.entries(rawEntry).filter(
              ([key]) => key !== "enable" && key !== "prio",
            ),
          ),
        };
      }
    }
    return {
      enable: parsed.enable === true,
      duplicatePolicy:
        parsed.duplicatePolicy === "prefix" ? "prefix" : "priority",
      repositories,
      extra: Object.fromEntries(
        Object.entries(parsed).filter(
          ([key]) =>
            key !== "enable" &&
            key !== "duplicatePolicy" &&
            key !== "repositories",
        ),
      ),
    };
  }

  function serializeValue(value: ParsedValue, indent: string): string {
    if (typeof value === "boolean") return value ? "true" : "false";
    if (typeof value === "number") return String(value);
    if (typeof value === "string") return JSON.stringify(value);
    const lines = Object.entries(value).map(
      ([key, nested]) =>
        `${indent}  ${key} = ${serializeValue(nested, `${indent}  `)};`,
    );
    if (!lines.length) return "{ }";
    return `{\n${lines.join("\n")}\n${indent}}`;
  }

  function serializeConfig(config: ServerModulesConfig): string {
    const lines = [
      "{",
      `  enable = ${config.enable ? "true" : "false"};`,
      `  duplicatePolicy = ${JSON.stringify(config.duplicatePolicy)};`,
      "  repositories = {",
    ];
    for (const name of Object.keys(config.repositories).sort()) {
      const repository = config.repositories[name];
      lines.push(`    ${name} = {`);
      lines.push(`      enable = ${repository.enable ? "true" : "false"};`);
      lines.push(`      prio = ${repository.prio};`);
      for (const [key, nested] of Object.entries(repository.extra)) {
        lines.push(`      ${key} = ${serializeValue(nested, "      ")};`);
      }
      lines.push("    };");
    }
    lines.push("  };");
    for (const [key, nested] of Object.entries(config.extra)) {
      lines.push(`  ${key} = ${serializeValue(nested, "  ")};`);
    }
    lines.push("}");
    return lines.join("\n");
  }
</script>

<div
  class="server-modules"
  class:disabled
  data-widget="server-modules"
  id={id}
>
  {#if loading}
    <p class="muted">Reading the server module catalogue.</p>
  {/if}

  {#if !available}
    <div class="banner warning" role="alert" data-state="missing-cli">
      <strong>{catalogue.command ?? command} is not available.</strong>
      <span>
        {cliError?.message ??
          `Install the ${basePackage} package to enable install, ensure, reinstall and remove.`}
      </span>
    </div>
  {/if}

  {#if catalogueError}
    <div class="banner error" role="alert" data-state="catalogue-error">
      <strong>Cannot read the server module catalogue.</strong>
      <span>{catalogueError}</span>
    </div>
  {/if}

  {#if actionError}
    <div class="banner error" role="alert" data-state="action-error">
      <span>{actionError}</span>
    </div>
  {/if}

  {#if status}
    <div class="banner success" role="status" data-state="action-status">
      <span>{status}</span>
    </div>
  {/if}

  <section class="region" data-region="installed">
    <h3>Installed modules</h3>
    {#if !(catalogue.installedPages ?? []).length}
      <p class="muted">No page is installed.</p>
    {/if}
    {#each catalogue.installedPages ?? [] as page (page.path)}
      <div class="installed-row" data-installed={page.file}>
        <div class="installed-heading">
          <strong>{page.name}</strong>
          <span class="state" data-state={pageState(page, checkReports)}>
            {pageState(page, checkReports)}
          </span>
        </div>
        <dl class="installed-details">
          <dt>Source repository</dt>
          <dd>{page.repo ?? "unknown"}</dd>
          <dt>Source revision</dt>
          <dd>{page.rev ?? "unknown"}</dd>
          <dt>Backend version</dt>
          <dd>{page.backendVersion ?? "unknown"}</dd>
          <dt>File</dt>
          <dd>{page.file}</dd>
        </dl>
        <div class="installed-actions">
          <button
            type="button"
            class="small"
            disabled={!canAct}
            onclick={() => requestReinstall(page)}
          >
            Reinstall
          </button>
          <button
            type="button"
            class="small danger"
            disabled={!canAct || page.enabled === true}
            title={page.enabled === true
              ? "Disable the enable assignment and rebuild before removal."
              : undefined}
            onclick={() => requestRemove(page)}
          >
            {page.requireForce && page.enabled !== true ? "Force remove" : "Remove"}
          </button>
        </div>
      </div>
    {/each}
  </section>

  <div class="module-browser">
    <section class="region" data-region="catalogue">
      <h3>Available modules</h3>
      <label class="search">
        <span>Filter</span>
        <input type="search" bind:value={filter} placeholder="Name, ID or kind" />
      </label>
      {#if !available}
        <p class="muted">The catalogue is unavailable while the CLI is missing.</p>
      {:else if !groupedModules.length}
        <p class="muted">No module matches the filter.</p>
      {/if}
      <div class="module-list" data-region="module-list">
        {#each groupedModules as group (group.repo)}
          <div class="module-group" data-module-repo={group.repo}>
            <h4>{group.repo}</h4>
            {#each group.modules as module (`${module.repo}:${module.id}`)}
              <div
                class="module-row"
                class:selected={selected?.repo === module.repo &&
                  selected?.id === module.id}
                data-module={`${module.repo}:${module.id}`}
              >
                <button
                  type="button"
                  class="module-select"
                  onclick={() => selectModule(module)}
                >
                  <span class="module-name">{module.name}</span>
                  <span class="module-meta">
                    {module.resolvedId ?? module.id} · v{module.version ?? "?"} ·
                    backend {module.backendVersion ?? "?"} · {module.kind}
                    {#if module.reusable}· reusable{/if}
                    {#if module.installed}· installed{/if}
                  </span>
                  {#if module.available === false}
                    <span class="warning-text">{module.reason ?? "Unavailable"}</span>
                  {/if}
                </button>
                <button
                  type="button"
                  class="small"
                  disabled={!canAct ||
                    module.available === false ||
                    (module.reusable === true && !instanceValid)}
                  onclick={() => requestInstall(module)}
                >
                  {module.kind === "meta" ? "Ensure" : "Install"}
                </button>
              </div>
            {/each}
          </div>
        {/each}
      </div>
    </section>

    <section class="region" data-region="preview">
      <h3>Preview</h3>
      {#if !selected}
        <p class="muted">Select a module to preview it.</p>
      {:else}
        <div class="preview-heading">
          <div>
            <h4>{selected.name}</h4>
            <p class="muted">{selected.repo}:{selected.id}</p>
          </div>
          {#if selected.reusable}
            <label class="select instance">
              <span>Instance</span>
              <input
                type="text"
                bind:value={instance}
                placeholder="instance"
                {disabled}
                onchange={() => void loadPreview()}
              />
            </label>
          {/if}
        </div>

        <dl class="preview-metadata">
          <dt>Description</dt>
          <dd>{selected.description ?? "none"}</dd>
          <dt>Version</dt>
          <dd>{selected.version ?? "unknown"}</dd>
          <dt>Backend version</dt>
          <dd>{selected.backendVersion ?? "unknown"}</dd>
          <dt>Dependencies</dt>
          <dd>{formatDependencyEntries(selected.dependencies)}</dd>
          <dt>Integration</dt>
          <dd>{formatDependencyEntries(selected.integration)}</dd>
          <dt>Required repositories</dt>
          <dd>{(selected.requiresRepositories ?? []).join(", ") || "none"}</dd>
          <dt>Source repository</dt>
          <dd>{selected.repo}</dd>
          <dt>Locked revision</dt>
          <dd>{selectedRepository?.rev ?? selected.rev ?? "unknown"}</dd>
          <dt>Page path</dt>
          <dd>{selected.page ?? (selected.kind === "meta" ? "meta-module" : "unknown")}</dd>
        </dl>

        {#if selected.reusable && !instanceValid}
          <p class="warning-text">A reusable module needs an instance name before it can render or install.</p>
        {/if}
        {#if previewLoading}
          <p class="muted">Reading the preview.</p>
        {/if}
        {#if previewError}
          <div class="banner error" role="alert">
            <span>{previewError}</span>
          </div>
        {/if}

        {#if selected.kind === "meta"}
          <div class="preview-meta" data-region="meta-preview">
            <h5>Included modules</h5>
            <MetaModulePreview
              members={metaMembers}
              {serverHost}
              {instance}
            />
          </div>
        {:else}
          <div class="preview-services" data-section="service-access">
            <h5>Service access</h5>
            <ServerModuleServices
              services={showData?.services ?? selected.services ?? null}
              {serverHost}
              {instance}
            />
          </div>

          {#if tabs.length}
            <div class="preview-tabs" role="tablist">
              {#each tabs as tab, index (tab.label)}
                <button
                  type="button"
                  role="tab"
                  aria-selected={activeTab === index}
                  class:active={activeTab === index}
                  onclick={() => (activeTab = index)}
                >
                  {tab.label}
                </button>
              {/each}
            </div>
            {#if tabs[activeTab]?.kind === "rendered"}
              <div class="preview-rendered" data-tab="rendered">
                <ServerModulePreview controls={tabs[activeTab]?.controls} />
              </div>
            {:else}
              <pre class="preview-content" data-tab={tabs[activeTab]?.kind}>{tabs[activeTab]?.content ?? ""}</pre>
            {/if}
          {/if}
        {/if}
      {/if}
    </section>
  </div>

  <section class="region" data-region="configuration">
    <h3>Configuration</h3>
    {#if configError}
      <div class="banner warning" role="alert">
        <span>Cannot read the configuration attrset. Edit the expression below.</span>
      </div>
      <textarea
        class="config-raw"
        rows={10}
        value={value}
        {disabled}
        oninput={(event) => onchange(event.currentTarget.value)}
      ></textarea>
    {:else if config}
      <div class="config-grid">
        <label class="check">
          <input
            type="checkbox"
            checked={config.enable}
            {disabled}
            onchange={(event) =>
              setGlobalEnable(event.currentTarget.checked)}
          />
          <span>Enable server modules</span>
        </label>
        <label class="select">
          <span>Duplicate policy</span>
          <select
            value={config.duplicatePolicy}
            {disabled}
            onchange={(event) =>
              setDuplicatePolicy(event.currentTarget.value)}
          >
            <option value="priority">priority</option>
            <option value="prefix">prefix</option>
          </select>
        </label>
      </div>

      <div class="repository-list">
        {#each repositoryRows as row (row.name)}
          <div class="repository-row" data-repository={row.name}>
            <div class="repository-heading">
              <strong>{row.name}</strong>
              <span class="muted">{row.manifest?.input ?? "not in the manifest"}</span>
            </div>
            {#if row.manifest}
              <dl class="repository-details">
                <dt>Declared URL</dt>
                <dd>{row.manifest.declaredUrl ?? "unknown"}</dd>
                <dt>Locked URL</dt>
                <dd>{row.manifest.lockedUrl ?? "unknown"}</dd>
                <dt>Locked revision</dt>
                <dd>{row.manifest.rev ?? "unknown"}</dd>
              </dl>
              {#if row.manifest.declaredUrl !== row.manifest.lockedUrl}
                <p class="warning-text">
                  The declared URL differs from the locked URL.
                </p>
              {/if}
            {:else}
              <p class="warning-text">
                This repository is not in the built manifest. Rebuild after enabling it.
              </p>
            {/if}
            <div class="repository-controls">
              <label class="check">
                <input
                  type="checkbox"
                  checked={row.enable}
                  {disabled}
                  onchange={(event) =>
                    setRepositoryEnable(row.name, event.currentTarget.checked)}
                />
                <span>Enabled</span>
              </label>
              <label class="select">
                <span>Priority</span>
                <input
                  type="number"
                  value={row.prio}
                  {disabled}
                  onchange={(event) =>
                    setRepositoryPriority(
                      row.name,
                      Number(event.currentTarget.value),
                    )}
                />
              </label>
            </div>
          </div>
        {/each}
      </div>
    {:else}
      <p class="muted">Reading the configuration.</p>
    {/if}
  </section>

  {#if pending}
    <div class="confirm-backdrop" role="presentation">
      <div
        class="confirm-panel"
        data-region="confirm"
        role="dialog"
        aria-modal="true"
        aria-labelledby="server-modules-confirm-title"
      >
        <h4 id="server-modules-confirm-title">{pending.title}</h4>
        <ul>
          {#each pending.details as detail}
            <li>{detail}</li>
          {/each}
        </ul>
        {#if stagedEdits > 0}
          <p class="warning-text">
            The settings session has {stagedEdits} staged edit{stagedEdits === 1 ? "" : "s"}.
            Page file writes and the next settings save are separate operations.
          </p>
        {/if}
        <div class="confirm-actions">
          <button
            type="button"
            onclick={runPending}
            disabled={actionBusy || !canAct}
          >
            {actionBusy ? "Working..." : "Confirm"}
          </button>
          <button
            type="button"
            class="ghost"
            onclick={() => (pending = null)}
            disabled={actionBusy}
          >
            Cancel
          </button>
        </div>
      </div>
    </div>
  {/if}
</div>

<style>
  .server-modules {
    display: grid;
    gap: 1rem;
  }

  .module-browser {
    display: grid;
    grid-template-columns: minmax(0, 1fr) minmax(0, 1.25fr);
    gap: 1rem;
    align-items: start;
  }

  @media (max-width: 900px) {
    .module-browser {
      grid-template-columns: minmax(0, 1fr);
    }
  }

  .region {
    min-width: 0;
    border: 1px solid var(--border, #3b4252);
    border-radius: 8px;
    padding: 0.75rem;
    display: grid;
    gap: 0.6rem;
  }

  .region h3,
  .region h4 {
    margin: 0;
  }

  .banner {
    border-radius: 6px;
    padding: 0.5rem 0.7rem;
    display: grid;
    gap: 0.2rem;
  }

  .banner.warning {
    border: 1px solid #d08770;
    background: color-mix(in srgb, #d08770 14%, transparent);
  }

  .banner.error {
    border: 1px solid #bf616a;
    background: color-mix(in srgb, #bf616a 14%, transparent);
  }

  .banner.success {
    border: 1px solid #a3be8c;
    background: color-mix(in srgb, #a3be8c 14%, transparent);
  }

  .muted {
    opacity: 0.7;
  }

  .warning-text {
    color: #d08770;
  }

  .config-grid {
    display: flex;
    flex-wrap: wrap;
    gap: 1rem;
  }

  .check,
  .select,
  .search {
    display: grid;
    gap: 0.2rem;
  }

  .check {
    grid-auto-flow: column;
    align-items: center;
    justify-content: start;
    gap: 0.4rem;
  }

  .repository-list,
  .module-list,
  .module-group,
  .installed-row {
    display: grid;
    gap: 0.5rem;
  }

  .module-list {
    max-height: clamp(16rem, 65vh, 48rem);
    overflow-y: auto;
    overscroll-behavior: contain;
    padding-right: 0.25rem;
    scrollbar-gutter: stable;
  }

  .repository-row,
  .installed-row {
    border: 1px solid var(--border, #434c5e);
    border-radius: 6px;
    padding: 0.5rem;
  }

  .repository-heading,
  .repository-controls,
  .installed-heading,
  .installed-actions,
  .preview-heading,
  .confirm-actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.6rem;
  }

  .repository-details,
  .preview-metadata,
  .installed-details {
    display: grid;
    grid-template-columns: max-content 1fr;
    gap: 0.2rem 0.8rem;
    margin: 0.4rem 0;
  }

  .repository-details dt,
  .preview-metadata dt,
  .installed-details dt {
    opacity: 0.7;
  }

  .repository-details dd,
  .preview-metadata dd,
  .installed-details dd {
    margin: 0;
    overflow-wrap: anywhere;
  }

  .module-row {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    border: 1px solid var(--border, #434c5e);
    border-radius: 6px;
    padding: 0.4rem;
  }

  .module-row.selected {
    border-color: #88c0d0;
    background: color-mix(in srgb, #88c0d0 10%, transparent);
  }

  .module-select {
    flex: 1;
    display: grid;
    gap: 0.15rem;
    text-align: left;
    background: none;
    border: none;
    color: inherit;
    padding: 0;
    cursor: pointer;
  }

  .module-name {
    font-weight: 600;
  }

  .module-meta {
    font-size: 0.85em;
    opacity: 0.75;
  }

  .preview-services h5,
  .preview-meta h5 {
    margin: 0.4rem 0 0.3rem;
  }

  .preview-tabs {
    display: flex;
    flex-wrap: wrap;
    gap: 0.3rem;
    border-bottom: 1px solid var(--border, #434c5e);
  }

  .preview-tabs button {
    border: none;
    border-bottom: 2px solid transparent;
    background: none;
    color: inherit;
    padding: 0.3rem 0.5rem;
    cursor: pointer;
  }

  .preview-tabs button.active {
    border-bottom-color: #88c0d0;
    font-weight: 600;
  }

  .preview-rendered {
    display: grid;
    gap: 0.5rem;
  }

  .preview-content {
    max-height: 24rem;
    overflow: auto;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    margin: 0;
    padding: 0.5rem;
    border-radius: 6px;
    background: color-mix(in srgb, currentColor 6%, transparent);
    font-family: ui-monospace, monospace;
    font-size: 0.85em;
  }

  .state {
    margin-left: auto;
    font-size: 0.8em;
    border-radius: 999px;
    padding: 0.1rem 0.5rem;
    border: 1px solid currentColor;
  }

  .state[data-state="stale"],
  .state[data-state="orphaned"],
  .state[data-state="problem"] {
    color: #bf616a;
  }

  .state[data-state="disabled source"],
  .state[data-state="policy drift"],
  .state[data-state="missing dependency"] {
    color: #d08770;
  }

  .confirm-backdrop {
    position: fixed;
    inset: 0;
    z-index: 1000;
    display: grid;
    place-items: center;
    padding: 1rem;
    background: rgb(0 0 0 / 0.55);
  }

  .confirm-panel {
    width: min(40rem, 100%);
    max-height: calc(100vh - 2rem);
    overflow-y: auto;
    border: 1px solid #88c0d0;
    border-radius: 8px;
    padding: 0.75rem;
    display: grid;
    gap: 0.5rem;
    background: var(--surface, #2e3440);
    color: inherit;
    box-shadow: 0 12px 32px rgb(0 0 0 / 0.35);
  }

  .confirm-panel h4 {
    margin: 0;
  }

  .confirm-panel ul {
    margin: 0;
    padding-left: 1.2rem;
  }

  .small {
    padding: 0.2rem 0.5rem;
    font-size: 0.85em;
  }

  .danger {
    border-color: #bf616a;
    color: #bf616a;
  }

  .ghost {
    background: none;
  }

  .disabled {
    opacity: 0.7;
  }

  .config-raw {
    width: 100%;
    font-family: ui-monospace, monospace;
  }
</style>
