import { useId } from "react";

const THUMB = { x: 8.6, y: 9.4, width: 10, height: 4.3, rx: 2.15, transform: "rotate(-14 11 11.5)" };

/** The mark of a model the owner trained: a fist that throws a flurry of punches when it is pointed at or at work. Each part
 *  that moves is a picture of its own, because a part of a picture can't move without the page being painted again. */
export function OwnModelMark({ punching = false, className = "size-4" }: { punching?: boolean; className?: string }) {
  const cut = useId();
  const hand = (
    <>
      <rect x="4.4" y="7.5" width="3.2" height="9.6" rx="1.1" opacity=".6" />
      <g mask={`url(#${cut})`}>
        <path d="M8.6 6.1a2.8 2.8 0 0 1 2.8-2.8H14v17.2h-2.6a2.8 2.8 0 0 1-2.8-2.8Z" />
        <rect x="12.4" y="3" width="9" height="4" rx="2" />
        <rect x="12.4" y="7.65" width="11" height="4" rx="2" />
        <rect x="12.4" y="12.3" width="10.5" height="4" rx="2" />
        <rect x="12.4" y="16.95" width="8.6" height="3.85" rx="1.9" />
      </g>
      <rect {...THUMB} />
    </>
  );
  return (
    <span aria-hidden data-own-mark data-punching={punching} className={`nb-punch relative block shrink-0 text-[var(--warning)] ${className}`}>
      <svg viewBox="0 0 24 24" fill="currentColor" className="nb-punch-echo">{hand}</svg>
      <svg viewBox="0 0 24 24" fill="currentColor" className="nb-punch-echo">{hand}</svg>
      <svg viewBox="0 0 24 24" className="nb-punch-air">
        <path d="M.9 8.1h1.9M.9 12.3h1.2M.9 16.5h1.9" fill="none" stroke="currentColor" strokeWidth="1.5" strokeLinecap="round" />
      </svg>
      <svg viewBox="0 0 24 24" fill="currentColor" className="nb-punch-hand">
        <mask id={cut} maskUnits="userSpaceOnUse" x="0" y="0" width="24" height="24">
          <rect width="24" height="24" fill="#fff" />
          <rect {...THUMB} fill="#000" stroke="#000" strokeWidth="1.5" />
        </mask>
        {hand}
      </svg>
    </span>
  );
}
