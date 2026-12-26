import { useEffect, useState } from "react";
import { api, jsonFetch } from "../api";
import type { SandboxMode } from "../types";
import { Toggle } from "./Toggle";

/** The sandbox for a project that is being made. Nothing is offered where this computer has none. */
export function useSandboxOffer() {
  const [mode, setMode] = useState<SandboxMode>();
  const [on, setOn] = useState(false);
  useEffect(() => {
    Promise.all([api.sandboxStatus(), jsonFetch<{ harness: { default_sandbox_mode?: SandboxMode } }>("/api/settings")])
      .then(([status, { harness }]) => {
        if (!status.available) return;
        const usual = harness.default_sandbox_mode ?? "off";
        setMode(usual === "workspace_write_offline" && status.supports_network_offline ? usual : "workspace_write");
        setOn(usual !== "off");
      })
      .catch(() => {});
  }, []);
  return { offered: mode !== undefined, on, setOn, chosen: mode && (on ? mode : "off") };
}

export function SandboxOffer({ offer }: { offer: ReturnType<typeof useSandboxOffer> }) {
  if (!offer.offered) return null;
  return (
    <Toggle
      checked={offer.on}
      onChange={offer.setOn}
      label="Keep agents in a sandbox"
      hint="They write only in this project. They can't read your keys, only the sign-in of the agent itself. If that is only in the Mac's keychain, they can read and change the rest there. Git pushes and gh don't work in it. Change it later under the message box"
    />
  );
}
