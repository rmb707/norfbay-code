import { useEffect, useState } from "react";
import { showTheme } from "../appearance/look";
import { useKeyboardInset } from "../hooks/useKeyboardInset";
import type { ThemeId } from "../types";
import { normalizeTheme, readSetting, saveSetting, PANE, EMBEDDED, isNativeTauriDesktop } from "./shell";

/** Theme and zoom of this window. */
export function useThemeAndZoom() {
  const [theme, setTheme] = useState<ThemeId>(() => normalizeTheme(readSetting("nb-code-theme")));
  const [zoom, setZoom] = useState<number>(() => {
    if (typeof window !== "undefined" && typeof window.__nbNativeZoom === "number") {
      return window.__nbNativeZoom;
    }
    const saved = Number.parseFloat(readSetting("nb-code-zoom") || "1");
    return Number.isFinite(saved) ? Math.min(3.0, Math.max(0.5, saved)) : 1.0;
  });

  useEffect(() => {
    if (!PANE) saveSetting("nb-code-theme", theme);
    return showTheme(theme);
  }, [theme]);

  useKeyboardInset();

  // A pane follows the theme and zoom of the app it belongs to.
  useEffect(() => {
    if (!PANE) return;
    const onStorage = (e: StorageEvent) => {
      if (e.key === "nb-code-theme") setTheme(normalizeTheme(e.newValue));
      if (e.key === "nb-code-zoom" && !EMBEDDED) setZoom(Number.parseFloat(e.newValue ?? "") || 1);
    };
    // Browsers differ on whether a zoomed page also scales the frames inside it. Compare the
    // frame's width as each side measures it and make up the difference.
    const matchFrame = () => {
      const outer = window.frameElement?.clientWidth;
      if (outer) setZoom(Math.round((window.innerWidth / outer) * 100) / 100);
    };
    window.addEventListener("storage", onStorage);
    if (EMBEDDED) {
      matchFrame();
      window.addEventListener("resize", matchFrame);
    }
    return () => {
      window.removeEventListener("storage", onStorage);
      window.removeEventListener("resize", matchFrame);
    };
  }, []);

  useEffect(() => {
    if (!PANE) saveSetting("nb-code-zoom", zoom.toFixed(2));
    if (isNativeTauriDesktop()) {
      // Native WKWebView zoom handles scaling cleanly with 100% viewport fill; never double-zoom via CSS!
      document.documentElement.style.zoom = "";
      document.documentElement.style.removeProperty("--nb-zoom");
    } else {
      // Standard CSS Zoom Level 1 scales viewport & 100% flex boxes cleanly (50%–300%) with zero shrinkage!
      document.documentElement.style.zoom = String(zoom);
      document.documentElement.style.setProperty("--nb-zoom", String(zoom));
    }
  }, [zoom]);

  return { theme, setTheme, setZoom, zoom };
}
