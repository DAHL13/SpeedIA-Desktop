(function () {
  try {
    var saved = localStorage.getItem("speedia-theme");
    if (saved === "light" || saved === "dark") {
      document.documentElement.dataset.theme = saved;
    }
  } catch (_) {
    // Ignore storage errors in restricted WebViews.
  }
})();
