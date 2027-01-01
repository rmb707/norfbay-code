import { createContext, useContext, useSyncExternalStore, type ReactNode } from "react";

// A narrow pane on a desktop still has a pointer and the desktop controls.
const media = window.matchMedia("(hover: none) and (max-width: 639px)");
const subscribe = (notify: () => void) => {
  media.addEventListener("change", notify);
  return () => media.removeEventListener("change", notify);
};
const matches = () => media.matches;
const Phone = createContext(false);

/** Listen once, including for rotations. Message rows can be very numerous. */
export function PhoneLayout({ children }: { children: ReactNode }) {
  const phone = useSyncExternalStore(subscribe, matches);
  return <Phone.Provider value={phone}>{children}</Phone.Provider>;
}

export const usePhone = () => useContext(Phone);
