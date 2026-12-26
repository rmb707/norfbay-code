import { useInsertionEffect, useRef, type ComponentProps, type ComponentType } from "react";

type Handler = ((...args: any[]) => any) | undefined;

/** The `on…` props of a component. */
export type HandlerProps<C extends ComponentType<any>> = {
  [K in keyof ComponentProps<C> as K extends `on${string}` ? K : never]: ComponentProps<C>[K];
};

/**
 * Handlers that keep the same identity on every render and always run the newest version,
 * so a memoized child is not redrawn just because its parent was. Undefined stays undefined.
 */
export function useStableHandlers<T extends { [K in keyof T]: Handler }>(handlers: T): T {
  const latest = useRef(handlers);
  useInsertionEffect(() => {
    latest.current = handlers;
  });
  const stable = useRef<{ [K in keyof T]?: Handler }>({});
  const out = {} as { [K in keyof T]: Handler };
  for (const key in handlers) {
    out[key] =
      handlers[key] && (stable.current[key] ??= (...args: unknown[]) => latest.current[key]?.(...args));
  }
  return out as T;
}
