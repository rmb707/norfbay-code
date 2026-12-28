import { useEffect, useRef, useState, type RefObject } from "react";
import { scrollerOf, watch } from "../changes/Nearby";

const MAX_HEIGHT = 420;

/**
 * A video in a conversation, loaded only while it is near what can be seen. The browser keeps in memory what it has read
 * of every video on the page, and a long conversation can have dozens.
 */
export function InlineVideo({ src, name, videoRef, onError }: { src: string; name: string; videoRef?: RefObject<HTMLVideoElement | null>; onError: () => void }) {
  const internalRef = useRef<HTMLVideoElement>(null);
  const video = videoRef ?? internalRef;
  /** Its shape, so its place stays the same while it isn't loaded. */
  const [shape, setShape] = useState(0);

  useEffect(() => {
    const el = video.current!;
    let left = 0;
    let isNear = false;
    const load = () => {
      if (el.hasAttribute("src")) return;
      el.src = src;
      if (left) el.addEventListener("loadedmetadata", () => (el.currentTime = left), { once: true });
    };
    const drop = () => {
      if (!el.hasAttribute("src")) return;
      left = el.currentTime;
      el.removeAttribute("src");
      el.load();
    };
    const settle = () => {
      if (isNear) load();
      else if (el.paused && document.pictureInPictureElement !== el) drop();
    };
    const stop = watch(el, scrollerOf(el), (near) => {
      isNear = near;
      settle();
    });
    el.addEventListener("pause", settle);
    return () => {
      stop();
      el.removeEventListener("pause", settle);
      drop();
    };
  }, [src]);

  return (
    <video
      ref={video}
      aria-label={name}
      controls
      playsInline
      preload="metadata"
      onLoadedMetadata={(e) => setShape(e.currentTarget.videoWidth / (e.currentTarget.videoHeight || 1))}
      onError={(e) => e.currentTarget.hasAttribute("src") && onError()}
      style={shape ? { aspectRatio: shape, width: MAX_HEIGHT * shape } : undefined}
      className="max-h-[420px] max-w-full"
    />
  );
}
