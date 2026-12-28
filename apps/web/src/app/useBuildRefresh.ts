import { useEffect } from "react";
import { installBuildAutoRefresh } from "../buildAutoRefresh";
import { EMBEDDED } from "./shell";
import type { useNotify } from "./useNotify";

/** A window that runs an older version loads the new one. */
export function useBuildRefresh({ notify }: Pick<ReturnType<typeof useNotify>, "notify">) {
  useEffect(() => {
    if (EMBEDDED) return;
    return installBuildAutoRefresh(() => notify("NB Code was updated. Loading the new version…", { tone: "accent" }));
  }, []);
}
