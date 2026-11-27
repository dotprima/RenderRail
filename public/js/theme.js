(function () {
  var STORAGE_KEY = "renderrail-theme";

  function readStored() {
    try {
      var val = window.localStorage.getItem(STORAGE_KEY);
      if (val === "light" || val === "dark") return val;
    } catch (_) {}
    return "dark";
  }

  function apply(theme) {
    var normalized = theme === "light" ? "light" : "dark";
    document.documentElement.setAttribute("data-theme", normalized);
    var meta = document.querySelector('meta[name="theme-color"]');
    if (meta) {
      meta.setAttribute("content", normalized === "light" ? "#f4f6f8" : "#0b0d10");
    }
    try {
      window.localStorage.setItem(STORAGE_KEY, normalized);
    } catch (_) {}
    window.dispatchEvent(
      new CustomEvent("renderrail-theme-change", { detail: { theme: normalized } })
    );
    return normalized;
  }

  var initial = readStored();
  document.documentElement.setAttribute("data-theme", initial);

  window.RenderRailTheme = {
    get: function () {
      return document.documentElement.getAttribute("data-theme") || readStored();
    },
    set: apply,
    toggle: function () {
      return apply(this.get() === "dark" ? "light" : "dark");
    },
  };
})();
