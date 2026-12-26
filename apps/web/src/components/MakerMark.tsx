import { MAKER_MARKS } from "./makerMarks";

export type Maker = keyof typeof MAKER_MARKS;

/** How the names of a company's models look. The first that fits counts, so the more telling ones come first. */
const NAMES: [RegExp, Maker][] = [
  [/deepseek/, "deepseek"],
  [/nemotron|nvidia/, "nvidia"],
  [/claude|anthropic|fable|opus|sonnet|haiku/, "claude"],
  [/gemma/, "gemma"],
  [/gemini|antigravity/, "gemini"],
  [/gpt|codex|openai|davinci|^o[134](?:-|$)/, "openai"],
  [/grok|x-?ai\b/, "grok"],
  [/composer|cursor/, "cursor"],
  [/kimi|moonshot/, "kimi"],
  [/glm|z-?ai\b|zhipu/, "zai"],
  [/qwen|qwq/, "qwen"],
  [/minimax/, "minimax"],
  [/mistral|mixtral|codestral|devstral|magistral|ministral|pixtral/, "mistral"],
  [/command-|cohere|\baya\b/, "cohere"],
  [/\bphi-?\d|microsoft/, "microsoft"],
  [/muse|llama|glimmer|meta\b/, "meta"],
];

/** Who made a model, from its id. Its own name says more than the one of the shop it comes from. */
export function makerOf(id: string): Maker | null {
  const whole = id.toLowerCase();
  const own = whole.split("/").pop() ?? whole;
  const find = (text: string) => NAMES.find(([name]) => name.test(text))?.[1];
  return find(own) ?? find(whole) ?? null;
}

export function MakerMark({ maker, className = "size-4" }: { maker: Maker; className?: string }) {
  const shapes: { d: string; color?: string }[] = MAKER_MARKS[maker];
  return (
    <svg aria-hidden viewBox="0 0 24 24" fill="currentColor" fillRule="evenodd" clipRule="evenodd" data-maker={maker} className={`shrink-0 ${className}`}>
      {shapes.map(({ d, color }) => (
        <path key={d} d={d} fill={color} />
      ))}
    </svg>
  );
}
