import { useEffect, useRef } from "react";
import { fileUrl } from "../attachFile";
import type { ReplayState } from "./useReplay";

/** The picture of a replay. Without one the timeline and the steps go on working. */
export function ReplayVideo({ replay, video, problem }: { replay: ReplayState; video: string | null; problem: string | null }) {
  const retried = useRef(false);
  useEffect(() => { retried.current = false; }, [video, replay.hasPicture]);
  const { videoRef, time, hasPicture, setBroken, follow, toggle, setPlaying } = replay;
  useEffect(() => {
    const element = videoRef.current;
    // In full screen the timeline isn't there, so the browser's own controls are.
    const controls = () => element && (element.controls = document.fullscreenElement === element);
    element?.addEventListener("fullscreenchange", controls);
    return () => element?.removeEventListener("fullscreenchange", controls);
  }, [videoRef, hasPicture]);

  if (video === null || !hasPicture) {
    return (
      <div role="status" className="flex shrink-0 flex-wrap items-center gap-x-3 gap-y-1 rounded-lg bg-[var(--warning)]/10 px-3 py-2 text-[12px]">
        <span className="min-w-0 flex-1 basis-56 [overflow-wrap:anywhere]">
          {video === null ? `There is no video of this: ${problem ?? "it could not be made"}. The steps are complete.` : "The video can't be shown here. The steps are complete."}
        </span>
        {video !== null && (
          <button type="button" onClick={() => setBroken(false)} className="nb-tool-btn">
            Try again
          </button>
        )}
      </div>
    );
  }
  return (
    <video
      ref={videoRef}
      src={fileUrl(video)}
      playsInline
      preload="auto"
      aria-label="Video of the recording"
      onClick={(e) => !e.currentTarget.controls && toggle()}
      onLoadedMetadata={(e) => {
        // One that is tried again starts where the timeline is.
        if (time > 0) e.currentTarget.currentTime = time;
      }}
      onPlay={() => setPlaying(true)}
      onPause={() => {
        setPlaying(false);
        follow();
      }}
      onSeeking={follow}
      onError={(event) => {
        setPlaying(false);
        const player = event.currentTarget;
        // Older recordings can trip the platform decoder when seeking. Give a fresh
        // decoder one attempt at the selected step, without replaying the page.
        if (player.error?.code === MediaError.MEDIA_ERR_DECODE && !retried.current) {
          retried.current = true;
          player.load();
          return;
        }
        setBroken(true);
      }}
      className="max-h-[50%] touch:max-h-[40%] w-full shrink-0 cursor-pointer rounded-lg bg-black object-contain"
    />
  );
}
