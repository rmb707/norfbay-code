import { AudioLines, CodeXml, ListFilter, Rabbit, ScanEye, Shuffle, Sparkles, type LucideIcon } from "lucide-react";
import { ownModel, sanitizeModelId } from "../modelLabels";
import type { ProviderInstanceConfig } from "../types";
import { ProviderLogo } from "./AgentLogo";
import { OwnModelMark } from "./OwnModelMark";
import { MakerMark, makerOf } from "./MakerMark";

/** What a machine of the owner is asked for: a job, whichever model does it. */
const JOBS: Record<string, LucideIcon> = {
  "local-auto": Shuffle,
  "local-coder": CodeXml,
  "local-fast": Rabbit,
  "local-vision": ScanEye,
  "local-audio": AudioLines,
  "local-triage": ListFilter,
};

/** A model's icon: its maker's mark, or what stands for it. `working` moves the ones that can. */
export function ModelIcon({
  model,
  provider,
  working = false,
  className = "size-4",
}: {
  model: string;
  provider?: Pick<ProviderInstanceConfig, "id" | "display_name" | "driver" | "base_url">;
  working?: boolean;
  className?: string;
}) {
  const id = sanitizeModelId(model);
  if (ownModel(id)) return <OwnModelMark punching={working} className={className} />;
  const Job = JOBS[id.toLowerCase()];
  if (Job) return <Job aria-hidden data-model-job={id} className={`shrink-0 text-[var(--success)] ${className}`} />;
  const maker = makerOf(id);
  if (maker) return <MakerMark maker={maker} className={className} />;
  return provider ? <ProviderLogo provider={provider} className={className} /> : <Sparkles aria-hidden className={`shrink-0 opacity-70 ${className}`} />;
}
