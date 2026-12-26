import { createContext } from "react";

/** Opens a line of a changed file in the user's editor. Null where the file isn't on this computer. */
export const OpenLine = createContext<((path: string, line: number) => void) | null>(null);
