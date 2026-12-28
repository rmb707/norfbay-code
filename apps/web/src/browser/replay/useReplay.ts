import { useCallback, useEffect, useRef, useState } from "react";

export interface ReplayStep {
  /** Seconds from the start. */
  at: number;
  text: string;
}

/** The step that a moment belongs to: the last one that had begun by then. -1 before the first. */
export const stepAt = (steps: ReplayStep[], time: number) => steps.findLastIndex((step) => step.at <= time);

/** A player lands on the picture nearest to the moment it is sent to, which can be a little before a step. */
const NEAR = 0.1;

/** One moment of a recording, for its video, its timeline and its steps. It only shows what was recorded: nothing here reaches the page. */
export function useReplay({ steps, seconds, video }: { steps: ReplayStep[]; seconds: number; video: string | null }) {
  const videoRef = useRef<HTMLVideoElement>(null);
  const length = Math.max(seconds, steps.at(-1)?.at ?? 0);
  const [now, setNow] = useState(() => ({ time: 0, step: stepAt(steps, 0) }));
  const [playing, setPlaying] = useState(false);
  /** The browser couldn't show the video: it is gone, or of a kind that this browser doesn't know. */
  const [broken, setBroken] = useState(false);
  const sentTo = useRef<{ time: number; step: number } | null>(null);

  const go = useCallback(
    (time: number, step?: number) => {
      const to = Math.max(0, Math.min(length, time));
      sentTo.current = { time: to, step: step ?? stepAt(steps, to) };
      setNow(sentTo.current);
      if (videoRef.current) videoRef.current.currentTime = to;
    },
    [steps, length],
  );
  /** Two steps can share a moment, so the one that was asked for is kept. */
  const goToStep = useCallback((nth: number) => steps[nth] && go(steps[nth].at, nth), [steps, go]);

  /** Takes over where the video is. */
  const follow = useCallback(() => {
    const video = videoRef.current;
    if (!video) return;
    const time = video.currentTime;
    const sent = sentTo.current;
    if (sent && Math.abs(Math.min(sent.time, video.duration || Infinity) - time) < NEAR) return;
    sentTo.current = null;
    setNow({ time, step: stepAt(steps, time) });
  }, [steps]);

  useEffect(() => {
    if (!playing) return;
    let frame = requestAnimationFrame(function draw() {
      follow();
      frame = requestAnimationFrame(draw);
    });
    return () => cancelAnimationFrame(frame);
  }, [playing, follow]);

  const toggle = useCallback(() => {
    const video = videoRef.current;
    if (!video) return;
    if (video.paused) video.play().catch(() => {}); // what is wrong with the video comes as its own event
    else video.pause();
  }, []);

  return { steps, length, ...now, hasPicture: video !== null && !broken, setBroken, playing, setPlaying, videoRef, go, goToStep, follow, toggle };
}

export type ReplayState = ReturnType<typeof useReplay>;
