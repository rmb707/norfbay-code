const DEMO = "demo:";

/** Stands for the address of a demo in an answer. It comes from what is in the demo, so its notes find it again later. */
export function demoUrl(source: string): string {
  let sum = 0;
  for (let i = 0; i < source.length; i++) sum = (Math.imul(sum, 31) + source.charCodeAt(i)) | 0;
  return DEMO + (sum >>> 0).toString(36);
}

export const isDemo = ({ url }: { url: string }) => url.startsWith(DEMO);
