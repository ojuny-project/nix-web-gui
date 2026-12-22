<script lang="ts">
  import { onMount, tick } from "svelte";
  import { basicSetup } from "codemirror";
  import { EditorState } from "@codemirror/state";
  import { EditorView } from "@codemirror/view";
  import { HighlightStyle, syntaxHighlighting } from "@codemirror/language";
  import { tags } from "@lezer/highlight";
  import { nix } from "@replit/codemirror-lang-nix";
  import { rpc } from "../api";

  export let file: string;
  export let csrf: string;
  export let onclose: () => void;
  export let onsaved: () => Promise<void>;

  type Diagnostic = {
    line: number;
    column: number;
    message: string;
    severity: number;
  };

  let text = "";
  let original = "";
  let root = "";
  let loading = true;
  let loadFailed = false;
  let busy = false;
  let error = "";
  let editorHost: HTMLDivElement | null = null;
  let view: EditorView | null = null;
  let diagnostics: Diagnostic[] = [];
  let lspSocket: WebSocket | null = null;
  let lspInitialized = false;
  let lspVersion = 1;
  let changeTimer: ReturnType<typeof setTimeout> | null = null;

  $: dirty = text !== original;

  const nixTheme = EditorView.theme(
    {
      "&": {
        backgroundColor: "transparent",
        color: "var(--base05)",
        height: "auto",
      },
      ".cm-content": {
        fontFamily: '"JetBrains Mono", "Cascadia Code", monospace',
        fontSize: "0.82rem",
        padding: "0.9rem 0",
        caretColor: "var(--base05)",
      },
      ".cm-gutters": {
        backgroundColor: "var(--base00)",
        color: "var(--base03)",
        border: "none",
      },
      ".cm-scroller": {
        overflow: "auto",
        fontFamily: "inherit",
        lineHeight: "1.55",
      },
      ".cm-activeLine": {
        backgroundColor: "var(--base01)",
      },
      ".cm-selectionBackground, ::selection": {
        backgroundColor: "var(--base03)",
      },
      "&.cm-focused": { outline: "none" },
    },
    { dark: true },
  );

  const nixHighlight = HighlightStyle.define([
    { tag: tags.comment, color: "var(--base03)" },
    { tag: [tags.string, tags.special(tags.string)], color: "var(--base0b)" },
    { tag: [tags.keyword, tags.operatorKeyword], color: "var(--base0e)" },
    { tag: [tags.number, tags.bool], color: "var(--base09)" },
    { tag: [tags.propertyName, tags.attributeName], color: "var(--base0c)" },
    { tag: tags.variableName, color: "var(--base05)" },
    { tag: tags.typeName, color: "var(--base0a)" },
    { tag: [tags.bracket, tags.punctuation, tags.separator], color: "var(--base04)" },
  ]);

  onMount(() => {
    window.addEventListener("keydown", onKeydown);
    void boot();
    return () => {
      window.removeEventListener("keydown", onKeydown);
      closeLsp();
      view?.destroy();
      view = null;
    };
  });

  function onKeydown(event: KeyboardEvent) {
    const modifier = event.ctrlKey || event.metaKey;
    if (!modifier || event.key.toLowerCase() !== "s") return;
    event.preventDefault();
    event.stopPropagation();
    if (text !== original && !busy && !loading) void save();
  }

  async function boot() {
    await load();
    if (loadFailed) return;
    await tick();
    createEditor();
    connectLsp();
  }

  async function load() {
    loading = true;
    loadFailed = false;
    error = "";
    try {
      const [result, session] = await Promise.all([
        rpc<{ text: string }>("file.read", { path: file }, csrf),
        rpc<{ root: string }>("session.state", {}, csrf).catch(() => ({ root: "" })),
      ]);
      text = result.text;
      original = result.text;
      root = session.root;
    } catch (cause) {
      loadFailed = true;
      error = cause instanceof Error ? cause.message : "Cannot read the file";
    } finally {
      loading = false;
    }
  }

  function createEditor() {
    if (!editorHost) return;
    view?.destroy();
    view = new EditorView({
      state: EditorState.create({
        doc: text,
        extensions: [
          basicSetup,
          nix(),
          nixTheme,
          syntaxHighlighting(nixHighlight),
          EditorView.updateListener.of((update) => {
            if (!update.docChanged) return;
            text = update.state.doc.toString();
            scheduleLspChange();
          }),
        ],
      }),
      parent: editorHost,
    });
    (window as unknown as Record<string, unknown>).__nwgEditor = view;
  }

  async function save() {
    busy = true;
    error = "";
    try {
      await rpc("file.write", { path: file, text }, csrf);
      original = text;
      sendLsp({
        jsonrpc: "2.0",
        method: "textDocument/didSave",
        params: { textDocument: { uri: fileUri(file) } },
      });
      await onsaved();
    } catch (cause) {
      error = cause instanceof Error ? cause.message : "Cannot save the file";
    } finally {
      busy = false;
    }
  }

  async function format() {
    if (!root) {
      error = "The editor session is not open";
      return;
    }
    busy = true;
    error = "";
    try {
      const result = await rpc<{ text: string }>(
        "file.format",
        { root, path: file, text },
        csrf,
      );
      text = result.text;
      original = result.text;
      if (view) {
        view.dispatch({
          changes: { from: 0, to: view.state.doc.length, insert: text },
        });
      }
      await rpc("session.reload", {}, csrf);
      await onsaved();
    } catch (cause) {
      error = cause instanceof Error ? cause.message : "Cannot format the file";
    } finally {
      busy = false;
    }
  }

  function fileUri(path: string): string {
    return `file://${path.split("/").map(encodeURIComponent).join("/")}`;
  }

  function sendLsp(message: unknown) {
    if (lspSocket?.readyState === WebSocket.OPEN) {
      lspSocket.send(JSON.stringify(message));
    }
  }

  function setLspState(state: string) {
    (window as unknown as Record<string, unknown>).__nwgLspState = state;
  }

  function connectLsp() {
    if (!root || typeof WebSocket === "undefined") return;
    const scheme = location.protocol === "https:" ? "wss" : "ws";
    const socket = new WebSocket(`${scheme}://${location.host}/api/lsp`);
    lspSocket = socket;
    setLspState("connecting");
    socket.onopen = () => {
      socket.send(JSON.stringify({ type: "start", root }));
      sendLsp({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: {
          processId: null,
          rootUri: fileUri(root),
          workspaceFolders: [
            { uri: fileUri(root), name: root.split("/").at(-1) ?? "flake" },
          ],
          capabilities: {
            textDocument: {
              synchronization: { dynamicRegistration: false },
              publishDiagnostics: {},
            },
            workspace: { workspaceFolders: true },
          },
        },
      });
    };
    socket.onmessage = (event) => {
      let message: {
        id?: number | string;
        method?: string;
        params?: {
          uri?: string;
          items?: unknown[];
          diagnostics?: Array<{
            message?: string;
            severity?: number;
            range?: { start?: { line?: number; character?: number } };
          }>;
        };
      };
      try {
        message = JSON.parse(String(event.data));
      } catch {
        return;
      }
      if (message.method === "textDocument/publishDiagnostics") {
        if (message.params?.uri === fileUri(file)) {
          diagnostics = (message.params.diagnostics ?? []).map((item) => ({
            line: (item.range?.start?.line ?? 0) + 1,
            column: (item.range?.start?.character ?? 0) + 1,
            message: item.message ?? "",
            severity: item.severity ?? 3,
          }));
          (window as unknown as Record<string, unknown>).__nwgDiagnostics =
            diagnostics;
        }
        return;
      }
      if (message.id != null && message.method) {
        const result =
          message.method === "workspace/configuration"
            ? (message.params?.items ?? []).map(() => null)
            : null;
        socket.send(
          JSON.stringify({ jsonrpc: "2.0", id: message.id, result }),
        );
        return;
      }
      if (message.id === 1 && !lspInitialized) {
        lspInitialized = true;
        setLspState("ready");
        sendLsp({ jsonrpc: "2.0", method: "initialized", params: {} });
        sendLsp({
          jsonrpc: "2.0",
          method: "textDocument/didOpen",
          params: {
            textDocument: {
              uri: fileUri(file),
              languageId: "nix",
              version: lspVersion,
              text,
            },
          },
        });
      }
    };
    socket.onclose = () => {
      lspSocket = null;
      lspInitialized = false;
      setLspState("closed");
    };
    socket.onerror = () => {
      setLspState("error");
      socket.close();
    };
  }

  function scheduleLspChange() {
    if (!lspInitialized) return;
    if (changeTimer) clearTimeout(changeTimer);
    changeTimer = setTimeout(() => {
      changeTimer = null;
      lspVersion += 1;
      sendLsp({
        jsonrpc: "2.0",
        method: "textDocument/didChange",
        params: {
          textDocument: { uri: fileUri(file), version: lspVersion },
          contentChanges: [{ text }],
        },
      });
    }, 250);
  }

  function closeLsp() {
    if (changeTimer) clearTimeout(changeTimer);
    changeTimer = null;
    lspSocket?.close();
    lspSocket = null;
    lspInitialized = false;
  }
