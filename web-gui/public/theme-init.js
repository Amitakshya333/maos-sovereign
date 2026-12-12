(function () {
  try {
    var saved = localStorage.getItem('maos-theme') || sessionStorage.getItem('maos-theme');
    if (saved === 'light' || saved === 'dark' || saved === 'high-contrast') {
      document.documentElement.setAttribute('data-theme', saved);
    }
  } catch (e) {}
})();
