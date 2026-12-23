// Before the styles: the theme chosen in Settings (features/settings_more), so the page does not
// show the system's first. A plain script, so it runs before the page is drawn.
try {
  const theme = localStorage.getItem("settings_more.theme");
  if (theme === "dark" || theme === "light") document.documentElement.dataset.theme = theme;
} catch {
  // No storage: the system's theme.
}
