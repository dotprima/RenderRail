(function () {
  const THEME = {
    background: "#141519",
    foreground: "#e6eaf2",
    cursor: "#e6eaf2",
    cursorAccent: "#141519",
    selectionBackground: "rgba(59, 130, 246, 0.35)",
    black: "#1c1e26",
    red: "#ff6b6b",
    green: "#6be5a3",
    yellow: "#ffd080",
    blue: "#6ea8fe",
    magenta: "#d29bfe",
    cyan: "#5ce1e6",
    white: "#e6eaf2",
    brightBlack: "#636b7a",
    brightRed: "#ff8787",
    brightGreen: "#8cf0b8",
    brightYellow: "#ffe0a3",
    brightBlue: "#93c5fd",
    brightMagenta: "#e2b8ff",
    brightCyan: "#84ecef",
    brightWhite: "#ffffff",
  };

  const SMALL_WRITE_BYTES = 512;
  const MAX_BYTES_PER_FRAME = 65536;
  const RESIZE_DEBOUNCE_MS = 120;
  const ORIENTATION_DEBOUNCE_MS = 350;

  function decodeBase64(b64) {
    const bin = atob(b64);
    const len = bin.length;
    const out = new Uint8Array(len);
    for (let i = 0; i < len; i++) {
      out[i] = bin.charCodeAt(i);
    }
    return out;
  }

  // Filter respons kontrol otomatis xterm (DA1/DA2/CPR/OSC) selama replay riwayat
  // agar tidak terkirim balik ke proses `agy` yang sedang berjalan.
  function isTerminalReport(data) {
    if (!data || data.charCodeAt(0) !== 0x1b) return false;
    return (
      /^\x1b\[\??[0-9;]*[cRn]$/.test(data) ||
      /^\x1b\[>[0-9;]*c$/.test(data) ||
      /^\x1b\]1[01];/.test(data)
    );
  }

  function mount(containerEl, onInput, onResize, isReplaying) {
    if (!containerEl || typeof window.Terminal === "undefined") {
      throw new Error("xterm.js belum termuat");
    }

    const isMobile = window.innerWidth < 768;
    const term = new window.Terminal({
      cursorBlink: true,
      fontSize: isMobile ? 12 : 13,
      fontFamily:
        'ui-monospace, "Cascadia Code", "JetBrains Mono", "SF Mono", Menlo, Consolas, monospace',
      lineHeight: 1.2,
      scrollback: 10000,
      convertEol: false,
      allowProposedApi: true,
      scrollOnUserInput: true,
      rescaleOverlappingGlyphs: true,
      theme: THEME,
    });

    const FitCtor = window.FitAddon && window.FitAddon.FitAddon;
    const fitAddon = FitCtor ? new FitCtor() : null;
    if (fitAddon) {
      term.loadAddon(fitAddon);
    }

    term.open(containerEl);

    let disposed = false;
    let lastCols = 0;
    let lastRows = 0;
    let resizeTimer = null;

    // rAF write batcher agar burst TUI & replay besar tidak membuat browser hang.
    let queue = [];
    let queuedBytes = 0;
    let rafId = null;

    function drainFrame() {
      rafId = null;
      if (disposed || queue.length === 0) return;

      let takeBytes = 0;
      let takeCount = 0;
      while (takeCount < queue.length) {
        const nextLen = queue[takeCount].length;
        if (takeCount > 0 && takeBytes + nextLen > MAX_BYTES_PER_FRAME) {
          break;
        }
        takeBytes += nextLen;
        takeCount++;
      }

      const slice = queue.splice(0, takeCount);
      queuedBytes -= takeBytes;

      if (slice.length === 1) {
        term.write(slice[0]);
      } else {
        const merged = new Uint8Array(takeBytes);
        let offset = 0;
        for (let i = 0; i < slice.length; i++) {
          merged.set(slice[i], offset);
          offset += slice[i].length;
        }
        term.write(merged);
      }

      if (queue.length > 0 && !disposed) {
        rafId = requestAnimationFrame(drainFrame);
      }
    }

    function writeBase64(b64) {
      if (disposed || !b64) return;
      const bytes = decodeBase64(b64);
      if (bytes.length === 0) return;

      if (bytes.length <= SMALL_WRITE_BYTES && queuedBytes === 0 && rafId === null) {
        term.write(bytes);
        return;
      }

      queue.push(bytes);
      queuedBytes += bytes.length;
      if (rafId === null) {
        rafId = requestAnimationFrame(drainFrame);
      }
    }

    function flush() {
      if (disposed) return;
      if (rafId !== null) {
        cancelAnimationFrame(rafId);
        rafId = null;
      }
      if (queue.length > 0) {
        drainFrame();
      }
    }

    function fitAndReport(force) {
      if (disposed || !fitAddon) return;
      if (!containerEl.offsetWidth || !containerEl.offsetHeight) return;
      try {
        fitAddon.fit();
      } catch (_) {
        return;
      }
      const cols = term.cols;
      const rows = term.rows;
      if (cols < 20 || rows < 5) return;
      if (!force && cols === lastCols && rows === lastRows) return;
      lastCols = cols;
      lastRows = rows;
      if (typeof onResize === "function") {
        onResize(cols, rows);
      }
    }

    function scheduleResize(delayMs, force) {
      if (disposed) return;
      if (resizeTimer !== null) clearTimeout(resizeTimer);
      resizeTimer = setTimeout(function () {
        resizeTimer = null;
        fitAndReport(!!force);
      }, delayMs);
    }

    const dataDisposable = term.onData(function (data) {
      if (disposed) return;
      if (typeof isReplaying === "function" && isReplaying() && isTerminalReport(data)) {
        return;
      }
      if (typeof onInput === "function") {
        onInput(data);
      }
    });

    const resizeObserver = new ResizeObserver(function () {
      scheduleResize(RESIZE_DEBOUNCE_MS, false);
    });
    resizeObserver.observe(containerEl);

    const onOrientation = function () {
      scheduleResize(ORIENTATION_DEBOUNCE_MS, true);
    };
    window.addEventListener("orientationchange", onOrientation);

    const onVisualViewportResize = function () {
      scheduleResize(RESIZE_DEBOUNCE_MS, false);
    };
    if (window.visualViewport) {
      window.visualViewport.addEventListener("resize", onVisualViewportResize);
    }

    // Fit awal setelah layout stabil.
    scheduleResize(50, true);

    return {
      writeBase64: writeBase64,
      flush: flush,
      reset: function () {
        if (disposed) return;
        queue = [];
        queuedBytes = 0;
        if (rafId !== null) {
          cancelAnimationFrame(rafId);
          rafId = null;
        }
        term.reset();
      },
      fitAndReport: function (force) {
        fitAndReport(!!force);
      },
      focus: function () {
        if (!disposed) term.focus();
      },
      dispose: function () {
        disposed = true;
        if (resizeTimer !== null) clearTimeout(resizeTimer);
        if (rafId !== null) cancelAnimationFrame(rafId);
        resizeObserver.disconnect();
        window.removeEventListener("orientationchange", onOrientation);
        if (window.visualViewport) {
          window.visualViewport.removeEventListener("resize", onVisualViewportResize);
        }
        dataDisposable.dispose();
        if (fitAddon) fitAddon.dispose();
        term.dispose();
      },
    };
  }

  window.RenderRailTerm = { mount: mount };
})();
