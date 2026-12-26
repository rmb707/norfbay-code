import type { ComponentProps } from "react";

/** A page in a frame of its own, larger or smaller. It gets as much room as it then has, so its lines break again. */
export function ScaledFrame({ scale, className = "", ...frame }: { scale: number } & ComponentProps<"iframe">) {
  return (
    <div className="h-full min-h-0 w-full overflow-hidden">
      <iframe
        {...frame}
        style={{ width: `${100 / scale}%`, height: `${100 / scale}%`, transform: `scale(${scale})`, transformOrigin: "0 0" }}
        className={`block border-0 ${className}`}
      />
    </div>
  );
}
