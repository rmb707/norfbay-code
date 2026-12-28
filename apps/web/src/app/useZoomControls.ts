import { useEffect } from "react";
import { isNativeTauriDesktop } from "./shell";
import type { useNotify } from "./useNotify";
import type { useDialogs } from "./useDialogs";
import type { useThemeAndZoom } from "./useThemeAndZoom";

/** Changing the zoom, and what the menu of the desktop app opens. */
export function useZoomControls({
  notify, openSettingsTab, setWhatsNewIncoming, setShowWhatsNew, setZoom, zoom,
}: Pick<ReturnType<typeof useNotify>, "notify"> &
  Pick<ReturnType<typeof useDialogs>, "openSettingsTab" | "setWhatsNewIncoming" | "setShowWhatsNew"> &
  Pick<ReturnType<typeof useThemeAndZoom>, "setZoom" | "zoom">) {
  useEffect(() => {
    const onNativeZoom = (e: Event) => {
      const detail = (e as CustomEvent<number>).detail;
      if (typeof detail === "number" && Number.isFinite(detail)) {
        document.documentElement.style.zoom = "";
        document.documentElement.style.removeProperty("--nb-zoom");
        setZoom(detail);
        notify(`Zoom ${Math.round(detail * 100)}%`);
      }
    };
    const onNativeOpenUpdates = () => openSettingsTab("updates");
    const onNativeOpenWhatsNew = () => {
      setWhatsNewIncoming(false);
      setShowWhatsNew(true);
    };
    window.addEventListener("nb-zoom", onNativeZoom);
    window.addEventListener("nb-open-updates", onNativeOpenUpdates);
    window.addEventListener("nb-open-whats-new", onNativeOpenWhatsNew);
    return () => {
      window.removeEventListener("nb-zoom", onNativeZoom);
      window.removeEventListener("nb-open-updates", onNativeOpenUpdates);
      window.removeEventListener("nb-open-whats-new", onNativeOpenWhatsNew);
    };
  }, []);

  const setZoomLevel = (target: number) => {
    const clamped = Math.min(3.0, Math.max(0.5, Math.round(target * 20) / 20));
    if (isNativeTauriDesktop() && window.__TAURI_INTERNALS__?.invoke) {
      document.documentElement.style.zoom = "";
      document.documentElement.style.removeProperty("--nb-zoom");
      void window.__TAURI_INTERNALS__.invoke("set_native_zoom", { factor: clamped }).catch(() => {
        setZoom(clamped);
        notify(`Zoom ${Math.round(clamped * 100)}%`);
      });
      return;
    }
    setZoom(clamped);
    notify(`Zoom ${Math.round(clamped * 100)}%`);
  };

  const adjustBrowserZoom = (delta: number | null) => {
    const target = delta === null ? 1.0 : zoom + delta;
    setZoomLevel(target);
  };

  return { setZoomLevel, adjustBrowserZoom };
}
