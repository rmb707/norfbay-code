import { useState } from "react";
import { copyText as copyToClipboard } from "../components/CopyButton";
import type { Toast } from "../components/Notices";

/** The short message at the edge of the window, and what screen readers are told. */
export function useNotify() {
  const [toast, setToast] = useState<Toast | null>(null);

  /** Read out by screen readers. Cleared first, so the same words are read again. */
  const [announcement, setAnnouncement] = useState("");
  const readOut = (text: string) => {
    setAnnouncement("");
    window.setTimeout(() => setAnnouncement(text), 50);
  };

  const notify = (
    msg: string,
    opts?: {
      tone?: Toast["tone"];
      actionLabel?: string;
      onAction?: () => void;
      durationMs?: number;
    },
  ) => {
    const id = Date.now() + Math.random();
    readOut(msg);
    setToast({
      id,
      message: msg,
      tone: opts?.tone ?? "default",
      actionLabel: opts?.actionLabel,
      onAction: opts?.onAction,
    });
    window.setTimeout(
      () => setToast((cur) => (cur?.id === id ? null : cur)),
      // Longer messages stay up long enough to be read.
      opts?.durationMs ?? Math.min(10_000, Math.max(opts?.actionLabel ? 6500 : 3400, msg.length * 70)),
    );
  };

  const copyText = async (text: string, done: string) => {
    if (await copyToClipboard(text)) notify(done);
    else notify("Your browser did not allow copying here", { tone: "warning" });
  };

  return { setToast, toast, announcement, readOut, notify, copyText };
}