</script>

<div class="nix-editor">
  <div class="nix-editor-head">
    <div>
      <strong>{file.split("/").at(-1)}</strong>
      <p class="muted small mono">{file}</p>
    </div>
    <span class="spacer"></span>
    {#if dirty}<span class="chip">unsaved</span>{/if}
    <button class="ghost" onclick={format} disabled={busy || loading || !root}>
      {busy ? "Formatting..." : "Format"}
    </button>
    <button class="ghost" onclick={onclose} disabled={busy}>Close</button>
    <button onclick={save} disabled={busy || loading || !dirty}>
      {busy ? "Saving..." : "Save file"}
    </button>
  </div>
  {#if error}
    <p class="error" role="alert">{error}</p>
  {/if}
  {#if loading}
    <p class="muted">Loading {file.split("/").at(-1)}…</p>
  {:else if !loadFailed}
    <div class="nix-editor-body">
      <div class="nix-editor-host" bind:this={editorHost}></div>
    </div>
    {#if diagnostics.length}
      <ul class="diagnostics" aria-label="Nix diagnostics">
        {#each diagnostics as diagnostic}
          <li class:error={diagnostic.severity === 1} class:warning={diagnostic.severity === 2}>
            <span class="mono">{diagnostic.line}:{diagnostic.column}</span>
            {diagnostic.message}
          </li>
        {/each}
      </ul>
    {/if}
  {/if}
</div>

<style>
  .nix-editor {
    display: grid;
    gap: 0.6rem;
    border: 1px solid var(--border);
    border-radius: 14px;
    background: var(--surface);
    padding: 1rem;
  }

  .nix-editor-head {
    display: flex;
    align-items: center;
    gap: 0.5rem;
  }

  .nix-editor-head p {
    margin: 0.15rem 0 0;
  }

  .spacer {
    flex: 1;
  }

  .nix-editor-body {
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--base00);
    color: var(--base05);
    overflow: hidden;
  }

  .nix-editor-host {
    min-height: 24rem;
  }

  :global(.nix-editor-host .cm-editor) {
    min-height: 24rem;
    max-height: calc(100vh - 18rem);
  }

  :global(.nix-editor-host .cm-scroller) {
    overflow: auto;
  }

  .diagnostics {
    display: grid;
    gap: 0.25rem;
    margin: 0;
    padding: 0.5rem 0.75rem;
    list-style: none;
    border: 1px solid var(--border);
    border-radius: 10px;
    background: var(--surface);
    font-size: 0.82rem;
  }

  .diagnostics li {
    color: var(--base04);
  }

  .diagnostics li.warning {
    color: var(--base09);
  }

  .diagnostics li.error {
    color: var(--base08);
  }
</style>
