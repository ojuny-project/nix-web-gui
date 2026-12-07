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
    connect();
    return () => observer?.disconnect();
  });

  onDestroy(() => {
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

  function onTerminalKeydown(event: KeyboardEvent) {
    if (!host || event.target !== host) return;
    const key = event.key;
    if (event.metaKey) return;
    if (event.ctrlKey) {
      if (key.length !== 1) return;
      const code = key.toUpperCase().charCodeAt(0);
      if (code < 64 || code > 95) return;
      event.preventDefault();
      sendInput(String.fromCharCode(code - 64));
      return;
    }
    let data: string;
    switch (key) {
      case "Enter":
        data = "\r";
        break;
      case "Backspace":
        data = "\x7f";
        break;
      case "Tab":
        data = "\t";
        break;
      case "Escape":
        data = "\x1b";
        break;
      case "ArrowUp":
        data = "\x1b[A";
        break;
      case "ArrowDown":
        data = "\x1b[B";
        break;
      case "ArrowRight":
        data = "\x1b[C";
        break;
      case "ArrowLeft":
        data = "\x1b[D";
        break;
      case "Home":
        data = "\x1b[H";
        break;
      case "End":
        data = "\x1b[F";
        break;
      case "Delete":
        data = "\x1b[3~";
        break;
      default:
        if (key.length === 1 && !event.altKey) data = key;
        else return;
    }
    event.preventDefault();
    sendInput(data);
  }

  function onTerminalPaste(event: ClipboardEvent) {
    if (!host || event.target !== host) return;
    const text = event.clipboardData?.getData("text");
    if (text) sendInput(text);
    event.preventDefault();
  }

  function connect() {
    if (!terminal) return;
    socket?.close();
    terminal.reset();
    host?.focus();
    status = "Connecting...";
    const protocol = window.location.protocol === "https:" ? "wss:" : "ws:";
    const connection = new WebSocket(
      `${protocol}//${window.location.host}/api/terminal`,
    );
    socket = connection;
    connection.binaryType = "arraybuffer";
    connection.onopen = () => {
      if (socket !== connection) return;
      status = "Connected";
      const command = pendingInitialCommand.trim();
      pendingInitialCommand = "";
      connection.send(
        JSON.stringify({
          type: "shell",
          root: root || null,
          initialCommand: command || null,
        }),
      );
      fit?.fit();
      host?.focus();
    };
    connection.onmessage = (event) => {
      if (socket !== connection) return;
      if (typeof event.data === "string") {
        try {
          const message = JSON.parse(event.data);
          if (message.type === "error") {
            terminal?.write(`\r\n\x1b[31m${message.message}\x1b[0m\r\n`);
            status = message.message;
          }
        } catch {
          terminal?.write(event.data);
        }
        return;
      }
      terminal?.write(new Uint8Array(event.data));
    };
    connection.onerror = () => {
      if (socket !== connection) return;
      status = "Terminal connection failed";
    };
    connection.onclose = () => {
      if (socket !== connection) return;
      status = "Disconnected";
      terminal?.write("\r\n\x1b[90m[disconnected]\x1b[0m\r\n");
    };
  }

  function clear() {
    terminal?.reset();
    host?.focus();
  }
</script>

<div class="terminal-page">
  <div class="terminal-toolbar">
    <button onclick={connect}>Reconnect</button>
    <button class="ghost" onclick={clear}>Clear</button>
    <span class="muted small">{status}</span>
  </div>
  <p class="muted small">
    This is an interactive login shell for your device account in {root ||
      "the home directory"}. Use <code>sudo</code> when a command needs root.
  </p>
  <div
    class="terminal-host"
    role="textbox"
    aria-multiline="true"
    aria-label="Interactive terminal"
    tabindex="0"
    bind:this={host}
    onclick={() => host?.focus()}
    onkeydown={onTerminalKeydown}
    onpaste={onTerminalPaste}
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
