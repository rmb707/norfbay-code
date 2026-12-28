import { useEffect, useRef } from "react";
import { openInMainWindow } from "../deepLinks";
import { LINK, PANE } from "./shell";
import type { useSidePanel } from "./useSidePanel";

/** Shell code blocks run in the terminal of the side panel. */
export function useTerminalCommands({ openPanel }: Pick<ReturnType<typeof useSidePanel>, "openPanel">) {
  // Auto-open integrated terminal inside Workbench Side Panel whenever user clicks "Run" on a shell code block
  const terminalCommands = useRef<string[]>([]);
  useEffect(() => {
    const onRun = (e: Event) => {
      if (PANE && LINK.threadId) openInMainWindow({ threadId: LINK.threadId, panel: "terminal" });
      else {
        // The terminal may still have to load: it takes its commands from here once it can run them.
        terminalCommands.current.push((e as CustomEvent<{ command: string }>).detail.command);
        openPanel("terminal");
      }
    };
    window.addEventListener("nb-terminal-run", onRun);
    return () => window.removeEventListener("nb-terminal-run", onRun);
  }, []);

  return { terminalCommands };
}
