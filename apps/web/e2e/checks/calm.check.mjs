// An agent can work for hours. What moves on the page meanwhile must not keep the computer busy: it never has anything
// painted again, and all of it ticks together, 12 times a second.
import { trainOwnModels } from "../helpers.mjs";

export const options = { projects: 2, threads: 3, messages: 4 };

/** Page expression for each endless animation that costs too much, and why. */
const COSTLY = `document.getAnimations().filter((a) => a.playState === "running" && a.effect.getTiming().iterations === Infinity).flatMap((a) => {
  const { target } = a.effect, frames = a.effect.getKeyframes(), { duration } = a.effect.getTiming();
  const changes = frames.flatMap((frame) => Object.keys(frame)).filter((key) => !["offset", "computedOffset", "easing", "composite", "opacity", "transform"].includes(key));
  const smooth = frames.slice(0, -1).some((frame, i) => {
    const steps = Number(/^steps\\((\\d+)/.exec(frame.easing)?.[1] ?? Infinity);
    return steps / (((frames[i + 1].computedOffset - frame.computedOffset) * duration) / 1000) > 12.1;
  });
  const why = [changes.length && "paints " + changes[0], target.ownerSVGElement && "is part of a picture", smooth && "ticks too often", a.startTime !== 0 && "has a beat of its own"].filter(Boolean);
  return why.length ? [a.animationName + " on " + (target.className.baseVal ?? target.className).slice(0, 60) + ": " + why.join(", ")] : [];
})`;
const MOVES = `document.getAnimations().filter((a) => a.playState === "running" && a.effect.getTiming().iterations === Infinity).length`;

export default async function ({ sandbox, chrome, check }) {
  const [{ threads, project }, other] = sandbox.projects;
  trainOwnModels(sandbox);
  const page = await chrome.page(sandbox.base);
  await page.goto(`/?project=${project.id}&thread=${threads[0].id}`);
  await page.settled();
  const send = (thread) => sandbox.api("POST", `/api/threads/${thread.id}/send`, { content: "[[wait 60]] build it" });
  // One that just appeared joins the others with its first frame.
  const calm = async (what) => check(`${what}: nothing that moves is costly`, await page.until(`${MOVES} && !${COSTLY}.length`), await page.ev(COSTLY));
  await send(threads[0]);
  check("it says that the agent thinks", await page.until("document.querySelector('[data-work-rail-live]')?.innerText.includes('Thinking')", 15_000));
  check("and its row turns", await page.until(`document.querySelector('[data-thread-id="${threads[0].id}"] svg.lucide-loader-circle')`));
  await calm("an agent thinks");
  for (const thread of [threads[1], threads[2], other.threads[0]]) await send(thread);
  check("others work too", await page.until("document.querySelectorAll('[data-thread-id] svg.lucide-loader-circle').length >= 3", 15_000));
  await calm("several work");
  await page.emit(threads[0].id, { type: "meta", started: true, provider_id: "mock", model: "acme-30b-tuned" });
  await page.emit(threads[0].id, { type: "tool_call", id: "c1", name: "run_command", arguments: '{"command":"cargo test"}' });
  check("the fist punches while a command runs", await page.until("document.querySelector('[data-work-rail-active-step]') && document.querySelector('[data-punching=true]')"));
  await calm("a command runs");
  // An editor starts the blinking of its cursor again at each key. On the beat of the others it would be hidden half the time.
  await page.ev(`document.head.insertAdjacentHTML("beforeend", "<style>@keyframes blink { 50% { opacity: 0 } }</style>"), document.body.insertAdjacentHTML("beforeend", "<i id=cursor style='animation: blink 1s steps(1) infinite'></i>")`);
  const cursor = "document.querySelector('#cursor').getAnimations()[0]";
  check("the cursor of an editor keeps a beat of its own", (await page.until(`${cursor}.startTime !== null`)) && (await page.ev(`new Promise((done) => setTimeout(() => done(${cursor}.startTime > 0), 200))`)), await page.ev(`${cursor}.startTime`));
  await page.ev("document.querySelector('#cursor').remove()");
  await page.send("Emulation.setEmulatedMedia", { features: [{ name: "prefers-reduced-motion", value: "reduce" }] });
  check("with reduced motion nothing pulses, shimmers or punches", await page.until('document.getAnimations().every((a) => a.animationName === "spin")'), await page.ev("document.getAnimations().map((a) => a.effect.target.outerHTML.slice(0, 200))"));
  check("nothing is logged as an error", page.errors.length === 0, page.errors.slice(0, 3));
}
