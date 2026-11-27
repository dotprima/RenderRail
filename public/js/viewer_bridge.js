(function () {
  var pdfLibPromise = null;

  function loadPdfJs() {
    if (!pdfLibPromise) {
      pdfLibPromise = import("/vendor/pdfjs/pdf.min.mjs").then(function (lib) {
        if (lib && lib.GlobalWorkerOptions) {
          lib.GlobalWorkerOptions.workerSrc = "/vendor/pdfjs/pdf.worker.min.mjs";
        }
        return lib;
      });
    }
    return pdfLibPromise;
  }

  function currentTheme() {
    return (window.RenderRailTheme && window.RenderRailTheme.get()) || "dark";
  }

  function mountCode(containerEl, content, ext) {
    if (!containerEl || !window.RenderRailCM6) {
      throw new Error("CodeMirror 6 bundle belum termuat");
    }
    containerEl.innerHTML = "";
    var editor = window.RenderRailCM6.createEditor(
      containerEl,
      content || "",
      ext || "",
      currentTheme()
    );
    var onThemeChange = function (ev) {
      var next = (ev && ev.detail && ev.detail.theme) || currentTheme();
      editor.setTheme(next);
    };
    window.addEventListener("renderrail-theme-change", onThemeChange);
    return {
      setContent: function (nextText) {
        editor.setContentPreserveScroll(nextText || "");
      },
      destroy: function () {
        window.removeEventListener("renderrail-theme-change", onThemeChange);
        editor.destroy();
      },
    };
  }

  function renderMarkdown(containerEl, mdText) {
    if (!containerEl || !window.RenderRailSafeHtml) return;
    var prevScroll = containerEl.scrollTop;
    containerEl.innerHTML = window.RenderRailSafeHtml.renderMarkdown(mdText || "");
    containerEl.scrollTop = prevScroll;
  }

  function renderPdf(canvasEl, url, pageNum, scale, onResult) {
    if (!canvasEl) return;
    var cancelled = false;
    loadPdfJs()
      .then(function (pdfjs) {
        if (cancelled) return null;
        var task = pdfjs.getDocument({ url: url, withCredentials: true });
        return task.promise;
      })
      .then(function (pdfDoc) {
        if (!pdfDoc || cancelled) return null;
        var total = pdfDoc.numPages || 1;
        var safePage = Math.max(1, Math.min(pageNum || 1, total));
        return pdfDoc.getPage(safePage).then(function (page) {
          if (cancelled) return;
          var viewport = page.getViewport({ scale: scale || 1.15 });
          var ctx = canvasEl.getContext("2d");
          var dpr = window.devicePixelRatio || 1;
          canvasEl.width = Math.floor(viewport.width * dpr);
          canvasEl.height = Math.floor(viewport.height * dpr);
          canvasEl.style.width = Math.floor(viewport.width) + "px";
          canvasEl.style.height = Math.floor(viewport.height) + "px";
          ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
          return page
            .render({ canvasContext: ctx, viewport: viewport })
            .promise.then(function () {
              if (!cancelled && typeof onResult === "function") {
                onResult(total, "");
              }
            });
        });
      })
      .catch(function (err) {
        if (!cancelled && typeof onResult === "function") {
          onResult(0, (err && err.message) || "Gagal memuat dokumen PDF");
        }
      });

    return {
      cancel: function () {
        cancelled = true;
      },
    };
  }

  function renderDocx(iframeEl, url, onDone) {
    if (!iframeEl) return;
    if (!window.mammoth || !window.RenderRailSafeHtml) {
      if (typeof onDone === "function") onDone("Library mammoth.js belum termuat");
      return;
    }
    fetch(url, { credentials: "same-origin" })
      .then(function (res) {
        if (!res.ok) throw new Error("HTTP " + res.status);
        return res.arrayBuffer();
      })
      .then(function (buf) {
        return window.mammoth.convertToHtml({ arrayBuffer: buf });
      })
      .then(function (result) {
        var safeBody = window.RenderRailSafeHtml.sanitize(result.value || "");
        var isLight = currentTheme() === "light";
        var bg = isLight ? "#ffffff" : "#141820";
        var fg = isLight ? "#0f172a" : "#e6eaf2";
        var border = isLight ? "#cbd5e1" : "#2b3445";
        iframeEl.setAttribute("sandbox", "");
        iframeEl.srcdoc =
          "<!DOCTYPE html><html><head><meta charset='utf-8'><style>" +
          "body{margin:0;padding:18px 20px;background:" + bg + ";color:" + fg +
          ";font-family:-apple-system,BlinkMacSystemFont,'Segoe UI',sans-serif;font-size:14px;line-height:1.6;}" +
          "table{border-collapse:collapse;max-width:100%;}td,th{border:1px solid " + border +
          ";padding:6px 10px;}img{max-width:100%;height:auto;}pre,code{font-family:monospace;}" +
          "</style></head><body>" +
          safeBody +
          "</body></html>";
        if (typeof onDone === "function") onDone("");
      })
      .catch(function (err) {
        if (typeof onDone === "function") {
          onDone((err && err.message) || "Gagal merender dokumen .docx");
        }
      });
  }

  function copyText(text) {
    if (navigator.clipboard && navigator.clipboard.writeText) {
      navigator.clipboard.writeText(text).catch(function () {});
      return;
    }
    var ta = document.createElement("textarea");
    ta.value = text;
    ta.style.position = "fixed";
    ta.style.opacity = "0";
    document.body.appendChild(ta);
    ta.select();
    try {
      document.execCommand("copy");
    } catch (_) {}
    document.body.removeChild(ta);
  }

  function attachVerticalSplitter(handleEl, topEl, containerEl) {
    if (!handleEl || !topEl || !containerEl) return { dispose: function () {} };
    var dragging = false;
    var startY = 0;
    var startHeight = 0;

    function onPointerDown(ev) {
      dragging = true;
      startY = ev.clientY;
      startHeight = topEl.getBoundingClientRect().height;
      handleEl.classList.add("splitter-dragging");
      if (handleEl.setPointerCapture) {
        try {
          handleEl.setPointerCapture(ev.pointerId);
        } catch (_) {}
      }
      ev.preventDefault();
    }

    function onPointerMove(ev) {
      if (!dragging) return;
      var totalH = containerEl.getBoundingClientRect().height;
      var delta = ev.clientY - startY;
      var minTop = 180;
      var maxTop = Math.max(minTop, totalH - 180);
      var nextH = Math.max(minTop, Math.min(maxTop, startHeight + delta));
      topEl.style.flex = "0 0 " + Math.round(nextH) + "px";
      window.dispatchEvent(new Event("resize"));
    }

    function onPointerUp() {
      if (!dragging) return;
      dragging = false;
      handleEl.classList.remove("splitter-dragging");
      window.dispatchEvent(new Event("resize"));
    }

    handleEl.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("pointermove", onPointerMove);
    window.addEventListener("pointerup", onPointerUp);

    return {
      dispose: function () {
        handleEl.removeEventListener("pointerdown", onPointerDown);
        window.removeEventListener("pointermove", onPointerMove);
        window.removeEventListener("pointerup", onPointerUp);
      },
    };
  }

  window.RenderRailViewer = {
    mountCode: mountCode,
    renderMarkdown: renderMarkdown,
    renderPdf: renderPdf,
    renderDocx: renderDocx,
    copyText: copyText,
    attachVerticalSplitter: attachVerticalSplitter,
  };
})();
