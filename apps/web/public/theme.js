// Sets the theme before anything is drawn, so that a light one doesn't start dark. App.tsx takes over from here.
// It is a file of its own because the page's policy allows no scripts inside the page.
try {
  const root = document.documentElement;
  const saved = localStorage.getItem("nb-code-theme");
  const drawn = JSON.parse(localStorage.getItem("nb-code-look-drawn") ?? "{}");
  let theme = saved;
  if (theme === "system") theme = matchMedia("(prefers-color-scheme: dark)").matches ? "obsidian" : "light";
  if (theme?.startsWith("own:")) theme = drawn.theme === saved ? drawn.base : null;
  if (theme) root.dataset.theme = theme;
  const colours = drawn.theme === saved && drawn.base === theme ? drawn.colours : {};
  for (const [name, value] of Object.entries({ ...colours, ...drawn.rest })) root.style.setProperty(name, value);
} catch {
  // Without storage there is no saved theme.
}
