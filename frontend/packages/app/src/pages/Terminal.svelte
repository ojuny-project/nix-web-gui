<script lang="ts">
  import { onDestroy, onMount } from "svelte";
  import { Terminal } from "@xterm/xterm";
  import { FitAddon } from "@xterm/addon-fit";
  import "@xterm/xterm/css/xterm.css";

  export let root: string;
  export let initialCommand = "";

  let host: HTMLDivElement | null = null;
  let status = "Connecting...";
  let terminal: Terminal | null = null;
  let fit: FitAddon | null = null;
  let socket: WebSocket | null = null;
  let observer: ResizeObserver | null = null;
  let pendingInitialCommand = initialCommand;
  let previousInitialCommand = initialCommand;
  let reconnectTimer: ReturnType<typeof setTimeout> | null = null;
  let reconnectDelay = 1000;
  let disposed = false;
  let sessionKey = storedSessionKey() ?? freshSessionKey();
  let receivedOffset = 0;
  let resetRequested = false;
  let sessionEnded = false;

  function storedSessionKey(): string | null {
    try {
      return window.sessionStorage.getItem("nwg.terminal.session");
    } catch {
      return null;
    }
  }

  function freshSessionKey(): string {
    const values = new Uint8Array(16);
    crypto.getRandomValues(values);
    const key = Array.from(values, (value) =>
      value.toString(16).padStart(2, "0"),
    ).join("");
    try {
      window.sessionStorage.setItem("nwg.terminal.session", key);
    } catch {
      // Private mode without storage still works, with a per-load key.
    }
    return key;
  }

  $: if (initialCommand !== previousInitialCommand) {
    previousInitialCommand = initialCommand;
    if (initialCommand.trim()) {
      if (socket?.readyState === WebSocket.OPEN) {
        socket.send(
          JSON.stringify({ type: "input", data: `${initialCommand.trim()}\n` }),
        );
        pendingInitialCommand = "";
      } else {
        pendingInitialCommand = initialCommand;
      }
    }
  }

  onMount(() => {
    terminal = new Terminal({
      convertEol: false,
      cursorBlink: true,
      fontSize: 13,
      fontFamily: '"JetBrains Mono", "Cascadia Code", monospace',
      scrollback: 5000,
      theme: {
        background: "#1e1e2e",
        foreground: "#cdd6f4",
        cursor: "#f5e0dc",
        selectionBackground: "#585b70",
        black: "#45475a",
        red: "#f38ba8",
        green: "#a6e3a1",
        yellow: "#f9e2af",
        blue: "#89b4fa",
        magenta: "#cba6f7",
        cyan: "#94e2d5",
        white: "#bac2de",
        brightBlack: "#585b70",
        brightRed: "#f38ba8",
        brightGreen: "#a6e3a1",
        brightYellow: "#f9e2af",
        brightBlue: "#89b4fa",
        brightMagenta: "#cba6f7",
        brightCyan: "#94e2d5",
        brightWhite: "#a6adc8",
      },
    });
    fit = new FitAddon();
    terminal.loadAddon(fit);
    if (host) {
      terminal.open(host);
      fit.fit();
    }
    (window as unknown as { __nwgTerminal?: Terminal }).__nwgTerminal = terminal;
    terminal.onData((data) => {
      sendInput(data);
    });
    terminal.onResize(({ cols, rows }) => {
      if (socket?.readyState === WebSocket.OPEN) {
        socket.send(JSON.stringify({ type: "resize", cols, rows }));
      }
    });
    observer = new ResizeObserver(() => {
      fit?.fit();
    });
    if (host) observer.observe(host);
    document.fonts?.ready.then(() => {
      if (!disposed) fit?.fit();
    });
    connect();
    return () => observer?.disconnect();
  });

  onDestroy(() => {
    disposed = true;
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    socket?.close();
    socket = null;
    terminal?.dispose();
    terminal = null;
    observer?.disconnect();
  });

  function sendInput(data: string) {
    if (socket?.readyState === WebSocket.OPEN) {
      socket.send(JSON.stringify({ type: "input", data }));
    }
  }

  function selectTerminal() {
    terminal?.focus();
  }

  function connect() {
    if (!terminal || disposed) return;
    socket?.close();
    socket = null;
    terminal.focus();
    status = "Connecting...";
    const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
    const connection = new WebSocket(
      `${protocol}//${window.location.host}/api/terminal`,
    );
    socket = connection;
    connection.binaryType = "arraybuffer";
    connection.onopen = () => {
      if (socket !== connection) return;
      reconnectDelay = 1000;
      const command = pendingInitialCommand.trim();
      pendingInitialCommand = "";
      const cols = terminal?.cols ?? 80;
      const rows = terminal?.rows ?? 24;
      connection.send(
        JSON.stringify({
          type: "shell",
          root: root || null,
          initialCommand: command || null,
          session: sessionKey,
          cols,
          rows,
          offset: receivedOffset,
          reset: resetRequested,
        }),
      );
      fit?.fit();
      connection.send(
        JSON.stringify({
          type: "resize",
          cols: terminal?.cols ?? cols,
          rows: terminal?.rows ?? rows,
        }),
      );
      terminal?.focus();
    };
    connection.onmessage = (event) => {
      if (socket !== connection) return;
      if (typeof event.data === "string") {
        try {
          const message = JSON.parse(event.data);
          if (message.type === "attached") {
            if (typeof message.offset === "number") receivedOffset = message.offset;
            if (message.exited) {
              endSession(false);
            } else {
              sessionEnded = false;
              resetRequested = false;
              status = "Connected";
            }
            return;
          }
          if (message.type === "exited") {
            endSession(true);
            return;
          }
          if (message.type === "error") {
            terminal?.write(`\r\n\x1b[31m${message.message}\x1b[0m\r\n`);
            status = message.message;
          }
        } catch {
          terminal?.write(event.data);
        }
        return;
      }
      const bytes = new Uint8Array(event.data);
      terminal?.write(bytes);
      receivedOffset += bytes.byteLength;
    };
    connection.onerror = () => {
      if (socket !== connection) return;
      status = "Terminal connection failed; reconnecting";
      scheduleReconnect();
    };
    connection.onclose = () => {
      if (socket !== connection || disposed) return;
      if (sessionEnded) {
        status = "Session ended";
        return;
      }
      status = "Disconnected; reconnecting";
      terminal?.write("\r\n\x1b[90m[disconnected, reconnecting]\x1b[0m\r\n");
      scheduleReconnect();
    };
  }

  function endSession(announce: boolean) {
    if (!sessionEnded) {
      sessionEnded = true;
      status = "Session ended";
      if (reconnectTimer) {
        clearTimeout(reconnectTimer);
        reconnectTimer = null;
      }
    }
    if (announce) {
      terminal?.write(
        "\r\n\x1b[90m[terminal session ended; press Reconnect]\x1b[0m\r\n",
      );
    }
  }

  function scheduleReconnect() {
    if (disposed || reconnectTimer) return;
    const delay = reconnectDelay;
    reconnectTimer = setTimeout(() => {
      reconnectTimer = null;
      reconnectDelay = Math.min(reconnectDelay * 2, 10000);
      connect();
    }, delay);
  }

  function reconnectNow() {
    if (reconnectTimer) {
      clearTimeout(reconnectTimer);
      reconnectTimer = null;
    }
    if (sessionEnded) {
      sessionKey = freshSessionKey();
      receivedOffset = 0;
      resetRequested = true;
      sessionEnded = false;
      pendingInitialCommand = initialCommand;
    }
    reconnectDelay = 1000;
    connect();
  }

  function clear() {
    terminal?.clear();
    terminal?.focus();
  }
</script>

<div class="terminal-page">
  <div class="terminal-toolbar">
    <button onclick={reconnectNow}>Reconnect</button>
    <button class="ghost" onclick={clear}>Clear</button>
    <span class="muted small">{status}</span>
  </div>
  <p class="muted small">
    This is an interactive login shell for your device account in {root ||
      "the home directory"}. Use <code>sudo</code> when a command needs root.
  </p>
  <div
    class="terminal-host"
    bind:this={host}
    role="textbox"
    aria-multiline="true"
    aria-label="Interactive terminal"
    tabindex="0"
    onclick={selectTerminal}
    onkeydown={(event) => {
      if (event.target !== host) return;
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        selectTerminal();
      }
    }}
  ></div>
</div>

<style>
  .terminal-page {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
    height: 100%;
    min-height: 0;
  }

  .terminal-toolbar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
  }

  .terminal-host {
    flex: 1;
    min-height: 12rem;
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 0.4rem;
    background: #1e1e2e;
    overflow: hidden;
  }

  .terminal-host :global(.xterm) {
    height: 100%;
  }
</style>
